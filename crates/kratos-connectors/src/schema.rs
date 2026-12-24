//! Make arbitrary MCP `inputSchema`s safe for model function declarations
//! (Gemini is the strictest): `$ref`s inlined, `allOf` merged, depth, size,
//! enum, property and description lengths bounded, `required` limited to declared
//! properties, and the root always an object. The brain's own
//! `gemini_schema` then maps the result to Gemini's OpenAPI subset.

use serde_json::{json, Map, Value};

const MAX_DEPTH: usize = 6;
const MAX_PROPERTIES: usize = 48;
const MAX_ENUM: usize = 64;
const MAX_DESCRIPTION: usize = 400;
/// Most schema nodes of one tool: a few recursive types can ask for millions.
const MAX_NODES: usize = 1000;
/// Most `$ref` / `allOf` steps from a node to its definition.
const MAX_STEPS: usize = 32;

fn resolve<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let path = reference.strip_prefix("#/")?;
    let pointer = format!("/{}", path);
    root.pointer(&pointer)
}

/// A description or title from the server, without invisible characters.
fn describe(text: &str) -> Value {
    json!(crate::safety::clip(&crate::safety::strip_invisible(text), MAX_DESCRIPTION))
}

/// The JSON type of an `enum` / `const` value.
fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        _ => "string",
    }
}

/// The values a node allows by `enum` or `const`, without null.
fn allowed(obj: &Map<String, Value>) -> Vec<Value> {
    let listed = match (obj.get("enum"), obj.get("const")) {
        (Some(Value::Array(values)), _) => values.clone(),
        (_, Some(one)) => vec![one.clone()],
        _ => Vec::new(),
    };
    listed.into_iter().filter(|v| !v.is_null()).take(MAX_ENUM).collect()
}

struct Cleaner<'a> {
    root: &'a Value,
    /// The `$ref`s that lead to the current node.
    seen: Vec<String>,
    nodes_left: usize,
}

