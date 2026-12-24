//! Moment effects: small, short-lived cues that mark what KRATOS is doing.
//!
//! | moment     | trigger                                   | where            |
//! |------------|-------------------------------------------|------------------|
//! | listening  | mode Listening / voice capture             | edge nearest orb |
//! | thinking   | mode Thinking                              | ring on the orb  |
//! | executing  | [`KratosEvent::AgentPointer`]              | orb → target     |
//! | done       | a run that executed ends cleanly (not stopped, not denied), success toast | orb burst + chip |
//! | error      | error feed line, failed result, critical toast | orb monitor edges |
//! | approval   | [`KratosEvent::Confirm`] pending           | orb ring + corner |
//! | drawing    | first show-then-do mark ([`KratosEvent::Overlay`]) | orb → mark  |
//! | halt       | hard stop (`Halted`, mode Halted, the gate) | every monitor's border, dimmed orb |
//! | autopilot  | [`MomentsOverlay::set_autopilot_indicator`] | corner badge     |
//! | watching   | busy ≥ [`LONG_TASK_SECS`], or [`MomentsOverlay::set_watching_indicator`] | dot on the orb |
//!
//! Every effect is painted on the CPU into a small click-through, capture-excluded
//! layered window ([`crate::platform::LayeredOverlay`], the ghost cursor's
//! window): a ring box around the orb, thin strips along screen edges, a corner
//! square, a moving box around a travelling beam — never a full-screen surface.
//! Frames are paced per effect (60 fps while something moves, 30 fps for
//! voice-driven glows and shimmer, 20 fps for breathing) and a frame whose
//! picture did not change is not repainted; settled effects (halt border,
//! corner glow, badge) stay on screen as one static bitmap. With nothing to show
//! [`MomentsOverlay::tick`] asks for no frames at all.
//!
//! While halted every other effect stops at once and stays off until `Resumed`.
//! "Reduce motion" (or Windows' animation effects off, or HUD animations off)
//! keeps the glows steady, drops the travelling beams and the burst expansion.
//!
//! [`Moments`] (event → effect state) and the painters are pure and unit-tested
//! on every OS; only [`Layer`] touches a window.

use super::ghost::Monitor;
use super::wakefx::{clamp01, ease_in_out_cubic, ease_out_cubic, spring};
use kratos_core::moments::{MomentKind, MomentToggles};
use kratos_core::{AssistantMode, FeedKind, KratosEvent, OverlayShape, ToastLevel};
use std::f32::consts::{PI, TAU};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

/// The badge's text sprite: accent it was made for, scale, BGRA pixels, width, height.
type LabelSprite = ([f32; 3], f32, Vec<u8>, u32, u32);

/// Energy line from the orb to an action target (s).
pub const BEAM_SECS: f32 = 0.42;
/// Ink sweep from the orb toward the first mark (s).
pub const INK_SECS: f32 = 0.62;
/// Done ring burst (s).
pub const BURST_SECS: f32 = 0.75;
/// The check chip stays this long, fade included (s).
pub const CHIP_SECS: f32 = 1.6;
/// Error edge flash (s).
pub const ERROR_SECS: f32 = 0.25;
/// Hard stop border snap, then the border holds still (s).
pub const HALT_SNAP_SECS: f32 = 0.4;
/// Halt visuals fade out after `Resumed` (s).
pub const RESUME_FADE_SECS: f32 = 0.3;
/// Ambient effects fade in / out (s).
pub const FADE_IN_SECS: f32 = 0.18;
pub const FADE_OUT_SECS: f32 = 0.32;
/// A run busy this long counts as a long task (the breathing dot).
pub const LONG_TASK_SECS: f32 = 20.0;
/// Bursts and flashes closer together than this play once.
const DONE_GAP: f32 = 1.2;
const ERROR_GAP: f32 = 0.6;
/// A new action target this close to the running beam's does not restart it (px).
const BEAM_SAME_PX: f32 = 24.0;
/// Frame pacing: moving effects, voice glow / shimmer / pulse, breathing.
pub const FAST: f32 = 1.0 / 60.0;
pub const MEDIUM: f32 = 1.0 / 30.0;
pub const SLOW: f32 = 1.0 / 20.0;
/// Steady halt border intensity after the snap.
const HALT_HOLD: f32 = 0.62;
/// Show-then-do marks leave the screen after this long (`ghost::marks::HOLD_SECS`).
const MARKS_HOLD_SECS: f32 = 45.0;
/// The effect clock is an f32: past this it starts again near zero, so motion
/// stays smooth after weeks of uptime. Whole periods of the shimmer (1.6 s), the
/// approval pulse (1.2 s) and the breathing dot (3.2 s), so none of them jumps.
const REBASE_SECS: u64 = 3600;
/// How often the monitor layout is re-read while something is on screen.
const LAYOUT_CHECK: Duration = Duration::from_secs(3);

const RED: [f32; 3] = [1.0, 0.24, 0.2];
const AMBER: [f32; 3] = [1.0, 0.7, 0.2];
const WHITE: [f32; 3] = [1.0, 1.0, 1.0];

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeamKind {
    /// Executing: a crisp energy line to the action target.
    Energy,
    /// Drawing start: a tapered, curved ink stroke toward the first mark.
    Ink,
}

impl BeamKind {
    pub fn secs(self) -> f32 {
        match self {
            Self::Energy => BEAM_SECS,
            Self::Ink => INK_SECS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beam {
    pub kind: BeamKind,
    pub to: [f32; 2],
    pub start: f32,
}

/// An ambient level that fades toward its target.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Fade {
    value: f32,
    target: f32,
}

impl Fade {
    fn step(&mut self, dt: f32) {
        let rate = if self.target > self.value { 1.0 / FADE_IN_SECS } else { 1.0 / FADE_OUT_SECS };
        let d = self.target - self.value;
        let stepv = rate * dt.max(0.0);
        self.value = if d.abs() <= stepv { self.target } else { self.value + stepv * d.signum() };
    }

    fn settled(&self) -> bool {
        self.value == self.target
    }

    fn kill(&mut self) {
        *self = Self::default();
    }
}

/// The ambient (held) effects, in [`Moments::fades`] order.
const AMBIENT: [MomentKind; 5] =
    [MomentKind::Listening, MomentKind::Thinking, MomentKind::Approval, MomentKind::Autopilot, MomentKind::Watching];

fn ambient_index(kind: MomentKind) -> Option<usize> {
    AMBIENT.iter().position(|k| *k == kind)
}

/// What the HUD state says every frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Live {
    pub mode: AssistantMode,
    /// The microphone is open (mode Listening or a voice capture).
    pub listening: bool,
    /// Hard stop: mode Halted or the safety gate stopped.
    pub halted: bool,
}

/// Event → effect state (pure; time `t` in seconds on any monotonic clock).
#[derive(Clone, Debug)]
pub struct Moments {
    toggles: MomentToggles,
    reduced: bool,
    live: Live,
    /// When the current hard stop started (border snap).
    halt_at: Option<f32>,
    /// When the last hard stop ended (halt visuals fade out).
    resume_at: Option<f32>,
    /// Busy (Thinking / Executing) since; the run executed something; it failed.
    busy_since: Option<f32>,
    run_executed: bool,
    run_error: bool,
    approval: bool,
    autopilot: bool,
    watching: bool,
    burst_at: Option<f32>,
    error_at: Option<f32>,
    beam: Option<Beam>,
    /// Marks are on screen until then (they fade by themselves, without an event).
    marks_until: Option<f32>,
    fades: [Fade; AMBIENT.len()],
    /// Smoothed microphone level.
    level: f32,
    last_step: Option<f32>,
}

impl Default for Moments {
    fn default() -> Self {
        Self::new()
    }
}

impl Moments {
    pub fn new() -> Self {
        Self {
            toggles: MomentToggles::default(),
            reduced: false,
            live: Live { mode: AssistantMode::Idle, listening: false, halted: false },
            halt_at: None,
            resume_at: None,
            busy_since: None,
            run_executed: false,
            run_error: false,
            approval: false,
            autopilot: false,
            watching: false,
            burst_at: None,
            error_at: None,
            beam: None,
            marks_until: None,
            fades: [Fade::default(); AMBIENT.len()],
            level: 0.0,
            last_step: None,
        }
    }

    pub fn allows(&self, kind: MomentKind) -> bool {
        self.toggles.allows(kind)
    }

    /// New switches: an effect switched off stops at once.
    pub fn set_toggles(&mut self, toggles: MomentToggles) {
        if toggles == self.toggles {
            return;
        }
        self.toggles = toggles;
        for (i, kind) in AMBIENT.iter().enumerate() {
            if !toggles.allows(*kind) {
                self.fades[i].kill();
            }
        }
        if !toggles.allows(MomentKind::Done) {
            self.burst_at = None;
        }
        if !toggles.allows(MomentKind::Error) {
            self.error_at = None;
        }
        if self.beam.is_some_and(|b| !toggles.allows(Self::beam_kind(b.kind))) {
            self.beam = None;
        }
    }

    fn beam_kind(kind: BeamKind) -> MomentKind {
        match kind {
            BeamKind::Energy => MomentKind::Executing,
            BeamKind::Ink => MomentKind::Drawing,
        }
    }

    pub fn set_reduced(&mut self, reduced: bool) {
        self.reduced = reduced;
        if reduced {
            self.beam = None;
        }
    }

    pub fn autopilot_on(&self) -> bool {
        self.autopilot
    }

    pub fn set_autopilot(&mut self, on: bool) {
        self.autopilot = on;
    }

    pub fn set_watching(&mut self, on: bool) {
        self.watching = on;
    }

    #[cfg(test)]
    pub fn halted(&self) -> bool {
        self.live.halted
    }

    /// Mirror the HUD's mode, microphone and hard stop. Returns true when anything changed.
    pub fn sync(&mut self, live: Live, t: f32) -> bool {
        if live == self.live {
            return false;
        }
        if live.halted != self.live.halted {
            self.set_halted(live.halted, t);
        }
        if live.mode != self.live.mode {
            self.set_mode(live.mode, t);
        }
        self.live.listening = live.listening;
        true
    }

    fn set_halted(&mut self, halted: bool, t: f32) {
        if halted == self.live.halted {
            return;
        }
        self.live.halted = halted;
        if halted {
            self.halt_at = Some(t);
            self.resume_at = None;
            // everything else stops at once
            self.burst_at = None;
            self.error_at = None;
            self.beam = None;
            self.busy_since = None;
            // a hard stop takes the marks down too
            self.marks_until = None;
            for f in self.fades.iter_mut() {
                f.kill();
            }
        } else {
            self.resume_at = Some(t);
        }
    }

    fn set_mode(&mut self, mode: AssistantMode, t: f32) {
        let busy = |m: AssistantMode| matches!(m, AssistantMode::Thinking | AssistantMode::Executing);
        let was = self.live.mode;
        self.live.mode = mode;
        if mode == AssistantMode::Halted {
            self.set_halted(true, t);
            return;
        }
        if self.live.halted {
            // runs and bursts are not tracked across a hard stop
            self.busy_since = None;
            return;
        }
        if busy(mode) && !busy(was) {
            self.busy_since = Some(t);
            self.run_executed = false;
            self.run_error = false;
        }
        if mode == AssistantMode::Executing {
            self.run_executed = true;
        }
        if busy(was) && !busy(mode) {
            if self.run_executed && !self.run_error {
                self.done(t);
            }
            self.busy_since = None;
        }
    }

    fn done(&mut self, t: f32) {
        if self.live.halted || !self.allows(MomentKind::Done) {
            return;
        }
        if self.burst_at.is_some_and(|b| t - b < DONE_GAP) {
            return;
        }
        self.burst_at = Some(t);
    }

    fn error(&mut self, t: f32) {
        self.run_error = true;
        if self.live.halted || !self.allows(MomentKind::Error) {
            return;
        }
        if self.error_at.is_some_and(|e| t - e < ERROR_GAP) {
            return;
        }
        self.error_at = Some(t);
    }

