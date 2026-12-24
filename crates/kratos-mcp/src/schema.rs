//! A small JSON Schema (2020-12 subset) validator and argument coercer for
//! the server's own tool schemas. MCP requires servers to validate every tool
//! input; failures become tool-execution errors the model can self-correct.
//!
//! Supported keywords: `type` (string or list), `enum`, `const`, `properties`,
//! `required`, `additionalProperties` (bool or schema), `items`, `minimum`,
//! `maximum`, `minLength`, `maxLength`, `minItems`, `maxItems`.

use serde_json::{Map, Value};

/// Validates `value` against `schema`. The error names the offending path.
pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    validate_at(schema, value, "")
}

fn label(path: &str) -> String {
    if path.is_empty() {
        "arguments".to_string()
    } else {
        format!("`{path}`")
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn type_names(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn matches_type(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|f| f.fract() == 0.0 && f.is_finite()),
        _ => true,
    }
}

fn describe(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "an integer",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

fn validate_at(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let types = type_names(schema);
    if !types.is_empty() && !types.iter().any(|t| matches_type(t, value)) {
        return Err(format!("{} must be {}, got {}", label(path), types.join(" or "), describe(value)));
    }
    if let Some(expected) = schema.get("const") {
        if expected != value {
            return Err(format!("{} must be {expected}", label(path)));
        }
    }
    if let Some(Value::Array(options)) = schema.get("enum") {
        if !options.contains(value) {
            let shown: Vec<String> = options.iter().take(12).map(Value::to_string).collect();
            let more = if options.len() > 12 { format!(", … ({} options)", options.len()) } else { String::new() };
            return Err(format!("{} must be one of {}{more}; got {value}", label(path), shown.join(", ")));
        }
    }
    match value {
        Value::Number(_) => {
            let n = value.as_f64().unwrap_or_default();
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if n < min {
                    return Err(format!("{} must be >= {min}, got {n}", label(path)));
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if n > max {
                    return Err(format!("{} must be <= {max}, got {n}", label(path)));
                }
            }
        }
        Value::String(s) => {
            let len = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if len < min {
                    return Err(if min == 1 {
                        format!("{} must not be empty", label(path))
                    } else {
                        format!("{} must be at least {min} characters", label(path))
                    });
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                if len > max {
                    return Err(format!("{} must be at most {max} characters, got {len}", label(path)));
                }
            }
        }
        Value::Array(items) => {
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                if (items.len() as u64) < min {
                    return Err(format!("{} needs at least {min} items", label(path)));
                }
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                if (items.len() as u64) > max {
                    return Err(format!("{} allows at most {max} items, got {}", label(path), items.len()));
                }
            }
            if let Some(item_schema) = schema.get("items").filter(|s| s.is_object()) {
                for (i, item) in items.iter().enumerate() {
                    validate_at(item_schema, item, &format!("{}[{i}]", if path.is_empty() { "items" } else { path }))?;
                }
            }
        }
        Value::Object(map) => validate_object(schema, map, path)?,
        _ => {}
    }
    Ok(())
}

fn validate_object(schema: &Value, map: &Map<String, Value>, path: &str) -> Result<(), String> {
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(Value::Array(required)) = schema.get("required") {
        for key in required.iter().filter_map(Value::as_str) {
            if !map.contains_key(key) {
                let hint = properties
                    .and_then(|p| p.get(key))
                    .map(|p| type_names(p).join(" or "))
                    .filter(|t| !t.is_empty())
                    .map(|t| format!(" ({t})"))
                    .unwrap_or_default();
                return Err(format!("`{}` is required{hint}", join(path, key)));
            }
        }
    }
    for (key, item) in map {
        match properties.and_then(|p| p.get(key)) {
            Some(prop_schema) => validate_at(prop_schema, item, &join(path, key))?,
            None => match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    let allowed: Vec<&str> = properties.map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
                    let allowed = if allowed.is_empty() { "no arguments".to_string() } else { format!("allowed: {}", allowed.join(", ")) };
                    return Err(format!("unexpected argument `{}` ({allowed})", join(path, key)));
                }
                Some(extra) if extra.is_object() => validate_at(extra, item, &join(path, key))?,
                _ => {}
            },
        }
    }
    Ok(())
}

