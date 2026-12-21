//! `completion/complete`: argument suggestions for prompts and the
//! `kratos://capability/{id}` resource template.

use crate::prompts;
use crate::protocol::RpcError;
use crate::resources::CAPABILITY_TEMPLATE;
use kratos_actions::registry;
use serde_json::{json, Value};

/// The spec caps a completion response at 100 values.
pub const MAX_VALUES: usize = 100;

/// Ranks `candidates` against what the user typed: prefix matches first, then
/// word-start matches (`_`/space/`-` boundaries), then substrings, then fuzzy
/// subsequences. Case-insensitive; an empty query returns everything in order.
pub fn rank<S: AsRef<str>>(candidates: impl IntoIterator<Item = S>, query: &str) -> Vec<String> {
    let q = query.trim().to_ascii_lowercase();
    let mut scored: Vec<(u8, usize, String)> = Vec::new();
    for (order, candidate) in candidates.into_iter().enumerate() {
        let original = candidate.as_ref().to_string();
        let lower = original.to_ascii_lowercase();
        let tier = if q.is_empty() || lower.starts_with(&q) {
            0
        } else if lower.split(['_', ' ', '-', '/', '.']).any(|word| word.starts_with(&q)) {
            1
        } else if lower.contains(&q) {
            2
        } else if is_subsequence(&q, &lower) {
            3
        } else {
            continue;
        };
        scored.push((tier, if q.is_empty() { order } else { lower.len() * 1000 + order }, original));
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, s)| s).collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|n| chars.any(|h| h == n))
}

fn completion_result(matches: Vec<String>) -> Value {
    let total = matches.len();
    let values: Vec<String> = matches.into_iter().take(MAX_VALUES).collect();
    json!({ "completion": { "values": values, "total": total, "hasMore": total > MAX_VALUES } })
}

/// Handles `completion/complete` params.
pub fn complete(params: &Value) -> Result<Value, RpcError> {
    let reference = params.get("ref").ok_or_else(|| RpcError::invalid_params("completion/complete requires `ref`"))?;
    let argument = params.get("argument").ok_or_else(|| RpcError::invalid_params("completion/complete requires `argument`"))?;
    let arg_name =
        argument.get("name").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("`argument.name` must be a string"))?;
    let value = match argument.get("value") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(RpcError::invalid_params("`argument.value` must be a string")),
    };
    match reference.get("type").and_then(Value::as_str) {
        Some("ref/prompt") => {
            let name =
                reference.get("name").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("ref/prompt requires `name`"))?;
            let prompt = prompts::find(name)
                .ok_or_else(|| RpcError::invalid_params(format!("Unknown prompt: {name}")).with_data(json!({ "prompt": name })))?;
            if !prompt.arguments.iter().any(|a| a.name == arg_name) {
                return Err(RpcError::invalid_params(format!("Prompt {name} has no argument `{arg_name}`")));
            }
            Ok(completion_result(rank(prompts::suggestions(name, arg_name), value)))
        }
        Some("ref/resource") => {
            let uri =
                reference.get("uri").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("ref/resource requires `uri`"))?;
            if uri != CAPABILITY_TEMPLATE {
                return Err(
                    RpcError::invalid_params(format!("No completable resource template matches {uri}")).with_data(json!({ "uri": uri }))
                );
            }
            if arg_name != "id" {
                return Err(RpcError::invalid_params(format!("Template {uri} has no argument `{arg_name}`")));
            }
            Ok(completion_result(rank(registry::ids(), value)))
        }
        Some(other) => Err(RpcError::invalid_params(format!("Unsupported completion reference type: {other}"))),
        None => Err(RpcError::invalid_params("`ref.type` must be ref/prompt or ref/resource")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_orders_prefix_word_substring_then_fuzzy() {
        let ids = ["open_app", "file_controller", "process_manager", "screen_processor", "app_launcher_x"];
        let out = rank(ids, "pro");
        assert_eq!(out[0], "process_manager", "prefix first");
        assert_eq!(out[1], "screen_processor", "word start next");
        let fuzzy = rank(ids, "flctl");
        assert_eq!(fuzzy, vec!["file_controller".to_string()]);
        assert_eq!(rank(ids, "").len(), ids.len());
        assert!(rank(ids, "zzz").is_empty());
    }

    #[test]
    fn completion_caps_values_and_reports_totals() {
        let many: Vec<String> = (0..150).map(|i| format!("item_{i:03}")).collect();
        let v = completion_result(rank(&many, "item"));
        assert_eq!(v["completion"]["values"].as_array().unwrap().len(), MAX_VALUES);
        assert_eq!(v["completion"]["total"], 150);
        assert_eq!(v["completion"]["hasMore"], true);
    }

    #[test]
    fn capability_template_completes_ids() {
        let v = complete(
            &json!({ "ref": { "type": "ref/resource", "uri": CAPABILITY_TEMPLATE }, "argument": { "name": "id", "value": "clip" } }),
        )
        .unwrap();
        assert_eq!(v["completion"]["values"][0], "clipboard_control");
    }

    #[test]
    fn bad_references_are_invalid_params() {
        for params in [
            json!({ "ref": { "type": "ref/prompt", "name": "nope" }, "argument": { "name": "x", "value": "" } }),
            json!({ "ref": { "type": "ref/prompt", "name": "briefing" }, "argument": { "name": "nope", "value": "" } }),
            json!({ "ref": { "type": "ref/resource", "uri": "kratos://nope/{x}" }, "argument": { "name": "x", "value": "" } }),
            json!({ "ref": { "type": "ref/tool", "name": "x" }, "argument": { "name": "x", "value": "" } }),
            json!({ "argument": { "name": "x", "value": "" } }),
            json!({ "ref": { "type": "ref/prompt", "name": "briefing" } }),
        ] {
            assert_eq!(complete(&params).unwrap_err().code, crate::protocol::INVALID_PARAMS, "{params}");
        }
    }
}
