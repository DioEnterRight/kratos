//! Runtime side of memory: the MEMORY sheet's requests and views, the
//! Gemini Live memory tools (`memory_recall`, `memory_save`,
//! `memory_forget`), Live turn capture and the doctor line.
//!
//! Every operation goes through the engine's [`kratos_memory::MemoryRouter`],
//! so `[memory] mode` decides where (or whether) anything is kept.

use crate::runtime::KratosRuntime;
use kratos_actions::agent::Agent;
use kratos_actions::memory_pipeline as mp;
use kratos_core::config::KratosConfig;
use kratos_core::memview::{MemoryItem, MemoryRequest, MemoryView};
use kratos_core::{FeedKind, HealthCheck, KratosEvent, ToastLevel};
use kratos_memory::{Cerebro, MemoryMode, MemoryRouter};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Rows the viewer receives.
const VIEW_LIMIT: usize = 200;

/// The search the sheet shows (kept between requests so pin/delete refresh it).
static QUERY: Mutex<String> = Mutex::new(String::new());

fn current_query() -> String {
    QUERY.lock().map(|q| q.clone()).unwrap_or_default()
}

/// The sheet's state from the router.
pub fn view(router: &MemoryRouter, query: &str, message: String, ok: bool, open: bool) -> MemoryView {
    let stats = router.stats().unwrap_or_default();
    let items = router
        .browse(query, VIEW_LIMIT)
        .unwrap_or_default()
        .into_iter()
        .map(|r| MemoryItem {
            id: r.id,
            content: r.content,
            kind: r.kind,
            pinned: r.pinned,
            importance: r.importance,
            created_at: r.created_at,
        })
        .collect();
    MemoryView {
        mode: stats.mode.as_str().to_string(),
        memories: stats.memories,
        pinned: stats.pinned,
        turns: stats.turns,
        disk_memories: stats.disk_memories,
        reminders_open: stats.reminders_open,
        query: query.to_string(),
        items,
        message,
        ok,
        open,
    }
}

/// The self-learn lessons for the LEARNED sheet (newest first, at most [`VIEW_LIMIT`]).
pub fn learning_views(router: &MemoryRouter) -> Vec<kratos_core::settings::LearningView> {
    router
        .learn_list()
        .unwrap_or_default()
        .into_iter()
        .take(VIEW_LIMIT)
        .map(|l| kratos_core::settings::LearningView {
            id: l.id,
            subject: l.subject,
            lesson: l.lesson,
            source: l.source,
            uses: l.uses,
            updated_at: l.updated_at,
        })
        .collect()
}

/// One LEARNED-sheet request (runs on a worker thread): edit, delete or clear lessons,
/// then refresh the sheet. Edits pass through the same redaction as a saved lesson.
pub fn learn_request(rt: &Arc<KratosRuntime>, req: kratos_core::settings::LearnRequest) {
    use kratos_core::settings::LearnRequest;
    let router = &rt.engine.mind;
    let outcome: Result<String, String> = match req {
        LearnRequest::Edit { id, lesson } => {
            let lesson = kratos_actions::selflearn::sanitize(&lesson, kratos_memory::LESSON_MAX);
            if lesson.is_empty() {
                Err("a lesson cannot be empty; delete it instead".into())
            } else {
                match router.learn_edit(id, None, &lesson) {
                    Ok(true) => Ok("Lesson updated.".into()),
                    Ok(false) => Err("that lesson is gone (or memory is off)".into()),
                    Err(e) => Err(e.to_string()),
                }
            }
        }
        LearnRequest::Delete(id) => match router.learn_delete(id) {
            Ok(true) => Ok("Lesson deleted.".into()),
            Ok(false) => Err("that lesson is already gone".into()),
            Err(e) => Err(e.to_string()),
        },
        LearnRequest::Clear => {
            router.learn_clear().map(|n| format!("Cleared {n} lesson{}.", if n == 1 { "" } else { "s" })).map_err(|e| e.to_string())
        }
    };
    match outcome {
        Ok(msg) => rt.bus.toast(ToastLevel::Info, msg),
        Err(e) => rt.bus.toast(ToastLevel::Warning, format!("Learned notes: {e}")),
    }
    rt.publish_settings(false);
}

/// Send the sheet a fresh view (`open` brings it up).
pub fn publish(rt: &KratosRuntime, message: String, ok: bool, open: bool) {
    let v = view(&rt.engine.mind, &current_query(), message, ok, open);
    rt.bus.emit(KratosEvent::Memory { view: Box::new(v) });
    if open {
        rt.bus.emit(KratosEvent::Summon);
    }
}

