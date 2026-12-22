//! The KRATOS ghost cursor: a second, glowing pointer that shows what KRATOS
//! is doing with the mouse and keyboard. It moves in a shallow arc that slows
//! into the target, dips when it presses, rings the control it means to use
//! (solid when it was found by name, dashed when it is a guess) and draws the
//! coming steps as a faint numbered path.
//!
//! Before every injected click, move, drag, scroll or keystroke the action
//! engine emits [`KratosEvent::AgentPointer`](kratos_core::KratosEvent). The
//! ghost glides there on a critically damped spring (≈ 180 ms, no overshoot)
//! and reports arrival on the [`ArrivalBoard`](kratos_core::agent_pointer::ArrivalBoard),
//! which releases the real input; clicks then ripple, double-clicks ripple
//! twice, typing shows a "typing…" chip (secrets already masked by the
//! engine), drags leave a trail and scrolls show chevrons. A small glass chip
//! carries the caveman step ("click Search"). 1.5 s after the last step the
//! ghost fades out.
//!
//! [`Ghost`] is the pure state machine and CPU painter (tested on every OS);
//! [`GhostOverlay`] puts its frames on a click-through, capture-excluded
//! layered window (Windows) and registers it as the board's presenter.

mod ink;
mod marks;
#[cfg(test)]
#[allow(unused_imports)] // used by the gallery tests as they land
pub use marks::Marks;
pub use marks::MarksOverlay;

use super::orb::paint::{Canvas, Painter};
use super::orb::render::srgb_to_linear;
use kratos_core::agent_pointer::{ArrivalBoard, PointerKind, PresenterGuard};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Time for the ghost to cover 99 % of any distance.
pub const ARRIVE_SECS: f32 = 0.18;
/// Spring rate: a critically damped spring keeps `(1 + ωt)·e^(−ωt)` of its
/// distance after `t`; that is 1 % at `ωt ≈ 6.64`.
const OMEGA: f32 = 6.64 / ARRIVE_SECS;
/// Close enough to count as arrived (px).
const ARRIVE_PX: f32 = 2.0;
/// The ghost stays this long after the last step, then fades.
pub const FADE_AFTER: f32 = 1.5;
const FADE_OUT_SECS: f32 = 0.35;
const FADE_IN_SECS: f32 = 0.12;
const RIPPLE_SECS: f32 = 0.5;
/// Gap between the two ripples of a double-click.
const DOUBLE_GAP: f32 = 0.11;
const SCROLL_SECS: f32 = 0.7;
/// The drag trail lingers this long after the drop.
const TRAIL_LINGER: f32 = 0.45;
const TRAIL_POINTS: usize = 96;
/// Largest bitmap painted per frame (px per side), so a long drag never
/// turns into a full-screen software render.
const MAX_SIDE: i32 = 1400;
/// Frame pacing of the ghost (≈ 120 Hz; it only runs while visible).
const FRAME: Duration = Duration::from_micros(8_333);
/// Pointer size relative to the 32 px design grid of `hud::cursor`.
const POINTER_SCALE: f32 = 1.2;
/// The arc bows out by this share of the distance, up to [`BEND_MAX`] px.
const BEND: f32 = 0.14;
const BEND_MAX: f32 = 90.0;
/// How long the pointer dips when a click lands.
const PRESS_SECS: f32 = 0.18;

/// A critically damped 2-D spring, stepped exactly (frame-rate independent).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub target: [f32; 2],
}

impl Spring {
    pub fn at(p: [f32; 2]) -> Self {
        Self { pos: p, vel: [0.0; 2], target: p }
    }

    pub fn step(&mut self, dt: f32) {
        let dt = dt.max(0.0);
        let e = (-OMEGA * dt).exp();
        for i in 0..2 {
            let a = self.pos[i] - self.target[i];
            let b = self.vel[i] + OMEGA * a;
            let x = (a + b * dt) * e;
            self.vel[i] = (b - OMEGA * (a + b * dt)) * e;
            self.pos[i] = self.target[i] + x;
        }
    }

    pub fn distance(&self) -> f32 {
        ((self.pos[0] - self.target[0]).powi(2) + (self.pos[1] - self.target[1]).powi(2)).sqrt()
    }
}

/// One monitor: `[l, t, r, b]` in physical virtual-desktop px and its DPI scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub rect: [i32; 4],
    pub scale: f32,
}

/// The monitor showing `p` (or the nearest one; a 1× box around `p` when none are known).
pub fn monitor_for(monitors: &[Monitor], p: [i32; 2]) -> Monitor {
    let dist = |m: &Monitor| {
        let dx = (m.rect[0] - p[0]).max(p[0] - (m.rect[2] - 1)).max(0) as i64;
        let dy = (m.rect[1] - p[1]).max(p[1] - (m.rect[3] - 1)).max(0) as i64;
        dx * dx + dy * dy
    };
    monitors
        .iter()
        .filter(|m| m.rect[2] > m.rect[0] && m.rect[3] > m.rect[1])
        .min_by_key(|m| dist(m))
        .map(|m| Monitor { rect: m.rect, scale: if m.scale.is_finite() && m.scale > 0.0 { m.scale } else { 1.0 } })
        .unwrap_or(Monitor { rect: [p[0] - 2048, p[1] - 2048, p[0] + 2048, p[1] + 2048], scale: 1.0 })
}

/// Bounding box of every monitor (the virtual desktop).
pub fn desktop_bounds(monitors: &[Monitor], fallback: [i32; 4]) -> [i32; 4] {
    monitors.iter().map(|m| m.rect).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]).unwrap_or(fallback)
}

