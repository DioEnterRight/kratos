//! What the HUD knows about the work in hand (tasks, results, what is coming,
//! what is wrong) and how that reaches the orbit and the pill. Pure data: every
//! value comes from a runtime event, so nothing is drawn without a source.

use std::collections::VecDeque;

use kratos_core::appearance::Appearance;
use kratos_core::presence::{Activity, Issue, Outcome, TaskState, TaskView, UpItem};
use kratos_core::SafetyMode;

use super::frame::{OrbitTask, OrbitTasks, TaskPhase};
use super::orb::{PillInfo, PillState};
use super::state::HudState;

/// Results kept for the Activity list.
pub const ACTIVITY_CAP: usize = 48;
/// How long a finished task stays in orbit and on the Now wing.
pub const LINGER_SECS: f64 = 4.0;
/// How long the pill says "Done".
const DONE_SECS: f64 = 2.5;
/// How long after a click or keystroke the pill keeps away from that spot.
const TARGET_SECS: f64 = 3.0;
/// Long tasks followed at once.
const TASKS_CAP: usize = 8;

/// Identical results this close together become one row with a count.
const BATCH_MS: u64 = 2_000;

/// One Activity row.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub item: Activity,
    /// How many identical results it stands for.
    pub count: u32,
}

/// One task and when it last moved (state clock).
#[derive(Clone, Debug)]
pub struct Tracked {
    pub view: TaskView,
    pub changed: f64,
}

/// A task with its plan's step count known up front (long tasks).
fn has_known_length(view: &TaskView) -> bool {
    view.id >> 63 == 1
}

#[derive(Clone, Debug, Default)]
pub struct Presence {
    pub tasks: Vec<Tracked>,
    /// Newest first.
    pub activity: VecDeque<Row>,
    pub up_next: Vec<UpItem>,
    pub issues: Vec<Issue>,
    /// A screen capture is in progress.
    pub looking: bool,
    pub appearance: Appearance,
    /// Where KRATOS last pointed (screen px) and when.
    pub target: Option<([i32; 2], f64)>,
}

impl Presence {
    pub fn task(&mut self, view: Option<TaskView>, now: f64) {
        let Some(view) = view else {
            self.tasks.clear();
            return;
        };
        if let Some(t) = self.tasks.iter_mut().find(|t| t.view.id == view.id) {
            *t = Tracked { view, changed: now };
            return;
        }
        self.tasks.push(Tracked { view, changed: now });
        self.prune(now);
        if self.tasks.len() > TASKS_CAP {
            self.tasks.remove(0);
        }
    }

    pub fn record(&mut self, item: Activity) {
        if let Some(last) = self.activity.front_mut() {
            let near = item.at_unix_ms.saturating_sub(last.item.at_unix_ms) < BATCH_MS;
            if near && last.item.sentence == item.sentence && last.item.outcome == item.outcome {
                last.item.at_unix_ms = item.at_unix_ms;
                last.count += 1;
                return;
            }
            // one approval is announced by the action and by its safety notice
            if near && item.outcome == Outcome::NeedsYou && last.item.outcome == Outcome::NeedsYou {
                return;
            }
        }
        self.activity.push_front(Row { item, count: 1 });
        self.activity.truncate(ACTIVITY_CAP);
    }

    /// Forget finished tasks once they have been seen.
    pub fn prune(&mut self, now: f64) {
        self.tasks.retain(|t| !t.view.state.over() || now - t.changed < LINGER_SECS);
    }

    /// The hard stop: nothing is running any more.
    pub fn stop_all(&mut self, now: f64) {
        for t in self.tasks.iter_mut().filter(|t| !t.view.state.over()) {
            t.view.state = TaskState::Stopped;
            t.changed = now;
        }
    }

    /// The one task worth showing: what waits for the owner, else what moved
    /// last among running ones, else the one that just finished.
    pub fn focus(&self, now: f64) -> Option<&TaskView> {
        let live = |t: &&Tracked| !t.view.state.over() || now - t.changed < LINGER_SECS;
        let rank = |t: &&Tracked| match t.view.state {
            TaskState::NeedsYou => 2,
            TaskState::Working => 1,
            _ => 0,
        };
        self.tasks.iter().filter(live).max_by(|a, b| rank(a).cmp(&rank(b)).then(a.changed.total_cmp(&b.changed))).map(|t| &t.view)
    }

    /// Satellites around the core. Stopped and unproven tasks leave without
    /// claiming either success or failure; progress stays unknown for a turn
    /// whose length nobody knows.
    pub fn orbit(&self, now: f64) -> OrbitTasks {
        let mut out = OrbitTasks::EMPTY;
        for t in &self.tasks {
            let fresh = now - t.changed < LINGER_SECS;
            let phase = match t.view.state {
                TaskState::Working => TaskPhase::Running,
                TaskState::NeedsYou => TaskPhase::NeedsYou,
                TaskState::Done if fresh => TaskPhase::Done,
                TaskState::Failed if fresh => TaskPhase::Failed,
                _ => continue,
            };
            let progress = match (phase, has_known_length(&t.view), t.view.progress()) {
                (TaskPhase::Done, ..) => Some(1.0),
                (_, true, (done, total)) if total > 0 => Some(done as f32 / total as f32),
                _ => None,
            };
            let activity = (-((now - t.changed).max(0.0)) / 1.6).exp() as f32;
            out.push(OrbitTask { id: t.view.id, progress, activity, phase });
        }
        out
    }
}

