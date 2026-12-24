//! What a person needs to know at a glance: the task in hand, what was just
//! done, what is coming up, what is wrong, and whether the screen is being read.
//!
//! Sources report into the [`Board`] held by the [`crate::EventBus`]; it keeps
//! one copy of the truth and emits an event only when something changed. Nothing
//! here polls, and nothing is invented: no source, no event.

use serde::{Deserialize, Serialize};

/// Steps kept per task; a longer plan drops its oldest finished steps.
pub const MAX_STEPS: usize = 64;
/// Items in "up next".
pub const MAX_UP_NEXT: usize = 8;
/// Most long tasks remembered for change detection.
const MAX_SHOWN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Waiting,
    Doing,
    /// The tool reported success.
    Done,
    /// Success that something on screen confirmed.
    Checked,
    /// It ran, but the check could not confirm it.
    Unsure,
    Failed,
    NeedsYou,
}

impl StepState {
    pub fn finished(self) -> bool {
        matches!(self, Self::Done | Self::Checked | Self::Unsure | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub label: String,
    pub state: StepState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Working,
    NeedsYou,
    Done,
    Unsure,
    Failed,
    Stopped,
}

impl TaskState {
    pub fn over(self) -> bool {
        matches!(self, Self::Done | Self::Unsure | Self::Failed | Self::Stopped)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    pub id: u64,
    /// What the owner asked for, in their words.
    pub goal: String,
    pub steps: Vec<Step>,
    pub state: TaskState,
}

impl TaskView {
    /// The step in progress (or waiting for the owner), else the last one.
    pub fn current(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|s| matches!(s.state, StepState::Doing | StepState::NeedsYou))
            .or_else(|| self.steps.len().checked_sub(1))
    }

    /// Steps done out of all steps.
    pub fn progress(&self) -> (usize, usize) {
        (self.steps.iter().filter(|s| s.state.finished()).count(), self.steps.len())
    }
}

/// How one thing KRATOS did turned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    Checked,
    Unsure,
    Failed,
    NeedsYou,
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::Checked => "Checked",
            Self::Unsure => "Unsure",
            Self::Failed => "Failed",
            Self::NeedsYou => "Needs you",
        }
    }
}

/// One line of the activity list: a finished (or waiting) call in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub at_unix_ms: u64,
    pub sentence: String,
    /// What the owner asked for when this happened (the receipt).
    pub asked: String,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpKind {
    Timer,
    Reminder,
    Meeting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpItem {
    pub kind: UpKind,
    pub label: String,
    /// When it is due (unix seconds).
    pub at_unix: i64,
}

/// Something wrong that the owner should know about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "issue", rename_all = "snake_case")]
pub enum Issue {
    /// No cloud key and no local model: only simple commands work.
    NoKey,
    /// The cloud refused the key.
    BadKey,
    Offline,
    /// A cloud limit is used up until `until_unix` (unknown: `None`).
    Quota {
        until_unix: Option<i64>,
    },
    /// The microphone cannot be opened.
    MicBlocked,
    /// The live voice link dropped and is coming back.
    VoiceReconnecting,
    /// The configured local model is not installed or not running.
    LocalModel,
}

/// The source that owns a group of issues, so one source can replace its own
/// findings without clearing another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueSource {
    Brain,
    Voice,
}

impl Issue {
    pub fn source(&self) -> IssueSource {
        match self {
            Self::MicBlocked | Self::VoiceReconnecting => IssueSource::Voice,
            _ => IssueSource::Brain,
        }
    }

    /// Order of importance: the first one is the one to say.
    fn rank(&self) -> u8 {
        match self {
            Self::Offline => 0,
            Self::MicBlocked => 1,
            Self::NoKey => 2,
            Self::BadKey => 3,
            Self::Quota { .. } => 4,
            Self::LocalModel => 5,
            Self::VoiceReconnecting => 6,
        }
    }
}