/// `a ∩ b`, or `None` when they do not overlap.
pub fn intersect(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// What KRATOS knows about the control it is about to use.
#[allow(dead_code)] // contract: the presence layer fills these in
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aim {
    /// The control's screen rectangle (physical px, `[left, top, right,
    /// bottom]`) when known; it gets the ring.
    pub rect: Option<[i32; 4]>,
    /// `true`: found by name in the accessibility tree (solid ring).
    /// `false`: a guess from pixels (dashed ring).
    pub identified: bool,
}

/// One coming step of a flight plan, drawn as a faint numbered waypoint.
#[allow(dead_code)] // contract: the presence layer fills these in
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStep {
    /// Screen point (physical px).
    pub at: [i32; 2],
    /// Short label ("Search"), may be empty.
    pub label: String,
}

/// One step as the HUD received it.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerEvent {
    pub seq: u64,
    pub at: [i32; 2],
    pub kind: PointerKind,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RippleKind {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Ripple {
    at: [f32; 2],
    /// Seconds since it started (negative = still waiting to start).
    age: f32,
    kind: RippleKind,
}

#[derive(Clone, Debug)]
struct Awaiting {
    seq: u64,
    kind: PointerKind,
    elapsed: f32,
}

/// The ghost cursor's state (positions in physical virtual-desktop px).
#[derive(Debug)]
pub struct Ghost {
    spring: Spring,
    /// 0..1 visibility.
    alpha: f32,
    /// Seconds since the last step arrived (or was received).
    idle: f32,
    awaiting: Option<Awaiting>,
    ripples: Vec<Ripple>,
    label: String,
    /// The mini chip under the label ("typing…", a key chord).
    mini: Option<String>,
    typing: bool,
    /// Scroll direction (+1 up, −1 down) and age.
    scroll: Option<(f32, f32)>,
    trail: VecDeque<[f32; 2]>,
    dragging: bool,
    /// Seconds since the drop (trail fade-out).
    trail_age: f32,
    /// Seconds since the ghost appeared (dots animation).
    clock: f32,
    /// The current target's certainty (`aimed` once it was told) and the
    /// steps still to come.
    aim: Aim,
    aimed: bool,
    plan: Vec<PlanStep>,
    /// The arc of this glide: its sideways bow and the straight distance.
    bend: [f32; 2],
    span: f32,
}

impl Default for Ghost {
    fn default() -> Self {
        Self::new()
    }
}

impl Ghost {
    pub fn new() -> Self {
        Self {
            spring: Spring::at([0.0; 2]),
            alpha: 0.0,
            idle: FADE_AFTER + FADE_OUT_SECS,
            awaiting: None,
            ripples: Vec::new(),
            label: String::new(),
            mini: None,
            typing: false,
            scroll: None,
            trail: VecDeque::new(),
            dragging: false,
            trail_age: 0.0,
            clock: 0.0,
            aim: Aim::default(),
            aimed: false,
            plan: Vec::new(),
            bend: [0.0; 2],
            span: 0.0,
        }
    }

    /// What is known about the current target (after [`Ghost::push`]).
    #[allow(dead_code)] // contract: called by the presence layer
    pub fn set_aim(&mut self, aim: Aim) {
        self.aim = aim;
        self.aimed = true;
    }

    /// The steps after the current one, in order; empty removes the plan.
    #[allow(dead_code)] // contract: called by the presence layer
    pub fn set_plan(&mut self, plan: Vec<PlanStep>) {
        self.plan = plan;
    }

    /// On screen at all.
    pub fn visible(&self) -> bool {
        self.alpha > 0.0 || self.awaiting.is_some()
    }

    #[cfg(test)]
    pub fn position(&self) -> [f32; 2] {
        self.shown()
    }

    /// Where the pointer is drawn: the spring's straight run bowed into an arc.
    fn shown(&self) -> [f32; 2] {
        if self.span <= 1.0 {
            return self.spring.pos;
        }
        let done = (1.0 - self.spring.distance() / self.span).clamp(0.0, 1.0);
        let k = (std::f32::consts::PI * done).sin();
        [self.spring.pos[0] + self.bend[0] * k, self.spring.pos[1] + self.bend[1] * k]
    }

    /// Starts a glide from where the pointer is drawn now to `target`.
    fn glide(&mut self, target: [f32; 2]) {
        // taking over mid-flight: carry on from the pixel on screen
        self.spring.pos = self.shown();
        self.spring.target = target;
        let d = [target[0] - self.spring.pos[0], target[1] - self.spring.pos[1]];
        self.span = d[0].hypot(d[1]);
        self.bend = [0.0; 2];
        // a drag follows its real path
        if self.span > 24.0 && !self.dragging {
            let reach = (self.span * BEND).min(BEND_MAX) / self.span;
            // perpendicular, bowing upwards
            let side = if d[0] >= 0.0 { 1.0 } else { -1.0 };
            self.bend = [d[1] * reach * side, -d[0] * reach * side];
        }
    }

    /// 0..1..0 while a click is pressing.
    fn press(&self) -> f32 {
        self.ripples
            .iter()
            .filter(|r| (0.0..PRESS_SECS).contains(&r.age))
            .map(|r| (std::f32::consts::PI * r.age / PRESS_SECS).sin())
            .fold(0.0, f32::max)
    }

    /// Takes a step. `pointer_now` is where the real pointer is (the ghost
    /// launches from there when it was hidden). Returns sequence numbers that
    /// count as arrived right away (a superseded step).
    pub fn push(&mut self, ev: &PointerEvent, pointer_now: Option<[i32; 2]>) -> Vec<u64> {
        let mut arrived = Vec::new();
        if let Some(prev) = self.awaiting.take() {
            self.land(&prev.kind);
            arrived.push(prev.seq);
        }
        let target = [ev.at[0] as f32, ev.at[1] as f32];
        let hidden = !self.visible();
        if hidden {
            let from = if ev.kind.is_keyboard() { ev.at } else { pointer_now.unwrap_or(ev.at) };
            self.spring = Spring::at([from[0] as f32, from[1] as f32]);
            self.span = 0.0;
            self.ripples.clear();
            self.trail.clear();
            self.dragging = false;
            self.scroll = None;
            self.clock = 0.0;
        }
        // keystrokes go where the focus is: a visible ghost stays put
        if !(ev.kind.is_keyboard() && !hidden) {
            self.glide(target);
        }
        self.aimed = false;
        self.label = sentence(&ev.label);
        self.typing = matches!(ev.kind, PointerKind::Type { .. });
        self.mini = match &ev.kind {
            PointerKind::Type { .. } => Some("typing".into()),
            PointerKind::Key { combo } => Some(combo.trim().to_ascii_uppercase()),
            _ => None,
        };
        if matches!(ev.kind, PointerKind::DragStart) {
            self.trail.clear();
            self.trail_age = 0.0;
        }
        self.idle = 0.0;
        self.awaiting = Some(Awaiting { seq: ev.seq, kind: ev.kind.clone(), elapsed: 0.0 });
        arrived
    }

    /// The effect of a step once the ghost is there.
    fn land(&mut self, kind: &PointerKind) {
        let at = self.spring.target;
        match kind {
            PointerKind::Click => self.ripples.push(Ripple { at, age: 0.0, kind: RippleKind::Left }),
            PointerKind::DoubleClick => {
                self.ripples.push(Ripple { at, age: 0.0, kind: RippleKind::Left });
                self.ripples.push(Ripple { at, age: -DOUBLE_GAP, kind: RippleKind::Left });
            }
            PointerKind::RightClick => self.ripples.push(Ripple { at, age: 0.0, kind: RippleKind::Right }),
            PointerKind::Scroll { dy } => self.scroll = Some((if *dy > 0 { 1.0 } else { -1.0 }, 0.0)),
            PointerKind::DragStart => {
                self.dragging = true;
                self.trail.clear();
                self.trail.push_back(at);
            }
            PointerKind::DragEnd => {
                self.dragging = false;
                self.trail_age = 0.0;
            }
            PointerKind::Move | PointerKind::Type { .. } | PointerKind::Key { .. } => {}
        }
    }

    /// Advances `dt` seconds; returns the sequence numbers that arrived.
    pub fn step(&mut self, dt: f32) -> Vec<u64> {
        let dt = dt.clamp(0.0, 0.1);
        let mut arrived = Vec::new();
        self.clock += dt;
        self.spring.step(dt);
        if let Some(a) = self.awaiting.as_mut() {
            a.elapsed += dt;
            if a.elapsed >= ARRIVE_SECS || self.spring.distance() <= ARRIVE_PX {
                if let Some(a) = self.awaiting.take() {
                    self.land(&a.kind);
                    arrived.push(a.seq);
                }
                self.idle = 0.0;
            }
        } else {
            self.idle += dt;
        }
        if self.dragging || !self.trail.is_empty() {
            let p = self.spring.pos;
            if self.dragging && self.trail.back().is_none_or(|b| (b[0] - p[0]).abs() + (b[1] - p[1]).abs() > 1.5) {
                self.trail.push_back(p);
                if self.trail.len() > TRAIL_POINTS {
                    self.trail.pop_front();
                }
            }
            if !self.dragging {
                self.trail_age += dt;
                // keep following into the drop point, then let the trail go
                if self.spring.distance() > ARRIVE_PX {
                    self.trail.push_back(p);
                    if self.trail.len() > TRAIL_POINTS {
                        self.trail.pop_front();
                    }
                } else if self.trail_age > TRAIL_LINGER + ARRIVE_SECS {
                    self.trail.clear();
                }
            }
        }
        for r in &mut self.ripples {
            r.age += dt;
        }
        self.ripples.retain(|r| r.age < RIPPLE_SECS);
        if let Some((_, age)) = self.scroll.as_mut() {
            *age += dt;
        }
        if self.scroll.is_some_and(|(_, age)| age > SCROLL_SECS) {
            self.scroll = None;
        }
        let fading = self.awaiting.is_none() && self.idle > FADE_AFTER && !self.dragging;
        self.alpha = if fading { self.alpha - dt / FADE_OUT_SECS } else { self.alpha + dt / FADE_IN_SECS }.clamp(0.0, 1.0);
        if self.alpha <= 0.0 && fading {
            self.ripples.clear();
            self.trail.clear();
            self.mini = None;
            self.scroll = None;
        }
        arrived
    }

    /// Paints the current frame: the bitmap and its screen origin. `None`
    /// while hidden. `accent` is the orb colour (sRGB 0..1).
    pub fn paint(&self, painter: &Painter, accent: [f32; 3], monitors: &[Monitor]) -> Option<(Canvas, [i32; 2])> {
        if !self.visible() || self.alpha <= 0.0 {
            return None;
        }
        let pos = self.shown();
        let ip = [pos[0].round() as i32, pos[1].round() as i32];
        let mon = monitor_for(monitors, ip);
        let s = mon.scale;
        let u = s * POINTER_SCALE;
        // what is drawn, in virtual px
        let mut bbox = [pos[0] - 16.0 * u, pos[1] - 16.0 * u, pos[0] + 30.0 * u, pos[1] + 34.0 * u];
        for r in &self.ripples {
            let reach = 34.0 * s;
            bbox = union(bbox, [r.at[0] - reach, r.at[1] - reach, r.at[0] + reach, r.at[1] + reach]);
        }
        for p in &self.trail {
            bbox = union(bbox, [p[0] - 8.0 * s, p[1] - 8.0 * s, p[0] + 8.0 * s, p[1] + 8.0 * s]);
        }
        if self.scroll.is_some() {
            bbox = union(bbox, [pos[0] - 14.0 * s, pos[1] - 52.0 * s, pos[0] + 14.0 * s, pos[1] + 52.0 * s]);
        }
        let aim = self.aim_rect(s);
        if let Some(r) = aim {
            bbox = union(bbox, [r[0] - 8.0 * s, r[1] - 8.0 * s, r[2] + 8.0 * s, r[3] + 8.0 * s]);
        }
        let chip = self.chip_rect(painter, pos, s, mon.rect);
        if let Some((rect, _, mini)) = &chip {
            bbox = union(bbox, *rect);
            if let Some(m) = mini {
                bbox = union(bbox, *m);
            }
        }
        // never larger than MAX_SIDE around the pointer, never off the desktop
        let around = [ip[0] - MAX_SIDE / 2, ip[1] - MAX_SIDE / 2, ip[0] + MAX_SIDE / 2, ip[1] + MAX_SIDE / 2];
        let want = [bbox[0].floor() as i32 - 2, bbox[1].floor() as i32 - 2, bbox[2].ceil() as i32 + 2, bbox[3].ceil() as i32 + 2];
        let rect = intersect(want, around).and_then(|r| intersect(r, desktop_bounds(monitors, mon.rect)))?;
        let origin = [rect[0], rect[1]];
        let mut c = Canvas::new((rect[2] - rect[0]) as u32, (rect[3] - rect[1]) as u32);
        let local = |p: [f32; 2]| [p[0] - origin[0] as f32, p[1] - origin[1] as f32];
        let acc = accent.map(srgb_to_linear);
        let a = self.alpha;
        if let Some(r) = aim {
            let [x0, y0] = local([r[0], r[1]]);
            let [x1, y1] = local([r[2], r[3]]);
            let radius = if self.aim.rect.is_some() { 9.0 * s } else { (x1 - x0) * 0.5 };
            paint_aim(&mut c, [x0, y0, x1, y1], radius, self.aim.identified, acc, s, a);
        }
        self.paint_trail(&mut c, &local, acc, s, a);
        for r in &self.ripples {
            paint_ripple(&mut c, local(r.at), r, acc, s, a);
        }
        if let Some((dir, age)) = self.scroll {
            paint_chevrons(&mut c, local(pos), dir, age, acc, s, a);
        }
        paint_pointer(&mut c, local(pos), acc, u * (1.0 - 0.16 * self.press()), a);
        if let Some((rect, text, mini)) = chip {
            let r = [rect[0] - origin[0] as f32, rect[1] - origin[1] as f32, rect[2] - origin[0] as f32, rect[3] - origin[1] as f32];
            paint_chip(&mut c, painter, r, &text, acc, s, a, true);
            if let (Some(m), Some(word)) = (mini, &self.mini) {
                let m = [m[0] - origin[0] as f32, m[1] - origin[1] as f32, m[2] - origin[0] as f32, m[3] - origin[1] as f32];
                let shown = if self.typing { typing_text(word, self.clock) } else { word.clone() };
                paint_chip(&mut c, painter, m, &shown, acc, s, a * 0.92, false);
            }
        }
        Some((c, origin))
    }

    /// The ring around the control being used: its rectangle when known, else
    /// a circle on the target. It closes in as the pointer arrives.
    fn aim_rect(&self, s: f32) -> Option<[f32; 4]> {
        if !self.aimed {
            return None;
        }
        let far = if self.span > 1.0 { (self.spring.distance() / self.span).clamp(0.0, 1.0) } else { 0.0 };
        let pad = (5.0 + 14.0 * far) * s;
        Some(match self.aim.rect {
            Some(r) => {
                let [l, t, r, b] = r.map(|v| v as f32);
                [l - pad, t - pad, r + pad, b + pad]
            }
            None => {
                let [x, y] = self.spring.target;
                let reach = 11.0 * s + pad;
                [x - reach, y - reach, x + reach, y + reach]
            }
        })
    }

    /// The coming steps as a faint numbered path: the bitmap and its screen
    /// origin. It depends on the plan alone, so it has its own window and is
    /// painted only when the plan changes. Steps farther than [`MAX_SIDE`]
    /// from the next one are left out.
    pub fn paint_plan(&self, painter: &Painter, accent: [f32; 3], monitors: &[Monitor]) -> Option<(Canvas, [i32; 2])> {
        let points: Vec<[f32; 2]> = self.plan.iter().map(|p| [p.at[0] as f32, p.at[1] as f32]).collect();
        let here = *points.first()?;
        let mon = monitor_for(monitors, [here[0] as i32, here[1] as i32]);
        let s = mon.scale;
        let mut bbox = [here[0], here[1], here[0], here[1]];
        for (p, step) in points.iter().zip(&self.plan) {
            let label = step.label.as_str();
            let w = if label.is_empty() { 0.0 } else { painter.body_width(label, 11.0 * s) + 20.0 * s };
            bbox = union(bbox, [p[0] - 60.0 * s, p[1] - 60.0 * s, p[0] + 60.0 * s + w, p[1] + 60.0 * s]);
        }
        let want = [bbox[0].floor() as i32, bbox[1].floor() as i32, bbox[2].ceil() as i32, bbox[3].ceil() as i32];
        let near =
            [here[0] as i32 - MAX_SIDE / 2, here[1] as i32 - MAX_SIDE / 2, here[0] as i32 + MAX_SIDE / 2, here[1] as i32 + MAX_SIDE / 2];
        let rect = intersect(want, near).and_then(|r| intersect(r, desktop_bounds(monitors, mon.rect)))?;
        let origin = [rect[0], rect[1]];
        let mut c = Canvas::new((rect[2] - rect[0]) as u32, (rect[3] - rect[1]) as u32);
        let local = |p: [f32; 2]| [p[0] - origin[0] as f32, p[1] - origin[1] as f32];
        let acc = accent.map(srgb_to_linear);
        for pair in points.windows(2) {
            paint_leg(&mut c, local(pair[0]), local(pair[1]), acc, s);
        }
        for (i, step) in self.plan.iter().enumerate() {
            let at = local(points[i]);
            paint_waypoint(&mut c, painter, at, i + 2, &step.label, acc, s);
        }
        Some((c, origin))
    }

    /// Label chip (and mini chip) rectangles in virtual px: right of and below
    /// the pointer, flipped left / up when that would leave the monitor.
    fn chip_rect(&self, painter: &Painter, pos: [f32; 2], s: f32, mon: [i32; 4]) -> Option<([f32; 4], String, Option<[f32; 4]>)> {
        if self.label.is_empty() {
            return None;
        }
        let px = 12.0 * s;
        let w = painter.body_width(&self.label, px) + 26.0 * s;
        let h = 24.0 * s;
        let mini_w = self.mini.as_ref().map(|m| painter.body_width(&typing_text(m, 0.9), 10.5 * s) + 18.0 * s);
        let mini_h = 19.0 * s;
        let total_h = h + mini_w.map_or(0.0, |_| 5.0 * s + mini_h);
        let mut x0 = pos[0] + 26.0 * s;
        if x0 + w.max(mini_w.unwrap_or(0.0)) > mon[2] as f32 - 4.0 {
            x0 = pos[0] - 14.0 * s - w.max(mini_w.unwrap_or(0.0));
        }
        let mut y0 = pos[1] + 24.0 * s;
        if y0 + total_h > mon[3] as f32 - 4.0 {
            y0 = pos[1] - 12.0 * s - total_h;
        }
        let rect = [x0, y0, x0 + w, y0 + h];
        let mini = mini_w.map(|mw| [x0, y0 + h + 5.0 * s, x0 + mw, y0 + h + 5.0 * s + mini_h]);
        Some((rect, self.label.clone(), mini))
    }

    fn paint_trail(&self, c: &mut Canvas, local: &impl Fn([f32; 2]) -> [f32; 2], acc: [f32; 3], s: f32, a: f32) {
        if self.trail.len() < 2 {
            return;
        }
        let fade = if self.dragging { 1.0 } else { (1.0 - (self.trail_age - ARRIVE_SECS).max(0.0) / TRAIL_LINGER).clamp(0.0, 1.0) };
        let n = self.trail.len();
        for (i, (p, q)) in self.trail.iter().zip(self.trail.iter().skip(1)).enumerate() {
            let k = (i + 1) as f32 / n as f32;
            let (p, q) = (local(*p), local(*q));
            let r = (1.2 + 1.6 * k) * s;
            let bounds =
                [p[0].min(q[0]) - r - 6.0 * s, p[1].min(q[1]) - r - 6.0 * s, p[0].max(q[0]) + r + 6.0 * s, p[1].max(q[1]) + r + 6.0 * s];
            // soft halo, then the bright core line
            soft_fill(c, bounds, acc, 0.22 * k * fade * a, 4.0 * s, |x, y| seg_dist([x, y], p, q) - r);
            c.fill_sdf(bounds, mix(acc, [1.0; 3], 0.35), 0.85 * k * fade * a, |x, y| seg_dist([x, y], p, q) - r);
        }
    }
}

/// "click Search" → "Click Search".
fn sentence(label: &str) -> String {
    let mut chars = label.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The ring around a control: solid when it was found by name, dashed when it
/// is a guess. A dark keyline under it keeps it visible on any background.
fn paint_aim(c: &mut Canvas, r: [f32; 4], radius: f32, identified: bool, acc: [f32; 3], s: f32, a: f32) {
    let b = [r[0] - 8.0 * s, r[1] - 8.0 * s, r[2] + 8.0 * s, r[3] + 8.0 * s];
    let period = 11.0 * s;
    // x + y advances along every side, so the dashes run all the way round
    let dash = |x: f32, y: f32| -> f32 {
        if identified {
            return 0.0;
        }
        let phase = ((x + y) / period).rem_euclid(1.0);
        ((phase - 0.5).abs() - 0.27).max(0.0) * period
    };
    let edge = |x: f32, y: f32| round_box([x, y], r, radius).abs();
    c.fill_sdf(b, [0.004; 3], 0.85 * a, |x, y| (edge(x, y) - 2.0 * s).max(dash(x, y)));
    soft_fill(c, b, acc, 0.16 * a, 3.5 * s, |x, y| (edge(x, y) - 0.8 * s).max(dash(x, y)));
    c.fill_sdf(b, mix(acc, [1.0; 3], 0.15), a, |x, y| (edge(x, y) - 1.0 * s).max(dash(x, y)));
}

/// One leg of the flight plan: a gently curved row of dots.
fn paint_leg(c: &mut Canvas, from: [f32; 2], to: [f32; 2], acc: [f32; 3], s: f32) {
    let d = [to[0] - from[0], to[1] - from[1]];
    let len = d[0].hypot(d[1]);
    if len < 44.0 * s {
        return;
    }
    let side = if d[0] >= 0.0 { 1.0 } else { -1.0 };
    let bow = (len * BEND).min(BEND_MAX) / len;
    let mid = [(from[0] + to[0]) * 0.5 + d[1] * bow * side, (from[1] + to[1]) * 0.5 - d[0] * bow * side];
    let step = 11.0 * s;
    let n = (len / step) as usize;
    for i in 1..n {
        let t = i as f32 / n as f32;
        // keep clear of the waypoints at both ends
        if t * len < 18.0 * s || (1.0 - t) * len < 18.0 * s {
            continue;
        }
        let q = |a: f32, m: f32, b: f32| (1.0 - t) * (1.0 - t) * a + 2.0 * (1.0 - t) * t * m + t * t * b;
        let p = [q(from[0], mid[0], to[0]), q(from[1], mid[1], to[1])];
        let r = 1.7 * s;
        let b = [p[0] - r - 4.0, p[1] - r - 4.0, p[0] + r + 4.0, p[1] + r + 4.0];
        let dist = |x: f32, y: f32| ((x - p[0]).powi(2) + (y - p[1]).powi(2)).sqrt() - r;
        c.fill_sdf(b, [0.004; 3], 0.40, |x, y| dist(x, y) - 1.2 * s);
        c.fill_sdf(b, mix(acc, [1.0; 3], 0.5), 0.70, dist);
    }
}

/// A numbered waypoint of the flight plan with its short label.
fn paint_waypoint(c: &mut Canvas, painter: &Painter, at: [f32; 2], number: usize, label: &str, acc: [f32; 3], s: f32) {
    let r = 10.0 * s;
    let b = [at[0] - r - 8.0 * s, at[1] - r - 8.0 * s, at[0] + r + 8.0 * s, at[1] + r + 8.0 * s];
    let dist = |x: f32, y: f32| ((x - at[0]).powi(2) + (y - at[1]).powi(2)).sqrt() - r;
    soft_fill(c, b, [0.0; 3], 0.22, 3.0 * s, dist);
    c.fill_sdf(b, [0.010, 0.011, 0.016], 0.86, dist);
    c.fill_sdf(b, mix(acc, [1.0; 3], 0.35), 0.80, |x, y| (dist(x, y) + 0.7 * s).abs() - 0.7 * s);
    let text = number.to_string();
    let px = 11.0 * s;
    let w = painter.body_width(&text, px);
    painter.body_text(c, &text, px, (at[0] - w * 0.5).round(), (at[1] + px * 0.36).round(), [1.0; 3], 0.92);
    if !label.is_empty() {
        let w = painter.body_width(label, px) + 14.0 * s;
        let chip = [at[0] + r + 5.0 * s, at[1] - 9.0 * s, at[0] + r + 5.0 * s + w, at[1] + 9.0 * s];
        let around = [chip[0] - 4.0, chip[1] - 4.0, chip[2] + 4.0, chip[3] + 4.0];
        c.fill_sdf(around, [0.010, 0.011, 0.016], 0.74, |x, y| round_box([x, y], chip, 9.0 * s));
        painter.body_text(c, label, px, (chip[0] + 7.0 * s).round(), (at[1] + px * 0.36).round(), [1.0; 3], 0.85);
    }
}

/// "typing" with 0..3 animated dots (always the same width budget).
fn typing_text(word: &str, clock: f32) -> String {
    if word != "typing" {
        return word.to_string();
    }
    let dots = ((clock.max(0.0) * 3.0) as usize % 3) + 1;
    format!("typing{}", ".".repeat(dots))
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let pa = [p[0] - a[0], p[1] - a[1]];
    let ba = [b[0] - a[0], b[1] - a[1]];
    let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / (ba[0] * ba[0] + ba[1] * ba[1]).max(1e-6)).clamp(0.0, 1.0);
    ((pa[0] - ba[0] * h).powi(2) + (pa[1] - ba[1] * h).powi(2)).sqrt()
}

fn round_box(p: [f32; 2], r: [f32; 4], radius: f32) -> f32 {
    let c = [(r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5];
    let h = [(r[2] - r[0]) * 0.5, (r[3] - r[1]) * 0.5];
    let q = [(p[0] - c[0]).abs() - h[0] + radius, (p[1] - c[1]).abs() - h[1] + radius];
    (q[0].max(0.0).powi(2) + q[1].max(0.0).powi(2)).sqrt() + q[0].max(q[1]).min(0.0) - radius
}

/// Exponential glow outside a shape (`dist` < 0 inside), full inside.
fn soft_fill(c: &mut Canvas, bounds: [f32; 4], color: [f32; 3], alpha: f32, sigma: f32, dist: impl Fn(f32, f32) -> f32) {
    if alpha <= 0.0 {
        return;
    }
    let x0 = bounds[0].floor().max(0.0) as i32;
    let y0 = bounds[1].floor().max(0.0) as i32;
    let x1 = (bounds[2].ceil() as i32).min(c.width as i32);
    let y1 = (bounds[3].ceil() as i32).min(c.height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let d = dist(x as f32 + 0.5, y as f32 + 0.5);
            let cov = if d <= 0.0 { 1.0 } else { (-d / sigma.max(0.1)).exp() };
            if cov > 0.004 {
                c.blend(x, y, color, cov * alpha);
            }
        }
    }
}

/// The KRATOS pointer: soft orb-coloured glow, dark outline, orb-tinted body,
/// a light rim and a bright core at the tip. `u` = px per design unit.
fn paint_pointer(c: &mut Canvas, tip: [f32; 2], acc: [f32; 3], u: f32, a: f32) {
    use crate::hud::cursor::{arrow_sd, ARROW_TIP};
    let sd = |x: f32, y: f32| {
        let p = [ARROW_TIP[0] + (x - tip[0]) / u, ARROW_TIP[1] + (y - tip[1]) / u];
        arrow_sd(p, [0.0, 0.0], 1.0) * u
    };
    let bounds = [tip[0] - 14.0 * u, tip[1] - 14.0 * u, tip[0] + 28.0 * u, tip[1] + 32.0 * u];
    soft_fill(c, bounds, acc, 0.42 * a, 4.5 * u, sd);
    let outline = [0.012, 0.014, 0.02];
    c.fill_sdf(bounds, outline, 0.9 * a, |x, y| sd(x, y) - 1.1 * u.min(1.6));
    let body = mix(acc, [1.0; 3], 0.12);
    c.fill_sdf(bounds, body, a, sd);
    // light rim just inside the edge
    let rim = mix(acc, [1.0; 3], 0.8);
    c.fill_sdf(bounds, rim, 0.85 * a, |x, y| {
        let d = sd(x, y);
        d.max(-d - 1.0 * u.min(1.5))
    });
    // the bright tip says exactly where the input lands
    let r = 1.8 * u;
    c.fill_sdf([tip[0] - r - 2.0, tip[1] - r - 2.0, tip[0] + r + 2.0, tip[1] + r + 2.0], [1.0; 3], 0.95 * a, |x, y| {
        ((x - tip[0]).powi(2) + (y - tip[1]).powi(2)).sqrt() - r * 0.55
    });
}

fn paint_ripple(c: &mut Canvas, at: [f32; 2], r: &Ripple, acc: [f32; 3], s: f32, a: f32) {
    if r.age < 0.0 {
        return;
    }
    let t = (r.age / RIPPLE_SECS).clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - t).powi(3);
    let radius = (6.0 + 24.0 * ease) * s;
    let width = (2.6 - 1.6 * t) * s;
    let fade = (1.0 - t) * a;
    let color = if r.kind == RippleKind::Right { mix(acc, [1.0; 3], 0.55) } else { acc };
    let b = [at[0] - radius - 8.0 * s, at[1] - radius - 8.0 * s, at[0] + radius + 8.0 * s, at[1] + radius + 8.0 * s];
    let ring = |x: f32, y: f32| (((x - at[0]).powi(2) + (y - at[1]).powi(2)).sqrt() - radius).abs() - width * 0.5;
    soft_fill(c, b, color, 0.3 * fade, 3.0 * s, ring);
    c.fill_sdf(b, mix(color, [1.0; 3], 0.25), 0.9 * fade, ring);
    if r.kind == RippleKind::Right {
        // a right-click also shows a small square "menu" mark
        let h = 3.2 * s;
        c.fill_sdf(b, [1.0; 3], 0.8 * fade, |x, y| {
            round_box([x, y], [at[0] + 6.0 * s, at[1] + 6.0 * s, at[0] + 6.0 * s + 2.0 * h, at[1] + 6.0 * s + 2.6 * h], 1.2 * s)
        });
    }
}

fn paint_chevrons(c: &mut Canvas, p: [f32; 2], dir: f32, age: f32, acc: [f32; 3], s: f32, a: f32) {
    let t = (age / SCROLL_SECS).clamp(0.0, 1.0);
    let fade = (1.0 - t).powf(0.7) * a;
    for k in 0..2 {
        let off = (26.0 + 9.0 * k as f32 + 8.0 * t) * s;
        let cy = p[1] - dir * off;
        let w = 7.0 * s;
        let h = 4.0 * s * dir;
        let (l, m, r) = ([p[0] - w, cy + h], [p[0], cy - h], [p[0] + w, cy + h]);
        let b = [p[0] - w - 6.0 * s, cy - 6.0 * s - h.abs(), p[0] + w + 6.0 * s, cy + 6.0 * s + h.abs()];
        let alpha = fade * if k == 0 { 1.0 } else { 0.6 };
        let stroke = 1.3 * s;
        soft_fill(c, b, acc, 0.25 * alpha, 2.5 * s, |x, y| seg_dist([x, y], l, m).min(seg_dist([x, y], m, r)) - stroke);
        c.fill_sdf(b, mix(acc, [1.0; 3], 0.5), alpha, |x, y| seg_dist([x, y], l, m).min(seg_dist([x, y], m, r)) - stroke);
    }
}

/// A Liquid Glass chip: smoked body, top sheen, light rim, accent dot, text.
#[allow(clippy::too_many_arguments)]
fn paint_chip(c: &mut Canvas, painter: &Painter, r: [f32; 4], text: &str, acc: [f32; 3], s: f32, a: f32, dot: bool) {
    let h = r[3] - r[1];
    let radius = h * 0.5;
    let b = [r[0] - 8.0 * s, r[1] - 8.0 * s, r[2] + 8.0 * s, r[3] + 10.0 * s];
    // contact shadow, accent halo, body
    soft_fill(c, b, [0.0; 3], 0.28 * a, 4.0 * s, |x, y| round_box([x, y - 2.0 * s], r, radius));
    soft_fill(c, b, acc, 0.10 * a, 5.0 * s, |x, y| round_box([x, y], r, radius));
    c.fill_sdf(b, mix([0.02, 0.022, 0.03], acc, 0.06), 0.82 * a, |x, y| round_box([x, y], r, radius));
    // top sheen
    let top = [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[1] + h * 0.5];
    c.fill_sdf(b, [1.0; 3], 0.06 * a, |x, y| round_box([x, y], top, radius.min(h * 0.25)));
    // light rim (1 px)
    c.fill_sdf(b, mix([1.0; 3], acc, 0.2), 0.32 * a, |x, y| {
        let d = round_box([x, y], r, radius);
        d.max(-d - 1.0)
    });
    let px = if dot { 12.0 * s } else { 10.5 * s };
    let x = if dot {
        let cy = (r[1] + r[3]) * 0.5;
        let cx = r[0] + 11.0 * s;
        let dr = 2.6 * s;
        soft_fill(c, [cx - 8.0 * s, cy - 8.0 * s, cx + 8.0 * s, cy + 8.0 * s], acc, 0.5 * a, 2.0 * s, |x, y| {
            ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - dr
        });
        r[0] + 19.0 * s
    } else {
        r[0] + 9.0 * s
    };
    let baseline = (r[1] + r[3]) * 0.5 + px * 0.36;
    painter.body_text(c, text, px, x, baseline, [0.96, 0.97, 1.0], 0.97 * a);
}

/// Puts the ghost's frames on screen and registers it as the board's presenter.
pub struct GhostOverlay {
    ghost: Ghost,
    painter: Painter,
    window: crate::platform::LayeredOverlay,
    /// The flight plan's window (created with the first plan).
    plan_window: Option<crate::platform::LayeredOverlay>,
    plan_dirty: bool,
    plan_shown: bool,
    monitors: Vec<Monitor>,
    accent: [f32; 3],
    last: Option<Instant>,
    /// Next frame due (frames are paced; a new step paints at once).
    due: Option<Instant>,
    shown: bool,
    /// The monitor layout should be re-read (the ghost just appeared).
    stale_monitors: bool,
    /// Registered on the arrival board while the overlay exists.
    _presenter: PresenterGuard,
}

impl GhostOverlay {
    /// The overlay window, or `None` where it cannot exist (non-Windows, or
    /// Windows refused the window). Without it the engine never waits.
    pub fn new(accent: [f32; 3]) -> Option<Self> {
        let window = crate::platform::LayeredOverlay::create("KratosAgentCursor")?;
        Some(Self {
            ghost: Ghost::new(),
            painter: Painter::new(),
            window,
            plan_window: None,
            plan_dirty: false,
            plan_shown: false,
            monitors: Vec::new(),
            accent,
            last: None,
            due: None,
            shown: false,
            stale_monitors: true,
            _presenter: ArrivalBoard::global().register(),
        })
    }

    pub fn set_accent(&mut self, accent: [f32; 3]) {
        self.accent = accent;
    }

    pub fn set_monitors(&mut self, monitors: Vec<Monitor>) {
        if !monitors.is_empty() {
            self.monitors = monitors;
        }
        self.stale_monitors = false;
        self.plan_dirty = true;
    }

    /// The monitor layout should be refreshed before the next frame.
    pub fn wants_monitors(&self) -> bool {
        self.stale_monitors
    }

    /// A step from the engine.
    pub fn push(&mut self, ev: &PointerEvent) {
        if !self.ghost.visible() {
            self.last = None;
            self.stale_monitors = true;
        }
        self.due = None;
        let pointer = crate::platform::cursor_screen_position();
        for seq in self.ghost.push(ev, pointer) {
            ArrivalBoard::global().mark_arrived(seq);
        }
    }

    /// See [`Ghost::set_aim`].
    #[allow(dead_code)] // contract: called by the presence layer
    pub fn set_aim(&mut self, aim: Aim) {
        self.ghost.set_aim(aim);
    }

    /// See [`Ghost::set_plan`].
    #[allow(dead_code)] // contract: called by the presence layer
    pub fn set_plan(&mut self, plan: Vec<PlanStep>) {
        if self.ghost.plan != plan {
            self.ghost.set_plan(plan);
            self.plan_dirty = true;
        }
    }

    fn hide_plan(&mut self) {
        if let Some(w) = self.plan_window.as_mut().filter(|_| self.plan_shown) {
            w.hide();
        }
        self.plan_shown = false;
        self.plan_dirty = true;
    }

    fn present_plan(&mut self) {
        if !std::mem::take(&mut self.plan_dirty) {
            return;
        }
        match self.ghost.paint_plan(&self.painter, self.accent, &self.monitors) {
            Some((canvas, origin)) => {
                if self.plan_window.is_none() {
                    self.plan_window = crate::platform::LayeredOverlay::create("KratosAgentPlan");
                }
                if let Some(w) = self.plan_window.as_mut() {
                    self.plan_shown = w.present(origin, canvas.width, canvas.height, &canvas.to_bgra8_srgb());
                }
            }
            None => {
                self.hide_plan();
                self.plan_dirty = false;
            }
        }
    }

    /// Animates and presents one frame; returns when the next frame is due
    /// (`None` = hidden, nothing to do until the next step).
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.ghost.visible() && !self.shown {
            return None;
        }
        if let Some(due) = self.due.filter(|d| now < *d) {
            return Some(due);
        }
        let dt = self.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(1.0 / 120.0);
        self.last = Some(now);
        for seq in self.ghost.step(dt) {
            ArrivalBoard::global().mark_arrived(seq);
        }
        self.present_plan();
        match self.ghost.paint(&self.painter, self.accent, &self.monitors) {
            Some((canvas, origin)) => {
                let bgra = canvas.to_bgra8_srgb();
                self.shown = self.window.present(origin, canvas.width, canvas.height, &bgra);
            }
            None => {
                if self.shown {
                    self.window.hide();
                    self.shown = false;
                }
                self.hide_plan();
                return None;
            }
        }
        let due = now + FRAME;
        self.due = Some(due);
        Some(due)
    }
}

