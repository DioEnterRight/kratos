//! Live eyes: while a voice session is open KRATOS watches the desktop and
//! hands the voice link the newest picture that matters, instead of taking one
//! screenshot per step.
//!
//! One capture thread, parked when no session is open. The screen is looked at
//! only when a frame may go out (never more than one a second), when KRATOS
//! has just acted, or when a click target must be checked. Frames live in
//! memory only: nothing here writes, logs or keeps a picture.
//!
//! * pictures: [`ScreenSource`] (DXGI duplication, GDI fallback on Windows);
//! * rules: [`kratos_eyes`] (pace, change, privacy, stale targets);
//! * wire: [`kratos_voice::vision`].

use crate::platform::logic::layout::Area;
use kratos_core::config::EyesConfig;
use kratos_core::{EventBus, EyesState, FeedKind, KratosEvent, ToastLevel};
use kratos_eyes::pixels::{self, Rect};
use kratos_eyes::{
    look_command, screen_windows, FrameBook, FrameMeta, LookCommand, Policy, PrivacyRules, Scheduler, Screened, Shown, Stale, TileGrid,
    Verdict, Want,
};
use kratos_voice::vision::{EyesSession, LiveEyes, VideoFrame, VideoSetup};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Said once, before the first picture ever leaves.
pub const FIRST_USE: &str = "KRATOS sees your screen while it listens or works, so it can act without screenshots. \
Pictures go to Google Gemini with your voice and are not saved on this PC; on a free API tier Google may use them to improve its \
products. Say \"don't look\" to pause, or set [eyes] enabled = false in kratos.toml.";

/// How long after an action the screen is given to repaint.
const SETTLE: Duration = Duration::from_millis(150);
/// Longest a tool result waits for the picture of what it did.
const AFTER_ACTION_WAIT: Duration = Duration::from_millis(600);
/// A send slower than this means the link is struggling.
const SLOW_SEND: Duration = Duration::from_millis(600);
/// Speech starting again within this is the same utterance.
const SAME_UTTERANCE_MS: u64 = 2_500;
/// Longest one wait for a desktop change.
const WAIT_SLICE: Duration = Duration::from_millis(150);

/// What one look for a new desktop image found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Changed,
    Unchanged,
    /// The source cannot tell (GDI fallback).
    Unknown,
}

/// Where a grabbed picture came from.
#[derive(Debug, Clone, Copy)]
pub struct Grab {
    pub area: Area,
    pub monitor: isize,
    pub width: u32,
    pub height: u32,
    /// Came from desktop duplication, not the GDI fallback.
    #[cfg_attr(test, allow(dead_code))]
    pub duplicated: bool,
}

/// The desktop as the capture thread sees it.
pub trait ScreenSource {
    /// Another desktop owns the screen (locked, UAC).
    fn locked(&mut self) -> bool;
    /// The monitor handle to watch for this `[eyes].monitor` choice.
    fn monitor(&mut self, choice: &str) -> isize;
    /// Block up to `timeout` for a new desktop image.
    fn wait(&mut self, monitor: isize, timeout: Duration) -> Wait;
    /// Copy the newest image into `pixels` (BGRA, top-down).
    fn grab(&mut self, monitor: isize, pixels: &mut Vec<u8>) -> Result<Grab, String>;
    /// Visible windows, front first.
    fn windows(&mut self) -> Result<Vec<Shown>, String>;
    /// Drop GPU resources until the next session.
    fn release(&mut self);
}

/// Platforms without a desktop picture: the eyes stay shut.
#[cfg(not(target_os = "windows"))]
pub struct NoScreen;

#[cfg(not(target_os = "windows"))]
impl ScreenSource for NoScreen {
    fn locked(&mut self) -> bool {
        false
    }
    fn monitor(&mut self, _: &str) -> isize {
        0
    }
    fn wait(&mut self, _: isize, timeout: Duration) -> Wait {
        std::thread::sleep(timeout);
        Wait::Unchanged
    }
    fn grab(&mut self, _: isize, _: &mut Vec<u8>) -> Result<Grab, String> {
        Err("live eyes need Windows".into())
    }
    fn windows(&mut self) -> Result<Vec<Shown>, String> {
        Err("live eyes need Windows".into())
    }
    fn release(&mut self) {}
}