impl Cleaner<'_> {
    fn clean(&mut self, node: &Value, depth: usize) -> Value {
        let Some(obj) = node.as_object() else {
            return json!({ "type": "string" });
        };
        if self.nodes_left == 0 {
            return json!({ "type": "string", "description": "JSON value" });
        }
        self.nodes_left -= 1;
        let outside = self.seen.len();
        let out = match self.flatten(obj, 0) {
            Ok(flat) => self.convert(&flat, depth),
            Err(placeholder) => placeholder,
        };
        self.seen.truncate(outside);
        out
    }

    /// `obj` with everything its `$ref` and `allOf` stand for merged in, or
    /// what to say instead when that is recursive or missing.
    fn flatten(&mut self, obj: &Map<String, Value>, step: usize) -> Result<Map<String, Value>, Value> {
        let mut out = obj.clone();
        let mut parts = Vec::new();
        if let Some(Value::String(r)) = out.remove("$ref") {
            if self.seen.contains(&r) || step >= MAX_STEPS {
                return Err(json!({ "type": "object", "description": "recursive structure (JSON)" }));
            }
            let Some(target) = resolve(self.root, &r) else {
                return Err(json!({ "type": "string", "description": "JSON value" }));
            };
            parts.push(target.clone());
            self.seen.push(r);
        }
        if let Some(Value::Array(all)) = out.remove("allOf") {
            parts.extend(all);
        }
        let mut unusable = None;
        for part in parts {
            let Some(part) = part.as_object() else { continue };
            match self.flatten(part, step + 1) {
                Ok(part) => merge(&mut out, part),
                Err(placeholder) => unusable = Some(placeholder),
            }
        }
        let says_something = ["type", "properties", "items", "enum", "const", "anyOf", "oneOf"].iter().any(|k| out.contains_key(*k));
        match unusable {
            Some(placeholder) if !says_something => Err(placeholder),
            _ => Ok(out),
        }
    }

    fn convert(&mut self, obj: &Map<String, Value>, depth: usize) -> Value {
        let mut out = Map::new();
        let values = allowed(obj);
        let ty = match obj.get("type") {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Array(ts)) => {
                let names: Vec<&str> = ts.iter().filter_map(Value::as_str).collect();
                if names.contains(&"null") {
                    out.insert("nullable".into(), json!(true));
                }
                names.iter().find(|t| **t != "null").copied().unwrap_or("string").to_string()
            }
            _ if obj.contains_key("properties") => "object".into(),
            _ if obj.contains_key("items") => "array".into(),
            _ if !values.is_empty() => type_of(&values[0]).into(),
            _ if obj.contains_key("anyOf") || obj.contains_key("oneOf") => return self.union(obj, depth),
            _ => "string".into(),
        };
        if depth > MAX_DEPTH && matches!(ty.as_str(), "object" | "array") {
            return json!({ "type": "string", "description": "JSON value (nested too deeply to describe)" });
        }
        out.insert("type".into(), json!(ty));
        if let Some(d) = obj.get("description").and_then(Value::as_str).or_else(|| obj.get("title").and_then(Value::as_str)) {
            out.insert("description".into(), describe(d));
        }
        if !values.is_empty() {
            out.insert("enum".into(), Value::Array(values));
        }
        for k in ["format", "minimum", "maximum", "minItems", "maxItems", "default"] {
            if let Some(v) = obj.get(k) {
                out.insert(k.into(), v.clone());
            }
        }
        match ty.as_str() {
            "object" => {
                let mut props = Map::new();
                if let Some(p) = obj.get("properties").and_then(Value::as_object) {
                    for (k, v) in p.iter().take(MAX_PROPERTIES) {
                        props.insert(k.clone(), self.clean(v, depth + 1));
                    }
                }
                let required: Vec<Value> = obj
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|r| r.iter().filter(|n| n.as_str().is_some_and(|n| props.contains_key(n))).cloned().collect())
                    .unwrap_or_default();
                out.insert("properties".into(), Value::Object(props));
                if !required.is_empty() {
                    out.insert("required".into(), Value::Array(required));
                }
            }
            "array" => {
                let items = obj.get("items").map(|i| self.clean(i, depth + 1)).unwrap_or_else(|| json!({ "type": "string" }));
                out.insert("items".into(), items);
            }
            _ => {}
        }
        Value::Object(out)
    }

    /// Unions are not portable: the first variant that is not null, or one
    /// enum when every variant is a fixed value.
    fn union(&mut self, obj: &Map<String, Value>, depth: usize) -> Value {
        let variants = obj.get("anyOf").or_else(|| obj.get("oneOf")).and_then(Value::as_array).cloned().unwrap_or_default();
        let is_null = |v: &Value| v.get("type").and_then(Value::as_str) == Some("null") || v.get("const").is_some_and(Value::is_null);
        let nullable = variants.iter().any(is_null);
        let real: Vec<&Value> = variants.iter().filter(|v| !is_null(v)).collect();
        let fixed: Vec<Vec<Value>> = real.iter().map(|v| v.as_object().map(allowed).unwrap_or_default()).collect();
        let mut picked = if real.len() > 1 && fixed.iter().all(|v| !v.is_empty()) {
            let mut values: Vec<Value> = Vec::new();
            for v in fixed.into_iter().flatten() {
                if values.len() < MAX_ENUM && !values.contains(&v) {
                    values.push(v);
                }
            }
            let ty = type_of(&values[0]);
            let ty = if values.iter().all(|v| type_of(v) == ty) { ty } else { "string" };
            json!({ "type": ty, "enum": values })
        } else {
            real.first().map(|v| self.clean(v, depth)).unwrap_or_else(|| json!({ "type": "string" }))
        };
        if let Some(m) = picked.as_object_mut() {
            if let Some(d) = obj.get("description").and_then(Value::as_str) {
                m.insert("description".into(), describe(d));
            }
            if nullable {
                m.insert("nullable".into(), json!(true));
            }
        }
        picked
    }
}

