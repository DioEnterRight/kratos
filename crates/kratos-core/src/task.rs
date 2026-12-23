//! The task KRATOS is working on right now: the request, what already ran and
//! where it stands. It survives a dropped voice link (the next session gets
//! the recap) and a restart (it is announced and resumed only on request).

use serde::{Deserialize, Serialize};

/// Steps kept per task (the newest ones).
pub const MAX_TASK_STEPS: usize = 24;
/// Characters kept of a request or of one step line.
const MAX_LINE: usize = 400;

/// Where a task stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Running,
    /// Waiting for the user (a question or a confirmation card).
    Waiting,
    /// No progress and out of retries.
    Stuck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStep {
    pub what: String,
    pub ok: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveTask {
    pub request: String,
    #[serde(default)]
    pub steps: Vec<TaskStep>,
    #[serde(default)]
    pub status: TaskStatus,
    /// Unix seconds of the last change.
    #[serde(default)]
    pub updated: u64,
}

/// Lower-case words only, for matching short spoken phrases.
fn phrase(text: &str) -> String {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !["kratos", "please", "yes", "okay", "ok"].contains(w))
        .collect();
    words.join(" ")
}

/// Whether the user asks to carry on an unfinished task. A bare "resume" is
/// not one: it releases the hard stop.
pub fn is_resume_request(text: &str) -> bool {
    matches!(
        phrase(text).as_str(),
        "carry on"
            | "continue"
            | "continue it"
            | "resume it"
            | "resume the task"
            | "resume task"
            | "continue the task"
            | "carry on with the task"
            | "continue where you left off"
            | "carry on where you left off"
            | "finish the task"
    )
}

/// Whether the user tells KRATOS to drop an unfinished task.
pub fn is_drop_request(text: &str) -> bool {
    matches!(phrase(text).as_str(), "forget the task" | "drop the task" | "cancel the task" | "forget that task" | "never mind the task")
}

fn clip(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(MAX_LINE).collect()
}

impl ActiveTask {
    pub fn new(request: &str) -> Self {
        Self { request: clip(request), ..Self::default() }
    }

    pub fn record(&mut self, what: &str, ok: bool) {
        self.steps.push(TaskStep { what: clip(what), ok });
        if self.steps.len() > MAX_TASK_STEPS {
            self.steps.remove(0);
        }
    }

    /// The request and what already ran, for a model that has to carry on.
    pub fn recap(&self) -> String {
        let mut out = format!("Request: {}", self.request);
        for (ok, label) in [(true, "Already done (do not repeat)"), (false, "Failed so far")] {
            let lines: Vec<&str> = self.steps.iter().filter(|s| s.ok == ok).map(|s| s.what.as_str()).collect();
            if !lines.is_empty() {
                out.push_str(&format!("\n{label}: {}", lines.join("; ")));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clear_phrases_resume_or_drop_a_task() {
        for yes in ["Carry on.", "Kratos, please continue", "yes resume the task"] {
            assert!(is_resume_request(yes), "{yes}");
        }
        for no in ["resume", "resume the music", "continue watching the film", ""] {
            assert!(!is_resume_request(no), "{no}");
        }
        assert!(is_drop_request("forget the task") && !is_drop_request("forget my name"));
    }

    #[test]
    fn the_recap_lists_done_and_failed_steps_and_stays_bounded() {
        let mut task = ActiveTask::new("  send  the report\n to the team ");
        assert_eq!(task.recap(), "Request: send the report to the team");
        task.record("open_app: Chrome is open", true);
        task.record("ui_click: no such button", false);
        let recap = task.recap();
        assert!(recap.contains("do not repeat): open_app: Chrome is open"), "{recap}");
        assert!(recap.contains("Failed so far: ui_click"), "{recap}");
        for i in 0..MAX_TASK_STEPS + 5 {
            task.record(&format!("step {i}"), true);
        }
        assert_eq!(task.steps.len(), MAX_TASK_STEPS);
    }
}