/// Why capture must stop right now (hard stop, KRATOS locked), if it must.
pub type Blocked = Box<dyn Fn() -> Option<&'static str> + Send + Sync>;
pub type SourceFactory = Box<dyn Fn() -> Box<dyn ScreenSource> + Send + Sync>;

/// What the capture thread does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// No session: sleep until one opens.
    Park,
    Sleep(Duration),
}

struct State {
    sched: Scheduler,
    book: FrameBook,
    sessions: Vec<(u64, watch::Sender<Option<Arc<VideoFrame>>>)>,
    next_session: u64,
    next_frame: u64,
    paused_by_owner: bool,
    /// The newest look at the screen, sent or not.
    sample: Option<(FrameMeta, TileGrid)>,
    samples: u64,
    published: u64,
    sample_wanted: bool,
    view: (EyesState, String),
    running: bool,
    kicked: bool,
    last_speech_ms: Option<u64>,
}

pub struct Eyes {
    cfg: EyesConfig,
    rules: PrivacyRules,
    bus: EventBus,
    blocked: Blocked,
    source: SourceFactory,
    /// Marker file of the first-use notice; `None` = say nothing.
    notice: Option<PathBuf>,
    state: Mutex<State>,
    wake: Condvar,
    fresh: Condvar,
    started: Instant,
}

/// One voice session's hold on the eyes.
struct Session {
    eyes: Arc<Eyes>,
    id: u64,
}

impl EyesSession for Session {
    fn sent(&self, id: u64, took: Duration) {
        let now = self.eyes.now_ms();
        let mut s = self.eyes.lock();
        s.book.sent(id);
        if took > SLOW_SEND {
            tracing::debug!("live eyes: a frame took {} ms to send, slowing down", took.as_millis());
            s.sched.pressure(now);
        }
    }

