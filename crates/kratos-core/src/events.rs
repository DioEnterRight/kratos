//! The event bus between the brain/voice workers and the HUD.
//!
//! Workers emit [`KratosEvent`]s; the HUD drains them once per frame. High-rate
//! signals (microphone and voice output levels) bypass the channel and live in
//! lock-free atomics ([`LiveLevels`]) so a busy voice thread can never flood the
//! queue. A waker callback lets an idle event loop wake up immediately.

use crate::presence::{Activity, Board, Issue, IssueSource, StepState, TaskView, UpItem};
use crate::types::{AssistantMode, ConfirmView, SystemSnapshot};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    User,
    Kratos,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedKind {
    /// A directive the user typed or spoke.
    Command,
    /// A capability or desktop action that started.
    Tool,
    /// A capability finished.
    Result,
    Error,
    /// Safety events: confirmation requested, hard stop, physical takeover.
    Safety,
    Info,
    Voice,
    /// Something KRATOS noticed on its own (Chronos, reminders, watchdog).
    Proactive,
}

impl FeedKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Command => "CMD",
            Self::Tool => "EXEC",
            Self::Result => "DONE",
            Self::Error => "FAIL",
            Self::Safety => "SAFE",
            Self::Info => "INFO",
            Self::Voice => "VOX",
            Self::Proactive => "NOTE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Critical,
}

/// One line of the live action-execution feed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedEntry {
    pub kind: FeedKind,
    pub title: String,
    pub detail: String,
    pub ok: Option<bool>,
    pub elapsed_ms: Option<f32>,
    pub at_unix_ms: u64,
}

/// What the user is doing right now, as seen by the Chronos watcher.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveContext {
    pub app: String,
    pub title: String,
    /// coding, browsing, media, communication, creative, gaming, system, other
    pub category: String,
    /// Seconds the same application has been in front without interruption.
    pub focus_secs: u64,
    /// The foreground app is on the configured overdrive list.
    pub overdrive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum KratosEvent {
    Mode {
        mode: AssistantMode,
    },
    /// Live captions. `partial` captions are replaced by the next caption from
    /// the same speaker until a final one arrives.
    Caption {
        who: Speaker,
        text: String,
        partial: bool,
    },
    Feed {
        entry: FeedEntry,
    },
    Confirm {
        pending: Option<ConfirmView>,
    },
    Telemetry {
        snapshot: SystemSnapshot,
    },
    Context {
        context: ActiveContext,
    },
    Toast {
        text: String,
        level: ToastLevel,
    },
    Voice {
        active: bool,
        route: String,
        detail: String,
    },
    Brain {
        label: String,
    },
    Halted {
        reason: String,
    },
    Resumed,
    /// Ask the HUD to come to the front and take the keyboard: only for something the owner
    /// just asked for (Alt+Space, remote relay).
    Summon,
    /// KRATOS speaks up by itself (a reminder came due, a CAPTCHA needs the owner). The words
    /// show where the owner is looking; the focus stays in the app they are typing in.
    Attention {
        text: String,
    },
    /// Live counters for the HUD (emitted by the runtime whenever they change).
    Stats {
        stats: LiveStats,
    },
    /// Presentation lock: the HUD shows the sealed "SYSTEM LOCKED" vault core until the
    /// user wakes KRATOS (Alt+Space, clicking the core/orb, a directive, or saying "unlock").
    Lock {
        locked: bool,
    },
    /// The SETTINGS panel's view of the configuration (key presence only, never values).
    /// Sent when the panel opens and after every save.
    Settings {
        snapshot: Box<crate::settings::SettingsSnapshot>,
        /// Ask the HUD to show the panel (summoning the window).
        open: bool,
    },
    /// The CONNECTORS sheet's view (states only, never secret values).
    Connectors {
        snapshot: Box<crate::connectors::ConnectorsSnapshot>,
        /// Ask the HUD to show the sheet.
        open: bool,
    },
    /// The ghost cursor: KRATOS is about to inject input at `(x, y)` (physical
    /// virtual-desktop px). Emitted before the input; see [`crate::agent_pointer`].
    AgentPointer {
        seq: u64,
        x: i32,
        y: i32,
        kind: crate::agent_pointer::PointerKind,
        label: String,
    },
    /// Show-then-do marks for the overlay (circles, boxes, arrows with
    /// labels, physical virtual-desktop px). An empty list clears them.
    Overlay {
        shapes: Vec<crate::types::OverlayShape>,
    },
    /// Hand-drawn ink on the same overlay. Shapes add to what is drawn (a
    /// `Clear` first wipes everything); `auto` marks are KRATOS's own and
    /// replace its previous ones. Each fades after `hold_secs`.
    Draw {
        shapes: Vec<crate::types::OverlayShape>,
        auto: bool,
        hold_secs: f32,
    },
    /// Voice lock enrollment progress for the HUD's enrollment sheet.
    VoiceLock {
        view: crate::voicelock::VoiceLockView,
    },
    /// The memory sheet's state (mode, counts, the viewer list).
    Memory {
        view: Box<crate::memview::MemoryView>,
    },
    /// The voice lock refused an utterance (not the owner): the HUD flickers
    /// "locked". Rate-limited by the engine; nothing was sent anywhere.
    VoiceLockDenied,
    /// KRATOS woke up: the HUD plays the full-screen wake sequence (energy
    /// collapsing into the orb). Nothing is sent anywhere because of it.
    Wake {
        source: WakeSource,
    },
    /// Settings › ROUTINES & ALERTS: alert switches and the stored routines.
    Routines {
        view: Box<crate::proactive::RoutinesView>,
    },
    /// The task in hand with its steps (`None` clears it).
    Task {
        task: Option<Box<TaskView>>,
    },
    /// One thing KRATOS did, in words, with how it turned out.
    Activity {
        item: Activity,
    },
    /// Timers, reminders and meetings, soonest first.
    UpNext {
        items: Vec<UpItem>,
    },
    /// Everything wrong right now, most urgent first (empty: all is well).
    Health {
        issues: Vec<Issue>,
    },
    /// The screen is being read (`true`) or no longer (`false`).
    Looking {
        on: bool,
    },
    /// The owner asked for bigger or recoloured captions, or for a denser HUD.
    Appearance {
        change: crate::appearance::Change,
    },
    /// The record of the task just run (updated as steps finish; same `id`).
    Receipt {
        receipt: Box<crate::history::Receipt>,
    },
    /// The PHONE sheet's state; `open` asks the HUD to show the sheet.
    Phone {
        view: Box<crate::phone::PhoneView>,
        open: bool,
    },
    /// Cards and notes from the sense features ("while you were away", a
    /// swapped clipboard, how long a task usually takes, ...).
    Sense {
        note: crate::sense::SenseNote,
    },
}