/// The label of the step a task is on.
fn step_of(view: &TaskView) -> Option<String> {
    view.current().and_then(|i| view.steps.get(i)).map(|s| s.label.clone())
}

/// What the pill beside the desktop orb says.
pub fn pill(st: &HudState) -> PillInfo {
    use kratos_core::AssistantMode as Mode;
    let p = &st.presence;
    let focus = p.focus(st.now);
    let card = st.confirm.as_ref().filter(|c| c.actionable());
    let working = || (PillState::Working, focus.filter(|t| !t.state.over()).and_then(step_of));
    let (state, step) = if st.sealed {
        (PillState::Locked, None)
    } else if st.gate_mode == SafetyMode::Stopped || st.mode == Mode::Halted {
        (PillState::Stopped, None)
    } else if st.gate_mode == SafetyMode::PausedPhysical {
        (PillState::Paused, None)
    } else if let Some(card) = card {
        (PillState::NeedsYou, Some(card.view.summary.clone()))
    } else {
        match st.mode {
            Mode::Listening => (PillState::Listening, None),
            Mode::Speaking => (PillState::Speaking, None),
            Mode::Executing => working(),
            Mode::Thinking => (PillState::Thinking, None),
            Mode::Idle | Mode::Halted => match focus {
                Some(t) if t.state == TaskState::NeedsYou => (PillState::NeedsYou, step_of(t)),
                Some(t) if t.state == TaskState::Working => working(),
                Some(t) if t.state == TaskState::Done && st.now - changed_at(p, t.id) < DONE_SECS => (PillState::Done, None),
                _ if p.issues.contains(&Issue::Offline) => (PillState::Offline, None),
                _ => (PillState::Idle, None),
            },
        }
    };
    let avoid = p.target.filter(|(_, at)| state == PillState::Working && st.now - at < TARGET_SECS).map(|([x, y], _)| [x, y, x, y]);
    PillInfo { state, step, looking: p.looking, avoid }
}

fn changed_at(p: &Presence, id: u64) -> f64 {
    p.tasks.iter().find(|t| t.view.id == id).map_or(f64::MIN, |t| t.changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::presence::{Step, StepState};

    fn view(id: u64, state: TaskState, steps: &[(&str, StepState)]) -> TaskView {
        TaskView {
            id,
            goal: "sort my downloads".into(),
            steps: steps.iter().map(|(l, s)| Step { label: (*l).into(), state: *s }).collect(),
            state,
        }
    }

    #[test]
    fn only_a_known_length_shows_progress() {
        let mut p = Presence::default();
        let steps = [("Looking through files", StepState::Done), ("Moving files", StepState::Doing)];
        p.task(Some(view(1, TaskState::Working, &steps)), 10.0);
        p.task(Some(view(2 | 1 << 63, TaskState::Working, &steps)), 10.0);
        let orbit = p.orbit(10.0);
        assert_eq!(orbit.as_slice()[0].progress, None, "a turn does not know how many steps are left");
        assert_eq!(orbit.as_slice()[1].progress, Some(0.5));
        assert!(orbit.as_slice()[0].activity > 0.99);
        assert!(p.orbit(20.0).as_slice()[0].activity < 0.01, "quiet tasks dim");
    }

    #[test]
    fn identical_results_share_a_row() {
        let mut p = Presence::default();
        let item = |at, sentence: &str, outcome| Activity { at_unix_ms: at, sentence: sentence.into(), asked: String::new(), outcome };
        for at in [0, 500, 900] {
            p.record(item(at, "Opened Chrome", Outcome::Done));
        }
        p.record(item(1_000, "Couldn't open Chrome.", Outcome::Failed));
        p.record(item(9_000, "Opened Chrome", Outcome::Done));
        let counts: Vec<u32> = p.activity.iter().map(|r| r.count).collect();
        assert_eq!(counts, [1, 1, 3]);
    }

    #[test]
    fn finished_tasks_leave_and_a_waiting_one_wins_the_focus() {
        let mut p = Presence::default();
        p.task(Some(view(1, TaskState::Done, &[])), 0.0);
        p.task(Some(view(2, TaskState::NeedsYou, &[("Delete 3 files", StepState::NeedsYou)])), 0.5);
        p.task(Some(view(3, TaskState::Working, &[])), 1.0);
        assert_eq!(p.focus(1.0).map(|t| t.id), Some(2));
        assert_eq!(p.orbit(1.0).as_slice().len(), 3);
        assert_eq!(p.orbit(LINGER_SECS + 1.0).as_slice().len(), 2);
        p.prune(LINGER_SECS + 1.0);
        assert_eq!(p.tasks.len(), 2);
        p.stop_all(6.0);
        assert!(p.orbit(6.0).is_empty(), "a stopped task claims neither success nor failure");
    }
}