    fn failed(&self, error: &str) {
        let e = error.to_ascii_lowercase();
        if ["quota", "resource_exhausted", "resource exhausted", "rate limit", "429"].iter().any(|n| e.contains(n)) {
            let now = self.eyes.now_ms();
            self.eyes.lock().sched.pressure(now);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let off = {
            let mut s = self.eyes.lock();
            s.sessions.retain(|(id, _)| *id != self.id);
            if s.sessions.is_empty() {
                s.book.clear();
                s.sample = None;
                // "don't look" lasts for the conversation it was said in
                s.paused_by_owner = false;
                true
            } else {
                false
            }
        };
        if off {
            self.eyes.show(EyesState::Off, "");
        }
        self.eyes.kick();
    }
}

impl Eyes {
    pub fn new(cfg: EyesConfig, bus: EventBus, blocked: Blocked, source: SourceFactory, notice: Option<PathBuf>) -> Arc<Self> {
        let policy = Policy { long_edge: cfg.max_edge.clamp(320, 3840), ..Policy::default() };
        let rules = PrivacyRules { excluded: cfg.excluded.clone(), hide_private: cfg.hide_private, hide_banking: cfg.hide_banking };
        Arc::new(Self {
            cfg,
            rules,
            bus,
            blocked,
            source,
            notice,
            state: Mutex::new(State {
                sched: Scheduler::new(policy),
                book: FrameBook::default(),
                sessions: Vec::new(),
                next_session: 0,
                next_frame: 0,
                paused_by_owner: false,
                sample: None,
                samples: 0,
                published: 0,
                sample_wanted: false,
                view: (EyesState::Off, String::new()),
                running: false,
                kicked: false,
                last_speech_ms: None,
            }),
            wake: Condvar::new(),
            fresh: Condvar::new(),
            started: Instant::now(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn now_ms(&self) -> u64 {
        // never zero, so "no time yet" cannot be confused with a real instant
        self.started.elapsed().as_millis() as u64 + 1
    }

    fn kick(&self) {
        self.lock().kicked = true;
        self.wake.notify_all();
    }

    /// Tell the HUD, only when something changed.
    fn show(&self, state: EyesState, note: &str) {
        {
            let mut s = self.lock();
            if s.view.0 == state && s.view.1 == note {
                return;
            }
            s.view = (state, note.to_string());
        }
        self.bus.emit(KratosEvent::Eyes { state, note: note.to_string() });
    }

    #[cfg(test)]
    pub fn view(&self) -> EyesState {
        self.lock().view.0
    }

    /// A voice session starts: it gets a frame channel, and the capture
    /// thread runs while at least one is held. `None` when switched off.
    pub fn open_session(self: &Arc<Self>) -> Option<LiveEyes> {
        if !self.cfg.enabled {
            return None;
        }
        self.explain_once();
        let (tx, rx) = watch::channel(None);
        let now = self.now_ms();
        let (id, start) = {
            let mut s = self.lock();
            s.next_session += 1;
            let id = s.next_session;
            s.sessions.push((id, tx));
            s.sched.reset(now);
            s.sample = None;
            let start = !s.running;
            s.running = true;
            (id, start)
        };
        if start {
            let eyes = self.clone();
            if let Err(e) = std::thread::Builder::new().name("kratos-eyes".into()).spawn(move || eyes.run()) {
                tracing::warn!("live eyes cannot start: {e}");
                self.lock().running = false;
            }
        }
        self.kick();
        let setup = VideoSetup { media_resolution: self.cfg.media_resolution.clone(), all_video_turns: self.cfg.all_video_turns };
        Some(LiveEyes { frames: rx, setup, session: Arc::new(Session { eyes: self.clone(), id }) })
    }

    fn explain_once(&self) {
        let Some(marker) = &self.notice else { return };
        if marker.exists() {
            return;
        }
        self.bus.toast(ToastLevel::Info, FIRST_USE);
        self.bus.feed(FeedKind::Safety, "KRATOS can see your screen", FIRST_USE, Some(true), None);
        if let Some(dir) = marker.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(marker, "shown\n");
    }

    /// The owner is speaking: the picture that goes with their words matters.
    /// Call as often as partial transcripts arrive; it counts once per utterance.
    pub fn owner_speaking(&self) {
        let now = self.now_ms();
        {
            let mut s = self.lock();
            if s.sessions.is_empty() {
                return;
            }
            let same = s.last_speech_ms.is_some_and(|t| now.saturating_sub(t) < SAME_UTTERANCE_MS);
            s.last_speech_ms = Some(now);
            if same {
                s.sched.activity(now);
                return;
            }
            s.sched.want(Want::Speech, now);
        }
        self.kick();
    }

    /// The owner's words: "don't look" / "you can look".
    pub fn heard(&self, text: &str) {
        match look_command(text) {
            Some(LookCommand::Pause) => self.set_paused(true),
            Some(LookCommand::Resume) => self.set_paused(false),
            None => {}
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let now = self.now_ms();
        {
            let mut s = self.lock();
            if s.paused_by_owner == paused || s.sessions.is_empty() {
                return;
            }
            s.paused_by_owner = paused;
            if paused {
                s.sample = None;
                for (_, tx) in &s.sessions {
                    tx.send_replace(None);
                }
            } else {
                s.sched.reset(now);
            }
        }
        if paused {
            self.show(EyesState::Paused, "you asked KRATOS not to look");
        }
        self.kick();
    }

    /// KRATOS just did something on screen. Waits briefly for the repaint and
    /// for the picture of it to be handed to the link, then says what the
    /// local check saw. `None` when the eyes are not watching.
    pub fn after_action(&self) -> Option<&'static str> {
        let before = {
            let s = self.lock();
            if s.sessions.is_empty() || s.view.0 != EyesState::Seeing {
                return None;
            }
            s.sample.as_ref().map(|(_, grid)| grid.clone())
        };
        std::thread::sleep(SETTLE);
        let now = self.now_ms();
        let (samples, published, soon) = {
            let mut s = self.lock();
            s.sched.want(Want::Acted, now);
            s.sample_wanted = true;
            (s.samples + 1, s.published + 1, s.sched.wait_ms(now) <= AFTER_ACTION_WAIT.as_millis() as u64 / 2)
        };
        self.kick();
        let guard = self.lock();
        let (s, _) = self
            .fresh
            .wait_timeout_while(guard, AFTER_ACTION_WAIT, |s| s.samples < samples || (soon && s.published < published))
            .unwrap_or_else(|p| p.into_inner());
        match (&before, &s.sample) {
            (Some(before), Some((_, after))) if s.samples >= samples => {
                Some(if before.changed_tiles(after) > 0 { "the screen changed" } else { "no visible change yet" })
            }
            _ => None,
        }
    }

    /// Turn a point the model named in the live picture (0..1000 across and
    /// down) into a screen pixel, or say why it cannot be trusted any more.
    pub fn resolve(&self, x: f32, y: f32) -> Result<(i32, i32), Stale> {
        let target = {
            let mut s = self.lock();
            if s.sessions.is_empty() {
                return Err(Stale::NoFrame);
            }
            s.sample_wanted = true;
            s.samples + 1
        };
        self.kick();
        let guard = self.lock();
        let (s, _) = self.fresh.wait_timeout_while(guard, AFTER_ACTION_WAIT, |s| s.samples < target).unwrap_or_else(|p| p.into_inner());
        let current = if s.samples >= target { s.sample.as_ref().map(|(m, g)| (m, g)) } else { None };
        s.book.resolve(None, x, y, self.now_ms(), current)
    }

    fn run(self: Arc<Self>) {
        let mut source = (self.source)();
        let mut pixels = Vec::new();
        loop {
            match self.step(source.as_mut(), &mut pixels, self.now_ms()) {
                Next::Park => {
                    source.release();
                    pixels = Vec::new();
                    let guard = self.lock();
                    drop(self.wake.wait_while(guard, |s| s.sessions.is_empty()).unwrap_or_else(|p| p.into_inner()));
                }
                Next::Sleep(time) => {
                    let mut guard = self.lock();
                    if !time.is_zero() && !guard.kicked {
                        guard = self.wake.wait_timeout_while(guard, time, |s| !s.kicked).unwrap_or_else(|p| p.into_inner()).0;
                    }
                    guard.kicked = false;
                }
            }
        }
    }

    /// Nothing may be seen: forget the last look and tell everyone waiting.
    fn withhold(&self, state: EyesState, note: &str) {
        {
            let mut s = self.lock();
            s.sample = None;
            s.sample_wanted = false;
            s.samples += 1;
            for (_, tx) in &s.sessions {
                tx.send_replace(None);
            }
        }
        self.fresh.notify_all();
        self.show(state, note);
    }

    /// One turn of the capture thread.
    fn step(&self, source: &mut dyn ScreenSource, pixels: &mut Vec<u8>, now: u64) -> Next {
        let slow = Next::Sleep(Duration::from_millis(500));
        let (sample_wanted, urgent, wait_ms, paused, seen_monitor) = {
            let s = self.lock();
            if s.sessions.is_empty() {
                return Next::Park;
            }
            let monitor = s.sample.as_ref().map(|(m, _)| m.monitor);
            (s.sample_wanted, s.sched.wanted().is_some(), s.sched.wait_ms(now), s.paused_by_owner, monitor)
        };
        let reason = if paused {
            Some("you asked KRATOS not to look")
        } else {
            (self.blocked)().or_else(|| source.locked().then_some("Windows is locked or showing a secure prompt"))
        };
        if let Some(reason) = reason {
            source.release();
            self.withhold(EyesState::Paused, reason);
            return slow;
        }
        if wait_ms > 0 && !sample_wanted {
            return Next::Sleep(Duration::from_millis(wait_ms.min(500)));
        }
        let monitor = source.monitor(&self.cfg.monitor);
        let hurry = sample_wanted || urgent;
        let change = source.wait(monitor, if hurry { Duration::from_millis(10) } else { WAIT_SLICE });
        if change == Wait::Unchanged && !hurry && seen_monitor == Some(monitor) {
            // the wait itself was the pause
            return Next::Sleep(Duration::ZERO);
        }
        // windows are listed on both sides of the copy, so one that opens or
        // closes in between is still hidden
        let looked = source.windows().and_then(|before| {
            let grab = source.grab(monitor, pixels)?;
            Ok((before, grab, source.windows()?))
        });
        let (before, grab, after) = match looked {
            Ok(x) => x,
            Err(e) => {
                tracing::debug!("live eyes: {e}");
                self.withhold(EyesState::Paused, "the screen cannot be read");
                return slow;
            }
        };
        let area = Rect { x: grab.area.x, y: grab.area.y, w: grab.area.w, h: grab.area.h };
        let mut screened = screen_windows(&before, area, &self.rules);
        let Screened { front, blank } = screen_windows(&after, area, &self.rules);
        screened.front = screened.front.or(front);
        screened.blank.extend(blank);
        if let Some(why) = screened.front {
            self.withhold(EyesState::Hidden, why.label());
            return slow;
        }
        pixels::blank(pixels, grab.width, grab.height, &screened.blank);
        let picture = kratos_eyes::Bgra { data: pixels, width: grab.width, height: grab.height };
        let Some(grid) = TileGrid::of(picture) else {
            self.withhold(EyesState::Paused, "the screen cannot be read");
            return slow;
        };
        let (verdict, mut meta) = {
            let mut s = self.lock();
            s.next_frame += 1;
            let meta = FrameMeta {
                id: s.next_frame,
                monitor: grab.monitor,
                origin: (grab.area.x, grab.area.y),
                screen: (grab.width, grab.height),
                image: (grab.width, grab.height),
                captured_ms: now,
            };
            let verdict = s.sched.judge(now, &grid);
            s.sample = Some((meta, grid.clone()));
            s.sample_wanted = false;
            s.samples += 1;
            (verdict, meta)
        };
        self.fresh.notify_all();
        let next = match verdict {
            Verdict::Send { long_edge } => match pixels::encode(picture, long_edge, self.cfg.jpeg_quality) {
                Ok(encoded) => {
                    meta.image = (encoded.width, encoded.height);
                    let frame = Arc::new(VideoFrame { id: meta.id, jpeg: encoded.jpeg });
                    let mut s = self.lock();
                    // "don't look" may have arrived while encoding
                    if !s.paused_by_owner {
                        s.book.add(meta, grid.clone());
                        s.sched.sent(now, grid);
                        s.published += 1;
                        for (_, tx) in &s.sessions {
                            tx.send_replace(Some(frame.clone()));
                        }
                    }
                    Next::Sleep(Duration::ZERO)
                }
                Err(e) => {
                    tracing::warn!("live eyes: {e}");
                    slow
                }
            },
            Verdict::Wait(ms) => Next::Sleep(Duration::from_millis(ms.min(500))),
            Verdict::Unchanged if change == Wait::Unknown => slow,
            Verdict::Unchanged => Next::Sleep(Duration::ZERO),
        };
        self.fresh.notify_all();
        if !self.lock().paused_by_owner {
            self.show(EyesState::Seeing, "");
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_eyes::WindowFacts;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

    /// A screen the test paints: one shade, optionally one window on it.
    #[derive(Default)]
    struct World {
        shade: AtomicU8,
        changed: AtomicBool,
        locked: AtomicBool,
        window: Mutex<Option<(String, bool)>>,
        grabs: AtomicU32,
    }

    struct Fake(Arc<World>);

    impl ScreenSource for Fake {
        fn locked(&mut self) -> bool {
            self.0.locked.load(Ordering::SeqCst)
        }
        fn monitor(&mut self, _: &str) -> isize {
            1
        }
        fn wait(&mut self, _: isize, timeout: Duration) -> Wait {
            if self.0.changed.swap(false, Ordering::SeqCst) {
                Wait::Changed
            } else {
                std::thread::sleep(timeout.min(Duration::from_millis(2)));
                Wait::Unchanged
            }
        }
        fn grab(&mut self, monitor: isize, pixels: &mut Vec<u8>) -> Result<Grab, String> {
            self.0.grabs.fetch_add(1, Ordering::SeqCst);
            *pixels = vec![self.0.shade.load(Ordering::SeqCst); 640 * 360 * 4];
            Ok(Grab { area: Area::new(0, 0, 640, 360), monitor, width: 640, height: 360, duplicated: true })
        }
        fn windows(&mut self) -> Result<Vec<Shown>, String> {
            Ok(self
                .0
                .window
                .lock()
                .unwrap()
                .iter()
                .map(|(title, front)| Shown {
                    facts: WindowFacts { exe: "a.exe".into(), title: title.clone(), accessible: String::new() },
                    rect: Rect { x: 0, y: 0, w: 640, h: 360 },
                    opaque: true,
                    foreground: *front,
                })
                .collect())
        }
        fn release(&mut self) {}
    }

    fn eyes_with(world: &Arc<World>, cfg: EyesConfig, halted: Arc<AtomicBool>) -> (Arc<Eyes>, std::sync::mpsc::Receiver<KratosEvent>) {
        let (bus, events) = EventBus::channel();
        let w = world.clone();
        let eyes = Eyes::new(
            cfg,
            bus,
            Box::new(move || halted.load(Ordering::SeqCst).then_some("KRATOS is stopped")),
            Box::new(move || Box::new(Fake(w.clone()))),
            None,
        );
        (eyes, events)
    }

    /// A session without the capture thread, so the test drives `step`.
    fn session(eyes: &Arc<Eyes>) -> LiveEyes {
        eyes.lock().running = true;
        eyes.open_session().expect("enabled")
    }

    fn step(eyes: &Eyes, world: &Arc<World>, now: u64) -> Next {
        eyes.step(&mut Fake(world.clone()), &mut Vec::new(), now)
    }

    #[test]
    fn nothing_is_captured_without_a_session_or_when_switched_off() {
        let world = Arc::new(World::default());
        let (eyes, _) = eyes_with(&world, EyesConfig { enabled: false, ..EyesConfig::default() }, Arc::default());
        assert!(eyes.open_session().is_none());
        assert_eq!(step(&eyes, &world, 10_000), Next::Park);
        assert_eq!(world.grabs.load(Ordering::SeqCst), 0);
        assert_eq!(eyes.resolve(1.0, 1.0), Err(Stale::NoFrame));
        assert_eq!(eyes.after_action(), None);
    }

    #[test]
    fn frames_go_out_on_change_at_most_once_a_second_newest_wins() {
        let world = Arc::new(World::default());
        world.shade.store(10, Ordering::SeqCst);
        let (eyes, _) = eyes_with(&world, EyesConfig::default(), Arc::default());
        let mut live = session(&eyes);
        let now = eyes.now_ms() + 10_000;
        step(&eyes, &world, now);
        let first = live.pending().expect("the opening frame");
        assert_eq!(&first.jpeg[..2], &[0xff, 0xd8]);
        // a change 100 ms later is not even looked at
        world.shade.store(90, Ordering::SeqCst);
        world.changed.store(true, Ordering::SeqCst);
        let grabs = world.grabs.load(Ordering::SeqCst);
        assert!(matches!(step(&eyes, &world, now + 100), Next::Sleep(d) if !d.is_zero()));
        assert_eq!(world.grabs.load(Ordering::SeqCst), grabs);
        assert!(live.pending().is_none());
        // the idle slot reopens: the newest picture goes
        step(&eyes, &world, now + 4_100);
        let second = live.pending().expect("changed screen");
        assert!(second.id > first.id);
        // nothing changes: nothing is sent
        step(&eyes, &world, now + 9_000);
        assert!(live.pending().is_none());
    }

    #[test]
    fn speaking_wants_a_frame_once_per_utterance() {
        let world = Arc::new(World::default());
        let (eyes, _) = eyes_with(&world, EyesConfig::default(), Arc::default());
        let mut live = session(&eyes);
        let now = eyes.now_ms() + 10_000;
        step(&eyes, &world, now);
        live.pending().expect("opening");
        eyes.owner_speaking();
        step(&eyes, &world, now + 1_000);
        assert!(live.pending().is_some(), "same screen, but the owner started speaking");
        eyes.owner_speaking();
        step(&eyes, &world, now + 3_000);
        assert!(live.pending().is_none(), "the same utterance asks once");
    }

    #[test]
    fn dont_look_halt_and_lock_show_nothing() {
        let world = Arc::new(World::default());
        let halted = Arc::new(AtomicBool::new(false));
        let (eyes, events) = eyes_with(&world, EyesConfig::default(), halted.clone());
        let mut live = session(&eyes);
        let mut now = eyes.now_ms() + 10_000;
        for (stop, resume) in [
            (Box::new(|| eyes.heard("Kratos, don't look")) as Box<dyn Fn()>, Box::new(|| eyes.heard("you can look now")) as Box<dyn Fn()>),
            (Box::new(|| halted.store(true, Ordering::SeqCst)), Box::new(|| halted.store(false, Ordering::SeqCst))),
            (Box::new(|| world.locked.store(true, Ordering::SeqCst)), Box::new(|| world.locked.store(false, Ordering::SeqCst))),
        ] {
            stop();
            now += 10_000;
            let grabs = world.grabs.load(Ordering::SeqCst);
            step(&eyes, &world, now);
            assert_eq!(world.grabs.load(Ordering::SeqCst), grabs, "nothing is even read");
            assert!(live.pending().is_none());
            assert_eq!(eyes.view(), EyesState::Paused);
            resume();
            now += 10_000;
            world.shade.fetch_add(40, Ordering::SeqCst);
            world.changed.store(true, Ordering::SeqCst);
            step(&eyes, &world, now);
            assert!(live.pending().is_some());
            assert_eq!(eyes.view(), EyesState::Seeing);
        }
        drop(live);
        assert_eq!(eyes.view(), EyesState::Off);
        assert!(events.try_iter().any(|e| matches!(e, KratosEvent::Eyes { state: EyesState::Off, .. })));
    }

    #[test]
    fn a_private_window_in_front_is_never_sent_and_one_behind_is_black() {
        let world = Arc::new(World::default());
        world.shade.store(200, Ordering::SeqCst);
        *world.window.lock().unwrap() = Some(("My Bank".into(), true));
        let (eyes, _) = eyes_with(&world, EyesConfig::default(), Arc::default());
        let mut live = session(&eyes);
        let now = eyes.now_ms() + 10_000;
        step(&eyes, &world, now);
        assert!(live.pending().is_none());
        assert_eq!(eyes.view(), EyesState::Hidden);
        assert_eq!(eyes.lock().view.1, "a banking page");
        *world.window.lock().unwrap() = Some(("KeePass".into(), false));
        world.changed.store(true, Ordering::SeqCst);
        step(&eyes, &world, now + 5_000);
        let frame = live.pending().expect("sent with the vault blacked out");
        let seen = image::load_from_memory(&frame.jpeg).unwrap().to_luma8();
        assert!(seen.pixels().all(|p| p.0[0] < 8), "the whole area was the vault");
    }

    #[test]
    fn a_click_target_is_refused_once_the_screen_moved_on() {
        let world = Arc::new(World::default());
        world.shade.store(10, Ordering::SeqCst);
        let (eyes, _) = eyes_with(&world, EyesConfig::default(), Arc::default());
        // the real capture thread
        let mut live = eyes.open_session().expect("enabled");
        let wait = Instant::now();
        let frame = loop {
            if let Some(f) = live.pending() {
                break f;
            }
            assert!(wait.elapsed() < Duration::from_secs(10), "no frame");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(eyes.resolve(500.0, 500.0), Err(Stale::NoFrame), "not sent yet");
        live.session.sent(frame.id, Duration::from_millis(1));
        assert_eq!(eyes.resolve(500.0, 500.0), Ok((320, 180)));
        world.shade.store(250, Ordering::SeqCst);
        world.changed.store(true, Ordering::SeqCst);
        assert_eq!(eyes.resolve(500.0, 500.0), Err(Stale::TargetChanged));
        drop(live);
        assert_eq!(eyes.resolve(500.0, 500.0), Err(Stale::NoFrame));
    }

    #[test]
    fn the_first_use_notice_is_said_once() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("eyes-notice.seen");
        let (bus, events) = EventBus::channel();
        let world = Arc::new(World::default());
        let w = world.clone();
        let eyes =
            Eyes::new(EyesConfig::default(), bus, Box::new(|| None), Box::new(move || Box::new(Fake(w.clone()))), Some(marker.clone()));
        drop(session(&eyes));
        drop(session(&eyes));
        let toasts = events.try_iter().filter(|e| matches!(e, KratosEvent::Toast { .. })).count();
        assert_eq!(toasts, 1);
        assert!(marker.exists());
    }

    #[test]
    fn screen_click_runs_one_guarded_click_at_the_point_seen() {
        let world = Arc::new(World::default());
        let (eyes, _) = eyes_with(&world, EyesConfig::default(), Arc::default());
        let mut live = session(&eyes);
        let now = eyes.now_ms();
        step(&eyes, &world, now);
        let frame = live.pending().expect("the opening frame");
        live.session.sent(frame.id, std::time::Duration::ZERO);
        let done = Arc::new(AtomicBool::new(false));
        // stands in for the capture thread while the click checks the screen
        let looking = {
            let (eyes, world, done) = (eyes.clone(), world.clone(), done.clone());
            std::thread::spawn(move || {
                let mut at = now;
                while !done.load(Ordering::SeqCst) {
                    at += 2_000;
                    step(&eyes, &world, at);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            })
        };
        let mut calls = Vec::new();
        let args = serde_json::json!({ "x": 500, "y": 500, "label": "Send", "double": true });
        let out = crate::seeing::screen_click(&eyes, &args, |name, call| {
            calls.push((name.to_string(), call.clone()));
            serde_json::json!({ "ok": true })
        });
        done.store(true, Ordering::SeqCst);
        looking.join().unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "capability");
        assert_eq!(calls[0].1["id"], "desktop_control");
        assert_eq!(calls[0].1["args"]["op"], "double_click");
        assert_eq!(calls[0].1["args"]["target"], "Send", "the gate judges the label");
        assert!(calls[0].1["args"]["x"].is_i64() && calls[0].1["args"]["y"].is_i64());
    }
}