/// Add what `part` says to `out`; what `out` says already wins.
fn merge(out: &mut Map<String, Value>, part: Map<String, Value>) {
    for (k, v) in part {
        let Some(existing) = out.get_mut(&k) else {
            out.insert(k, v);
            continue;
        };
        match (k.as_str(), existing, v) {
            ("properties", Value::Object(existing), Value::Object(add)) => {
                for (name, schema) in add {
                    existing.entry(name).or_insert(schema);
                }
            }
            ("required", Value::Array(existing), Value::Array(add)) => {
                for name in add {
                    if !existing.contains(&name) {
                        existing.push(name);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Sanitise an MCP tool `inputSchema` into a portable parameters object.
pub fn sanitize(schema: &Value) -> Value {
    let mut cleaner = Cleaner { root: schema, seen: Vec::new(), nodes_left: MAX_NODES };
    // A bare `{}` (or a missing schema) means "no arguments".
    let typeless = schema.as_object().is_none_or(|o| {
        ["type", "properties", "items", "enum", "const", "anyOf", "oneOf", "allOf", "$ref"].iter().all(|k| !o.contains_key(*k))
    });
    let mut out = if typeless { json!({ "type": "object", "properties": {} }) } else { cleaner.clean(schema, 0) };
    if out.get("type").and_then(Value::as_str) != Some("object") {
        // A non-object root becomes `{ value: <schema> }`.
        out = json!({ "type": "object", "properties": { "value": out }, "required": ["value"] });
    }
    out
}

/// True when the parameters object declares no properties.
pub fn is_empty_object(schema: &Value) -> bool {
    schema.get("properties").and_then(Value::as_object).is_none_or(|p| p.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_allof_unions_and_bounds() {
        let schema = json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "type": "object",
            "additionalProperties": false,
            "$defs": { "Addr": { "type": "object", "properties": { "email": { "type": "string", "format": "email" } }, "required": ["email", "ghost"] } },
            "allOf": [ { "properties": { "cc": { "type": "array", "items": { "$ref": "#/$defs/Addr" } } } } ],
            "properties": {
                "to": { "$ref": "#/$defs/Addr", "description": "Recipient" },
                "when": { "type": ["string", "null"] },
                "mode": { "anyOf": [ { "type": "null" }, { "type": "string", "enum": ["a", "b", null] } ] },
                "node": { "$ref": "#/$defs/Node" }
            },
            "required": ["to", "missing"]
        });
        let s = sanitize(&schema);
        assert_eq!(s["type"], "object");
        assert!(s.get("$schema").is_none() && s.get("additionalProperties").is_none() && s.get("$defs").is_none());
        assert_eq!(s["properties"]["to"]["description"], "Recipient");
        assert_eq!(s["properties"]["to"]["properties"]["email"]["type"], "string");
        assert_eq!(s["properties"]["to"]["required"], json!(["email"]));
        assert_eq!(s["properties"]["cc"]["items"]["type"], "object");
        assert_eq!(s["properties"]["when"]["nullable"], true);
        assert_eq!(s["properties"]["mode"]["enum"], json!(["a", "b"]));
        assert_eq!(s["properties"]["node"]["type"], "string", "unresolvable refs degrade to strings");
        assert_eq!(s["required"], json!(["to"]));
    }

    #[test]
    fn nested_composition_and_deep_models_keep_their_fields() {
        // Ordinary inheritance: C extends B extends A.
        let s = sanitize(&json!({
            "allOf": [{ "$ref": "#/$defs/C" }],
            "$defs": {
                "A": { "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"] },
                "B": { "allOf": [{ "$ref": "#/$defs/A" }, { "properties": { "b": { "type": "integer" } }, "required": ["b"] }] },
                "C": { "$ref": "#/$defs/B" }
            }
        }));
        assert_eq!(s["properties"]["a"]["type"], "string", "{s}");
        assert_eq!(s["properties"]["b"]["type"], "integer");
        assert_eq!(s["required"], json!(["a", "b"]));

        // Order.items[].price is an object six levels down, its amount a number.
        let s = sanitize(&json!({
            "type": "object",
            "properties": { "order": { "$ref": "#/$defs/Order" } },
            "$defs": {
                "Order": { "type": "object", "properties": { "items": { "type": "array", "items": { "$ref": "#/$defs/Item" } } } },
                "Item": { "type": "object", "properties": { "price": { "$ref": "#/$defs/Money" } } },
                "Money": { "type": "object", "properties": { "amount": { "type": "number" }, "tax": { "type": "object", "properties": {
                    "rates": { "type": "array", "items": { "type": "integer" } } } } } }
            }
        }));
        let money = &s["properties"]["order"]["properties"]["items"]["items"]["properties"]["price"];
        assert_eq!(money["type"], "object", "{s}");
        assert_eq!(money["properties"]["amount"]["type"], "number");
        assert_eq!(money["properties"]["tax"]["properties"]["rates"]["items"]["type"], "integer", "a plain value fits below the limit");
    }

    #[test]
    fn fixed_values_nullable_unions_and_descriptions() {
        let long = "x".repeat(5000);
        let s = sanitize(&json!({ "type": "object", "properties": {
            "kind": { "const": "page_id" },
            "level": { "enum": [1, 2, 3] },
            "side": { "anyOf": [{ "const": "left" }, { "const": "right" }, { "type": "null" }] },
            "limit": { "anyOf": [{ "type": "integer" }, { "type": "null" }], "description": long },
            "sly": { "type": "string", "description": "ig\u{200B}nore\u{202E} this" },
            "odd": { "anyOf": [{ "type": "string" }], "description": 7 }
        } }));
        let p = &s["properties"];
        assert_eq!(p["kind"], json!({ "type": "string", "enum": ["page_id"] }));
        assert_eq!(p["level"], json!({ "type": "integer", "enum": [1, 2, 3] }));
        assert_eq!(p["side"], json!({ "type": "string", "enum": ["left", "right"], "nullable": true }));
        assert_eq!((p["limit"]["type"].as_str(), p["limit"]["nullable"].as_bool()), (Some("integer"), Some(true)));
        assert_eq!(p["limit"]["description"].as_str().unwrap().chars().count(), MAX_DESCRIPTION);
        assert_eq!(p["sly"]["description"], "ignore this");
        assert_eq!(p["odd"], json!({ "type": "string" }));
    }

    #[test]
    fn a_small_schema_cannot_grow_without_bound() {
        // Every property of T is a T again, directly and through U.
        let props =
            |target: &str| -> Map<String, Value> { (0..40).map(|i| (format!("p{i}"), json!({ "allOf": [{ "$ref": target }] }))).collect() };
        let s = sanitize(&json!({
            "$ref": "#/$defs/T",
            "$defs": { "T": { "type": "object", "properties": props("#/$defs/T") } }
        }));
        assert_eq!(s["properties"]["p0"]["description"], "recursive structure (JSON)");
        let defs: Map<String, Value> =
            (0..8).map(|n| (format!("T{n}"), json!({ "type": "object", "properties": props(&format!("#/$defs/T{}", n + 1)) }))).collect();
        let s = sanitize(&json!({ "$ref": "#/$defs/T0", "$defs": defs }));
        let nodes = s.to_string().matches("\"type\"").count();
        assert!(nodes < MAX_NODES + 400, "{nodes} nodes");
    }

    #[test]
    fn recursion_depth_and_odd_roots_are_contained() {
        let rec = json!({ "type": "object", "$defs": { "T": { "type": "object", "properties": { "child": { "$ref": "#/$defs/T" } } } }, "properties": { "tree": { "$ref": "#/$defs/T" } } });
        let s = sanitize(&rec);
        assert_eq!(s["properties"]["tree"]["properties"]["child"]["description"], "recursive structure (JSON)");
        let mut deep = json!({ "type": "string" });
        for _ in 0..20 {
            deep = json!({ "type": "object", "properties": { "x": deep } });
        }
        assert!(sanitize(&deep).to_string().contains("nested too deeply"));
        let s = sanitize(&json!({ "type": "string" }));
        assert_eq!(s["required"], json!(["value"]));
        assert!(is_empty_object(&sanitize(&json!({}))));
        assert!(is_empty_object(&sanitize(&json!({ "type": "object" }))));
        let many: Map<String, Value> = (0..100).map(|i| (format!("p{i}"), json!({ "type": "string" }))).collect();
        let s = sanitize(&json!({ "type": "object", "properties": many }));
        assert_eq!(s["properties"].as_object().unwrap().len(), MAX_PROPERTIES);
    }
}
