//! Which tool calls may run side by side.
//!
//! A model (the agent's brain or Gemini Live) may send several tool calls in
//! one round. Calls that only *read* (memory recall, telemetry, listings,
//! searches) do not change the machine, so a round's consecutive reads run in
//! parallel; everything else (launches, input, writes, anything unknown) runs
//! one at a time in the order the model gave. The table is deliberately
//! conservative: a capability/op pair missing here is treated as a side
//! effect.

use serde_json::Value;

/// How a tool call is scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Pure read: may overlap with other reads of the same round.
    Read,
    /// Changes something (or is unknown): runs alone, in order.
    Effect,
}

/// Read-only operations per capability id. `"*"` = every operation (the
/// capability has no side-effecting op), `""` = the call without an `op`.
const READ_ONLY: &[(&str, &[&str])] = &[
    ("self_evolution", &["list"]),
    ("chronos_predictive", &["status", "history"]),
    ("cerebro_memory", &["recall", "search", "recent", "links", "stats"]),
    ("iot_overlord", &["list"]),
    ("voice_matrix", &["presets", "voices"]),
    ("screen_processor", &["capture", "ocr", "describe", "active", "read"]),
    ("desktop_control", &["windows", "cursor", "ui_snapshot"]),
    ("clipboard_control", &["read", "history"]),
    ("file_controller", &["list", "search", "trash_list"]),
    ("file_processor", &["hash", "info", "preview", "duplicates"]),
    ("open_app", &["list", "search"]),
    ("process_manager", &["list", "find"]),
    ("system_monitor", &["*"]),
    ("audio_matrix", &["get", "devices"]),
    ("media_controller", &["now_playing"]),
    ("weather_report", &["*"]),
    ("web_search", &["", "search"]),
    ("browser_control", &["tabs"]),
    ("youtube_video", &["search"]),
    ("video_player", &["recent"]),
    ("code_helper", &["*"]),
    ("dev_agent", &["detect"]),
    ("git_sentinel", &["*"]),
    ("workspace_recall", &["recent"]),
    ("workspace_matrix", &["list"]),
    ("war_room", &["monitors"]),
    ("macro_protocol", &["list", "show", "routines", "routine_list", "routine_ls"]),
    ("quick_timer", &["list"]),
    ("reminder", &["list"]),
    ("proactive", &["briefing", "alerts", "status", "heartbeat"]),
    ("network_auditor", &["audit", "check"]),
    ("network_scanner", &["scan", "arp"]),
    ("sentry_protocol", &["status"]),
    ("background_monitor", &["scan"]),
    ("omni_telepathy", &["status"]),
    ("cloud_watchtower", &["probe", "list", "check"]),
    ("flight_finder", &["search", "hotels"]),
    ("android_bridge", &["devices", "notifications", "battery"]),
    ("game_updater", &["scan"]),
    ("phone_link", &["devices", "battery", "clip_get", "screen"]),
    ("purge_protocol", &["scan"]),
    ("system_utility", &["*"]),
    ("kratos_settings", &["get", "list"]),
];