impl Drop for GhostOverlay {
    fn drop(&mut self) {
        self.window.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: u64, at: [i32; 2], kind: PointerKind) -> PointerEvent {
        let label = kratos_core::agent_pointer::caveman_label(&kind, Some("Search"));
        PointerEvent { seq, at, kind, label }
    }

    #[test]
    fn the_spring_arrives_in_about_180_ms_without_overshoot() {
        let mut s = Spring::at([0.0, 0.0]);
        s.target = [800.0, -300.0];
        let start = s.distance();
        let dt = 1.0 / 144.0;
        let mut t = 0.0;
        let mut last = start;
        let mut within_1pct = None;
        while t < 0.4 {
            s.step(dt);
            t += dt;
            let d = s.distance();
            assert!(d <= last + 1e-3, "monotonic: no overshoot or bounce");
            assert!(s.pos[0] <= 800.0 + 1e-3, "never past the target");
            last = d;
            if within_1pct.is_none() && d <= start * 0.01 {
                within_1pct = Some(t);
            }
        }
        let t1 = within_1pct.expect("arrives");
        assert!((0.15..=0.19).contains(&t1), "99 % after {t1} s");
        // frame-rate independent: one big step lands where many small ones do
        let mut a = Spring::at([0.0, 0.0]);
        a.target = [100.0, 0.0];
        let mut b = a;
        a.step(0.05);
        for _ in 0..50 {
            b.step(0.001);
        }
        assert!((a.pos[0] - b.pos[0]).abs() < 0.05 && (a.vel[0] - b.vel[0]).abs() < 0.5);
    }