    /// Marks were put up at `t` for `hold` seconds: the first one gets the ink
    /// sweep, later ones only while none is standing.
    fn marks_shown(&mut self, first: &OverlayShape, t: f32, hold: f32) {
        if self.marks_until.is_none_or(|until| t >= until) {
            self.start_beam(BeamKind::Ink, mark_point(first), t);
        }
        self.marks_until = Some(self.marks_until.unwrap_or(t).max(t + hold));
    }

    /// Move every stored time back by `secs`: the clock restarts `secs` later.
    fn rebase(&mut self, secs: f32) {
        let times = [
            &mut self.halt_at,
            &mut self.resume_at,
            &mut self.busy_since,
            &mut self.burst_at,
            &mut self.error_at,
            &mut self.marks_until,
            &mut self.last_step,
        ];
        for t in times.into_iter().flatten() {
            *t -= secs;
        }
        if let Some(b) = self.beam.as_mut() {
            b.start -= secs;
        }
    }

    fn start_beam(&mut self, kind: BeamKind, to: [f32; 2], t: f32) {
        if self.live.halted || self.reduced || !self.allows(Self::beam_kind(kind)) {
            return;
        }
        if let Some(b) = self.beam {
            let near = ((b.to[0] - to[0]).powi(2) + (b.to[1] - to[1]).powi(2)).sqrt() < BEAM_SAME_PX;
            if b.kind == kind && near && t - b.start < kind.secs() {
                return;
            }
        }
        self.beam = Some(Beam { kind, to, start: t });
    }

    /// One event from the bus. Returns true when it started or changed an effect.
    pub fn observe(&mut self, event: &KratosEvent, t: f32) -> bool {
        match event {
            KratosEvent::Mode { mode } => {
                let mut live = self.live;
                live.mode = *mode;
                if *mode == AssistantMode::Halted {
                    live.halted = true;
                }
                let changed = self.sync(live, t);
                if *mode == AssistantMode::Executing && !self.live.halted {
                    // also when the mode already was Executing: an approved action
                    // starts from the Executing that its waiting card held
                    self.run_executed = true;
                }
                changed
            }
            KratosEvent::Halted { .. } => {
                self.set_halted(true, t);
                true
            }
            KratosEvent::Resumed => {
                self.set_halted(false, t);
                true
            }
            KratosEvent::Confirm { pending } => {
                if pending.is_none() && self.approval {
                    // answered, expired or withdrawn: only an action that really
                    // starts after this counts as done
                    self.run_executed = false;
                }
                self.approval = pending.is_some();
                true
            }
            KratosEvent::Feed { entry } => {
                let failed = entry.kind == FeedKind::Error || (entry.kind == FeedKind::Result && entry.ok == Some(false));
                if failed {
                    self.error(t);
                }
                if entry.kind == FeedKind::Safety && entry.title == "STOP" {
                    // the owner stopped the run: nothing to celebrate
                    self.run_executed = false;
                }
                failed
            }
            KratosEvent::Toast { level: ToastLevel::Critical, .. } => {
                self.error(t);
                true
            }
            KratosEvent::Toast { level: ToastLevel::Success, .. } => {
                self.done(t);
                true
            }
            KratosEvent::AgentPointer { x, y, .. } => {
                self.start_beam(BeamKind::Energy, [*x as f32, *y as f32], t);
                true
            }
            KratosEvent::Overlay { shapes } => {
                let marks = kratos_core::types::visible_marks(shapes.clone());
                if marks.is_empty() || cleared(shapes) {
                    self.marks_until = None;
                }
                if let Some(first) = marks.first() {
                    self.marks_shown(first, t, MARKS_HOLD_SECS);
                }
                true
            }
            // an explicit drawing (not KRATOS's own click marks, which the
            // energy line already covers) sweeps ink from the orb once
            KratosEvent::Draw { shapes, auto, hold_secs } => {
                let marks = kratos_core::types::visible_marks(shapes.clone());
                if cleared(shapes) {
                    self.marks_until = None;
                }
                if let Some(first) = marks.first().filter(|_| !*auto) {
                    let hold = if hold_secs.is_finite() && *hold_secs > 0.0 { *hold_secs } else { kratos_core::ink::DRAW_HOLD_SECS };
                    self.marks_shown(first, t, hold);
                }
                true
            }
            _ => false,
        }
    }

    fn ambient_target(&self, kind: MomentKind, t: f32) -> bool {
        if self.live.halted || !self.allows(kind) {
            return false;
        }
        match kind {
            MomentKind::Listening => self.live.listening,
            MomentKind::Thinking => self.live.mode == AssistantMode::Thinking,
            MomentKind::Approval => self.approval,
            MomentKind::Autopilot => self.autopilot,
            MomentKind::Watching => self.watching || self.busy_since.is_some_and(|b| t - b >= LONG_TASK_SECS),
            _ => false,
        }
    }

    /// Advance fades and expire finished effects; `level` = microphone level 0..1.
    pub fn step(&mut self, t: f32, level: f32) {
        // a long gap means the loop slept while idle: count it as one frame
        let dt = self.last_step.map(|l| (t - l).clamp(0.0, 0.05)).unwrap_or(0.0);
        self.last_step = Some(t);
        for (i, kind) in AMBIENT.iter().enumerate() {
            self.fades[i].target = if self.ambient_target(*kind, t) { 1.0 } else { 0.0 };
            self.fades[i].step(dt);
        }
        let level = clamp01(level);
        let k = if level > self.level { 18.0 } else { 6.0 };
        self.level += (level - self.level) * (1.0 - (-k * dt).exp());
        if self.level < 1e-3 && level == 0.0 {
            self.level = 0.0;
        }
        if self.burst_at.is_some_and(|b| t - b >= CHIP_SECS.max(BURST_SECS)) {
            self.burst_at = None;
        }
        if self.error_at.is_some_and(|e| t - e >= ERROR_SECS) {
            self.error_at = None;
        }
        if self.beam.is_some_and(|b| t - b.start >= b.kind.secs()) {
            self.beam = None;
        }
        if self.resume_at.is_some_and(|r| t - r >= RESUME_FADE_SECS) {
            self.resume_at = None;
            self.halt_at = None;
        }
    }

    fn fade(&self, kind: MomentKind) -> f32 {
        ambient_index(kind).map(|i| self.fades[i].value).unwrap_or(0.0)
    }

    /// What is visible at `t` (call after [`Self::step`]).
    pub fn scene(&self, t: f32) -> Scene {
        let mut s = Scene::default();
        let motion = !self.reduced;
        // halt visuals (shown only with their switch; the suppression above holds regardless)
        if self.allows(MomentKind::Halt) {
            if let Some(h) = self.halt_at {
                let age = (t - h).max(0.0);
                let snap = if motion {
                    // snaps in on a spring (slight overshoot), then settles to the steady hold
                    let peak = spring(clamp01(age / 0.12));
                    let settle = ease_out_cubic(clamp01((age - 0.12) / (HALT_SNAP_SECS - 0.12)));
                    peak + (HALT_HOLD - peak) * settle
                } else {
                    HALT_HOLD * clamp01(age / 0.12)
                };
                let out = self.resume_at.map(|r| 1.0 - clamp01((t - r) / RESUME_FADE_SECS)).unwrap_or(1.0);
                s.halt = clamp01(snap) * out;
                s.dim = clamp01(age / 0.15) * out;
            }
        }
        if self.live.halted {
            return s;
        }
        s.listening = self.fade(MomentKind::Listening) * if motion { 0.4 + 0.6 * self.level } else { 0.75 };
        s.thinking = self.fade(MomentKind::Thinking);
        s.thinking_phase = if motion { (t / 1.6).fract() } else { 0.125 };
        s.approval = self.fade(MomentKind::Approval);
        s.approval_pulse = if motion { 0.5 - 0.5 * (TAU * t / 1.2).cos() } else { 0.5 };
        s.autopilot = self.fade(MomentKind::Autopilot);
        let breath = if motion { 0.5 - 0.5 * (TAU * t / 3.2).cos() } else { 0.7 };
        s.watching = self.fade(MomentKind::Watching) * (0.35 + 0.65 * breath);
        if let Some(b) = self.burst_at {
            let age = (t - b).max(0.0);
            s.burst = (age < BURST_SECS).then(|| age / BURST_SECS);
            s.burst_motion = motion;
            let pop = if motion { spring(clamp01(age / 0.35)) } else { 1.0 };
            let alpha = clamp01(age / 0.1) * clamp01((CHIP_SECS - age) / 0.3);
            s.chip = alpha;
            s.chip_scale = 0.6 + 0.4 * pop;
        }
        if let Some(e) = self.error_at {
            let age = (t - e).max(0.0);
            // fast rise, smooth decay
            s.error = clamp01(age / 0.04) * (1.0 - ease_out_cubic(clamp01((age - 0.04) / (ERROR_SECS - 0.04)))).max(0.0);
        }
        if let Some(b) = self.beam {
            s.beam = Some((b.kind, b.to, clamp01((t - b.start) / b.kind.secs())));
        }
        s
    }

    /// Seconds until the next frame, `None` when nothing moves (a settled
    /// picture stays on screen without frames).
    pub fn pace(&self, t: f32) -> Option<f32> {
        let moving = self.burst_at.is_some()
            || self.error_at.is_some()
            || self.beam.is_some()
            || self.resume_at.is_some()
            || self.halt_at.is_some_and(|h| t - h < HALT_SNAP_SECS)
            || self.fades.iter().any(|f| !f.settled());
        if moving {
            return Some(FAST);
        }
        if self.live.halted {
            return None;
        }
        let shown = |k: MomentKind| self.fade(k) > 0.0;
        let mut pace: Option<f32> = None;
        let mut want = |p: f32| pace = Some(pace.map_or(p, |q: f32| q.min(p)));
        if !self.reduced {
            if shown(MomentKind::Listening) || shown(MomentKind::Thinking) || shown(MomentKind::Approval) {
                want(MEDIUM);
            }
            if shown(MomentKind::Watching) {
                want(SLOW);
            }
        }
        // the long-task dot needs a wake-up when the run crosses the line
        if let Some(b) = self.busy_since {
            let left = b + LONG_TASK_SECS - t;
            if left > 0.0 && self.allows(MomentKind::Watching) {
                want(left);
            }
        }
        pace
    }

    /// Nothing visible, nothing scheduled and no held effect waiting to fade in.
    pub fn idle(&self, t: f32) -> bool {
        self.pace(t).is_none() && self.scene(t).is_empty() && !AMBIENT.iter().any(|k| self.ambient_target(*k, t))
    }
}

/// The list wipes what was on screen before it.
fn cleared(shapes: &[OverlayShape]) -> bool {
    shapes.iter().any(|s| matches!(s, OverlayShape::Clear))
}

/// Where the ink goes for a mark: its centre, or an arrow's head.
pub fn mark_point(shape: &OverlayShape) -> [f32; 2] {
    let [x, y] = shape.anchor();
    [x as f32, y as f32]
}

/// Everything visible at one instant (intensities 0..1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scene {
    pub listening: f32,
    pub thinking: f32,
    /// Shimmer highlight angle as a fraction of a turn.
    pub thinking_phase: f32,
    pub approval: f32,
    pub approval_pulse: f32,
    pub autopilot: f32,
    /// Breathing dot (already modulated).
    pub watching: f32,
    /// Done ring burst progress.
    pub burst: Option<f32>,
    pub burst_motion: bool,
    pub chip: f32,
    pub chip_scale: f32,
    pub error: f32,
    pub halt: f32,
    pub dim: f32,
    pub beam: Option<(BeamKind, [f32; 2], f32)>,
}

impl Scene {
    pub fn is_empty(&self) -> bool {
        self.orb_empty() && self.edges_empty() && self.approval <= 0.0 && self.autopilot <= 0.0 && self.beam.is_none()
    }

    fn orb_empty(&self) -> bool {
        self.thinking <= 0.0 && self.approval <= 0.0 && self.watching <= 0.0 && self.burst.is_none() && self.chip <= 0.0 && self.dim <= 0.0
    }

    fn edges_empty(&self) -> bool {
        self.listening <= 0.0 && self.error <= 0.0 && self.halt <= 0.0
    }
}

// ---------------------------------------------------------------------------
// Geometry (physical virtual-desktop px)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Top, Side::Bottom, Side::Left, Side::Right];
}

