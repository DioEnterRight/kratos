//! What a tool result looks like when it goes back to the model.
//!
//! The model gets as much of a result as fits a budget, always as valid JSON.
//! Long text is cut at a visible mark that says how much there is, and the
//! full text stays here for `read_more` (by offset or by search words), so a
//! long file, page, mail or command output can be read to its end. When many
//! results pile up in one task, the oldest shrink first.

use crate::brain::{ChatMessage, Role};
use crate::host::truncate;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Bytes of JSON for one result that carries text to read (about 4,000 tokens).
pub const TEXT_BUDGET: usize = 16_000;
/// Bytes of JSON for one result made of short fields.
pub const DATA_BUDGET: usize = 6_000;
/// Bytes of all tool results kept whole in one task (about 14,000 tokens).
pub const TASK_BUDGET: usize = 56_000;
/// What an older result shrinks to once [`TASK_BUDGET`] is spent.
const OLD_BUDGET: usize = 2_000;
/// A string longer than this is text to read, not a field.
const LONG_TEXT: usize = 1_200;
/// Characters one `read_more` call returns.
const PAGE: usize = 12_000;
/// Long texts kept for `read_more`, newest last.
const KEPT: usize = 8;
/// Fields of one object that are shown.
const MAX_FIELDS: usize = 80;

/// Pictures and other bytes, by what is in the string: base64 or control
/// characters. A path list, minified JSON or Chinese text is text.
fn is_binary(s: &str) -> bool {
    if s.len() <= 512 {
        return false;
    }
    if s.starts_with("data:") && s[..s.len().min(80)].is_ascii() && s[..s.len().min(80)].contains(";base64,") {
        return true;
    }
    if s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_' | b'\r' | b'\n')) {
        // a long list of words, one per line, is not base64
        return s.lines().next().is_some_and(|l| l.len() >= 60);
    }
    let odd = s.chars().filter(|c| (c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}' | '\u{1b}')) || *c == '\u{fffd}').count();
    odd * 20 > s.chars().count()
}

/// How far one pass may go.
#[derive(Clone, Copy)]
struct Limits {
    text: usize,
    items: usize,
}