    #[test]
    fn the_glide_is_an_arc_that_ends_on_the_target_and_survives_a_retarget() {
        let mut g = Ghost::new();
        g.push(&ev(1, [700, 400], PointerKind::Move), Some([100, 400]));
        let mut highest = 400.0f32;
        for _ in 0..12 {
            g.step(1.0 / 120.0);
            highest = highest.min(g.position()[1]);
        }
        assert!(highest < 380.0, "a level move bows upwards, reached {highest}");
        // a new step mid-flight carries on from the pixel on screen
        let before = g.position();
        g.push(&ev(2, [300, 100], PointerKind::Click), None);
        let after = g.position();
        assert!((before[0] - after[0]).abs() < 0.01 && (before[1] - after[1]).abs() < 0.01, "{before:?} {after:?}");
        for _ in 0..40 {
            g.step(1.0 / 120.0);
        }
        let at = g.position();
        assert!((at[0] - 300.0).abs() < 2.5 && (at[1] - 100.0).abs() < 2.5, "{at:?}");
    }

    #[test]
    fn a_click_presses_the_pointer_and_a_plan_paints_numbered_steps() {
        let mut g = Ghost::new();
        assert_eq!(g.press(), 0.0);
        g.push(&ev(1, [500, 400], PointerKind::Click), Some([500, 400]));
        g.step(1.0 / 120.0);
        g.step(PRESS_SECS / 2.0);
        assert!(g.press() > 0.8, "{}", g.press());
        let painter = Painter::new();
        assert!(g.paint_plan(&painter, [0.9, 0.2, 0.2], &[]).is_none(), "no plan, nothing to paint");
        g.set_plan(vec![PlanStep { at: [800, 500], label: "Open result".into() }]);
        let (canvas, origin) = g.paint_plan(&painter, [0.9, 0.2, 0.2], &[]).expect("plan");
        let at = [(800 - origin[0]) as u32, (500 - origin[1]) as u32];
        assert!(canvas.alpha_at(at[0] - 8, at[1]) > 0.5, "the waypoint disc");
        assert_eq!(sentence("click Search"), "Click Search");
    }