/// The current truth, kept by the event bus. Every setter returns what to emit,
/// or `None` when nothing changed.
#[derive(Debug, Default)]
pub struct Board {
    health: Vec<Issue>,
    up_next: Vec<UpItem>,
    task: Option<TaskView>,
    looking: u32,
    next_task: u64,
    asked: String,
    /// Long tasks already reported, so only changes are sent.
    shown: Vec<TaskView>,
}

impl Board {
    pub fn health(&self) -> &[Issue] {
        &self.health
    }

    pub fn task(&self) -> Option<&TaskView> {
        self.task.as_ref()
    }

    pub fn asked(&self) -> &str {
        &self.asked
    }

    /// Replace everything `source` reported with `found`.
    pub fn set_health(&mut self, source: IssueSource, found: Vec<Issue>) -> Option<Vec<Issue>> {
        let mut next: Vec<Issue> = self.health.iter().filter(|i| i.source() != source).cloned().collect();
        next.extend(found.into_iter().filter(|i| i.source() == source));
        next.sort_by_key(Issue::rank);
        next.dedup_by_key(|i| i.rank());
        (next != self.health).then(|| {
            self.health = next;
            self.health.clone()
        })
    }

    pub fn set_up_next(&mut self, mut items: Vec<UpItem>) -> Option<Vec<UpItem>> {
        items.sort_by(|a, b| a.at_unix.cmp(&b.at_unix).then_with(|| a.label.cmp(&b.label)));
        items.truncate(MAX_UP_NEXT);
        (items != self.up_next).then(|| {
            self.up_next = items;
            self.up_next.clone()
        })
    }

    /// A directive started: it becomes a task only once something is done for it.
    pub fn begin(&mut self, asked: &str) {
        self.asked = crate::phrases::clip(asked, 200);
    }

    /// Add a step in progress to the task of the current directive.
    pub fn step(&mut self, label: &str) -> TaskView {
        let asked = self.asked.clone();
        let fresh = self.task.as_ref().is_none_or(|t| t.state.over() || t.goal != asked);
        if fresh {
            self.next_task += 1;
            self.task = Some(TaskView { id: self.next_task, goal: asked, steps: Vec::new(), state: TaskState::Working });
        }
        let task = self.task.get_or_insert_with(|| TaskView { id: 0, goal: String::new(), steps: Vec::new(), state: TaskState::Working });
        if task.steps.len() >= MAX_STEPS {
            task.steps.remove(0);
        }
        task.steps.push(Step { label: label.to_string(), state: StepState::Doing });
        task.state = TaskState::Working;
        task.clone()
    }

    /// Settle the newest step still in progress (or waiting for the owner).
    pub fn settle(&mut self, label: &str, state: StepState) -> Option<TaskView> {
        let task = self.task.as_mut()?;
        let step = task.steps.iter_mut().rev().find(|s| matches!(s.state, StepState::Doing | StepState::NeedsYou))?;
        step.label = label.to_string();
        step.state = state;
        task.state = if state == StepState::NeedsYou { TaskState::NeedsYou } else { TaskState::Working };
        Some(task.clone())
    }

    /// The directive is over. A task waiting for the owner stays open.
    pub fn finish(&mut self, stopped: bool) -> Option<TaskView> {
        let task = self.task.as_mut()?;
        if task.state.over() {
            return None;
        }
        if stopped {
            for s in task.steps.iter_mut().filter(|s| !s.state.finished()) {
                s.state = StepState::Failed;
            }
            task.state = TaskState::Stopped;
        } else if task.steps.iter().any(|s| s.state == StepState::NeedsYou) {
            return None;
        } else {
            task.state = match task.steps.last().map(|s| s.state) {
                Some(StepState::Failed) => TaskState::Failed,
                Some(StepState::Unsure) => TaskState::Unsure,
                _ => TaskState::Done,
            };
        }
        Some(task.clone())
    }

    /// A task with its own step list (a long-running plan).
    pub fn show(&mut self, view: TaskView) -> Option<TaskView> {
        match self.shown.iter_mut().find(|t| t.id == view.id) {
            Some(t) if *t == view => None,
            Some(t) => {
                *t = view.clone();
                Some(view)
            }
            None => {
                if self.shown.len() >= MAX_SHOWN {
                    self.shown.remove(0);
                }
                self.shown.push(view.clone());
                Some(view)
            }
        }
    }

