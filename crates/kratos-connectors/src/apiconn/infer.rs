//! Endpoint inference from redacted captured exchanges: group requests by
//! method + path template (ids and varying segments become `{params}`),
//! infer query / body schemas and the response shape from the samples, and
//! classify each endpoint's lane and the site's auth style. No sample value
//! survives into the result.

use super::explore::is_destructive_path;
use super::redact::is_secret_name;
use super::spec::{AuthSpec, AuthStyle, BodySpec, EndpointSpec, ParamSpec, MAX_ENDPOINTS};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One captured API request/response, already redacted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Exchange {
    pub method: String,
    /// `https://api.example.com` (scheme + host + port).
    pub origin: String,
    /// The URL path (redacted segments stay `[redacted]`).
    pub path: String,
    /// Query pairs with secret values masked.
    pub query: Vec<(String, String)>,
    /// JSON request body (redacted) or form fields as an object.
    pub body: Option<Value>,
    /// `json` or `form` when there is a body.
    pub body_kind: Option<String>,
    pub status: u16,
    /// Parsed (redacted) JSON response.
    pub response: Option<Value>,
    /// Auth carried by the request (style + header/param name, no value).
    pub auth: AuthSpec,
    /// Blocked by the exploration policy (never sent).
    pub blocked: bool,
}

/// Bounds of schema inference.
const MAX_DEPTH: usize = 5;
const MAX_PROPS: usize = 40;
/// Distinct literal values at one position before it becomes a parameter.
const MERGE_DISTINCT: usize = 5;

/// True for a path segment that is an identifier rather than a resource name:
/// numbers, UUIDs, long hex, mixed letter/digit ids, and redacted tokens.
pub fn is_id_segment(seg: &str) -> bool {
    let s = seg.trim();
    if s.is_empty() {
        return false;
    }
    if s == super::redact::MASK || s == "%5Bredacted%5D" {
        return true;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let uuid =
        s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    if uuid {
        return true;
    }
    if s.len() >= 12 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b.is_ascii_digit()) {
        return true;
    }
    // `a1b2c3d4e5`, `usr_8F3kd92` style ids: letters and digits mixed, no word separators.
    let alnum = s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let digits = s.bytes().filter(u8::is_ascii_digit).count();
    alnum && s.len() >= 8 && digits >= 2 && digits * 4 >= s.len()
}

