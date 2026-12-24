//! The unfinished task, kept in Cerebro so that a restart can tell the user
//! about it. Nothing is ever run from here: it is resumed only on request.

use crate::engine::CapabilityEngine;
use kratos_core::safety::redact_secrets;
use kratos_core::task::ActiveTask;
use kratos_memory::MemoryMode;

const KEY: &str = "task:active";
/// Older than this, an unfinished task is history.
const MAX_AGE_SECS: u64 = 48 * 60 * 60;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Store or clear the task. Only long-term memory writes it to disk, and an
/// off-the-record request never gets there.
pub fn save(engine: &CapabilityEngine, task: Option<&ActiveTask>) {
    let memory = &engine.ctx.memory;
    let result = match task.filter(|_| engine.mind.mode() == MemoryMode::LongTerm && !engine.mind.off_record()) {
        Some(task) => {
            let mut task = task.clone();
            task.request = redact_secrets(&task.request);
            for step in &mut task.steps {
                step.what = redact_secrets(&step.what);
            }
            task.updated = now();
            serde_json::to_value(&task).map_or(Ok(()), |value| memory.kv_set(KEY, &value))
        }
        None => memory.kv_delete(KEY).map(|_| ()),
    };
    if let Err(e) = result {
        tracing::warn!("could not store the task in progress: {e}");
    }
}

/// The unfinished task from this or an earlier run.
pub fn load(engine: &CapabilityEngine) -> Option<ActiveTask> {
    if engine.mind.mode() != MemoryMode::LongTerm {
        return None;
    }
    let value = engine.ctx.memory.kv_get(KEY).ok().flatten()?;
    let task: ActiveTask = serde_json::from_value(value).ok()?;
    (now().saturating_sub(task.updated) < MAX_AGE_SECS).then_some(task)
}

/// What KRATOS says after a restart.
pub fn announcement(task: &ActiveTask) -> String {
    let request: String = task.request.chars().take(120).collect();
    format!("I had not finished this: {request}. Say carry on and I will, or forget the task.")
}