/// Repairs common model mistakes before validation, in place:
/// `null` for an optional property is dropped, numeric strings become numbers,
/// whole floats (`1.0`) become integers,
/// `"true"`/`"false"` become booleans and a JSON string holding an object
/// becomes that object — each only where the schema asks for that type.
pub fn coerce(schema: &Value, value: &mut Value) {
    let types = type_names(schema);
    if let Value::String(text) = value {
        let trimmed = text.trim().to_string();
        if types.contains(&"integer") {
            if let Ok(n) = trimmed.parse::<i64>() {
                *value = Value::from(n);
                return;
            }
        }
        if types.contains(&"number") {
            if let Ok(n) = trimmed.parse::<f64>() {
                if let Some(num) = serde_json::Number::from_f64(n) {
                    *value = Value::Number(num);
                    return;
                }
            }
        }
        if types.contains(&"boolean") {
            match trimmed.to_ascii_lowercase().as_str() {
                "true" => {
                    *value = Value::Bool(true);
                    return;
                }
                "false" => {
                    *value = Value::Bool(false);
                    return;
                }
                _ => {}
            }
        }
        if types.contains(&"object") && trimmed.starts_with('{') {
            if let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(&trimmed) {
                *value = parsed;
            }
        }
        if types.contains(&"array") && trimmed.starts_with('[') {
            if let Ok(parsed @ Value::Array(_)) = serde_json::from_str::<Value>(&trimmed) {
                *value = parsed;
            }
        }
    }
    match value {
        // valid as an integer, but `as_u64` and serde would not read it as one
        Value::Number(n) if n.is_f64() && types.contains(&"integer") && !types.contains(&"number") => {
            let whole = n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < i64::MAX as f64);
            if let Some(f) = whole {
                *value = Value::from(f as i64);
            }
        }
        Value::Object(map) => {
            let properties = schema.get("properties").and_then(Value::as_object);
            let required: Vec<&str> =
                schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            map.retain(|key, item| {
                let accepts_null = properties.and_then(|p| p.get(key)).is_some_and(|p| type_names(p).contains(&"null"));
                !(item.is_null() && !accepts_null && !required.contains(&key.as_str()))
            });
            if let Some(properties) = properties {
                for (key, item) in map.iter_mut() {
                    if let Some(prop_schema) = properties.get(key) {
                        coerce(prop_schema, item);
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items").filter(|s| s.is_object()) {
                for item in items {
                    coerce(item_schema, item);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "minLength": 1 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 25 },
                "mode": { "type": "string", "enum": ["fast", "deep"] },
                "flag": { "type": "boolean" },
                "args": { "type": "object" },
                "keys": { "type": "array", "items": { "type": "string" }, "maxItems": 3 },
                "maybe": { "type": ["string", "null"] }
            },
            "required": ["query"],
            "additionalProperties": false
        })
    }

    #[test]
    fn accepts_valid_arguments() {
        assert!(validate(&schema(), &json!({ "query": "x", "limit": 3, "mode": "fast", "keys": ["a"], "maybe": null })).is_ok());
    }

    #[test]
    fn reports_precise_errors() {
        let s = schema();
        assert_eq!(validate(&s, &json!({})).unwrap_err(), "`query` is required (string)");
        assert!(validate(&s, &json!({ "query": "" })).unwrap_err().contains("must not be empty"));
        assert!(validate(&s, &json!({ "query": "x", "limit": 99 })).unwrap_err().contains("<= 25"));
        assert!(validate(&s, &json!({ "query": "x", "limit": "3" })).unwrap_err().contains("must be integer"));
        assert!(validate(&s, &json!({ "query": "x", "mode": "slow" })).unwrap_err().contains("one of"));
        assert!(validate(&s, &json!({ "query": "x", "bogus": 1 })).unwrap_err().contains("unexpected argument `bogus`"));
        assert!(validate(&s, &json!({ "query": "x", "keys": ["a", 2] })).unwrap_err().contains("`keys[1]`"));
        assert!(validate(&s, &json!({ "query": "x", "keys": ["a", "b", "c", "d"] })).unwrap_err().contains("at most 3"));
        assert!(validate(&s, &json!("nope")).unwrap_err().contains("arguments must be object"));
    }

    #[test]
    fn integers_accept_whole_floats_only() {
        let s = json!({ "type": "integer" });
        assert!(validate(&s, &json!(4.0)).is_ok());
        assert!(validate(&s, &json!(4.5)).is_err());
    }

    #[test]
    fn coerce_repairs_common_model_mistakes() {
        let s = schema();
        let mut v = json!({ "query": "x", "limit": " 7 ", "flag": "TRUE", "args": "{\"op\":\"open\"}", "mode": null, "maybe": null, "keys": "[\"ctrl\",\"c\"]" });
        coerce(&s, &mut v);
        assert_eq!(v["limit"], 7);
        assert_eq!(v["flag"], true);
        assert_eq!(v["args"]["op"], "open");
        assert!(v.get("mode").is_none(), "null optional properties are dropped");
        assert!(v.get("maybe").is_some(), "nullable properties keep their null");
        assert_eq!(v["keys"], json!(["ctrl", "c"]));
        assert!(validate(&s, &v).is_ok());
    }

    #[test]
    fn coerce_turns_whole_floats_into_integers() {
        let s = json!({ "type": "object", "properties": {
            "x": { "type": "integer" }, "half": { "type": "integer" }, "size": { "type": "number" }, "huge": { "type": "integer" }
        } });
        let mut v = json!({ "x": -100.0, "half": 1.5, "size": 2.0, "huge": 1e300 });
        coerce(&s, &mut v);
        assert_eq!(v["x"].as_i64(), Some(-100));
        assert_eq!(v["half"].as_f64(), Some(1.5));
        assert!(v["size"].is_f64() && v["huge"].is_f64());
    }

    #[test]
    fn coerce_leaves_non_numeric_strings_alone() {
        let s = schema();
        let mut v = json!({ "query": "x", "limit": "lots" });
        coerce(&s, &mut v);
        assert_eq!(v["limit"], "lots");
        assert!(validate(&s, &v).is_err());
    }
}