/// Version segments (`v1`, `v2.1`) and `api` say nothing about the endpoint.
fn is_noise_segment(seg: &str) -> bool {
    let s = seg.to_ascii_lowercase();
    s == "api"
        || s == "rest"
        || (s.starts_with('v') && (2..=4).contains(&s.len()) && s[1..].chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn singular(word: &str) -> String {
    let w = word.to_ascii_lowercase().replace('-', "_");
    if let Some(stem) = w.strip_suffix("ies") {
        format!("{stem}y")
    } else if w.ends_with("ss") {
        w
    } else if let Some(stem) = w.strip_suffix('s') {
        stem.to_string()
    } else {
        w
    }
}

fn clean_ident(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_string()
}

/// A path template: literal segments and `None` for parameters.
type Shape = Vec<Option<String>>;

fn shape_of(path: &str) -> Shape {
    path.split('/').filter(|s| !s.is_empty()).map(|s| if is_id_segment(s) { None } else { Some(s.to_string()) }).collect()
}

/// Merge shapes that differ in one literal position with many distinct
/// values (`/users/alice/repos`, `/users/bob/repos`… → `/users/{user}/repos`).
fn merge_shapes(shapes: &BTreeSet<Shape>) -> HashMap<Shape, Shape> {
    let mut map: HashMap<Shape, Shape> = shapes.iter().map(|s| (s.clone(), s.clone())).collect();
    let max_len = shapes.iter().map(Vec::len).max().unwrap_or(0);
    for pos in 0..max_len {
        let mut clusters: HashMap<Shape, BTreeSet<String>> = HashMap::new();
        for s in shapes {
            let current = map[s].clone();
            if current.len() <= pos {
                continue;
            }
            if let Some(lit) = &current[pos] {
                let mut key = current.clone();
                key[pos] = None;
                clusters.entry(key).or_default().insert(lit.clone());
            }
        }
        for (key, values) in clusters {
            if values.len() >= MERGE_DISTINCT {
                for s in shapes {
                    let current = map[s].clone();
                    if current.len() == key.len() && current.iter().zip(&key).enumerate().all(|(i, (a, b))| i == pos || a == b) {
                        map.insert(s.clone(), key.clone());
                    }
                }
            }
        }
    }
    map
}

/// Render a shape: `/v1/users/{user_id}`, with parameter names taken from
/// the preceding literal segment.
fn render(shape: &Shape, merged_positions: &BTreeSet<usize>) -> (String, Vec<String>) {
    let mut path = String::new();
    let mut params: Vec<String> = Vec::new();
    for (i, seg) in shape.iter().enumerate() {
        path.push('/');
        match seg {
            Some(lit) => path.push_str(lit),
            None => {
                let prev = shape[..i].iter().rev().find_map(|s| s.as_ref()).map(|s| singular(s)).map(|s| clean_ident(&s));
                let base = match prev {
                    Some(p) if !p.is_empty() && !is_noise_segment(&p) => {
                        if merged_positions.contains(&i) {
                            p
                        } else {
                            format!("{p}_id")
                        }
                    }
                    _ => "id".to_string(),
                };
                let mut name = base.clone();
                let mut n = 2;
                while params.contains(&name) {
                    name = format!("{base}{n}");
                    n += 1;
                }
                path.push('{');
                path.push_str(&name);
                path.push('}');
                params.push(name);
            }
        }
    }
    if path.is_empty() {
        path.push('/');
    }
    (path, params)
}

/// `get_users_by_user_id`, `post_cart`, `get_root`.
fn endpoint_name(method: &str, shape: &Shape, params: &[String]) -> String {
    let words: Vec<String> = shape
        .iter()
        .filter_map(|s| s.as_ref())
        .filter(|s| !is_noise_segment(s))
        .map(|s| clean_ident(s))
        .filter(|s| !s.is_empty())
        .collect();
    let mut name = method.to_ascii_lowercase();
    if words.is_empty() {
        name.push_str("_root");
    } else {
        name.push('_');
        name.push_str(&words.join("_"));
    }
    if shape.last().is_some_and(Option::is_none) {
        if let Some(p) = params.last() {
            name.push_str("_by_");
            name.push_str(p);
        }
    }
    let mut out: String = name.chars().take(56).collect();
    while out.ends_with('_') {
        out.pop();
    }
    out
}

/// JSON type name of a scalar sample.
fn scalar_kind(v: &str) -> &'static str {
    let t = v.trim();
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
        "boolean"
    } else if !t.is_empty() && t.parse::<i64>().is_ok() {
        "integer"
    } else if !t.is_empty() && t.parse::<f64>().is_ok() {
        "number"
    } else {
        "string"
    }
}

fn widen(a: &str, b: &str) -> &'static str {
    match (a, b) {
        (x, y) if x == y => match x {
            "boolean" => "boolean",
            "integer" => "integer",
            "number" => "number",
            _ => "string",
        },
        ("integer", "number") | ("number", "integer") => "number",
        _ => "string",
    }
}

/// Value-free JSON schema of a sample.
pub fn schema_of(v: &Value) -> Value {
    schema_at(v, 0)
}

fn schema_at(v: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return json!({});
    }
    match v {
        Value::Null => json!({}),
        Value::Bool(_) => json!({"type": "boolean"}),
        Value::Number(n) if n.is_i64() || n.is_u64() => json!({"type": "integer"}),
        Value::Number(_) => json!({"type": "number"}),
        Value::String(_) => json!({"type": "string"}),
        Value::Array(items) => {
            let mut item = Value::Null;
            for it in items.iter().take(20) {
                let s = schema_at(it, depth + 1);
                item = if item.is_null() { s } else { merge_schema(&item, &s) };
            }
            if item.is_null() {
                json!({"type": "array"})
            } else {
                json!({"type": "array", "items": item})
            }
        }
        Value::Object(map) => {
            let mut props = Map::new();
            for (k, val) in map.iter().take(MAX_PROPS) {
                props.insert(k.clone(), schema_at(val, depth + 1));
            }
            let required: Vec<Value> = props.keys().cloned().map(Value::String).collect();
            json!({"type": "object", "properties": props, "required": required})
        }
    }
}