/// The monitor edge nearest `p`.
pub fn nearest_side(rect: [i32; 4], p: [f32; 2]) -> Side {
    let d = [
        (Side::Top, p[1] - rect[1] as f32),
        (Side::Bottom, rect[3] as f32 - p[1]),
        (Side::Left, p[0] - rect[0] as f32),
        (Side::Right, rect[2] as f32 - p[0]),
    ];
    d.iter().min_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|d| d.0).unwrap_or(Side::Bottom)
}

/// The strip of `thickness` px along one side of a monitor. Top and bottom
/// span the full width; left and right fit between them (no overlap).
pub fn strip(rect: [i32; 4], side: Side, thickness: i32) -> Option<[i32; 4]> {
    let w = rect[2] - rect[0];
    let h = rect[3] - rect[1];
    let t = thickness.clamp(1, (w.min(h) / 2).max(1));
    let r = match side {
        Side::Top => [rect[0], rect[1], rect[2], rect[1] + t],
        Side::Bottom => [rect[0], rect[3] - t, rect[2], rect[3]],
        Side::Left => [rect[0], rect[1] + t, rect[0] + t, rect[3] - t],
        Side::Right => [rect[2] - t, rect[1] + t, rect[2], rect[3] - t],
    };
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

/// The corner of `rect` nearest `p`: `(x at the left?, y at the top?)`.
pub fn nearest_corner(rect: [i32; 4], p: [f32; 2]) -> (bool, bool) {
    let left = p[0] - rect[0] as f32 <= rect[2] as f32 - p[0];
    let top = p[1] - rect[1] as f32 <= rect[3] as f32 - p[1];
    (left, top)
}

/// Where the autopilot badge sits: the orb's side, the other end vertically
/// (orb bottom-right → badge top-right), so it never sits under the orb.
pub fn badge_corner(rect: [i32; 4], p: [f32; 2]) -> (bool, bool) {
    let (left, top) = nearest_corner(rect, p);
    (left, !top)
}

/// A `side × side` square in that corner of `rect`.
pub fn corner_box(rect: [i32; 4], corner: (bool, bool), side: i32) -> [i32; 4] {
    let side = side.clamp(1, (rect[2] - rect[0]).min(rect[3] - rect[1]).max(1));
    let x = if corner.0 { rect[0] } else { rect[2] - side };
    let y = if corner.1 { rect[1] } else { rect[3] - side };
    [x, y, x + side, y + side]
}

/// A box of half-size `half` around `c`, clipped to `bounds`.
pub fn box_around(c: [f32; 2], half: f32, bounds: [i32; 4]) -> Option<[i32; 4]> {
    let h = half.max(1.0);
    let r = [(c[0] - h).floor() as i32, (c[1] - h).floor() as i32, (c[0] + h).ceil() as i32, (c[1] + h).ceil() as i32];
    super::ghost::intersect(r, bounds)
}

/// Orb geometry and the monitors around it.
#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
    /// Orb centre (virtual px) and radius (px); `visible` = the orb is on screen.
    pub center: [f32; 2],
    pub radius: f32,
    pub visible: bool,
    /// The orb's monitor.
    pub home: Monitor,
    pub monitors: Vec<Monitor>,
    pub desktop: [i32; 4],
}

impl Stage {
    /// `orb` = the visible orb (`None` = hidden: effects anchor on `fallback`,
    /// else the first monitor's bottom-right corner).
    pub fn new(orb: Option<([i32; 2], f32)>, fallback: Option<[f32; 2]>, monitors: &[Monitor]) -> Self {
        let first = monitors.first().map(|m| m.rect).unwrap_or([0, 0, 1920, 1080]);
        let (center, radius, visible) = match orb {
            Some((c, r)) => ([c[0] as f32, c[1] as f32], r.max(8.0), true),
            None => (fallback.unwrap_or([first[2] as f32 - 90.0, first[3] as f32 - 90.0]), 48.0, false),
        };
        let home = super::ghost::monitor_for(monitors, [center[0].round() as i32, center[1].round() as i32]);
        let mons = if monitors.is_empty() { vec![home] } else { monitors.to_vec() };
        let desktop = super::ghost::desktop_bounds(&mons, home.rect);
        Self { center, radius, visible, home, monitors: mons, desktop }
    }

    pub fn scale(&self) -> f32 {
        self.home.scale
    }

    /// Half-size of the box around the orb that holds every orb effect.
    pub fn orb_half(&self) -> f32 {
        self.radius * 2.25 + 24.0 * self.scale()
    }

    /// The point on the orb rim facing `to`.
    pub fn rim_toward(&self, to: [f32; 2]) -> [f32; 2] {
        let d = [to[0] - self.center[0], to[1] - self.center[1]];
        let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
        if len < 1.0 {
            return self.center;
        }
        let r = (self.radius * 1.05).min(len);
        [self.center[0] + d[0] / len * r, self.center[1] + d[1] / len * r]
    }

    /// The chip goes on the roomier vertical side of the orb: +1 below, −1 above.
    pub fn chip_side(&self) -> f32 {
        let m = self.home.rect;
        if self.center[1] - m[1] as f32 > m[3] as f32 - self.center[1] {
            -1.0
        } else {
            1.0
        }
    }
}

// ---------------------------------------------------------------------------
// Raster: premultiplied sRGB, painted on the CPU
// ---------------------------------------------------------------------------

/// Premultiplied sRGB RGBA in f32 (glows are blended in display space, which
/// keeps soft falloffs soft and needs no gamma conversion per frame).
pub struct Raster {
    pub w: u32,
    pub h: u32,
    px: Vec<[f32; 4]>,
}

impl Raster {
    pub fn new(w: u32, h: u32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        Self { w, h, px: vec![[0.0; 4]; (w * h) as usize] }
    }

    #[inline]
    fn over(&mut self, x: i32, y: i32, c: [f32; 3], a: f32) {
        if a <= 0.0 || x < 0 || y < 0 || x as u32 >= self.w || y as u32 >= self.h {
            return;
        }
        let a = a.min(1.0);
        let p = &mut self.px[(y as u32 * self.w + x as u32) as usize];
        let k = 1.0 - a;
        p[0] = c[0] * a + p[0] * k;
        p[1] = c[1] * a + p[1] * k;
        p[2] = c[2] * a + p[2] * k;
        p[3] = a + p[3] * k;
    }

    fn clip(&self, b: [f32; 4]) -> (i32, i32, i32, i32) {
        let x0 = b[0].floor().max(0.0) as i32;
        let y0 = b[1].floor().max(0.0) as i32;
        let x1 = (b[2].ceil() as i32).min(self.w as i32);
        let y1 = (b[3].ceil() as i32).min(self.h as i32);
        (x0, y0, x1, y1)
    }

    /// Paints `color` with per-pixel alpha `alpha(x, y)` (pixel centres) inside `bounds`.
    pub fn paint(&mut self, bounds: [f32; 4], color: [f32; 3], alpha: impl Fn(f32, f32) -> f32) {
        let (x0, y0, x1, y1) = self.clip(bounds);
        for y in y0..y1 {
            for x in x0..x1 {
                let a = alpha(x as f32 + 0.5, y as f32 + 0.5);
                if a > 0.002 {
                    self.over(x, y, color, a);
                }
            }
        }
    }

    /// Anti-aliased fill of a signed distance field.
    pub fn fill(&mut self, bounds: [f32; 4], color: [f32; 3], alpha: f32, dist: impl Fn(f32, f32) -> f32) {
        if alpha <= 0.0 {
            return;
        }
        self.paint(bounds, color, |x, y| (0.5 - dist(x, y)).clamp(0.0, 1.0) * alpha);
    }

    /// Soft glow around a shape (full inside, exponential outside).
    pub fn glow(&mut self, bounds: [f32; 4], color: [f32; 3], alpha: f32, sigma: f32, dist: impl Fn(f32, f32) -> f32) {
        if alpha <= 0.0 {
            return;
        }
        let inv = 1.0 / sigma.max(0.1);
        self.paint(bounds, color, |x, y| {
            let d = dist(x, y);
            if d <= 0.0 {
                alpha
            } else {
                (-d * inv).exp() * alpha
            }
        });
    }

    /// Composite premultiplied BGRA8 (`w × h`) with its top-left at `(ox, oy)`.
    pub fn stamp(&mut self, bgra: &[u8], w: u32, h: u32, ox: i32, oy: i32, alpha: f32) {
        if alpha <= 0.0 || bgra.len() != (w * h * 4) as usize {
            return;
        }
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let (dx, dy) = (ox + x, oy + y);
                if dx < 0 || dy < 0 || dx as u32 >= self.w || dy as u32 >= self.h {
                    continue;
                }
                let i = ((y as u32 * w + x as u32) * 4) as usize;
                let sa = f32::from(bgra[i + 3]) / 255.0 * alpha;
                if sa <= 0.002 {
                    continue;
                }
                let s =
                    [f32::from(bgra[i + 2]) / 255.0 * alpha, f32::from(bgra[i + 1]) / 255.0 * alpha, f32::from(bgra[i]) / 255.0 * alpha];
                let p = &mut self.px[(dy as u32 * self.w + dx as u32) as usize];
                let k = 1.0 - sa.min(1.0);
                p[0] = s[0] + p[0] * k;
                p[1] = s[1] + p[1] * k;
                p[2] = s[2] + p[2] * k;
                p[3] = sa + p[3] * k;
            }
        }
    }

    #[cfg(test)]
    pub fn alpha(&self, x: u32, y: u32) -> f32 {
        self.px.get((y * self.w + x) as usize).map(|p| p[3]).unwrap_or(0.0)
    }

    pub fn is_blank(&self) -> bool {
        self.px.iter().all(|p| p[3] < 1.0 / 255.0)
    }

    /// Premultiplied BGRA8 rows, top-down: what `UpdateLayeredWindow` takes.
    pub fn to_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            if a < 1.0 / 512.0 {
                out.extend([0, 0, 0, 0]);
                continue;
            }
            let enc = |v: f32| (v.clamp(0.0, a) * 255.0).round() as u8;
            out.extend([enc(p[2]), enc(p[1]), enc(p[0]), (a * 255.0).round() as u8]);
        }
        out
    }
}

fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> (f32, f32) {
    let pa = [p[0] - a[0], p[1] - a[1]];
    let ba = [b[0] - a[0], b[1] - a[1]];
    let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / (ba[0] * ba[0] + ba[1] * ba[1]).max(1e-6)).clamp(0.0, 1.0);
    (((pa[0] - ba[0] * h).powi(2) + (pa[1] - ba[1] * h).powi(2)).sqrt(), h)
}

fn round_box(p: [f32; 2], r: [f32; 4], radius: f32) -> f32 {
    let c = [(r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5];
    let h = [(r[2] - r[0]) * 0.5, (r[3] - r[1]) * 0.5];
    let q = [(p[0] - c[0]).abs() - h[0] + radius, (p[1] - c[1]).abs() - h[1] + radius];
    (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt() + q[0].max(q[1]).min(0.0) - radius
}

/// A thin luminous ring: crisp line (`width`), soft glow, and an angular
/// highlight `hi(θ)` 0..1 that whitens and brightens the line (specular sheen).
#[allow(clippy::too_many_arguments)]
fn ring(r: &mut Raster, c: [f32; 2], radius: f32, width: f32, color: [f32; 3], alpha: f32, glow_sigma: f32, hi: impl Fn(f32) -> f32) {
    if alpha <= 0.0 {
        return;
    }
    let reach = width + glow_sigma * 4.0 + 2.0;
    let b = [c[0] - radius - reach, c[1] - radius - reach, c[0] + radius + reach, c[1] + radius + reach];
    let (x0, y0, x1, y1) = r.clip(b);
    let inv = 1.0 / glow_sigma.max(0.1);
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - c[0];
            let dy = y as f32 + 0.5 - c[1];
            let d = ((dx * dx + dy * dy).sqrt() - radius).abs();
            if d > reach {
                continue;
            }
            let h = hi(dy.atan2(dx));
            let g = (-d * inv).exp() * 0.32 * (0.45 + 0.55 * h);
            let line = (0.5 - (d - width * 0.5)).clamp(0.0, 1.0) * (0.55 + 0.45 * h);
            r.over(x, y, color, g * alpha);
            if line > 0.0 {
                r.over(x, y, mix(color, WHITE, 0.25 + 0.6 * h), line * alpha);
            }
        }
    }
}