/// Largest index ≤ `at` that is a character boundary of `s`.
fn boundary(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn shrink(value: &Value, limits: Limits, depth: usize, cut: &mut dyn FnMut(&str, usize) -> String) -> Value {
    match value {
        Value::String(s) if is_binary(s) => json!(format!("<{} bytes of binary data omitted>", s.len())),
        Value::String(s) if s.len() > limits.text => {
            let head = &s[..boundary(s, limits.text)];
            json!(format!("{head}{}", cut(s, head.chars().count())))
        }
        Value::Array(items) if depth < 6 => {
            let mut out: Vec<Value> = items.iter().take(limits.items).map(|v| shrink(v, limits, depth + 1, cut)).collect();
            if items.len() > limits.items {
                out.push(json!(format!("… {} more", items.len() - limits.items)));
            }
            Value::Array(out)
        }
        Value::Object(map) if depth < 6 => {
            let mut out: serde_json::Map<String, Value> =
                map.iter().take(MAX_FIELDS).map(|(k, v)| (k.clone(), shrink(v, limits, depth + 1, cut))).collect();
            if map.len() > MAX_FIELDS {
                out.insert("…".into(), json!(format!("{} more fields", map.len() - MAX_FIELDS)));
            }
            Value::Object(out)
        }
        Value::Array(_) | Value::Object(_) => json!("…"),
        other => other.clone(),
    }
}

/// Trim `data` by its structure until it fits `budget` bytes of JSON.
fn fit(data: &Value, budget: usize, cut: &mut dyn FnMut(&str, usize) -> String) -> Value {
    let mut limits = Limits { text: budget, items: 40 };
    loop {
        // a dry pass finds the size; only the final one keeps the long texts
        let size = shrink(data, limits, 0, &mut |_, _| String::new()).to_string().len();
        if size <= budget || (limits.text <= 120 && limits.items <= 3) {
            return shrink(data, limits, 0, cut);
        }
        if limits.text > 120 {
            let wanted = limits.text.saturating_mul(budget) / size;
            limits.text = wanted.min(limits.text * 9 / 10).max(120);
        } else {
            limits.items = (limits.items / 2).max(3);
        }
    }
}

fn longest_text(v: &Value) -> usize {
    match v {
        Value::String(s) if !is_binary(s) => s.len(),
        Value::Array(items) => items.iter().map(longest_text).max().unwrap_or(0),
        Value::Object(map) => map.values().map(longest_text).max().unwrap_or(0),
        _ => 0,
    }
}

/// The long texts of recent results, for `read_more`.
#[derive(Default)]
pub struct LongTexts {
    kept: Mutex<(u64, VecDeque<(String, String)>)>,
}

impl LongTexts {
    fn keep(&self, text: &str) -> String {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((id, _)) = kept.1.iter().find(|(_, t)| t == text) {
            return id.clone();
        }
        kept.0 += 1;
        let id = format!("r{}", kept.0);
        if kept.1.len() == KEPT {
            kept.1.pop_front();
        }
        kept.1.push_back((id.clone(), text.to_string()));
        id
    }

    pub fn clear(&self) {
        self.kept.lock().unwrap_or_else(|p| p.into_inner()).1.clear();
    }

    /// A result's `data` as the model gets it.
    pub fn compact(&self, data: &Value) -> Value {
        let budget = if longest_text(data) > LONG_TEXT { TEXT_BUDGET } else { DATA_BUDGET };
        fit(data, budget, &mut |full, shown| {
            let total = full.chars().count();
            if full.len() <= LONG_TEXT {
                return format!("… [{shown} of {total} characters]");
            }
            let id = self.keep(full);
            format!(
                "… [{shown} of {total} characters shown; for the rest call read_more {{\"id\":\"{id}\",\"offset\":{shown}}} or {{\"id\":\"{id}\",\"find\":\"words\"}}]"
            )
        })
    }

    /// `read_more {id, offset | find}`: the next part, or the parts around a word.
    pub fn read(&self, args: &Value) -> Result<Value, String> {
        let id = args.get("id").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        let found = if id.is_empty() { kept.1.back() } else { kept.1.iter().find(|(k, _)| *k == id) };
        let Some((id, text)) = found else {
            return Err("That text is no longer kept. Run the read again.".into());
        };
        let chars: Vec<char> = text.chars().collect();
        let part = |from: usize, len: usize| chars[from.min(chars.len())..(from + len).min(chars.len())].iter().collect::<String>();
        let find = args.get("find").and_then(Value::as_str).map(str::trim).filter(|f| !f.is_empty());
        if let Some(find) = find {
            let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
            let hay: Vec<char> = chars.iter().map(|c| lower(*c)).collect();
            let needle: Vec<char> = find.chars().map(lower).collect();
            let mut parts = Vec::new();
            let mut at = 0;
            while parts.len() < 8 {
                let Some(hit) = hay[at.min(hay.len())..].windows(needle.len()).position(|w| w == needle.as_slice()) else { break };
                let start = (at + hit).saturating_sub(300);
                parts.push(json!({ "offset": start, "text": part(start, 1_200) }));
                at = start + 1_200;
            }
            return if parts.is_empty() {
                Err(format!("\"{}\" is not in that text ({} characters).", truncate(find, 60), chars.len()))
            } else {
                Ok(json!({ "id": id, "total": chars.len(), "matches": parts }))
            };
        }
        let offset = args.get("offset").and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())).unwrap_or(0) as usize;
        if offset >= chars.len() {
            return Err(format!("That text ends at {} characters.", chars.len()));
        }
        let end = (offset + PAGE).min(chars.len());
        let mut out = json!({ "id": id, "offset": offset, "total": chars.len(), "text": part(offset, PAGE) });
        if end < chars.len() {
            out["next_offset"] = json!(end);
        }
        Ok(out)
    }
}