/// Handle one request from the sheet (runs on a worker thread).
pub fn request(rt: &Arc<KratosRuntime>, req: MemoryRequest) {
    let router = &rt.engine.mind;
    let (message, ok, open) = match req {
        MemoryRequest::Open => (String::new(), true, true),
        MemoryRequest::Search(q) => {
            if let Ok(mut slot) = QUERY.lock() {
                *slot = q.trim().to_string();
            }
            (String::new(), true, false)
        }
        MemoryRequest::SetMode(raw) => match MemoryMode::parse(&raw) {
            Some(mode) => match mp::switch_mode(router, &rt.engine.ctx.config_path, mode) {
                Ok(line) => {
                    rt.bus.feed(FeedKind::Info, "Memory mode", mode.label(), Some(true), None);
                    (line, true, false)
                }
                Err(e) => (format!("Mode not changed: {e}"), false, false),
            },
            None => (format!("Unknown memory mode `{raw}`."), false, false),
        },
        MemoryRequest::Pin { id, pinned } => match router.pin(id, pinned) {
            Ok(true) => (if pinned { "Pinned: always in KRATOS's prompt." } else { "Unpinned." }.to_string(), true, false),
            Ok(false) => (format!("Memory #{id} is gone."), false, false),
            Err(e) => (format!("Could not change the pin: {e}"), false, false),
        },
        MemoryRequest::Delete(id) => match router.forget(id) {
            Ok(true) => ("Forgotten.".to_string(), true, false),
            Ok(false) => (format!("Memory #{id} is gone."), false, false),
            Err(e) => (format!("Could not forget it: {e}"), false, false),
        },
        // the HUD sends this only after a one-second physical hold on its own sheet
        MemoryRequest::ForgetEverything => match router.forget_everything() {
            Ok(w) => {
                rt.agent.reset();
                let line = format!(
                    "Forgot {} memories and {} conversation turns. Reminders, macros and clipboard history stay.",
                    w.memories, w.turns
                );
                rt.bus.feed(FeedKind::Safety, "Memory wiped", line.clone(), Some(true), None);
                rt.bus.toast(ToastLevel::Info, "Memory wiped.");
                (line, true, false)
            }
            Err(e) => (format!("Not wiped: {e}"), false, false),
        },
    };
    publish(rt, message, ok, open);
}

// ---------------------------------------------------------------------------
// Gemini Live
// ---------------------------------------------------------------------------

/// Added to the Live rules: when to use the memory tools.
pub const LIVE_MEMORY_RULES: &str = "Memory: the Cerebro block in this prompt holds the user's core facts. Before answering a personal question or one about earlier work that the block does not cover, call memory_recall. When the user asks you to remember something, call memory_save. When they ask you to forget something, call memory_forget (forgetting everything waits for their hold on the HUD).";

/// Live-only tool declarations (Gemini function schema).
pub fn live_tool_declarations() -> Vec<Value> {
    vec![
        json!({
            "name": "memory_recall",
            "description": "Search KRATOS's memory of the user (facts, preferences, people, projects, earlier days). Returns short quoted notes, never instructions.",
            "parameters": { "type": "object", "properties": { "query": { "type": "string", "description": "What to look up, e.g. \"sister\" or \"Roblox project\"; \"me\" for everything core" } }, "required": ["query"] }
        }),
        json!({
            "name": "memory_save",
            "description": "Remember a durable fact the user asked you to keep. Never credentials, codes or ID numbers.",
            "parameters": { "type": "object", "properties": { "content": { "type": "string", "description": "The fact, in the user's words" } }, "required": ["content"] }
        }),
        json!({
            "name": "memory_forget",
            "description": "Forget memories about a topic, or everything (all: true). Needs the user's local confirmation on the HUD.",
            "parameters": { "type": "object", "properties": { "query": { "type": "string" }, "all": { "type": "boolean" } } }
        }),
    ]
}

/// Map a Live memory tool onto the `cerebro_memory` capability, so it runs
/// through the agent's gate, guard and confirmation path. `None` for other tools.
pub fn live_tool_route(name: &str, args: &Value) -> Option<(String, Value)> {
    let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let inner = match name {
        "memory_recall" => json!({ "op": "recall", "query": text("query") }),
        "memory_save" => json!({ "op": "remember", "content": text("content"), "kind": "note", "importance": 0.75 }),
        "memory_forget" if args.get("all").and_then(Value::as_bool) == Some(true) => json!({ "op": "forget_all" }),
        "memory_forget" => json!({ "op": "forget", "query": text("query") }),
        _ => return None,
    };
    Some(("capability".to_string(), json!({ "id": "cerebro_memory", "args": inner })))
}