/// A stroke through `pts` whose width and alpha vary per point: max coverage
/// per pixel (no seams where segments meet), glow under a crisp core.
fn stroke(r: &mut Raster, pts: &[[f32; 2]], widths: &[f32], alphas: &[f32], color: [f32; 3], glow_sigma: f32) {
    if pts.len() < 2 || widths.len() != pts.len() || alphas.len() != pts.len() {
        return;
    }
    let n = (r.w * r.h) as usize;
    let mut core = vec![0.0f32; n];
    let mut halo = vec![0.0f32; n];
    let inv = 1.0 / glow_sigma.max(0.1);
    for i in 0..pts.len() - 1 {
        let (a, b) = (pts[i], pts[i + 1]);
        let wmax = widths[i].max(widths[i + 1]);
        let reach = wmax + glow_sigma * 4.0 + 2.0;
        let bb = [a[0].min(b[0]) - reach, a[1].min(b[1]) - reach, a[0].max(b[0]) + reach, a[1].max(b[1]) + reach];
        let (x0, y0, x1, y1) = r.clip(bb);
        for y in y0..y1 {
            for x in x0..x1 {
                let (d, h) = seg_dist([x as f32 + 0.5, y as f32 + 0.5], a, b);
                let w = widths[i] + (widths[i + 1] - widths[i]) * h;
                let al = alphas[i] + (alphas[i + 1] - alphas[i]) * h;
                if al <= 0.0 {
                    continue;
                }
                let idx = (y as u32 * r.w + x as u32) as usize;
                let cov = (0.5 - (d - w * 0.5)).clamp(0.0, 1.0) * al;
                let glow = (-(d - w * 0.5).max(0.0) * inv).exp() * al;
                core[idx] = core[idx].max(cov);
                halo[idx] = halo[idx].max(glow);
            }
        }
    }
    let bright = mix(color, WHITE, 0.55);
    for i in 0..n {
        let (x, y) = ((i as u32 % r.w) as i32, (i as u32 / r.w) as i32);
        if halo[i] > 0.002 {
            r.over(x, y, color, halo[i] * 0.4);
        }
        if core[i] > 0.002 {
            r.over(x, y, bright, core[i]);
        }
    }
}

/// A Liquid Glass chip body: shadow, accent halo, smoked body, top sheen, light rim.
fn glass_chip(r: &mut Raster, rect: [f32; 4], acc: [f32; 3], s: f32, a: f32) {
    let h = rect[3] - rect[1];
    let rad = h * 0.5;
    let b = [rect[0] - 10.0 * s, rect[1] - 10.0 * s, rect[2] + 10.0 * s, rect[3] + 12.0 * s];
    r.glow(b, [0.0; 3], 0.3 * a, 4.0 * s, |x, y| round_box([x, y - 2.0 * s], rect, rad));
    r.glow(b, acc, 0.14 * a, 5.0 * s, |x, y| round_box([x, y], rect, rad));
    r.fill(b, mix([0.03, 0.035, 0.05], acc, 0.08), 0.84 * a, |x, y| round_box([x, y], rect, rad));
    let top = [rect[0] + 1.0, rect[1] + 1.0, rect[2] - 1.0, rect[1] + h * 0.5];
    r.fill(b, WHITE, 0.07 * a, |x, y| round_box([x, y], top, (h * 0.25).min(rad)));
    r.fill(b, mix(WHITE, acc, 0.25), 0.4 * a, |x, y| {
        let d = round_box([x, y], rect, rad);
        d.max(-d - 1.0)
    });
}

// ---------------------------------------------------------------------------
// Painters (pure)
// ---------------------------------------------------------------------------

/// A bitmap for one window: origin (virtual px) and pixels.
pub struct Frame {
    pub origin: [i32; 2],
    pub raster: Raster,
}

/// The orb box: shimmer, approval ring, breathing dot, done burst + check chip, halt dim.
pub fn paint_orb(scene: &Scene, stage: &Stage, acc: [f32; 3]) -> Option<Frame> {
    if !stage.visible || scene.orb_empty() {
        return None;
    }
    let s = stage.scale();
    let bx = box_around(stage.center, stage.orb_half(), stage.home.rect)?;
    let mut r = Raster::new((bx[2] - bx[0]) as u32, (bx[3] - bx[1]) as u32);
    let c = [stage.center[0] - bx[0] as f32, stage.center[1] - bx[1] as f32];
    let rad = stage.radius;
    if scene.dim > 0.0 {
        // the orb sinks: a dark lens over it and a thin red rim
        let a = scene.dim;
        let disc = |x: f32, y: f32| ((x - c[0]).powi(2) + (y - c[1]).powi(2)).sqrt() - rad * 1.02;
        let b = [c[0] - rad * 1.5, c[1] - rad * 1.5, c[0] + rad * 1.5, c[1] + rad * 1.5];
        r.glow(b, [0.01, 0.012, 0.02], 0.62 * a, 6.0 * s, disc);
        ring(&mut r, c, rad * 1.1, 1.2 * s, RED, 0.55 * a, 3.0 * s, |_| 0.3);
    }
    if scene.thinking > 0.0 {
        let phi = scene.thinking_phase * TAU;
        let hi = move |th: f32| {
            let w = |d: f32| (d + PI).rem_euclid(TAU) - PI;
            (-(w(th - phi) / 0.55).powi(2)).exp() + 0.5 * (-(w(th - phi - PI) / 0.4).powi(2)).exp()
        };
        ring(&mut r, c, rad * 1.18, 1.1 * s, acc, scene.thinking, 4.0 * s, hi);
    }
    if scene.approval > 0.0 {
        let p = scene.approval_pulse;
        ring(&mut r, c, rad * (1.3 + 0.07 * p), (1.4 + 0.6 * p) * s, AMBER, scene.approval * (0.7 + 0.3 * p), (4.0 + 3.0 * p) * s, |_| {
            0.4 * p
        });
    }
    if scene.watching > 0.0 {
        let ang = -PI / 4.0;
        let d = [c[0] + rad * 0.8 * ang.cos(), c[1] + rad * 0.8 * ang.sin()];
        let dr = 3.2 * s;
        let b = [d[0] - 20.0 * s, d[1] - 20.0 * s, d[0] + 20.0 * s, d[1] + 20.0 * s];
        let dist = move |x: f32, y: f32| ((x - d[0]).powi(2) + (y - d[1]).powi(2)).sqrt() - dr;
        r.glow(b, acc, 0.45 * scene.watching, 4.0 * s, dist);
        r.fill(b, mix(acc, WHITE, 0.55), scene.watching, dist);
    }
    if let Some(p) = scene.burst {
        let rings: [(f32, f32); 2] = [(0.0, 1.0), (0.12, 0.55)];
        for (delay, strength) in rings {
            let q = clamp01((p * BURST_SECS - delay) / (BURST_SECS - delay));
            if q <= 0.0 || q >= 1.0 {
                continue;
            }
            let grow = if scene.burst_motion { ease_out_cubic(q) } else { 0.2 };
            let fade = (1.0 - q).powf(1.5) * strength;
            ring(&mut r, c, rad * (1.0 + 1.1 * grow), (2.4 - 1.6 * q) * s, acc, fade, 6.0 * s, |_| 0.6 * (1.0 - q));
        }
    }
    if scene.chip > 0.0 {
        let k = scene.chip_scale;
        let (w, h) = (44.0 * s * k, 24.0 * s * k);
        let cy = c[1] + stage.chip_side() * (rad + 20.0 * s + h * 0.5);
        let rect = [c[0] - w * 0.5, cy - h * 0.5, c[0] + w * 0.5, cy + h * 0.5];
        glass_chip(&mut r, rect, acc, s, scene.chip);
        // the check: two crisp strokes with a soft glow
        let u = h / 24.0;
        let pts = [[c[0] - 7.0 * u, cy + 0.5 * u], [c[0] - 2.0 * u, cy + 5.0 * u], [c[0] + 7.5 * u, cy - 5.5 * u]];
        let a = scene.chip;
        stroke(&mut r, &pts, &[2.1 * u, 2.1 * u, 2.1 * u], &[a, a, a], mix(acc, WHITE, 0.2), 2.5 * s);
    }
    (!r.is_blank()).then_some(Frame { origin: [bx[0], bx[1]], raster: r })
}

/// One edge strip of the listening glow / error flash / halt border.
pub struct EdgePlan {
    /// Index of the monitor in [`Stage::monitors`] and the side.
    pub monitor: usize,
    pub side: Side,
    pub rect: [i32; 4],
}

/// Strips to paint this frame (each painted by [`paint_edge`]).
pub fn edge_plans(scene: &Scene, stage: &Stage) -> Vec<EdgePlan> {
    let home = stage.monitors.iter().position(|m| m.rect == stage.home.rect).unwrap_or(0);
    let mut plans = Vec::new();
    for (i, m) in stage.monitors.iter().enumerate() {
        let t = edge_thickness(m.scale);
        let border = scene.halt > 0.0 || (scene.error > 0.0 && i == home);
        for side in Side::ALL {
            let listen = scene.listening > 0.0 && i == home && side == nearest_side(m.rect, stage.center);
            if border || listen {
                if let Some(rect) = strip(m.rect, side, t) {
                    plans.push(EdgePlan { monitor: i, side, rect });
                }
            }
        }
    }
    plans
}

/// Thickness of an edge strip (px) at a DPI scale.
pub fn edge_thickness(scale: f32) -> i32 {
    (34.0 * scale.max(0.5)).round() as i32
}

/// Paints one strip: listening glow (accent, peaked where the orb faces the
/// edge, scaled by the voice), then the red border (error flash and halt).
pub fn paint_edge(plan: &EdgePlan, scene: &Scene, stage: &Stage, acc: [f32; 3]) -> Option<Frame> {
    let m = stage.monitors.get(plan.monitor)?;
    let mon = m.rect;
    let s = m.scale.max(0.5);
    let rect = plan.rect;
    let (w, h) = ((rect[2] - rect[0]) as u32, (rect[3] - rect[1]) as u32);
    let mut r = Raster::new(w, h);
    let home = stage.monitors.iter().position(|q| q.rect == stage.home.rect).unwrap_or(0);
    let listen_side = (plan.monitor == home).then(|| nearest_side(mon, stage.center));
    let listening = if listen_side == Some(plan.side) { scene.listening } else { 0.0 };
    let border = scene.halt.max(if plan.monitor == home { scene.error } else { 0.0 });
    if listening <= 0.0 && border <= 0.0 {
        return None;
    }
    // across-edge profile: crisp 2 px line at the very edge + a soft glow
    let th = edge_thickness(s) as usize;
    let glow_px = 9.0 * s;
    let profile: Vec<(f32, f32)> = (0..=th)
        .map(|d| {
            let d = d as f32 + 0.5;
            let core = (2.0 * s - d + 0.5).clamp(0.0, 1.0);
            let glow = (-d / glow_px).exp() * 0.55;
            (core, glow)
        })
        .collect();
    let at = |d: f32| -> (f32, f32) { profile.get(d.max(0.0) as usize).copied().unwrap_or((0.0, 0.0)) };
    // along-edge falloff of the listening glow, peaked at the orb's projection
    let horizontal = matches!(plan.side, Side::Top | Side::Bottom);
    let (lo, hi, focus) =
        if horizontal { (mon[0] as f32, mon[2] as f32, stage.center[0]) } else { (mon[1] as f32, mon[3] as f32, stage.center[1]) };
    let sigma = ((hi - lo) * 0.3).max(1.0);
    let along = |u: f32| 0.22 + 0.78 * (-((u - focus) / sigma).powi(2)).exp();
    let bright_acc = mix(acc, WHITE, 0.45);
    let bright_red = mix(RED, WHITE, 0.35);
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let gx = (rect[0] + x) as f32;
            let gy = (rect[1] + y) as f32;
            if listening > 0.0 {
                let (d, u) = match plan.side {
                    Side::Top => (gy - mon[1] as f32, gx),
                    Side::Bottom => (mon[3] as f32 - 1.0 - gy, gx),
                    Side::Left => (gx - mon[0] as f32, gy),
                    Side::Right => (mon[2] as f32 - 1.0 - gx, gy),
                };
                let (core, glow) = at(d);
                let k = listening * along(u + 0.5);
                r.over(x, y, acc, glow * k);
                r.over(x, y, bright_acc, core * k * 0.9);
            }
            if border > 0.0 {
                let d = (gy - mon[1] as f32).min(mon[3] as f32 - 1.0 - gy).min(gx - mon[0] as f32).min(mon[2] as f32 - 1.0 - gx);
                let (core, glow) = at(d);
                r.over(x, y, RED, glow * border);
                r.over(x, y, bright_red, core * border);
            }
        }
    }
    (!r.is_blank()).then_some(Frame { origin: [rect[0], rect[1]], raster: r })
}