    #[test]
    fn a_click_glides_first_then_arrives_and_ripples() {
        let mut g = Ghost::new();
        assert!(!g.visible());
        assert!(g.push(&ev(1, [500, 400], PointerKind::Click), Some([100, 100])).is_empty());
        assert_eq!(g.position(), [100.0, 100.0], "launches from the real pointer");
        let mut arrived_at = None;
        let mut t = 0.0;
        for _ in 0..100 {
            t += 1.0 / 120.0;
            if !g.step(1.0 / 120.0).is_empty() && arrived_at.is_none() {
                arrived_at = Some(t);
                assert_eq!(g.ripples.len(), 1, "the ripple starts on arrival");
            }
        }
        let at = arrived_at.expect("arrived");
        assert!(at <= ARRIVE_SECS + 0.01 && at <= kratos_core::agent_pointer::LEAD_MAX.as_secs_f32(), "{at}");
        assert!(g.ripples.is_empty(), "ripples finish");
        assert!(g.visible());
    }

    #[test]
    fn double_click_ripples_twice_and_superseded_steps_count_as_arrived() {
        let mut g = Ghost::new();
        g.push(&ev(1, [10, 10], PointerKind::Move), None);
        let early = g.push(&ev(2, [20, 20], PointerKind::DoubleClick), None);
        assert_eq!(early, vec![1], "a newer step releases the older one");
        for _ in 0..30 {
            g.step(1.0 / 120.0);
        }
        assert_eq!(g.ripples.len(), 2);
        assert!(g.ripples.iter().any(|r| r.age < 0.2) && g.ripples.iter().any(|r| r.age > 0.0));
    }