/// Keep the newest tool results whole and shrink the oldest ones, so a long
/// task never outgrows the model's window.
pub fn trim_old(messages: &mut [ChatMessage]) {
    let mut total = 0;
    for m in messages.iter_mut().rev().filter(|m| m.role == Role::Tool) {
        total += m.content.len();
        if total <= TASK_BUDGET || m.content.len() <= OLD_BUDGET {
            continue;
        }
        let small = match serde_json::from_str::<Value>(&m.content) {
            Ok(v) => fit(&v, OLD_BUDGET, &mut |_, _| "… [older result, shortened]".into()).to_string(),
            Err(_) => truncate(&m.content, OLD_BUDGET),
        };
        total = total - m.content.len() + small.len();
        m.content = small;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_arrives_long_and_the_rest_can_be_read() {
        let texts = LongTexts::default();
        let story: String = (0..6_000).map(|i| format!("word{i} ")).collect();
        let out = texts.compact(&json!({ "path": "a.txt", "text": story }));
        let shown = out["text"].as_str().unwrap();
        assert!(shown.len() > 12_000, "{}", shown.len());
        assert!(out.to_string().len() < TEXT_BUDGET + 400);
        assert!(shown.contains("read_more"), "the model is told how to go on");
        // page by page to the end, nothing missing
        let mut all = String::new();
        let mut offset = 0;
        loop {
            let page = texts.read(&json!({ "id": "r1", "offset": offset })).unwrap();
            all.push_str(page["text"].as_str().unwrap());
            match page["next_offset"].as_u64() {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(all, story);
        let hit = texts.read(&json!({ "find": "WORD5321" })).unwrap();
        assert!(hit["matches"][0]["text"].as_str().unwrap().contains("word5321"));
        assert!(texts.read(&json!({ "find": "refund" })).is_err());
        assert!(texts.read(&json!({ "id": "r9" })).is_err());
    }

    #[test]
    fn only_real_bytes_count_as_binary() {
        let paths = "C:\\Tools\\bin;".repeat(100);
        let chinese = "\u{4f60}\u{597d}".repeat(400);
        let json_text = format!("{{{}}}", "\"a\":1,".repeat(200));
        let words = "alpha\nbeta\ngamma\n".repeat(60);
        for text in [&paths, &chinese, &json_text, &words] {
            assert!(!is_binary(text), "{}", truncate(text, 40));
        }
        assert!(is_binary(&"iVBORw0KGgo".repeat(100)));
        assert!(is_binary(&format!("data:image/png;base64,{}", "AAAA".repeat(200))));
        assert!(is_binary(&"\u{1}\u{2}ab".repeat(200)));
        assert!(!is_binary("short"));
    }

    #[test]
    fn whatever_comes_in_stays_json_within_the_budget() {
        let texts = LongTexts::default();
        let rows: Vec<Value> = (0..500).map(|i| json!({ "title": format!("Row {i}"), "note": "x y ".repeat(200) })).collect();
        let out = texts.compact(&json!({ "rows": rows, "count": 500 }));
        assert!(out.to_string().len() <= TEXT_BUDGET + 40 * 200, "{}", out.to_string().len());
        assert_eq!(out["count"], 500);
        assert!(out["rows"].as_array().unwrap().last().unwrap().as_str().unwrap().contains("more"));
        let wide: serde_json::Map<String, Value> = (0..400).map(|i| (format!("k{i}"), json!(i))).collect();
        assert!(texts.compact(&Value::Object(wide)).to_string().len() < DATA_BUDGET);
    }

    #[test]
    fn old_results_shrink_before_new_ones() {
        let call = |i: usize| crate::brain::ToolCall { id: format!("c{i}"), name: "capability".into(), arguments: json!({}) };
        let body = json!({ "ok": true, "summary": "read", "data": { "text": "lorem ipsum ".repeat(1_200) } }).to_string();
        let mut messages: Vec<ChatMessage> = (0..8).map(|i| ChatMessage::tool(&call(i), body.clone())).collect();
        trim_old(&mut messages);
        assert_eq!(messages[7].content, body, "the newest stays whole");
        assert!(messages[0].content.len() < OLD_BUDGET + 200);
        assert!(serde_json::from_str::<Value>(&messages[0].content).unwrap()["ok"] == true);
        assert!(messages.iter().map(|m| m.content.len()).sum::<usize>() < TASK_BUDGET + 8 * OLD_BUDGET);
    }
}
