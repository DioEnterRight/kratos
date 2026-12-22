//! Real ETAs: time each finished task on this PC and quote it next time.

use crate::engine::CapabilityEngine;
use kratos_core::sense::{eta, SenseNote};
use kratos_core::{CapabilityOutcome, FeedKind, KratosEvent};
use serde_json::Value;
use std::time::Instant;

/// Shorter runs are not worth a database write until the task has proven slow.
const WORTH_KEEPING_MS: u64 = 4_000;

/// What makes two runs comparable, and what to call the task. Never built from
/// free text: only the capability, its operation and a saved routine's name.
/// `None` for things whose duration says nothing about the next one.
fn task_of(id: &str, args: &Value) -> Option<(String, String)> {
    const OPEN_ENDED: &[&str] = &["system_command", "quick_timer", "reminder", "kratos_settings", "desktop_control", "send_message"];
    let id = id.trim();
    let cap = crate::registry::find(id)?;
    if OPEN_ENDED.contains(&cap.id) {
        return None;
    }
    let args = crate::engine::Args(args);
    let op = args.op("");
    if cap.id == "macro_protocol" {
        let name = args.str("name")?.to_lowercase();
        return matches!(op.as_str(), "run" | "play" | "skill_run").then(|| (format!("routine:{name}"), format!("\"{name}\"")));
    }
    Some((format!("{}:{op}", cap.id), cap.name.to_string()))
}

impl super::Sense {
    /// Run one capability, announcing how long it usually takes and keeping
    /// how long it took. `confirmed` runs are timed separately, so an estimate
    /// is never given for a call that will only file an approval card.
    pub(crate) fn timed(
        &self,
        e: &CapabilityEngine,
        id: &str,
        args: &Value,
        confirmed: bool,
        run: impl FnOnce() -> CapabilityOutcome,
    ) -> CapabilityOutcome {
        let task = if self.config().etas && !crate::engine::probing() { task_of(id, args) } else { None };
        let Some((key, label)) = task else { return run() };
        let key = if confirmed { format!("{key}:approved") } else { key };
        // only the task the owner asked for is announced, not each step inside it
        if crate::engine::depth() == 0 && e.ctx.gate.mode() != kratos_core::SafetyMode::Stopped {
            if let Some(ms) = eta::typical_ms(&self.history(e, &key)) {
                let text = eta::phrase(ms);
                e.ctx.bus.feed(FeedKind::Info, label.clone(), text.clone(), None, None);
                let seconds = u32::try_from(ms / 1000).unwrap_or(u32::MAX);
                e.ctx.bus.emit(KratosEvent::Sense { note: SenseNote::Eta { task: label, text, seconds } });
            }
        }
        let started = Instant::now();
        let out = run();
        let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if out.ok && !out.needs_confirmation {
            self.keep(e, &key, ms);
        }
        out
    }

    fn history(&self, e: &CapabilityEngine, key: &str) -> Vec<u64> {
        super::lock(&self.timings)
            .entry(key.to_string())
            .or_insert_with(|| {
                e.ctx.memory.kv_get(&format!("eta:{key}")).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
            })
            .clone()
    }

    pub(crate) fn keep(&self, e: &CapabilityEngine, key: &str, ms: u64) {
        let mut history = self.history(e, key);
        eta::record(&mut history, ms);
        let slow = history.iter().any(|&m| m >= WORTH_KEEPING_MS);
        if slow {
            if let Err(err) = e.ctx.memory.kv_set(&format!("eta:{key}"), &serde_json::json!(history)) {
                tracing::debug!("could not keep a task time: {err}");
            }
        }
        super::lock(&self.timings).insert(key.to_string(), history);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sense::test_hooks::{engine, SenseHooks};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn keys_name_the_task_and_never_the_words() {
        assert_eq!(task_of("web_search", &json!({"query": "my secret"})).unwrap().0, "web_search:");
        assert_eq!(task_of("macro_protocol", &json!({"op": "skill_run", "name": "Work Mode"})).unwrap().0, "routine:work mode");
        assert!(task_of("macro_protocol", &json!({"op": "list"})).is_none());
        assert!(task_of("system_command", &json!({"command": "dir"})).is_none());
        assert!(task_of("teleport", &json!({})).is_none());
    }

    #[test]
    fn an_estimate_needs_three_comparable_runs() {
        let (_d, e) = engine(Arc::new(SenseHooks::default()), |_| {});
        let (bus, events) = kratos_core::EventBus::channel();
        let mut e = e;
        e.ctx.bus = bus;
        let estimates = |events: &std::sync::mpsc::Receiver<KratosEvent>| {
            events
                .try_iter()
                .filter_map(|ev| match ev {
                    KratosEvent::Sense { note: SenseNote::Eta { text, .. } } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let run = || e.sense.timed(&e, "network_auditor", &json!({"op": "scan"}), false, || CapabilityOutcome::ok("done", json!({})));
        e.sense.keep(&e, "network_auditor:scan", 40_000);
        e.sense.keep(&e, "network_auditor:scan", 42_000);
        run();
        assert!(estimates(&events).is_empty());
        // the quick run above must not count as agreeing
        super::super::lock(&e.sense.timings).clear();
        e.ctx.memory.kv_set("eta:network_auditor:scan", &json!([40_000, 42_000, 39_000])).unwrap();
        run();
        assert_eq!(estimates(&events), vec!["about 40 s, usually".to_string()]);
        e.sense.set_config(kratos_core::sense::SenseConfig { etas: false, ..Default::default() });
        run();
        assert!(estimates(&events).is_empty(), "switched off");
    }
}