/// Union of two schemas: properties merged, `required` intersected,
/// conflicting types become "any" (`{}`).
pub fn merge_schema(a: &Value, b: &Value) -> Value {
    let (ta, tb) = (a.get("type").and_then(Value::as_str), b.get("type").and_then(Value::as_str));
    match (ta, tb) {
        (None, _) if a.as_object().is_some_and(Map::is_empty) => b.clone(),
        (_, None) if b.as_object().is_some_and(Map::is_empty) => a.clone(),
        (Some("object"), Some("object")) => {
            let empty = Map::new();
            let pa = a.get("properties").and_then(Value::as_object).unwrap_or(&empty);
            let pb = b.get("properties").and_then(Value::as_object).unwrap_or(&empty);
            let mut props = pa.clone();
            for (k, v) in pb {
                let merged = match props.get(k) {
                    Some(existing) => merge_schema(existing, v),
                    None => v.clone(),
                };
                if props.len() < MAX_PROPS || props.contains_key(k) {
                    props.insert(k.clone(), merged);
                }
            }
            let req = |s: &Value| -> BTreeSet<String> {
                s.get("required")
                    .and_then(Value::as_array)
                    .map(|r| r.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default()
            };
            let required: Vec<Value> = req(a).intersection(&req(b)).cloned().map(Value::String).collect();
            json!({"type": "object", "properties": props, "required": required})
        }
        (Some("array"), Some("array")) => match (a.get("items"), b.get("items")) {
            (Some(ia), Some(ib)) => json!({"type": "array", "items": merge_schema(ia, ib)}),
            (Some(i), None) | (None, Some(i)) => json!({"type": "array", "items": i}),
            (None, None) => json!({"type": "array"}),
        },
        (Some(x), Some(y)) if x == y => a.clone(),
        (Some(x), Some(y)) if matches!((x, y), ("integer", "number") | ("number", "integer")) => json!({"type": "number"}),
        _ => json!({}),
    }
}

/// The site's auth style: the most common non-`none` style seen on API
/// requests (bearer beats header beats cookie beats query on ties).
pub fn auth_of(exchanges: &[Exchange]) -> AuthSpec {
    let mut counts: BTreeMap<(u8, String), (usize, AuthStyle)> = BTreeMap::new();
    for e in exchanges.iter().filter(|e| e.auth.style != AuthStyle::None) {
        let rank = match e.auth.style {
            AuthStyle::Bearer => 0,
            AuthStyle::Header => 1,
            AuthStyle::Cookie => 2,
            AuthStyle::Query => 3,
            AuthStyle::None => 4,
        };
        counts.entry((rank, e.auth.name.clone())).or_insert((0, e.auth.style)).0 += 1;
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1 .0.cmp(&b.1 .0).then(b.0 .0.cmp(&a.0 .0)))
        .map(|((_, name), (_, style))| AuthSpec { style, name })
        .unwrap_or_default()
}

/// Group exchanges into endpoints (most-sampled first, at most [`MAX_ENDPOINTS`]).
pub fn infer(exchanges: &[Exchange]) -> Vec<EndpointSpec> {
    let auth = auth_of(exchanges);
    // Per (method, origin): the set of shapes, then merged.
    let mut by_key: BTreeMap<(String, String), BTreeSet<Shape>> = BTreeMap::new();
    for e in exchanges {
        by_key.entry((e.method.to_ascii_uppercase(), e.origin.clone())).or_default().insert(shape_of(&e.path));
    }
    let merges: HashMap<(String, String), HashMap<Shape, Shape>> =
        by_key.iter().map(|(k, shapes)| (k.clone(), merge_shapes(shapes))).collect();
    let mut groups: BTreeMap<(String, String, Shape), Vec<&Exchange>> = BTreeMap::new();
    for e in exchanges {
        let key = (e.method.to_ascii_uppercase(), e.origin.clone());
        let raw = shape_of(&e.path);
        let merged = merges.get(&key).and_then(|m| m.get(&raw)).cloned().unwrap_or(raw);
        groups.entry((key.0, key.1, merged)).or_default().push(e);
    }
    let mut out: Vec<EndpointSpec> = Vec::new();
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut ordered: Vec<_> = groups.into_iter().collect();
    ordered.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    for ((method, origin, shape), samples) in ordered.into_iter().take(MAX_ENDPOINTS) {
        let merged_positions: BTreeSet<usize> = {
            let raw_ids: BTreeSet<usize> = samples
                .iter()
                .flat_map(|e| shape_of(&e.path).into_iter().enumerate().filter(|(_, s)| s.is_none()).map(|(i, _)| i))
                .collect();
            shape.iter().enumerate().filter(|(i, s)| s.is_none() && !raw_ids.contains(i)).map(|(i, _)| i).collect()
        };
        let (path, path_params) = render(&shape, &merged_positions);
        // Query parameters: kind widened over samples, required when always present.
        let mut q: BTreeMap<String, (&'static str, usize)> = BTreeMap::new();
        for e in &samples {
            let mut seen = BTreeSet::new();
            for (k, v) in &e.query {
                if (auth.style == AuthStyle::Query && *k == auth.name) || is_secret_name(k) || !seen.insert(k.clone()) {
                    continue;
                }
                let kind = scalar_kind(v);
                let entry = q.entry(k.clone()).or_insert((kind, 0));
                entry.0 = widen(entry.0, kind);
                entry.1 += 1;
            }
        }
        let query: Vec<ParamSpec> = q
            .into_iter()
            .take(24)
            .map(|(name, (kind, n))| ParamSpec { name, kind: kind.to_string(), required: n == samples.len() })
            .collect();
        // Body schema.
        let mut body: Option<BodySpec> = None;
        for e in &samples {
            if let (Some(b), Some(kind)) = (&e.body, &e.body_kind) {
                let s = schema_of(b);
                body = Some(match body {
                    Some(prev) if prev.kind == *kind => BodySpec { kind: kind.clone(), schema: merge_schema(&prev.schema, &s) },
                    Some(prev) => prev,
                    None => BodySpec { kind: kind.clone(), schema: s },
                });
            }
        }
        // Response shape.
        let mut response = Value::Null;
        for e in samples.iter().filter(|e| (200..300).contains(&e.status)) {
            if let Some(r) = &e.response {
                let s = schema_of(r);
                response = if response.is_null() { s } else { merge_schema(&response, &s) };
            }
        }
        if response.is_null() {
            response = json!({});
        }
        let read = matches!(method.as_str(), "GET" | "HEAD") && !is_destructive_path(&path);
        let mut name = endpoint_name(&method, &shape, &path_params);
        let n = names.entry(name.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            name = format!("{name}_{n}");
        }
        let blocked = samples.iter().all(|e| e.blocked);
        let host = origin.split("://").nth(1).unwrap_or(&origin).to_string();
        let mut description = format!("{method} {host}{path}");
        if !read {
            description.push_str(" — changes data on the site; runs only after your local confirmation");
        }
        if blocked {
            description.push_str(" (seen but never sent during exploration)");
        }
        out.push(EndpointSpec {
            name,
            method,
            origin,
            path,
            path_params,
            query,
            body,
            response,
            samples: u32::try_from(samples.len()).unwrap_or(u32::MAX),
            read,
            description,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(method: &str, path: &str) -> Exchange {
        Exchange { method: method.into(), origin: "https://api.shop.example".into(), path: path.into(), status: 200, ..Default::default() }
    }

    #[test]
    fn ids_become_named_path_params() {
        assert!(is_id_segment("12345") && is_id_segment("3f2b8c1e-9d4a-4c2b-8e1f-0a1b2c3d4e5f") && is_id_segment("a1b2c3d4e5f6"));
        assert!(is_id_segment("usr8F3k92x1"));
        assert!(!is_id_segment("users") && !is_id_segment("v1") && !is_id_segment("how-to-tie") && !is_id_segment("checkout"));
        let eps = infer(&[ex("GET", "/v1/users/42/orders/7"), ex("GET", "/v1/users/99/orders/1"), ex("GET", "/v1/users/5")]);
        let orders = eps.iter().find(|e| e.path.contains("orders")).unwrap();
        assert_eq!(orders.path, "/v1/users/{user_id}/orders/{order_id}");
        assert_eq!(orders.path_params, vec!["user_id", "order_id"]);
        assert_eq!(orders.samples, 2);
        assert_eq!(orders.name, "get_users_orders_by_order_id");
        let user = eps.iter().find(|e| e.path == "/v1/users/{user_id}").unwrap();
        assert_eq!(user.name, "get_users_by_user_id");
        assert!(user.read);
    }

    #[test]
    fn many_varying_literals_merge_but_few_stay_distinct() {
        let names = ["alice", "bob", "carol", "dave", "erin"];
        let mut list: Vec<Exchange> = names.iter().map(|n| ex("GET", &format!("/users/{n}/repos"))).collect();
        list.push(ex("GET", "/api/orders/list"));
        list.push(ex("GET", "/api/items/list"));
        let eps = infer(&list);
        let repos = eps.iter().find(|e| e.path.ends_with("/repos")).unwrap();
        assert_eq!(repos.path, "/users/{user}/repos");
        assert_eq!(repos.samples, 5);
        assert!(eps.iter().any(|e| e.path == "/api/orders/list") && eps.iter().any(|e| e.path == "/api/items/list"), "{eps:?}");
        assert_eq!(eps.iter().find(|e| e.path == "/api/orders/list").unwrap().name, "get_orders_list");
    }

    #[test]
    fn query_and_body_schemas_are_inferred_without_values() {
        let mut a = ex("GET", "/search");
        a.query = vec![("q".into(), "shoes".into()), ("page".into(), "2".into()), ("access_token".into(), "[redacted]".into())];
        let mut b = ex("GET", "/search");
        b.query = vec![("q".into(), "hats".into()), ("page".into(), "2.5".into()), ("in_stock".into(), "true".into())];
        a.response = Some(json!({"items": [{"id": 1, "name": "x"}], "total": 10}));
        b.response = Some(json!({"items": [{"id": 2, "name": "y", "price": 3.5}], "total": 4}));
        let mut p1 = ex("POST", "/cart");
        p1.body = Some(json!({"sku": "A1", "qty": 1}));
        p1.body_kind = Some("json".into());
        let mut p2 = ex("POST", "/cart");
        p2.body = Some(json!({"sku": "B2", "qty": 2, "gift": true}));
        p2.body_kind = Some("json".into());
        let eps = infer(&[a, b, p1, p2]);
        let s = eps.iter().find(|e| e.path == "/search").unwrap();
        let q: Vec<(&str, &str, bool)> = s.query.iter().map(|p| (p.name.as_str(), p.kind.as_str(), p.required)).collect();
        assert_eq!(q, vec![("in_stock", "boolean", false), ("page", "number", true), ("q", "string", true)]);
        assert_eq!(s.response["properties"]["items"]["items"]["properties"]["price"]["type"], "number");
        assert_eq!(s.response["properties"]["total"]["type"], "integer");
        let text = serde_json::to_string(&eps).unwrap();
        assert!(!text.contains("shoes") && !text.contains("hats") && !text.contains("A1"), "no sample values: {text}");
        let cart = eps.iter().find(|e| e.path == "/cart").unwrap();
        assert!(!cart.read);
        let body = cart.body.as_ref().unwrap();
        assert_eq!(body.kind, "json");
        let req: Vec<&str> = body.schema["required"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(req, vec!["qty", "sku"], "gift was not always present");
        assert!(cart.description.contains("confirmation"));
    }

    #[test]
    fn destructive_gets_are_effect_lane_and_auth_is_detected() {
        let mut a = ex("GET", "/account/logout");
        a.auth = AuthSpec { style: AuthStyle::Cookie, name: String::new() };
        let mut b = ex("GET", "/feed");
        b.auth = AuthSpec { style: AuthStyle::Bearer, name: String::new() };
        let mut c = ex("GET", "/feed");
        c.auth = AuthSpec { style: AuthStyle::Bearer, name: String::new() };
        let eps = infer(&[a.clone(), b.clone(), c.clone()]);
        assert!(!eps.iter().find(|e| e.path == "/account/logout").unwrap().read, "a GET that logs out is not a read");
        assert_eq!(auth_of(&[a, b, c]).style, AuthStyle::Bearer);
        assert_eq!(auth_of(&[ex("GET", "/x")]).style, AuthStyle::None);
    }

    #[test]
    fn schemas_merge_conflicts_to_any() {
        assert_eq!(merge_schema(&json!({"type": "string"}), &json!({"type": "integer"})), json!({}));
        assert_eq!(merge_schema(&json!({"type": "integer"}), &json!({"type": "number"})), json!({"type": "number"}));
        assert_eq!(merge_schema(&json!({}), &json!({"type": "string"})), json!({"type": "string"}));
        assert_eq!(schema_of(&json!([])), json!({"type": "array"}));
    }
}