/// Amber corner glow (approval) in the corner nearest the orb.
pub fn paint_corner(scene: &Scene, stage: &Stage) -> Option<Frame> {
    if scene.approval <= 0.0 {
        return None;
    }
    let s = stage.scale();
    let corner = nearest_corner(stage.home.rect, stage.center);
    let bx = corner_box(stage.home.rect, corner, (240.0 * s).round() as i32);
    let side = (bx[2] - bx[0]) as f32;
    let mut r = Raster::new((bx[2] - bx[0]) as u32, (bx[3] - bx[1]) as u32);
    let o = [if corner.0 { 0.0 } else { side }, if corner.1 { 0.0 } else { side }];
    let a = scene.approval;
    r.paint([0.0, 0.0, side, side], AMBER, |x, y| {
        let d = ((x - o[0]).powi(2) + (y - o[1]).powi(2)).sqrt() / side;
        (1.0 - d).max(0.0).powf(2.4) * 0.38 * a
    });
    // a crisp bracket along both edges, fading away from the corner
    let inset = 5.0 * s;
    let len = 110.0 * s;
    let sx = if corner.0 { 1.0 } else { -1.0 };
    let sy = if corner.1 { 1.0 } else { -1.0 };
    let p0 = [o[0] + sx * inset, o[1] + sy * inset];
    for end in [[p0[0] + sx * len, p0[1]], [p0[0], p0[1] + sy * len]] {
        stroke(&mut r, &[p0, end], &[1.5 * s, 1.0 * s], &[0.95 * a, 0.0], AMBER, 3.0 * s);
    }
    (!r.is_blank()).then_some(Frame { origin: [bx[0], bx[1]], raster: r })
}

/// The autopilot badge: a glass pill with a pulsing accent dot and `label`
/// (premultiplied BGRA text sprite, `w × h`), inset from its corner.
pub fn paint_badge(scene: &Scene, stage: &Stage, acc: [f32; 3], label: Option<(&[u8], u32, u32)>) -> Option<Frame> {
    if scene.autopilot <= 0.0 {
        return None;
    }
    let s = stage.scale();
    let text_w = label.map(|l| l.1 as f32).unwrap_or(0.0);
    let (pw, ph) = (30.0 * s + text_w + 12.0 * s, 26.0 * s);
    let pad = 14.0 * s;
    let (bw, bh) = ((pw + 2.0 * pad).ceil() as i32, (ph + 2.0 * pad).ceil() as i32);
    let inset = (18.0 * s).round() as i32;
    let m = stage.home.rect;
    let (left, top) = badge_corner(m, stage.center);
    let x = if left { m[0] + inset } else { m[2] - inset - bw };
    let y = if top { m[1] + inset } else { m[3] - inset - bh };
    let bx = super::ghost::intersect([x, y, x + bw, y + bh], m)?;
    let mut r = Raster::new((bx[2] - bx[0]) as u32, (bx[3] - bx[1]) as u32);
    let ox = (x - bx[0]) as f32;
    let oy = (y - bx[1]) as f32;
    let rect = [ox + pad, oy + pad, ox + pad + pw, oy + pad + ph];
    let a = scene.autopilot;
    glass_chip(&mut r, rect, acc, s, a);
    let d = [rect[0] + 14.0 * s, (rect[1] + rect[3]) * 0.5];
    let dist = move |x: f32, y: f32| ((x - d[0]).powi(2) + (y - d[1]).powi(2)).sqrt() - 3.0 * s;
    let b = [d[0] - 14.0 * s, d[1] - 14.0 * s, d[0] + 14.0 * s, d[1] + 14.0 * s];
    r.glow(b, acc, 0.55 * a, 3.5 * s, dist);
    r.fill(b, mix(acc, WHITE, 0.5), a, dist);
    if let Some((bgra, w, h)) = label {
        let tx = (rect[0] + 24.0 * s).round() as i32;
        let ty = ((rect[1] + rect[3]) * 0.5 - h as f32 * 0.5).round() as i32;
        r.stamp(bgra, w, h, tx, ty, a);
    }
    (!r.is_blank()).then_some(Frame { origin: [bx[0], bx[1]], raster: r })
}

/// Points of a beam path from the orb rim to `to` (straight for energy,
/// a gentle curve for ink).
pub fn beam_path(kind: BeamKind, from: [f32; 2], to: [f32; 2]) -> Vec<[f32; 2]> {
    let n = 24;
    let d = [to[0] - from[0], to[1] - from[1]];
    let len = (d[0] * d[0] + d[1] * d[1]).sqrt().max(1e-3);
    let bend = match kind {
        BeamKind::Energy => 0.0,
        BeamKind::Ink => 0.18 * len,
    };
    let ctrl = [from[0] + d[0] * 0.5 - d[1] / len * bend, from[1] + d[1] * 0.5 + d[0] / len * bend];
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            [u * u * from[0] + 2.0 * u * t * ctrl[0] + t * t * to[0], u * u * from[1] + 2.0 * u * t * ctrl[1] + t * t * to[1]]
        })
        .collect()
}

/// The travelling beam: only its visible part (head, tail, arrival flare) is painted.
pub fn paint_beam(scene: &Scene, stage: &Stage, acc: [f32; 3]) -> Option<Frame> {
    let (kind, to, p) = scene.beam?;
    let s = stage.scale();
    let from = stage.rim_toward(to);
    let path = beam_path(kind, from, to);
    let cum: Vec<f32> = std::iter::once(0.0)
        .chain(path.windows(2).scan(0.0, |sum, w| {
            *sum += ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
            Some(*sum)
        }))
        .collect();
    let total = *cum.last()?;
    if total < 4.0 {
        return None;
    }
    let (tail_len, ease, w_head, w_tail) = match kind {
        BeamKind::Energy => (260.0 * s, ease_out_cubic(clamp01(p / 0.8)), 1.6 * s, 0.6 * s),
        BeamKind::Ink => (360.0 * s, ease_in_out_cubic(clamp01(p / 0.85)), 4.2 * s, 0.8 * s),
    };
    let head = total * ease;
    // the tail catches up with the head as the beam lands
    let base = (head - tail_len).max(0.0);
    let tail = base + (head - base) * 0.9 * clamp01((p - 0.8) / 0.2);
    let fade = 1.0 - clamp01((p - 0.82) / 0.18);
    let at = |u: f32| -> [f32; 2] {
        let i = cum.partition_point(|c| *c < u).clamp(1, path.len() - 1);
        let (c0, c1) = (cum[i - 1], cum[i]);
        let f = if c1 > c0 { (u - c0) / (c1 - c0) } else { 0.0 };
        [path[i - 1][0] + (path[i][0] - path[i - 1][0]) * f, path[i - 1][1] + (path[i][1] - path[i - 1][1]) * f]
    };
    // the visible stretch [tail, head], resampled
    let n = 12;
    let mut pts = Vec::with_capacity(n + 1);
    let mut ws = Vec::with_capacity(n + 1);
    let mut als = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let f = i as f32 / n as f32;
        pts.push(at(tail + (head - tail) * f));
        ws.push(w_tail + (w_head - w_tail) * f);
        als.push(f.powf(1.4) * fade);
    }
    let flare = clamp01((p - 0.7) / 0.3);
    let flare_r = (4.0 + 16.0 * ease_out_cubic(flare)) * s;
    let pad = 26.0 * s + flare_r;
    let mut bb = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let flare_pt = (flare > 0.0).then_some(to);
    for q in pts.iter().chain(flare_pt.iter()) {
        bb = [bb[0].min(q[0]), bb[1].min(q[1]), bb[2].max(q[0]), bb[3].max(q[1])];
    }
    let bx = super::ghost::intersect(
        [(bb[0] - pad).floor() as i32, (bb[1] - pad).floor() as i32, (bb[2] + pad).ceil() as i32, (bb[3] + pad).ceil() as i32],
        stage.desktop,
    )?;
    let mut r = Raster::new((bx[2] - bx[0]) as u32, (bx[3] - bx[1]) as u32);
    let o = [bx[0] as f32, bx[1] as f32];
    let local: Vec<[f32; 2]> = pts.iter().map(|q| [q[0] - o[0], q[1] - o[1]]).collect();
    let color = match kind {
        BeamKind::Energy => acc,
        BeamKind::Ink => mix(acc, WHITE, 0.12),
    };
    stroke(&mut r, &local, &ws, &als, color, 4.5 * s);
    // the bright head
    let h = local[n];
    let hr = w_head * 0.9 + 1.0 * s;
    let hb = [h[0] - 16.0 * s, h[1] - 16.0 * s, h[0] + 16.0 * s, h[1] + 16.0 * s];
    let dist = move |x: f32, y: f32| ((x - h[0]).powi(2) + (y - h[1]).powi(2)).sqrt() - hr;
    r.glow(hb, color, 0.5 * fade, 4.0 * s, dist);
    r.fill(hb, WHITE, 0.9 * fade, dist);
    if flare > 0.0 {
        let t = [to[0] - o[0], to[1] - o[1]];
        ring(&mut r, t, flare_r, 1.4 * s, color, (1.0 - flare) * 0.9, 4.0 * s, |_| 0.5);
    }
    (!r.is_blank()).then_some(Frame { origin: [bx[0], bx[1]], raster: r })
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

/// One click-through layered window; created on first use, hidden when blank,
/// repainted only when its picture changed.
pub struct Layer {
    window: Option<crate::platform::LayeredOverlay>,
    /// The window could not be created here (never retried).
    refused: bool,
    shown: bool,
    /// The picture this layer already shows (or found to be blank).
    sig: Option<u64>,
}

impl Layer {
    pub const fn new() -> Self {
        Self { window: None, refused: false, shown: false, sig: None }
    }

    /// Paint and present the picture `sig` stands for, or hide when it is blank.
    /// The picture already on screen is not even painted again.
    fn show(&mut self, sig: u64, paint: impl FnOnce() -> Option<Frame>) {
        if self.refused || self.sig == Some(sig) {
            return;
        }
        let Some(frame) = paint() else {
            self.hide();
            self.sig = Some(sig);
            return;
        };
        if self.window.is_none() && !self.refused {
            self.window = crate::platform::LayeredOverlay::create("KratosMoments");
            self.refused = self.window.is_none();
        }
        let Some(window) = self.window.as_mut() else { return };
        let bgra = frame.raster.to_bgra();
        self.shown = window.present(frame.origin, frame.raster.w, frame.raster.h, &bgra);
        self.sig = self.shown.then_some(sig);
    }

    fn hide(&mut self) {
        // also after a failed present: the window may still show the old picture
        if let Some(w) = self.window.as_mut() {
            w.hide();
        }
        self.shown = false;
        self.sig = None;
    }
}

/// Quantized fingerprint of what a layer would show (skips identical repaints).
fn fingerprint(parts: &[f32], ints: &[i32]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in parts {
        ((p * 256.0).round() as i32).hash(&mut h);
    }
    ints.hash(&mut h);
    h.finish()
}