    pub fn look(&mut self, on: bool) -> Option<bool> {
        let was = self.looking > 0;
        self.looking = if on { self.looking + 1 } else { self.looking.saturating_sub(1) };
        let is = self.looking > 0;
        (was != is).then_some(is)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_is_replaced_per_source_and_only_changes_are_reported() {
        let mut b = Board::default();
        assert_eq!(b.set_health(IssueSource::Brain, Vec::new()), None);
        let got = b.set_health(IssueSource::Brain, vec![Issue::Quota { until_unix: Some(10) }]).unwrap();
        assert_eq!(got, vec![Issue::Quota { until_unix: Some(10) }]);
        assert_eq!(b.set_health(IssueSource::Brain, vec![Issue::Quota { until_unix: Some(10) }]), None);
        let got = b.set_health(IssueSource::Voice, vec![Issue::MicBlocked]).unwrap();
        assert_eq!(got[0], Issue::MicBlocked, "the more urgent issue comes first");
        assert_eq!(got.len(), 2);
        // the brain clearing its own issues leaves the voice one
        assert_eq!(b.set_health(IssueSource::Brain, Vec::new()).unwrap(), vec![Issue::MicBlocked]);
    }

    #[test]
    fn a_directive_becomes_a_task_only_when_a_step_runs() {
        let mut b = Board::default();
        b.begin("what time is it");
        assert!(b.task().is_none(), "a plain answer is not a task");
        assert!(b.finish(false).is_none());
        b.begin("sort my downloads");
        let t = b.step("Looking through files");
        assert_eq!((t.goal.as_str(), t.state, t.steps.len()), ("sort my downloads", TaskState::Working, 1));
        let t = b.settle("Found 214 files", StepState::Done).unwrap();
        assert_eq!(t.progress(), (1, 1));
        b.step("Moving files");
        let t = b.settle("Couldn't move the files.", StepState::Failed).unwrap();
        assert_eq!(t.current(), Some(1));
        assert_eq!(b.finish(false).unwrap().state, TaskState::Failed);
        assert!(b.finish(false).is_none(), "a finished task does not change again");
        b.begin("open chrome");
        assert_eq!(b.step("Opening Chrome").id, t.id + 1);
    }

    #[test]
    fn a_step_waiting_for_the_owner_keeps_the_task_open() {
        let mut b = Board::default();
        b.begin("delete the old report");
        b.step("Deleting report.xlsx");
        let t = b.settle("Needs your OK: delete report.xlsx", StepState::NeedsYou).unwrap();
        assert_eq!(t.state, TaskState::NeedsYou);
        assert!(b.finish(false).is_none());
        let t = b.settle("Moved report.xlsx to the Recycle Bin", StepState::Done).unwrap();
        assert_eq!(t.state, TaskState::Working);
        assert_eq!(b.finish(false).unwrap().state, TaskState::Done);
    }

    #[test]
    fn a_stop_ends_every_unfinished_step() {
        let mut b = Board::default();
        b.begin("x");
        b.step("Opening Chrome");
        let t = b.finish(true).unwrap();
        assert_eq!((t.state, t.steps[0].state), (TaskState::Stopped, StepState::Failed));
    }

    #[test]
    fn looking_nests_and_up_next_is_sorted() {
        let mut b = Board::default();
        assert_eq!(b.look(true), Some(true));
        assert_eq!(b.look(true), None);
        assert_eq!(b.look(false), None);
        assert_eq!(b.look(false), Some(false));
        assert_eq!(b.look(false), None, "an extra release is harmless");
        let item = |at, label: &str| UpItem { kind: UpKind::Timer, label: label.into(), at_unix: at };
        let got = b.set_up_next(vec![item(20, "b"), item(10, "a")]).unwrap();
        assert_eq!(got[0].label, "a");
        assert_eq!(b.set_up_next(vec![item(10, "a"), item(20, "b")]), None);
    }
}