    #[test]
    fn typing_keeps_the_ghost_put_and_shows_the_chip() {
        let mut g = Ghost::new();
        g.push(&ev(1, [300, 300], PointerKind::Click), None);
        for _ in 0..40 {
            g.step(1.0 / 120.0);
        }
        let arrived = g.push(&ev(2, [0, 0], PointerKind::Type { text: "chrome".into() }), None);
        assert!(arrived.is_empty());
        assert_eq!(g.spring.target, [300.0, 300.0], "keys go where the focus is");
        assert_eq!(g.mini.as_deref(), Some("typing"));
        assert_eq!(g.step(1.0 / 60.0), vec![2], "nothing to glide: arrives at once");
        assert!(typing_text("typing", 0.0).starts_with("typing."));
        assert_eq!(typing_text("CTRL+S", 1.0), "CTRL+S");
    }

    #[test]
    fn drags_leave_a_trail_and_scrolls_show_chevrons() {
        let mut g = Ghost::new();
        g.push(&ev(1, [100, 100], PointerKind::DragStart), None);
        for _ in 0..30 {
            g.step(1.0 / 120.0);
        }
        assert!(g.dragging);
        g.push(&ev(2, [400, 100], PointerKind::DragEnd), None);
        for _ in 0..12 {
            g.step(1.0 / 120.0);
        }
        assert!(g.trail.len() > 3, "the trail follows the drag");
        for _ in 0..200 {
            g.step(1.0 / 120.0);
        }
        assert!(!g.dragging && g.trail.is_empty(), "and lets go after the drop");
        g.push(&ev(3, [400, 100], PointerKind::Scroll { dy: -120 }), None);
        g.step(1.0 / 60.0);
        assert_eq!(g.scroll.map(|(d, _)| d), Some(-1.0));
    }