/// What the HUD shell hands the overlay every loop turn.
#[derive(Clone, Copy, Debug)]
pub struct Inputs {
    pub live: Live,
    /// Microphone level 0..1.
    pub level: f32,
    /// The visible orb (centre, radius), as [`super::orb::OrbOverlay::screen_target`].
    pub orb: Option<([i32; 2], f32)>,
    pub toggles: kratos_core::moments::MomentToggles,
    /// `[hud].reduce_motion` or HUD animations off.
    pub reduce_motion: bool,
    /// Orb colour (straight sRGB).
    pub accent: [f32; 3],
}

/// The moment effects on screen.
pub struct MomentsOverlay {
    engine: Moments,
    started: Instant,
    due: Option<Instant>,
    monitors: Vec<Monitor>,
    stale_monitors: bool,
    /// When the layout was last marked for re-reading while something showed.
    layout_checked: Option<Instant>,
    /// Last known orb centre (effects keep their anchor while the orb hides).
    anchor: Option<[f32; 2]>,
    /// Windows' animation effects, re-read at most every few seconds.
    system_animations: Option<bool>,
    system_checked: Option<Instant>,
    orb: Layer,
    beam: Layer,
    corner: Layer,
    badge: Layer,
    edges: Vec<Layer>,
    /// "AUTOPILOT" text sprite: accent it was made for, scale, BGRA, size.
    label: Option<LabelSprite>,
    painter: Option<super::orb::paint::Painter>,
}

impl Default for MomentsOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl MomentsOverlay {
    pub fn new() -> Self {
        Self {
            engine: Moments::new(),
            started: Instant::now(),
            due: None,
            monitors: Vec::new(),
            stale_monitors: true,
            layout_checked: None,
            anchor: None,
            system_animations: None,
            system_checked: None,
            orb: Layer::new(),
            beam: Layer::new(),
            corner: Layer::new(),
            badge: Layer::new(),
            edges: Vec::new(),
            label: None,
            painter: None,
        }
    }

    /// Seconds on the effect clock, which restarts every [`REBASE_SECS`].
    fn t(&mut self, now: Instant) -> f32 {
        let whole = now.duration_since(self.started).as_secs() / REBASE_SECS * REBASE_SECS;
        if whole > 0 {
            self.started += Duration::from_secs(whole);
            self.engine.rebase(whole as f32);
        }
        now.duration_since(self.started).as_secs_f32()
    }

    /// An event from the bus (before the HUD state consumes it).
    pub fn observe(&mut self, event: &KratosEvent) {
        let t = self.t(Instant::now());
        let was_idle = self.engine.idle(t);
        if self.engine.observe(event, t) {
            self.due = None;
            if was_idle {
                self.stale_monitors = true;
            }
        }
    }

    /// Autopilot on/off (mirrored from the gate each tick): the corner badge.
    pub fn set_autopilot_indicator(&mut self, on: bool) {
        if self.engine.autopilot_on() == on {
            return;
        }
        self.engine.set_autopilot(on);
        self.due = None;
        self.stale_monitors = true;
    }

    /// Hook for an explicit "long task being watched" signal; the dot also
    /// shows by itself once a run stays busy for [`LONG_TASK_SECS`].
    #[allow(dead_code)]
    pub fn set_watching_indicator(&mut self, on: bool) {
        self.engine.set_watching(on);
        self.due = None;
    }

    /// The monitor layout should be re-read before the next frame.
    pub fn wants_monitors(&self) -> bool {
        self.stale_monitors
    }

    pub fn set_monitors(&mut self, monitors: Vec<Monitor>) {
        if !monitors.is_empty() && monitors != self.monitors {
            self.monitors = monitors;
            // a held picture moves to the new layout at once
            self.due = None;
        }
        self.stale_monitors = false;
    }

    /// Animates and presents what changed; returns when the next frame is due
    /// (`None` = nothing moves: no frames until the next event).
    pub fn tick(&mut self, now: Instant, inputs: &Inputs) -> Option<Instant> {
        let t = self.t(now);
        self.engine.set_toggles(inputs.toggles);
        let was_idle = self.engine.idle(t);
        if self.engine.sync(inputs.live, t) {
            self.due = None;
            if was_idle {
                self.stale_monitors = true;
            }
        }
        if let Some((c, _)) = inputs.orb {
            self.anchor = Some([c[0] as f32, c[1] as f32]);
        }
        // a held badge or border outlives docking and resolution changes
        if !self.nothing_shown() && self.layout_checked.is_none_or(|c| now.duration_since(c) > LAYOUT_CHECK) {
            self.layout_checked = Some(now);
            self.stale_monitors = true;
        }
        if let Some(due) = self.due.filter(|d| now < *d) {
            return Some(due);
        }
        if was_idle && self.engine.idle(t) && self.nothing_shown() {
            self.due = None;
            return None;
        }
        self.refresh_reduced(now, inputs.reduce_motion);
        self.engine.step(t, inputs.level);
        let scene = self.engine.scene(t);
        let stage = Stage::new(inputs.orb, self.anchor, &self.monitors);
        self.present(&scene, &stage, inputs.accent);
        match self.engine.pace(t) {
            Some(dt) => {
                let due = now + Duration::from_secs_f32(dt.max(FAST));
                self.due = Some(due);
                Some(due)
            }
            None => {
                self.due = None;
                None
            }
        }
    }

    fn refresh_reduced(&mut self, now: Instant, setting: bool) {
        if self.system_checked.is_none_or(|c| now.duration_since(c) > Duration::from_secs(3)) {
            self.system_animations = crate::platform::system_animations();
            self.system_checked = Some(now);
        }
        self.engine.set_reduced(super::wakefx::reduced_motion(setting, self.system_animations, true));
    }

    fn nothing_shown(&self) -> bool {
        [&self.orb, &self.beam, &self.corner, &self.badge].iter().all(|l| !l.shown) && self.edges.iter().all(|l| !l.shown)
    }

    fn present(&mut self, scene: &Scene, stage: &Stage, acc: [f32; 3]) {
        // everything about the layout that a painter reads
        let (home, desk) = (stage.home.rect, stage.desktop);
        let scale_q = |s: f32| (s * 256.0).round() as i32;
        let geo = [
            stage.center[0].round() as i32,
            stage.center[1].round() as i32,
            stage.radius.round() as i32,
            stage.visible as i32,
            home[0],
            home[1],
            home[2],
            home[3],
            scale_q(stage.scale()),
            desk[0],
            desk[1],
            desk[2],
            desk[3],
        ];
        let acc_q = [acc[0], acc[1], acc[2]];
        // orb box
        let sig = fingerprint(
            &[
                scene.thinking,
                scene.thinking_phase,
                scene.approval,
                scene.approval_pulse,
                scene.watching,
                scene.burst.unwrap_or(-1.0),
                if scene.burst_motion { 1.0 } else { 0.0 },
                scene.chip,
                scene.chip_scale,
                scene.dim,
                acc_q[0],
                acc_q[1],
                acc_q[2],
            ],
            &geo,
        );
        self.orb.show(sig, || paint_orb(scene, stage, acc));
        // beam
        let b = scene.beam.map(|(k, to, p)| [k as i32 as f32, to[0], to[1], p]).unwrap_or([-1.0; 4]);
        let sig = fingerprint(&[b[0], b[1], b[2], b[3], acc_q[0], acc_q[1], acc_q[2]], &geo);
        self.beam.show(sig, || paint_beam(scene, stage, acc));
        // approval corner
        self.corner.show(fingerprint(&[scene.approval], &geo), || paint_corner(scene, stage));
        // autopilot badge
        if scene.autopilot > 0.0 {
            self.ensure_label(acc, stage.scale());
        }
        let label = self.label.as_ref().map(|(_, _, px, w, h)| (px.as_slice(), *w, *h));
        let sig = fingerprint(&[scene.autopilot, acc_q[0], acc_q[1], acc_q[2]], &geo);
        self.badge.show(sig, || paint_badge(scene, stage, acc, label));
        // edges
        let plans = edge_plans(scene, stage);
        let mut used = vec![false; self.edges.len()];
        for plan in &plans {
            let slot = plan.monitor * 4 + Side::ALL.iter().position(|s| *s == plan.side).unwrap_or(0);
            if self.edges.len() <= slot {
                self.edges.resize_with(slot + 1, Layer::new);
                used.resize(slot + 1, false);
            }
            used[slot] = true;
            let sig = fingerprint(
                &[scene.listening, scene.error, scene.halt, acc_q[0], acc_q[1], acc_q[2]],
                &[
                    [plan.rect[0], plan.rect[1], plan.rect[2], plan.rect[3]],
                    [geo[0], geo[1], scale_q(stage.monitors[plan.monitor].scale), i32::from(stage.monitors[plan.monitor].rect == home)],
                ]
                .concat(),
            );
            self.edges[slot].show(sig, || paint_edge(plan, scene, stage, acc));
        }
        for (slot, layer) in self.edges.iter_mut().enumerate() {
            if !used.get(slot).copied().unwrap_or(false) {
                layer.hide();
            }
        }
    }

    /// The badge's "AUTOPILOT" text, rendered once per accent and scale.
    fn ensure_label(&mut self, acc: [f32; 3], scale: f32) {
        if self.label.as_ref().is_some_and(|l| l.0 == acc && l.1 == scale) {
            return;
        }
        let painter = self.painter.get_or_insert_with(super::orb::paint::Painter::new);
        let px = 11.5 * scale;
        let text = "AUTOPILOT";
        let w = (painter.body_width(text, px).ceil() as u32 + 2).max(1);
        let h = (px * 1.5).ceil() as u32;
        let mut canvas = super::orb::paint::Canvas::new(w, h);
        painter.body_text(&mut canvas, text, px, 1.0, h as f32 * 0.5 + px * 0.36, [0.92, 0.94, 1.0], 0.97);
        self.label = Some((acc, scale, canvas.to_bgra8_srgb(), w, h));
    }

    /// Hide every window (the HUD is closing).
    pub fn hide_all(&mut self) {
        for l in [&mut self.orb, &mut self.beam, &mut self.corner, &mut self.badge] {
            l.hide();
        }
        for l in self.edges.iter_mut() {
            l.hide();
        }
    }
}