/// What woke KRATOS ([`KratosEvent::Wake`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeSource {
    /// The on-device wake word spotter heard the owner's wake phrase.
    WakeWord,
    /// Windows sign-in (`kratos --startup`), before the morning briefing.
    Startup,
    /// Summoned (Alt+Space, the orb) while the HUD was hidden.
    Summon,
}

/// Live counters the HUD shows; every field is read from the real stores.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveStats {
    /// Memories stored in Cerebro.
    pub memories: u64,
    /// Prometheus WebAssembly plugins installed.
    pub plugins: u64,
    /// Open (not yet done) reminders.
    pub reminders: u64,
    /// Running quick timers.
    pub timers: u64,
    /// Conversation turns logged in Cerebro.
    pub turns: u64,
}

/// Bands in each live audio spectrum: log-spaced from ~80 Hz to ~8 kHz.
pub const SPECTRUM_BINS: usize = 48;

/// Lock-free audio levels (0..1) shared between the voice thread and the HUD.
pub struct LiveLevels {
    input: AtomicU32,
    output: AtomicU32,
    input_spectrum: [AtomicU32; SPECTRUM_BINS],
    output_spectrum: [AtomicU32; SPECTRUM_BINS],
}

impl Default for LiveLevels {
    fn default() -> Self {
        Self {
            input: AtomicU32::new(0),
            output: AtomicU32::new(0),
            input_spectrum: std::array::from_fn(|_| AtomicU32::new(0)),
            output_spectrum: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

fn store_bins(dst: &[AtomicU32; SPECTRUM_BINS], bins: &[f32]) {
    for (i, slot) in dst.iter().enumerate() {
        let v = bins.get(i).copied().unwrap_or(0.0);
        let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        slot.store(v.to_bits(), Ordering::Relaxed);
    }
}

fn load_bins(src: &[AtomicU32; SPECTRUM_BINS]) -> [f32; SPECTRUM_BINS] {
    let mut out = [0.0; SPECTRUM_BINS];
    for (o, slot) in out.iter_mut().zip(src.iter()) {
        *o = f32::from_bits(slot.load(Ordering::Relaxed));
    }
    out
}

impl LiveLevels {
    /// Microphone spectrum, `SPECTRUM_BINS` bands normalised to 0..1 (missing bands read as 0).
    pub fn set_input_spectrum(&self, bins: &[f32]) {
        store_bins(&self.input_spectrum, bins);
    }
    /// Speech-output spectrum, same layout as the input spectrum.
    pub fn set_output_spectrum(&self, bins: &[f32]) {
        store_bins(&self.output_spectrum, bins);
    }
    pub fn input_spectrum(&self) -> [f32; SPECTRUM_BINS] {
        load_bins(&self.input_spectrum)
    }
    pub fn output_spectrum(&self) -> [f32; SPECTRUM_BINS] {
        load_bins(&self.output_spectrum)
    }

    pub fn set_input(&self, level: f32) {
        self.input.store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    pub fn set_output(&self, level: f32) {
        self.output.store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    pub fn input(&self) -> f32 {
        f32::from_bits(self.input.load(Ordering::Relaxed))
    }
    pub fn output(&self) -> f32 {
        f32::from_bits(self.output.load(Ordering::Relaxed))
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;
/// Sees every event as it is emitted ([`EventBus::set_tap`]): the sound cues,
/// the pointer trail and the phone link. Must return at once and must not emit.
pub type Tap = Arc<dyn Fn(&KratosEvent) + Send + Sync>;
type Taps = Vec<(&'static str, Tap)>;

/// Cloneable sender side of the HUD event channel.
#[derive(Clone)]
pub struct EventBus {
    tx: Sender<KratosEvent>,
    taps: Arc<Mutex<Arc<Taps>>>,
    waker: Arc<Mutex<Option<Waker>>>,
    board: Arc<Mutex<Board>>,
    pub levels: Arc<LiveLevels>,
}

impl EventBus {
    /// Create a bus and the receiver the HUD (or a CLI printer) drains.
    pub fn channel() -> (Self, Receiver<KratosEvent>) {
        let (tx, rx) = channel();
        (Self { tx, taps: Arc::default(), waker: Arc::default(), board: Arc::default(), levels: Arc::default() }, rx)
    }

    /// A bus whose receiver is dropped: every event is discarded. Used by
    /// one-shot CLI commands and tests that do not watch events.
    pub fn sink() -> Self {
        Self::channel().0
    }

    /// Register a callback that wakes the consumer's event loop.
    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker);
        }
    }

    /// Also show every event to `tap`, under a name of its own; `None` removes
    /// that one again. Taps run on the emitting thread.
    pub fn set_tap(&self, name: &'static str, tap: Option<Tap>) {
        let mut slot = self.taps.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let kept = slot.iter().filter(|(known, _)| *known != name).cloned();
        *slot = Arc::new(kept.chain(tap.map(|tap| (name, tap))).collect());
    }

    pub fn emit(&self, event: KratosEvent) {
        // called outside the lock: a tap may drop the last handle to the app
        let taps = self.taps.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        for (_, tap) in taps.iter() {
            tap(&event);
        }
        if self.tx.send(event).is_ok() {
            if let Ok(slot) = self.waker.lock() {
                if let Some(wake) = slot.as_ref() {
                    wake();
                }
            }
        }
    }

    pub fn mode(&self, mode: AssistantMode) {
        self.emit(KratosEvent::Mode { mode });
    }

    pub fn caption(&self, who: Speaker, text: impl Into<String>, partial: bool) {
        self.emit(KratosEvent::Caption { who, text: text.into(), partial });
    }

    pub fn feed(&self, kind: FeedKind, title: impl Into<String>, detail: impl Into<String>, ok: Option<bool>, elapsed_ms: Option<f32>) {
        self.emit(KratosEvent::Feed {
            entry: FeedEntry { kind, title: title.into(), detail: detail.into(), ok, elapsed_ms, at_unix_ms: crate::unix_ms() },
        });
    }

    pub fn toast(&self, level: ToastLevel, text: impl Into<String>) {
        self.emit(KratosEvent::Toast { text: text.into(), level });
    }

    pub fn confirm(&self, pending: Option<ConfirmView>) {
        self.emit(KratosEvent::Confirm { pending });
    }

    /// Change the board and emit what it says changed. The lock is held while
    /// sending so two threads can never deliver stale state after fresh state.
    fn report<T>(&self, change: impl FnOnce(&mut Board) -> Option<T>, event: impl FnOnce(T) -> KratosEvent) {
        if let Ok(mut board) = self.board.lock() {
            if let Some(changed) = change(&mut board) {
                self.emit(event(changed));
            }
        }
    }

    /// Replace everything `source` knows to be wrong with `issues`.
    pub fn health(&self, source: IssueSource, issues: Vec<Issue>) {
        self.report(|b| b.set_health(source, issues), |issues| KratosEvent::Health { issues });
    }

    /// Timers, reminders and meetings coming up.
    pub fn up_next(&self, items: Vec<UpItem>) {
        self.report(|b| b.set_up_next(items), |items| KratosEvent::UpNext { items });
    }

    fn task_event(task: TaskView) -> KratosEvent {
        KratosEvent::Task { task: Some(Box::new(task)) }
    }

    /// A directive started (it shows as a task only once something runs for it).
    pub fn task_begin(&self, asked: &str) {
        if let Ok(mut board) = self.board.lock() {
            board.begin(asked);
        }
    }

    /// A step of the current directive is now running.
    pub fn task_step(&self, label: &str) {
        self.report(|b| Some(b.step(label)), Self::task_event);
    }

    /// The step in progress turned out as `state`.
    pub fn task_settle(&self, label: &str, state: StepState) {
        self.report(|b| b.settle(label, state), Self::task_event);
    }

    /// The current directive is over (`stopped`: the owner stopped it).
    pub fn task_finish(&self, stopped: bool) {
        self.report(|b| b.finish(stopped), Self::task_event);
    }

    /// Show a task that carries its own steps (a long-running plan).
    pub fn task_show(&self, view: TaskView) {
        self.report(|b| b.show(view), Self::task_event);
    }

    /// Add one line to the activity list, with what the owner asked for.
    pub fn activity(&self, sentence: impl Into<String>, outcome: crate::presence::Outcome) {
        let asked = self.board.lock().map(|b| b.asked().to_string()).unwrap_or_default();
        let item = Activity { at_unix_ms: crate::unix_ms(), sentence: sentence.into(), asked, outcome };
        self.emit(KratosEvent::Activity { item });
    }

    /// The screen is being read until the returned guard is dropped.
    #[must_use = "dropping the guard ends the screen indicator"]
    pub fn looking(&self) -> Looking {
        self.report(|b| b.look(true), |on| KratosEvent::Looking { on });
        Looking { bus: self.clone() }
    }
}

/// Keeps the "looking at your screen" indicator on while it lives.
pub struct Looking {
    bus: EventBus,
}

impl Drop for Looking {
    fn drop(&mut self) {
        self.bus.report(|b| b.look(false), |on| KratosEvent::Looking { on });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn events_flow_and_wake_the_consumer() {
        let (bus, rx) = EventBus::channel();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        bus.set_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        bus.mode(AssistantMode::Thinking);
        bus.caption(Speaker::User, "status report", false);
        bus.feed(FeedKind::Tool, "system_monitor", "snapshot", None, None);
        assert_eq!(wakes.load(Ordering::SeqCst), 3);
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(events.len(), 3);
        assert!(matches!(events[0], KratosEvent::Mode { mode: AssistantMode::Thinking }));
    }

    #[test]
    fn named_taps_live_side_by_side() {
        let bus = EventBus::sink();
        let (sounds, phone) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        for (name, seen) in [("sounds", &sounds), ("phone", &phone), ("phone", &phone)] {
            let seen = seen.clone();
            bus.set_tap(
                name,
                Some(Arc::new(move |_| {
                    seen.fetch_add(1, Ordering::SeqCst);
                })),
            );
        }
        bus.mode(AssistantMode::Thinking);
        bus.set_tap("phone", None);
        bus.mode(AssistantMode::Idle);
        assert_eq!((sounds.load(Ordering::SeqCst), phone.load(Ordering::SeqCst)), (2, 1));
    }

    #[test]
    fn sink_never_blocks_or_panics() {
        let bus = EventBus::sink();
        for _ in 0..1000 {
            bus.toast(ToastLevel::Info, "x");
        }
        bus.levels.set_input(2.0);
        assert_eq!(bus.levels.input(), 1.0);
        bus.levels.set_output(0.25);
        assert!((bus.levels.output() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn events_serialize_with_tags() {
        let json = serde_json::to_value(KratosEvent::Caption { who: Speaker::Kratos, text: "Online.".into(), partial: false }).unwrap();
        assert_eq!(json["event"], "caption");
        assert_eq!(json["who"], "kratos");
    }

    #[test]
    fn spectrum_round_trips_and_sanitises() {
        let levels = LiveLevels::default();
        assert_eq!(levels.input_spectrum(), [0.0; SPECTRUM_BINS]);
        let mut bins = vec![0.5; SPECTRUM_BINS + 4];
        bins[0] = 2.0;
        bins[1] = f32::NAN;
        bins[2] = -1.0;
        levels.set_input_spectrum(&bins);
        let back = levels.input_spectrum();
        assert_eq!(&back[..4], &[1.0, 0.0, 0.0, 0.5]);
        levels.set_output_spectrum(&[0.25; 3]);
        let out = levels.output_spectrum();
        assert_eq!(&out[..4], &[0.25, 0.25, 0.25, 0.0]);
    }

    #[test]
    fn stats_event_serializes_with_its_tag() {
        let ev = KratosEvent::Stats { stats: LiveStats { memories: 7, plugins: 3, reminders: 1, timers: 0, turns: 12 } };
        let text = serde_json::to_string(&ev).unwrap();
        assert!(text.contains("\"event\":\"stats\"") && text.contains("\"memories\":7"), "{text}");
    }
}