    #[test]
    fn the_ghost_fades_out_after_the_last_step() {
        let mut g = Ghost::new();
        g.push(&ev(1, [50, 50], PointerKind::Click), None);
        let mut t = 0.0;
        while t < FADE_AFTER {
            g.step(1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!(g.visible() && g.alpha > 0.9, "still there right before the fade");
        for _ in 0..60 {
            g.step(1.0 / 60.0);
        }
        assert!(!g.visible(), "gone ~{} s after the last step", FADE_AFTER + FADE_OUT_SECS);
    }

    #[test]
    fn monitors_pick_the_right_scale_and_clamp() {
        let mons = [
            Monitor { rect: [0, 0, 1920, 1080], scale: 1.25 },
            Monitor { rect: [-2560, -200, 0, 1240], scale: 1.0 },
            Monitor { rect: [1920, 0, 5760, 2160], scale: 2.0 },
        ];
        assert_eq!(monitor_for(&mons, [100, 100]).scale, 1.25);
        assert_eq!(monitor_for(&mons, [-10, 500]).scale, 1.0, "negative coordinates left of the primary");
        assert_eq!(monitor_for(&mons, [3000, 1500]).scale, 2.0);
        assert_eq!(monitor_for(&mons, [1000, 1500]).scale, 1.25, "in a gap: the nearest monitor");
        assert_eq!(monitor_for(&[], [7, 7]).scale, 1.0);
        assert_eq!(desktop_bounds(&mons, [0; 4]), [-2560, -200, 5760, 2160]);
        assert_eq!(intersect([0, 0, 10, 10], [5, 5, 20, 20]), Some([5, 5, 10, 10]));
        assert_eq!(intersect([0, 0, 10, 10], [10, 0, 20, 10]), None);
    }

    #[test]
    fn frames_paint_the_pointer_and_chip_inside_the_desktop() {
        let painter = Painter::new();
        let mons = [Monitor { rect: [0, 0, 1920, 1080], scale: 1.25 }, Monitor { rect: [1920, 0, 5760, 2160], scale: 2.0 }];
        let mut g = Ghost::new();
        g.push(&ev(1, [1900, 1070], PointerKind::Click), Some([1900, 1070]));
        for _ in 0..10 {
            g.step(1.0 / 60.0);
        }
        let (c, origin) = g.paint(&painter, [1.0, 0.231, 0.122], &mons).expect("visible");
        assert!(origin[0] >= 0 && origin[1] >= 0);
        assert!(origin[1] + c.height as i32 <= 2160 && origin[0] + c.width as i32 <= 5760);
        let bgra = c.to_bgra8_srgb();
        assert_eq!(bgra.len(), (c.width * c.height * 4) as usize);
        // premultiplied: no channel above alpha
        assert!(bgra.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        // the pointer tip is opaque where the input lands
        let tip = [(1900 - origin[0]) as u32, (1070 - origin[1]) as u32];
        assert!(c.alpha_at(tip[0], tip[1]) > 0.5);
        // near the bottom-right corner the chip flips up/left and stays on the monitor
        let (rect, _, _) = g.chip_rect(&painter, g.position(), 1.25, [0, 0, 1920, 1080]).expect("chip");
        assert!(rect[2] <= 1920.0 && rect[3] <= 1080.0, "{rect:?}");
        assert!(rect[0] < 1900.0 && rect[1] < 1070.0);
        // a long drag never paints more than MAX_SIDE per side
        let mut d = Ghost::new();
        d.push(&ev(1, [0, 0], PointerKind::DragStart), Some([0, 0]));
        for _ in 0..30 {
            d.step(1.0 / 60.0);
        }
        d.push(&ev(2, [5000, 2000], PointerKind::DragEnd), None);
        for _ in 0..8 {
            d.step(1.0 / 60.0);
        }
        let (c, _) = d.paint(&painter, [0.2, 0.6, 1.0], &mons).expect("visible");
        assert!(c.width as i32 <= MAX_SIDE + 4 && c.height as i32 <= MAX_SIDE + 4);
    }
}
