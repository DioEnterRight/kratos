//! Make arbitrary MCP `inputSchema`s safe for model function declarations
//! (Gemini is the strictest): `$ref`s inlined, `allOf` merged, depth, enum,
//! property and description sizes bounded, `required` limited to declared
//! properties, and the root always an object. The brain's own
//! `gemini_schema` then maps the result to Gemini's OpenAPI subset.

use serde_json::{json, Map, Value};

const MAX_DEPTH: usize = 6;
const MAX_PROPERTIES: usize = 48;
const MAX_ENUM: usize = 64;
const MAX_DESCRIPTION: usize = 400;

fn resolve<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let path = reference.strip_prefix("#/")?;
    let pointer = format!("/{}", path);
    root.pointer(&pointer)
}

fn clean(node: &Value, root: &Value, depth: usize, seen: &mut Vec<String>) -> Value {
    let Some(obj) = node.as_object() else {
        return json!({ "type": "string" });
    };
    if depth > MAX_DEPTH {
        return json!({ "type": "string", "description": "JSON value (nested too deeply to describe)" });
    }
    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        if seen.iter().any(|s| s == r) {
            return json!({ "type": "object", "description": "recursive structure (JSON)" });
        }
        return match resolve(root, r) {
            Some(target) => {
                seen.push(r.to_string());
                let mut merged = target.clone();
                if let (Some(m), Some(desc)) = (merged.as_object_mut(), obj.get("description")) {
                    m.insert("description".into(), desc.clone());
                }
                let out = clean(&merged, root, depth + 1, seen);
                seen.pop();
                out
            }
            None => json!({ "type": "string", "description": "JSON value" }),
        };
    }
    let mut obj = obj.clone();
    if let Some(Value::Array(parts)) = obj.remove("allOf") {
        for part in parts {
            let part =
                if let Some(r) = part.get("$ref").and_then(Value::as_str) { resolve(root, r).cloned().unwrap_or(part) } else { part };
            if let Some(pm) = part.as_object() {
                for (k, v) in pm {
                    match (k.as_str(), obj.get_mut(k)) {
                        ("properties", Some(Value::Object(existing))) => {
                            if let Some(add) = v.as_object() {
                                existing.extend(add.clone());
                            }
                        }
                        ("required", Some(Value::Array(existing))) => {
                            if let Some(add) = v.as_array() {
                                existing.extend(add.iter().cloned());
                            }
                        }
                        (_, Some(_)) => {}
                        (_, None) => {
                            obj.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
    }
    let mut out = Map::new();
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
        _ if obj.contains_key("enum") => "string".into(),
        _ if obj.contains_key("anyOf") || obj.contains_key("oneOf") => {
            // Pick the first non-null variant; unions are not portable.
            let variants = obj.get("anyOf").or_else(|| obj.get("oneOf")).and_then(Value::as_array).cloned().unwrap_or_default();
            let pick = variants.iter().find(|v| v.get("type").and_then(Value::as_str) != Some("null")).cloned();
            let mut picked = match pick {
                Some(p) => clean(&p, root, depth + 1, seen),
                None => json!({ "type": "string" }),
            };
            if let (Some(m), Some(d)) = (picked.as_object_mut(), obj.get("description")) {
                m.insert("description".into(), d.clone());
            }
            return picked;
        }
        _ => "string".into(),
    };
    out.insert("type".into(), json!(ty));
    if let Some(d) = obj.get("description").and_then(Value::as_str).or_else(|| obj.get("title").and_then(Value::as_str)) {
        out.insert("description".into(), json!(crate::safety::clip(d, MAX_DESCRIPTION)));
    }
    if let Some(Value::Array(values)) = obj.get("enum") {
        let vals: Vec<Value> = values.iter().filter(|v| !v.is_null()).take(MAX_ENUM).cloned().collect();
        if !vals.is_empty() {
            out.insert("enum".into(), Value::Array(vals));
        }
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
                    props.insert(k.clone(), clean(v, root, depth + 1, seen));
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
            let items = obj.get("items").map(|i| clean(i, root, depth + 1, seen)).unwrap_or_else(|| json!({ "type": "string" }));
            out.insert("items".into(), items);
        }
        _ => {}
    }
    Value::Object(out)
}

/// Sanitise an MCP tool `inputSchema` into a portable parameters object.
pub fn sanitize(schema: &Value) -> Value {
    let mut seen = Vec::new();
    // A bare `{}` (or a missing schema) means "no arguments".
    let typeless = schema
        .as_object()
        .is_none_or(|o| ["type", "properties", "items", "enum", "anyOf", "oneOf", "allOf", "$ref"].iter().all(|k| !o.contains_key(*k)));
    let mut out = if typeless { json!({ "type": "object", "properties": {} }) } else { clean(schema, schema, 0, &mut seen) };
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