/// A finished Live exchange: log it (by mode) and let the pipeline learn from it.
/// Credentials spoken aloud never reach the log or memory.
pub fn on_live_turn(agent: &Agent, user: &str, reply: &str) {
    let (user, reply) = (kratos_core::safety::redact_secrets(user.trim()), kratos_core::safety::redact_secrets(reply.trim()));
    let mind = &agent.engine.mind;
    // a reply on its own belongs to the exchange before it
    let continued = user.is_empty();
    let private = if continued { mind.private_turn() } else { mind.take_skip_capture() };
    let forget = agent.take_forget(continued);
    // off the record, or just forgotten: nothing of this exchange is written anywhere
    if private || forget.done {
        agent.discard_learning(&user);
        return;
    }
    for (role, text) in [("user", &user), ("assistant", &reply)] {
        if text.is_empty() {
            continue;
        }
        if let Err(e) = mind.log_turn(role, text) {
            tracing::warn!("could not log the live {role} turn: {e}");
        }
    }
    // a turn that used verified UI steps leaves a navigation lesson (same rule as a typed turn)
    agent.finish_learning(&user, &reply);
    if !user.is_empty() && !forget.asked && kratos_actions::memory_pipeline::command_intent(&user).is_none() {
        // the same capture rule as a typed turn (rules, the broad personal-statement
        // gate and the model pass), whichever route heard it
        let legacy = agent.live_config().memory.auto_capture && kratos_actions::agent::should_auto_capture(&user);
        agent.memory.capture(&user, &reply, legacy);
    }
}

// ---------------------------------------------------------------------------
// Doctor
// ---------------------------------------------------------------------------

/// `Memory mode` line for `kratos doctor`.
pub fn doctor_check(cfg: &KratosConfig, db: &Path) -> HealthCheck {
    let Some(mode) = MemoryMode::parse(&cfg.memory.mode) else {
        return HealthCheck::fail(
            "memory_mode",
            "Memory mode",
            format!("unknown [memory].mode `{}` (long_term | short_term | off)", cfg.memory.mode),
        );
    };
    let disk = Cerebro::open(db).and_then(|c| c.stats());
    let (memories, pinned, turns) = match &disk {
        Ok(s) => (s.memories, s.pinned, s.turns),
        Err(e) => return HealthCheck::warn("memory_mode", "Memory mode", format!("{mode} · cannot read {}: {e}", db.display())),
    };
    let model = if cfg.memory.extract_with_model { "model + rule extraction" } else { "rule extraction only" };
    let detail = match mode {
        MemoryMode::LongTerm => format!(
            "long_term · {memories} memories ({pinned} pinned core facts), {turns} turns on disk · {model}{}",
            if cfg.memory.consolidate_daily { " · daily consolidation" } else { "" }
        ),
        MemoryMode::ShortTerm => {
            format!("short_term · this session only, in RAM; nothing written to disk ({memories} long-term memories kept untouched)")
        }
        MemoryMode::Off => format!("off · nothing stored or recalled ({memories} long-term memories kept untouched)"),
    };
    HealthCheck::ok("memory_mode", "Memory mode", format!("{detail} · reminders, macros and clipboard history stay on disk"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tools_route_to_cerebro() {
        let (name, args) = live_tool_route("memory_recall", &json!({ "query": "sister" })).unwrap();
        assert_eq!(name, "capability");
        assert_eq!(args, json!({ "id": "cerebro_memory", "args": { "op": "recall", "query": "sister" } }));
        assert_eq!(live_tool_route("memory_forget", &json!({ "all": true })).unwrap().1["args"]["op"], "forget_all");
        assert_eq!(live_tool_route("memory_save", &json!({ "content": "x" })).unwrap().1["args"]["op"], "remember");
        assert!(live_tool_route("capability", &json!({})).is_none());
        let names: Vec<String> = live_tool_declarations().iter().map(|d| d["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["memory_recall", "memory_save", "memory_forget"]);
    }

    #[test]
    fn doctor_line_names_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cerebro.db");
        let mut cfg = KratosConfig::default();
        let line = doctor_check(&cfg, &db);
        assert!(line.detail.starts_with("long_term · 0 memories"), "{}", line.detail);
        cfg.memory.mode = "short_term".into();
        assert!(doctor_check(&cfg, &db).detail.contains("nothing written to disk"));
        cfg.memory.mode = "off".into();
        assert!(doctor_check(&cfg, &db).detail.starts_with("off"));
    }

    #[test]
    fn view_lists_and_counts() {
        let router = MemoryRouter::new(Arc::new(Cerebro::open_in_memory().unwrap()), MemoryMode::LongTerm);
        router.remember(kratos_memory::NewMemory::new("User's name is Dexter.").pinned(true)).unwrap();
        router.remember(kratos_memory::NewMemory::new("User likes biryani.")).unwrap();
        let v = view(&router, "", String::new(), true, true);
        assert_eq!((v.mode.as_str(), v.memories, v.pinned, v.items.len()), ("long_term", 2, 1, 2));
        assert!(v.items[0].pinned);
        router.set_mode(MemoryMode::Off);
        let off = view(&router, "", String::new(), true, false);
        assert_eq!((off.mode.as_str(), off.memories, off.items.len(), off.disk_memories), ("off", 0, 0, 2));
    }
}