impl Drop for MomentsOverlay {
    fn drop(&mut self) {
        self.hide_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::events::FeedEntry;
    use kratos_core::types::ConfirmView;

    fn live(mode: AssistantMode) -> Live {
        Live { mode, listening: mode == AssistantMode::Listening, halted: mode == AssistantMode::Halted }
    }

    fn run(m: &mut Moments, from: f32, to: f32, level: f32) {
        let mut t = from;
        while t <= to {
            m.step(t, level);
            t += 1.0 / 60.0;
        }
    }

    fn mon() -> Vec<Monitor> {
        vec![Monitor { rect: [0, 0, 1920, 1080], scale: 1.25 }, Monitor { rect: [1920, 0, 3840, 1080], scale: 1.0 }]
    }

    fn feed(kind: FeedKind, ok: Option<bool>) -> KratosEvent {
        KratosEvent::Feed { entry: FeedEntry { kind, title: "x".into(), detail: String::new(), ok, elapsed_ms: None, at_unix_ms: 0 } }
    }

    fn confirm() -> ConfirmView {
        ConfirmView { id: "c1".into(), summary: "delete".into(), reason: String::new() }
    }

    #[test]
    fn modes_drive_the_ambient_effects() {
        let mut m = Moments::new();
        m.sync(live(AssistantMode::Listening), 0.0);
        run(&mut m, 0.0, 0.3, 0.5);
        let s = m.scene(0.3);
        assert!(s.listening > 0.3, "{s:?}");
        assert_eq!(s.thinking, 0.0);
        m.sync(live(AssistantMode::Thinking), 0.4);
        run(&mut m, 0.4, 1.0, 0.0);
        let s = m.scene(1.0);
        assert_eq!(s.listening, 0.0, "listening fades out");
        assert!((s.thinking - 1.0).abs() < 1e-6);
        assert_eq!(m.pace(1.0), Some(MEDIUM), "shimmer runs at 30 fps");
    }

    #[test]
    fn the_voice_pulses_the_listening_glow() {
        let mut m = Moments::new();
        m.sync(live(AssistantMode::Listening), 0.0);
        run(&mut m, 0.0, 0.5, 0.0);
        let quiet = m.scene(0.5).listening;
        run(&mut m, 0.5, 0.8, 1.0);
        let loud = m.scene(0.8).listening;
        assert!(loud > quiet + 0.3, "{quiet} → {loud}");
    }

    #[test]
    fn executing_runs_end_in_a_done_burst_unless_they_failed() {
        let mut m = Moments::new();
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Thinking }, 0.0);
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Executing }, 0.5);
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Thinking }, 1.0);
        assert!(m.scene(1.0).burst.is_none(), "still the same run");
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Idle }, 1.5);
        m.step(1.5, 0.0);
        assert!(m.scene(1.5).burst.is_some());
        assert!(m.scene(1.6).chip > 0.0);
        // a failed run: error flash, no burst
        let mut m = Moments::new();
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Executing }, 0.0);
        assert!(m.observe(&feed(FeedKind::Result, Some(false)), 0.2));
        let s = m.scene(0.25);
        assert!(s.error > 0.5, "{s:?}");
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Idle }, 0.4);
        assert!(m.scene(0.4).burst.is_none());
        // chat replies (thinking only) never burst
        let mut m = Moments::new();
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Thinking }, 0.0);
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Speaking }, 1.0);
        assert!(m.scene(1.0).burst.is_none());
    }

    #[test]
    fn a_denied_or_expired_request_is_not_celebrated() {
        let mode = |mode| KratosEvent::Mode { mode };
        let ask = |m: &mut Moments| {
            m.observe(&mode(AssistantMode::Thinking), 0.0);
            m.observe(&mode(AssistantMode::Executing), 0.5);
            m.observe(&KratosEvent::Confirm { pending: Some(confirm()) }, 0.6);
            m.observe(&mode(AssistantMode::Executing), 0.7);
        };
        // denied (or expired): the card goes, a Safety line, back to idle
        let mut m = Moments::new();
        ask(&mut m);
        m.observe(&KratosEvent::Confirm { pending: None }, 2.0);
        m.observe(&feed(FeedKind::Safety, Some(true)), 2.0);
        m.observe(&mode(AssistantMode::Idle), 2.0);
        assert!(m.scene(2.0).burst.is_none(), "nothing ran");
        // approved: the action runs from the Executing the card held, and it is done
        let mut m = Moments::new();
        ask(&mut m);
        m.observe(&KratosEvent::Confirm { pending: None }, 2.0);
        m.observe(&mode(AssistantMode::Executing), 2.0);
        m.observe(&feed(FeedKind::Safety, Some(true)), 2.0);
        m.observe(&feed(FeedKind::Result, Some(true)), 2.5);
        m.observe(&mode(AssistantMode::Idle), 2.6);
        assert!(m.scene(2.6).burst.is_some(), "approved and finished");
    }

    #[test]
    fn a_stopped_run_is_not_celebrated() {
        let mut m = Moments::new();
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Executing }, 0.0);
        let mut stop = feed(FeedKind::Safety, Some(true));
        if let KratosEvent::Feed { entry } = &mut stop {
            entry.title = "STOP".into();
        }
        m.observe(&stop, 1.0);
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Idle }, 1.0);
        assert!(m.scene(1.0).burst.is_none());
    }

    #[test]
    fn a_wanted_effect_is_never_idle() {
        let mut m = Moments::new();
        assert!(m.idle(0.0));
        m.set_autopilot(true);
        assert!(!m.idle(0.0), "the badge has to fade in");
        m.set_autopilot(false);
        assert!(m.idle(0.0));
        m.sync(live(AssistantMode::Listening), 0.0);
        assert!(!m.idle(0.0), "the listening glow has to fade in");
        let mut m = Moments::new();
        m.observe(&KratosEvent::Confirm { pending: Some(confirm()) }, 0.0);
        assert!(!m.idle(0.0), "the approval ring has to fade in");
        // switched off: nothing to wait for
        m.set_toggles(MomentToggles { enabled: false, ..MomentToggles::default() });
        assert!(m.idle(0.0));
    }

    #[test]
    fn every_drawing_after_the_last_one_faded_sweeps_ink_again() {
        let circle = OverlayShape::Circle { x: 300, y: 200, radius: 30, label: None, ry: None, color: None };
        let draw = |shapes: Vec<OverlayShape>| KratosEvent::Draw { shapes, auto: false, hold_secs: 30.0 };
        let sweeps = |m: &mut Moments, e: &KratosEvent, t: f32| {
            m.step(t, 0.0);
            m.observe(e, t);
            m.scene(t).beam.is_some()
        };
        let mut m = Moments::new();
        assert!(sweeps(&mut m, &draw(vec![circle.clone()]), 0.0));
        assert!(!sweeps(&mut m, &draw(vec![circle.clone()]), 10.0), "the first one still stands");
        assert!(sweeps(&mut m, &draw(vec![circle.clone()]), 41.0), "both faded by themselves");
        assert!(sweeps(&mut m, &draw(vec![OverlayShape::Clear, circle.clone()]), 50.0), "wiped first");
        let marks = KratosEvent::Overlay { shapes: vec![circle.clone()] };
        assert!(sweeps(&mut m, &marks, 90.0));
        assert!(!sweeps(&mut m, &marks, 100.0));
        assert!(sweeps(&mut m, &marks, 100.0 + MARKS_HOLD_SECS));
        // a hard stop takes the marks down
        m.observe(&KratosEvent::Halted { reason: String::new() }, 150.0);
        m.observe(&KratosEvent::Resumed, 151.0);
        assert!(sweeps(&mut m, &marks, 152.0));
    }

    #[test]
    fn restarting_the_clock_changes_no_picture() {
        let mut m = Moments::new();
        let t0 = REBASE_SECS as f32;
        m.sync(live(AssistantMode::Thinking), t0);
        m.observe(&KratosEvent::Confirm { pending: Some(confirm()) }, t0);
        m.set_watching(true);
        run(&mut m, t0, t0 + 1.0, 0.0);
        m.observe(&KratosEvent::Toast { text: "ok".into(), level: ToastLevel::Success }, t0 + 1.0);
        let (before, pace) = (m.scene(t0 + 1.25), m.pace(t0 + 1.25));
        m.rebase(t0);
        let after = m.scene(1.25);
        assert_eq!(m.pace(1.25), pace);
        for (a, b) in [
            (before.thinking_phase, after.thinking_phase),
            (before.approval_pulse, after.approval_pulse),
            (before.watching, after.watching),
            (before.burst.unwrap(), after.burst.unwrap()),
            (before.chip_scale, after.chip_scale),
        ] {
            assert!((a - b).abs() < 5e-3, "{before:?} vs {after:?}");
        }
        // the overlay restarts its clock by itself, however long the PC slept
        let mut o = MomentsOverlay::new();
        let start = o.started;
        assert!((o.t(start + Duration::from_secs(20 * 86_400 + 5)) - 5.0).abs() < 1e-3);
        assert!((o.t(start + Duration::from_secs(20 * 86_400 + 6)) - 6.0).abs() < 1e-3);
    }

    #[test]
    fn a_picture_already_shown_is_not_painted_again() {
        let mut layer = Layer::new();
        let mut painted = 0;
        for sig in [1, 1, 1, 2, 2] {
            layer.show(sig, || {
                painted += 1;
                None
            });
        }
        assert_eq!(painted, 2);
        layer.hide();
        layer.show(2, || {
            painted += 1;
            None
        });
        assert_eq!(painted, 3, "after hiding it is painted anew");
    }

    #[test]
    fn each_monitor_gets_a_strip_for_its_own_scale() {
        let mons = [Monitor { rect: [0, 0, 1920, 1080], scale: 1.0 }, Monitor { rect: [1920, 0, 5760, 2160], scale: 2.0 }];
        let stage = Stage::new(Some(([1840, 980], 45.0)), None, &mons);
        for p in edge_plans(&Scene { halt: 0.6, ..Scene::default() }, &stage).iter().filter(|p| p.side == Side::Top) {
            assert_eq!(p.rect[3] - p.rect[1], edge_thickness(mons[p.monitor].scale));
        }
    }

    #[test]
    fn a_new_monitor_layout_repaints_what_is_held() {
        let mut o = MomentsOverlay::new();
        o.set_monitors(mon());
        assert!(!o.wants_monitors());
        o.due = Some(Instant::now() + Duration::from_secs(20));
        o.set_monitors(mon());
        assert!(o.due.is_some(), "same layout: nothing to do");
        o.set_monitors(mon()[..1].to_vec());
        assert!(o.due.is_none());
        o.set_autopilot_indicator(true);
        assert!(o.wants_monitors(), "the badge is placed on the layout of now");
    }

    #[test]
    fn transients_expire_and_ask_for_no_more_frames() {
        let mut m = Moments::new();
        m.observe(&feed(FeedKind::Error, None), 0.0);
        m.observe(&KratosEvent::Toast { text: "ok".into(), level: ToastLevel::Success }, 0.0);
        m.observe(
            &KratosEvent::AgentPointer {
                seq: 1,
                x: 400,
                y: 300,
                kind: kratos_core::agent_pointer::PointerKind::Move,
                label: String::new(),
            },
            0.0,
        );
        assert_eq!(m.pace(0.0), Some(FAST));
        run(&mut m, 0.0, 0.3, 0.0);
        assert_eq!(m.scene(0.3).error, 0.0, "the flash lasts ~250 ms");
        run(&mut m, 0.3, CHIP_SECS + 0.1, 0.0);
        let end = CHIP_SECS + 0.1;
        assert!(m.scene(end).is_empty());
        assert_eq!(m.pace(end), None, "idle: no frames");
        assert!(m.idle(end));
    }

    #[test]
    fn approval_holds_until_answered() {
        let mut m = Moments::new();
        m.observe(&KratosEvent::Confirm { pending: Some(confirm()) }, 0.0);
        run(&mut m, 0.0, 5.0, 0.0);
        assert!(m.scene(5.0).approval > 0.99);
        assert_eq!(m.pace(5.0), Some(MEDIUM));
        m.observe(&KratosEvent::Confirm { pending: None }, 5.0);
        run(&mut m, 5.0, 5.5, 0.0);
        assert_eq!(m.scene(5.5).approval, 0.0);
        assert_eq!(m.pace(5.5), None);
    }

    #[test]
    fn halt_stops_everything_and_holds_still() {
        let mut m = Moments::new();
        m.observe(&KratosEvent::Confirm { pending: Some(confirm()) }, 0.0);
        m.sync(live(AssistantMode::Thinking), 0.0);
        run(&mut m, 0.0, 0.5, 0.0);
        m.observe(&KratosEvent::Toast { text: "ok".into(), level: ToastLevel::Success }, 0.5);
        m.observe(&KratosEvent::Halted { reason: String::new() }, 0.5);
        let s = m.scene(0.5);
        assert_eq!((s.thinking, s.approval, s.chip), (0.0, 0.0, 0.0), "stopped at once: {s:?}");
        assert!(s.burst.is_none());
        // nothing new starts while halted
        m.observe(&feed(FeedKind::Error, None), 0.6);
        m.observe(
            &KratosEvent::AgentPointer { seq: 2, x: 10, y: 10, kind: kratos_core::agent_pointer::PointerKind::Move, label: String::new() },
            0.6,
        );
        m.observe(&KratosEvent::Mode { mode: AssistantMode::Listening }, 0.6);
        run(&mut m, 0.5, 2.0, 1.0);
        let s = m.scene(2.0);
        assert_eq!((s.error, s.listening, s.thinking, s.approval), (0.0, 0.0, 0.0, 0.0));
        assert!(s.beam.is_none());
        assert!((s.halt - HALT_HOLD).abs() < 0.02 && s.dim > 0.99, "{s:?}");
        assert_eq!(m.pace(2.0), None, "the settled border needs no frames");
        // resume: halt fades out, held effects come back
        m.observe(&KratosEvent::Resumed, 2.0);
        run(&mut m, 2.0, 2.6, 0.0);
        let s = m.scene(2.6);
        assert_eq!(s.halt, 0.0);
        assert!(s.approval > 0.9, "the pending request still shows");
    }

    #[test]
    fn the_gate_alone_halts_too() {
        let mut m = Moments::new();
        m.sync(Live { mode: AssistantMode::Executing, listening: false, halted: true }, 0.0);
        assert!(m.halted());
        m.observe(
            &KratosEvent::AgentPointer { seq: 1, x: 5, y: 5, kind: kratos_core::agent_pointer::PointerKind::Move, label: String::new() },
            0.1,
        );
        assert!(m.scene(0.1).beam.is_none());
    }

    #[test]
    fn switches_gate_each_effect_and_the_master_gates_all() {
        let mut t = MomentToggles::default();
        t.set(MomentKind::Error, false);
        let mut m = Moments::new();
        m.set_toggles(t);
        m.observe(&feed(FeedKind::Error, None), 0.0);
        assert_eq!(m.scene(0.1).error, 0.0);
        m.observe(&KratosEvent::Toast { text: "ok".into(), level: ToastLevel::Success }, 0.0);
        assert!(m.scene(0.1).burst.is_some());
        // switching off mid-effect stops it
        t.set(MomentKind::Done, false);
        m.set_toggles(t);
        assert!(m.scene(0.2).burst.is_none());
        // master off: nothing, not even the halt border
        let mut m = Moments::new();
        m.set_toggles(MomentToggles { enabled: false, ..MomentToggles::default() });
        m.sync(live(AssistantMode::Thinking), 0.0);
        m.observe(&KratosEvent::Confirm { pending: Some(confirm()) }, 0.0);
        run(&mut m, 0.0, 1.0, 0.0);
        m.observe(&KratosEvent::Halted { reason: String::new() }, 1.0);
        assert!(m.scene(1.2).is_empty());
        // halt switch off: no border, but still everything suppressed
        let mut t = MomentToggles::default();
        t.set(MomentKind::Halt, false);
        let mut m = Moments::new();
        m.set_toggles(t);
        m.observe(&KratosEvent::Halted { reason: String::new() }, 0.0);
        m.observe(&feed(FeedKind::Error, None), 0.1);
        assert!(m.scene(0.2).is_empty());
    }

    #[test]
    fn beams_follow_pointer_and_first_mark() {
        let mut m = Moments::new();
        let ptr =
            |x, y| KratosEvent::AgentPointer { seq: 1, x, y, kind: kratos_core::agent_pointer::PointerKind::Click, label: String::new() };
        m.observe(&ptr(800, 400), 0.0);
        assert_eq!(m.scene(0.1).beam.map(|b| b.0), Some(BeamKind::Energy));
        m.observe(&ptr(805, 402), 0.1);
        assert!((m.scene(0.1).beam.unwrap().2 - 0.1 / BEAM_SECS).abs() < 1e-4, "a nearby step does not restart it");
        run(&mut m, 0.1, 0.6, 0.0);
        assert!(m.scene(0.6).beam.is_none());
        let marks = |v: Vec<OverlayShape>| KratosEvent::Overlay { shapes: v };
        let circle = OverlayShape::Circle { x: 300, y: 200, radius: 30, label: None, ry: None, color: None };
        m.observe(&marks(vec![circle.clone()]), 1.0);
        let b = m.scene(1.0).beam.unwrap();
        assert_eq!((b.0, b.1), (BeamKind::Ink, [300.0, 200.0]));
        run(&mut m, 1.0, 2.0, 0.0);
        m.observe(&marks(vec![circle.clone(), OverlayShape::Box { x: 0, y: 0, width: 10, height: 10, label: None, color: None }]), 2.0);
        assert!(m.scene(2.0).beam.is_none(), "only the drawing start sweeps");
        m.observe(&marks(vec![]), 3.0);
        m.observe(&marks(vec![OverlayShape::Arrow { from_x: 0, from_y: 0, to_x: 50, to_y: 60, label: None, color: None }]), 3.1);
        assert_eq!(m.scene(3.1).beam.unwrap().1, [50.0, 60.0]);
        // reduced motion drops travelling beams
        m.set_reduced(true);
        assert!(m.scene(3.2).beam.is_none());
        m.observe(&ptr(10, 10), 4.0);
        assert!(m.scene(4.0).beam.is_none());
    }

    #[test]
    fn long_runs_breathe_and_the_timer_wakes_the_loop() {
        let mut m = Moments::new();
        m.sync(live(AssistantMode::Executing), 0.0);
        let p = m.pace(0.5).unwrap();
        assert!(p > 19.0 && p <= LONG_TASK_SECS, "{p}");
        run(&mut m, 0.0, LONG_TASK_SECS + 0.5, 0.0);
        assert!(m.scene(LONG_TASK_SECS + 0.5).watching > 0.0);
        assert_eq!(m.pace(LONG_TASK_SECS + 0.5), Some(SLOW));
        m.set_reduced(true);
        assert_eq!(m.pace(LONG_TASK_SECS + 0.5), None, "a steady dot needs no frames");
        // the hooks
        let mut m = Moments::new();
        m.set_autopilot(true);
        m.set_watching(true);
        run(&mut m, 0.0, 0.5, 0.0);
        let s = m.scene(0.5);
        assert!(s.autopilot > 0.99 && s.watching > 0.0);
    }

    #[test]
    fn edges_and_corners_follow_the_orb() {
        let r = [0, 0, 1920, 1080];
        assert_eq!(nearest_side(r, [1840.0, 980.0]), Side::Right);
        assert_eq!(nearest_side(r, [900.0, 1030.0]), Side::Bottom);
        assert_eq!(nearest_side(r, [40.0, 500.0]), Side::Left);
        assert_eq!(nearest_side(r, [900.0, 20.0]), Side::Top);
        assert_eq!(nearest_corner(r, [1840.0, 980.0]), (false, false));
        assert_eq!(badge_corner(r, [1840.0, 980.0]), (false, true), "badge sits top-right, away from the orb");
        assert_eq!(corner_box(r, (false, false), 240), [1680, 840, 1920, 1080]);
        assert_eq!(strip(r, Side::Top, 40), Some([0, 0, 1920, 40]));
        assert_eq!(strip(r, Side::Right, 40), Some([1880, 40, 1920, 1040]), "sides fit between top and bottom");
        // clipped to the desktop
        assert_eq!(box_around([10.0, 10.0], 50.0, r), Some([0, 0, 60, 60]));
        assert_eq!(box_around([-500.0, 10.0], 50.0, r), None);
    }

    #[test]
    fn listening_paints_one_strip_and_halt_frames_every_monitor() {
        let stage = Stage::new(Some(([1840, 980], 45.0)), None, &mon());
        let scene = Scene { listening: 0.8, ..Scene::default() };
        let plans = edge_plans(&scene, &stage);
        assert_eq!(plans.len(), 1);
        assert_eq!((plans[0].monitor, plans[0].side), (0, Side::Right));
        let f = paint_edge(&plans[0], &scene, &stage, [0.2, 0.8, 1.0]).unwrap();
        assert_eq!(f.origin, [1920 - edge_thickness(1.25), edge_thickness(1.25)]);
        let w = f.raster.w;
        let near = f.raster.alpha(w - 1, 900);
        let far = f.raster.alpha(w - 1, 10);
        assert!(near > far && far > 0.0, "peaked where the orb faces the edge: {near} {far}");
        assert!(f.raster.alpha(0, 900) < near, "fades inward");
        let halt = Scene { halt: 0.6, ..Scene::default() };
        assert_eq!(edge_plans(&halt, &stage).len(), 8);
        let error = Scene { error: 1.0, ..Scene::default() };
        let plans = edge_plans(&error, &stage);
        assert_eq!(plans.len(), 4);
        assert!(plans.iter().all(|p| p.monitor == 0), "the error flashes on the orb's monitor");
        let top = plans.iter().find(|p| p.side == Side::Top).unwrap();
        let f = paint_edge(top, &error, &stage, [0.2, 0.8, 1.0]).unwrap();
        assert!(f.raster.alpha(960, 0) > 0.9 && f.raster.alpha(960, f.raster.h - 1) < 0.2);
        assert!(f.raster.w == 1920, "full width, inside the monitor");
    }

    #[test]
    fn orb_effects_paint_inside_their_box() {
        let stage = Stage::new(Some(([1840, 980], 45.0)), None, &mon());
        let acc = [1.0, 0.23, 0.12];
        assert!(paint_orb(&Scene::default(), &stage, acc).is_none());
        let s = Scene {
            thinking: 1.0,
            thinking_phase: 0.25,
            chip: 1.0,
            chip_scale: 1.0,
            burst: Some(0.3),
            burst_motion: true,
            ..Scene::default()
        };
        let f = paint_orb(&s, &stage, acc).unwrap();
        assert!(f.origin[0] + f.raster.w as i32 <= 1920 && f.origin[1] + f.raster.h as i32 <= 1080, "clipped to the monitor");
        let c = [1840 - f.origin[0], 980 - f.origin[1]];
        let ring_px = (45.0 * 1.18) as i32;
        assert!(f.raster.alpha(c[0] as u32, (c[1] + ring_px) as u32) > 0.2, "shimmer ring around the orb");
        assert!(f.raster.alpha(c[0] as u32, c[1] as u32) < 0.05, "the orb itself stays clear");
        assert_eq!(stage.chip_side(), -1.0, "orb near the bottom: chip above");
        // hidden orb: no orb effects
        let hidden = Stage::new(None, Some([1840.0, 980.0]), &mon());
        assert!(paint_orb(&s, &hidden, acc).is_none());
        // halt dim darkens the orb
        let f = paint_orb(&Scene { dim: 1.0, ..Scene::default() }, &stage, acc).unwrap();
        let c = [1840 - f.origin[0], 980 - f.origin[1]];
        assert!(f.raster.alpha(c[0] as u32, c[1] as u32) > 0.5);
    }

    #[test]
    fn beams_paint_only_their_visible_stretch() {
        let stage = Stage::new(Some(([1840, 980], 45.0)), None, &mon());
        let s = Scene { beam: Some((BeamKind::Energy, [300.0, 200.0], 0.3)), ..Scene::default() };
        let f = paint_beam(&s, &stage, [0.2, 0.8, 1.0]).unwrap();
        assert!(f.raster.w < 700 && f.raster.h < 700, "a small moving box, not the whole path: {}x{}", f.raster.w, f.raster.h);
        let path = beam_path(BeamKind::Ink, [0.0, 0.0], [100.0, 0.0]);
        assert_eq!(path.first(), Some(&[0.0, 0.0]));
        assert_eq!(path.last(), Some(&[100.0, 0.0]));
        assert!(path[12][1].abs() > 5.0, "ink curves");
        assert!(beam_path(BeamKind::Energy, [0.0, 0.0], [100.0, 0.0]).iter().all(|p| p[1].abs() < 1e-4));
        let end = Scene { beam: Some((BeamKind::Ink, [300.0, 200.0], 0.99)), ..Scene::default() };
        let f = paint_beam(&end, &stage, [0.2, 0.8, 1.0]).unwrap();
        let o = f.origin;
        assert!(o[0] <= 300 && o[1] <= 200, "the arrival flare is inside the box");
    }

    #[test]
    fn corner_and_badge_stay_on_the_orbs_monitor() {
        let stage = Stage::new(Some(([1840, 980], 45.0)), None, &mon());
        let f = paint_corner(&Scene { approval: 1.0, ..Scene::default() }, &stage).unwrap();
        assert_eq!(f.origin, [1920 - 300, 1080 - 300]);
        assert!(f.raster.alpha(299, 299) > f.raster.alpha(100, 100));
        let label = vec![255u8; 4 * 20 * 10];
        let f = paint_badge(&Scene { autopilot: 1.0, ..Scene::default() }, &stage, [0.2, 0.8, 1.0], Some((&label, 20, 10))).unwrap();
        assert!(f.origin[1] < 100 && f.origin[0] > 1500, "top-right: {:?}", f.origin);
        assert!(f.origin[0] + f.raster.w as i32 <= 1920);
    }

    #[test]
    fn bgra_is_premultiplied() {
        let mut r = Raster::new(2, 1);
        r.over(0, 0, [1.0, 0.5, 0.0], 0.5);
        let b = r.to_bgra();
        assert_eq!(&b[0..4], &[0, 64, 128, 128]);
        assert_eq!(&b[4..8], &[0, 0, 0, 0]);
        assert!(!r.is_blank());
    }
}