fn op_of(args: &Value) -> String {
    ["op", "operation", "action"]
        .iter()
        .find_map(|k| args.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
}

/// Whether capability `id` with `args` only reads.
pub fn capability_lane(id: &str, args: &Value) -> Lane {
    let id = id.trim().to_ascii_lowercase().replace(['-', ' ', '.'], "_");
    let op = op_of(args);
    let read = READ_ONLY.iter().find(|(cap, _)| *cap == id).is_some_and(|(_, ops)| ops.iter().any(|o| *o == "*" || *o == op));
    if read {
        Lane::Read
    } else {
        Lane::Effect
    }
}

/// The lane of one model tool call (`capability`, `desktop_action`, or a
/// capability id used directly as the function name).
pub fn lane(name: &str, arguments: &Value) -> Lane {
    match name {
        "capability" => {
            let id = arguments.get("id").and_then(Value::as_str).unwrap_or("");
            match arguments.get("args") {
                // Gemini sends the free-form arguments as JSON text
                Some(Value::String(text)) => capability_lane(id, &serde_json::from_str(text).unwrap_or_default()),
                Some(inner) => capability_lane(id, inner),
                None => capability_lane(id, arguments),
            }
        }
        "desktop_action" | "memory_save" | "memory_forget" | "app_action" | "skill" | "ui_act" | "screen_click" => Lane::Effect,
        "memory_recall" | "app_list_actions" | "ui_snapshot" | "read_more" | "kratos_help" | "look" | "watch_screen" => Lane::Read,
        other => capability_lane(other, arguments),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_and_effects_are_told_apart() {
        assert_eq!(lane("capability", &json!({ "id": "cerebro_memory", "args": { "op": "recall", "query": "x" } })), Lane::Read);
        assert_eq!(lane("memory_recall", &json!({ "query": "x" })), Lane::Read);
        assert_eq!(lane("app_list_actions", &json!({ "app": "chrome" })), Lane::Read);
        assert_eq!(lane("app_action", &json!({ "app": "chrome", "action": "new_tab" })), Lane::Effect);
        assert_eq!(lane("skill", &json!({ "op": "run", "name": "work mode" })), Lane::Effect);
        let cap = |id: &str, op: &str| lane("capability", &json!({ "id": id, "args": { "op": op } }));
        for op in ["routines", "alerts", "heartbeat"] {
            let id = if op == "routines" { "macro_protocol" } else { "proactive" };
            assert_eq!(cap(id, op), Lane::Read, "{op}");
        }
        for (id, op) in [
            ("macro_protocol", "routine_add"),
            ("macro_protocol", "routine_run"),
            ("macro_protocol", "routine_pause"),
            ("macro_protocol", "routine_resume"),
            ("macro_protocol", "routine_delete"),
            ("proactive", "dnd"),
            ("proactive", "watch"),
            ("computer_settings", "brightness"),
        ] {
            assert_eq!(cap(id, op), Lane::Effect, "{op}");
        }
        assert_eq!(lane("ui_snapshot", &json!({})), Lane::Read);
        assert_eq!(lane("watch_screen", &json!({ "for": "a reply" })), Lane::Read);
        assert_eq!(lane("screen_click", &json!({ "x": 1, "y": 1 })), Lane::Effect);
        assert_eq!(lane("capability", &json!({ "id": "audio_matrix", "args": "{\"op\":\"get\"}" })), Lane::Read);
        assert_eq!(lane("capability", &json!({ "id": "audio_matrix", "args": "{\"op\":\"up\"}" })), Lane::Effect);
        assert_eq!(lane("kratos_settings", &json!({ "op": "get" })), Lane::Read);
        assert_eq!(lane("kratos_settings", &json!({ "op": "set", "key": "orb_color", "value": "blue" })), Lane::Effect);
        assert_eq!(lane("ui_act", &json!({ "name": "Save" })), Lane::Effect);
        assert_eq!(lane("memory_save", &json!({ "content": "x" })), Lane::Effect);
        assert_eq!(lane("memory_forget", &json!({ "query": "x" })), Lane::Effect);
        assert_eq!(lane("capability", &json!({ "id": "cerebro_memory", "args": { "op": "remember", "content": "x" } })), Lane::Effect);
        assert_eq!(lane("capability", &json!({ "id": "system_monitor", "op": "snapshot" })), Lane::Read);
        assert_eq!(lane("capability", &json!({ "id": "open_app", "args": { "op": "open", "app": "chrome" } })), Lane::Effect);
        assert_eq!(lane("capability", &json!({ "id": "web_search", "args": { "query": "rust" } })), Lane::Read);
        assert_eq!(lane("capability", &json!({ "id": "web_search", "args": { "op": "open", "query": "rust" } })), Lane::Effect);
        assert_eq!(lane("desktop_action", &json!({ "action": { "type": "move" } })), Lane::Effect);
        assert_eq!(cap("phone_link", "screen"), Lane::Read);
        for op in crate::phone::CONTROL_OPS.iter().filter(|op| **op != "screen") {
            assert_eq!(cap("phone_link", op), Lane::Effect, "{op}: one at a time");
        }
        assert_eq!(lane("System-Monitor", &json!({})), Lane::Read);
        assert_eq!(lane("capability", &json!({ "id": "made_up", "args": { "op": "list" } })), Lane::Effect);
    }
}
