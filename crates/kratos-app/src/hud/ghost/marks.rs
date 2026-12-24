//! The marks overlay: show-then-do marks (the boxes, rings, arrows and
//! labels KRATOS or an MCP client through `overlay_annotate` puts on screen
//! to say "this one" before acting) and hand-drawn ink (`desktop_control
//! draw`, the voice fast paths, KRATOS's own rings before a click).
//!
//! Every mark draws in (ink is revealed along its length like a pen moving),
//! holds still (no repaint while static, so a mark costs nothing after its
//! intro), and fades when its hold runs out or on clear. [`Marks`] is the
//! pure state machine and CPU painter; [`MarksOverlay`] puts it on its own
//! click-through, capture-excluded layered window.

use super::ink::{self, Sketch};
use super::{desktop_bounds, intersect, mix, monitor_for, paint_chip, round_box, seg_dist, soft_fill, union, Monitor};
use crate::hud::orb::paint::{Canvas, Painter};
use crate::hud::orb::render::srgb_to_linear;
use kratos_core::ink::MAX_INK;
use kratos_core::OverlayShape;
use std::time::{Duration, Instant};

/// Intro animation (draw-in) length of a show-then-do mark.
pub const INTRO_SECS: f32 = 0.42;
/// A show-then-do mark stays this long without a new one or a clear.
pub const HOLD_SECS: f32 = 45.0;
const FADE_SECS: f32 = 0.3;
/// Ink fades a little slower, like it dries away.
const INK_FADE_SECS: f32 = 0.5;
/// Shapes drawn together start one after another, like a hand moving on.
const STAGGER_SECS: f32 = 0.14;
/// Largest side (px) of one mark's bitmap when it is too big for [`MAX_PIXELS`].
const MAX_SIDE: i32 = 4096;
/// Largest bitmap: marks that would stretch it further are left out, the newest
/// ones stay (a wide desktop is fine, several 4K screens covered at once are not).
const MAX_PIXELS: i64 = MAX_SIDE as i64 * MAX_SIDE as i64;
const FRAME: Duration = Duration::from_micros(16_667);

/// Who put a mark up (decides what replaces and what clears it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// `KratosEvent::Overlay`: show-then-do and MCP annotations (replace each other).
    Overlay,
    /// An explicit drawing (adds up until cleared or faded).
    Drawn,
    /// KRATOS's own mark (replaces its previous one).
    Auto,
}

/// One mark and its timeline (seconds on the [`Marks`] clock).
#[derive(Debug, Clone)]
struct Item {
    shape: OverlayShape,
    source: Source,
    /// Hand-drawn (pen) rather than the HUD frame look.
    ink: bool,
    /// The draw-in starts.
    born: f32,
    /// Draw-in length.
    intro: f32,
    /// The hold ends and the fade starts.
    expires: f32,
    /// Fading since.
    fade_at: Option<f32>,
}

impl Item {
    fn fade_secs(&self) -> f32 {
        if self.ink {
            INK_FADE_SECS
        } else {
            FADE_SECS
        }
    }

    fn fade(&mut self, now: f32) {
        if self.fade_at.is_none() {
            self.fade_at = Some(now);
        }
    }

    /// Draw-in progress 0..1.
    fn progress(&self, clock: f32) -> f32 {
        ((clock - self.born) / self.intro.max(1e-3)).clamp(0.0, 1.0)
    }

    fn alpha(&self, clock: f32) -> f32 {
        self.fade_at.map_or(1.0, |f| (1.0 - (clock - f) / self.fade_secs()).clamp(0.0, 1.0))
    }

    fn moving(&self, clock: f32) -> bool {
        clock < self.born + self.intro || self.fade_at.is_some()
    }
}

/// The HUD look is kept for show-then-do frames, rings and arrows; ink for the
/// rest, ellipses included (the HUD ring is always round).
fn hud_look(shape: &OverlayShape) -> bool {
    match shape {
        OverlayShape::Circle { radius, ry, .. } => ry.is_none_or(|ry| ry == *radius),
        OverlayShape::Box { .. } | OverlayShape::Arrow { .. } => true,
        _ => false,
    }
}

/// Rough draw-in length of an ink shape without laying it out (px of pen travel → seconds).
fn ink_secs(shape: &OverlayShape) -> f32 {
    // in f32 throughout: coordinates come from outside and overflow i32 when squared
    let dist = |a: [i32; 2], b: [i32; 2]| (b[0] as f32 - a[0] as f32).hypot(b[1] as f32 - a[1] as f32);
    let travel = match shape {
        OverlayShape::Circle { radius, ry, .. } => std::f32::consts::PI * (*radius as f32 + ry.unwrap_or(*radius) as f32) * 1.08,
        OverlayShape::Box { width, height, .. } => 2.0 * (*width as f32 + *height as f32),
        OverlayShape::Arrow { from_x, from_y, to_x, to_y, .. } => dist([*from_x, *from_y], [*to_x, *to_y]) + 40.0,
        OverlayShape::Underline { width, .. } => *width as f32,
        OverlayShape::Highlight { width, height, .. } => *width as f32 * (*height as f32 / 34.0).ceil().max(1.0),
        OverlayShape::Stroke { points, .. } => points.windows(2).map(|w| dist(w[0], w[1])).sum(),
        OverlayShape::Text { text, .. } => text.chars().count() as f32 * 60.0,
        OverlayShape::Clear => 0.0,
    };
    let label = shape.label().map_or(0, |l| l.chars().count()) as f32;
    (0.4 + travel / 3000.0 + label * 0.025).clamp(0.4, 0.8)
}

/// The desktop pixels a mark covers, or `None` when it is off screen.
fn on_desktop(b: [f32; 4], desk: [i32; 4]) -> Option<[i32; 4]> {
    let r = [
        (b[0].floor() - 2.0).max(desk[0] as f32) as i32,
        (b[1].floor() - 2.0).max(desk[1] as f32) as i32,
        (b[2].ceil() + 2.0).min(desk[2] as f32) as i32,
        (b[3].ceil() + 2.0).min(desk[3] as f32) as i32,
    ];
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

/// One bitmap rectangle around the marks (oldest first), at most [`MAX_PIXELS`]:
/// the newest marks are kept when they lie too far apart for it.
fn bitmap_rect(marks: impl DoubleEndedIterator<Item = [f32; 4]>, desk: [i32; 4]) -> Option<[i32; 4]> {
    let pixels = |r: [i32; 4]| i64::from(r[2] - r[0]) * i64::from(r[3] - r[1]);
    let mut rect: Option<[i32; 4]> = None;
    for b in marks.rev().filter_map(|b| on_desktop(b, desk)) {
        match rect {
            None if pixels(b) > MAX_PIXELS => {
                rect = intersect(b, [b[0], b[1], b[0].saturating_add(MAX_SIDE), b[1].saturating_add(MAX_SIDE)]);
            }
            None => rect = Some(b),
            Some(r) => {
                let grown = [r[0].min(b[0]), r[1].min(b[1]), r[2].max(b[2]), r[3].max(b[3])];
                if pixels(grown) <= MAX_PIXELS {
                    rect = Some(grown);
                }
            }
        }
    }
    rect
}

/// What is on screen and how far each mark's animation is.
#[derive(Debug, Default)]
pub struct Marks {
    items: Vec<Item>,
    /// Seconds since the overlay started.
    clock: f32,
}

impl Marks {
    /// Show-then-do / MCP marks (`KratosEvent::Overlay`): they replace the
    /// previous ones; `[]` (or a trailing clear) fades them. Ink is untouched.
    pub fn set(&mut self, shapes: Vec<OverlayShape>) {
        let shapes = kratos_core::types::visible_marks(shapes);
        let now = self.clock;
        if shapes.is_empty() {
            self.items.iter_mut().filter(|i| i.source == Source::Overlay).for_each(|i| i.fade(now));
            return;
        }
        self.items.retain(|i| i.source != Source::Overlay);
        for shape in shapes {
            let ink = !hud_look(&shape);
            let intro = if ink { ink_secs(&shape) } else { INTRO_SECS };
            self.items.push(Item { shape, source: Source::Overlay, ink, born: now, intro, expires: now + HOLD_SECS, fade_at: None });
        }
        self.cap();
    }

    /// Hand-drawn ink (`KratosEvent::Draw`): a `Clear` fades everything drawn
    /// so far; `auto` marks replace KRATOS's previous ones; the rest add up.
    pub fn draw(&mut self, shapes: Vec<OverlayShape>, auto: bool, hold_secs: f32) {
        let now = self.clock;
        let start = match shapes.iter().rposition(|s| matches!(s, OverlayShape::Clear)) {
            Some(i) => {
                self.items.iter_mut().for_each(|it| it.fade(now));
                i + 1
            }
            None => 0,
        };
        let source = if auto { Source::Auto } else { Source::Drawn };
        if auto {
            self.items.iter_mut().filter(|i| i.source == Source::Auto).for_each(|i| i.fade(now));
        }
        let hold = if hold_secs.is_finite() && hold_secs > 0.0 { hold_secs } else { kratos_core::ink::DRAW_HOLD_SECS };
        for (n, shape) in shapes.into_iter().skip(start).enumerate() {
            let born = now + n as f32 * STAGGER_SECS;
            let intro = ink_secs(&shape);
            self.items.push(Item { shape, source, ink: true, born, intro, expires: born + intro + hold, fade_at: None });
        }
        self.cap();
    }

    /// At most [`MAX_INK`] marks: the oldest still-standing ones go first.
    fn cap(&mut self) {
        let standing = self.items.iter().filter(|i| i.fade_at.is_none()).count();
        let mut extra = standing.saturating_sub(MAX_INK);
        self.items.retain(|i| {
            if extra > 0 && i.fade_at.is_none() {
                extra -= 1;
                false
            } else {
                true
            }
        });
    }

    pub fn visible(&self) -> bool {
        !self.items.is_empty()
    }

    /// Still moving (needs frames), as opposed to holding still.
    pub fn animating(&self) -> bool {
        self.items.iter().any(|i| i.moving(self.clock))
    }

    /// Seconds until the next hold ends (when static).
    pub fn hold_left(&self) -> f32 {
        self.items.iter().filter(|i| i.fade_at.is_none()).map(|i| i.expires - self.clock).fold(f32::INFINITY, f32::min).max(0.0)
    }

    pub fn step(&mut self, dt: f32) {
        if self.items.is_empty() {
            return;
        }
        self.clock += dt.max(0.0);
        let now = self.clock;
        for i in &mut self.items {
            if i.fade_at.is_none() && now >= i.expires {
                i.fade_at = Some(i.expires);
            }
        }
        self.items.retain(|i| i.fade_at.is_none_or(|f| now < f + i.fade_secs()));
    }

    /// [`Self::step`], and whether the picture on screen is out of date: a mark
    /// moved, or a static one left (its whole fade can pass in one long step,
    /// for example while the PC slept).
    fn advance(&mut self, dt: f32) -> bool {
        let (was_moving, before) = (self.animating(), self.items.len());
        self.step(dt);
        was_moving || self.animating() || self.items.len() != before
    }

    /// Paint every mark: the bitmap and its screen origin (`None` when nothing shows).
    pub fn paint(&self, painter: &Painter, accent: [f32; 3], monitors: &[Monitor]) -> Option<(Canvas, [i32; 2])> {
        let clock = self.clock;
        enum Laying {
            Hud(Laid, f32),
            Ink(Sketch, f32),
        }
        let mut laid = Vec::new();
        for it in &self.items {
            let t = it.progress(clock);
            let a = it.alpha(clock);
            if (t <= 0.0 && it.ink) || a <= 0.0 {
                continue;
            }
            let mon = monitor_for(monitors, it.shape.anchor());
            let color = it.shape.color().and_then(kratos_core::ink::parse_color).map(|c| c.map(|v| f32::from(v) / 255.0)).unwrap_or(accent);
            if it.ink {
                if let Some(sk) = ink::sketch(&it.shape, painter, mon) {
                    laid.push((Laying::Ink(sk, t), a, color));
                }
            } else {
                let ease = 1.0 - (1.0 - t).powi(3);
                if let Some(l) = lay(&it.shape, painter, mon, ease) {
                    laid.push((Laying::Hud(l, ease), a, color));
                }
            }
        }
        let bounds = |l: &Laying| match l {
            Laying::Hud(l, _) => l.bounds,
            Laying::Ink(sk, _) => sk.bounds,
        };
        let first = self.items.first().map(|i| i.shape.anchor()).unwrap_or([0, 0]);
        let mon = monitor_for(monitors, first);
        let rect = bitmap_rect(laid.iter().map(|(l, _, _)| bounds(l)), desktop_bounds(monitors, mon.rect))?;
        let origin = [rect[0], rect[1]];
        let mut c = Canvas::new((rect[2] - rect[0]) as u32, (rect[3] - rect[1]) as u32);
        let o = [origin[0] as f32, origin[1] as f32];
        for (l, a, color) in &laid {
            let lin = color.map(srgb_to_linear);
            match l {
                Laying::Hud(l, ease) => l.paint(&mut c, painter, o, lin, a * ease.max(0.05)),
                Laying::Ink(sk, t) => {
                    // the pen accelerates and settles
                    let reveal = t * t * (3.0 - 2.0 * t);
                    sk.paint(&mut c, painter, o, lin, *a, reveal);
                }
            }
        }
        Some((c, origin))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Geom {
    /// Rounded rectangle `[l, t, r, b]`.
    Frame([f32; 4]),
    /// Ring: centre and radius.
    Ring([f32; 2], f32),
    /// Arrow from → to.
    Arrow([f32; 2], [f32; 2]),
}

/// One shape laid out for painting (virtual px).
#[derive(Debug, Clone, PartialEq)]
struct Laid {
    geom: Geom,
    /// DPI scale of its monitor.
    s: f32,
    /// Label chip rectangle and text.
    chip: Option<([f32; 4], String)>,
    bounds: [f32; 4],
}

/// Lay a shape out. `ease` (0..1) is the intro: frames and rings settle in
/// from slightly larger, arrows draw from their tail.
fn lay(shape: &OverlayShape, painter: &Painter, mon: Monitor, ease: f32) -> Option<Laid> {
    let s = mon.scale;
    let grow = 1.0 + 0.18 * (1.0 - ease);
    // `near`: the label goes above this point; `under`: or below this line when there is no room
    let (geom, label, near, under) = match shape {
        OverlayShape::Box { x, y, width, height, label, .. } => {
            let (w, h) = ((*width).max(4) as f32, (*height).max(4) as f32);
            let c = [*x as f32 + w * 0.5, *y as f32 + h * 0.5];
            let pad = 4.0 * s;
            let (hw, hh) = (w * 0.5 * grow + pad, h * 0.5 * grow + pad);
            let r = [c[0] - hw, c[1] - hh, c[0] + hw, c[1] + hh];
            (Geom::Frame(r), label, [r[0], r[1]], r[3])
        }
        OverlayShape::Circle { x, y, radius, label, .. } => {
            let rad = ((*radius).max(6) as f32) * grow;
            let c = [*x as f32, *y as f32];
            (Geom::Ring(c, rad), label, [c[0] + rad * 0.7, c[1] - rad * 0.7], c[1] + rad)
        }
        OverlayShape::Arrow { from_x, from_y, to_x, to_y, label, .. } => {
            let from = [*from_x as f32, *from_y as f32];
            let to = [*to_x as f32, *to_y as f32];
            let tip = [from[0] + (to[0] - from[0]) * ease, from[1] + (to[1] - from[1]) * ease];
            (Geom::Arrow(from, tip), label, from, from[1])
        }
        _ => return None,
    };
    let mut bounds = match &geom {
        Geom::Frame(r) => [r[0], r[1], r[2], r[3]],
        Geom::Ring(c, rad) => [c[0] - rad, c[1] - rad, c[0] + rad, c[1] + rad],
        Geom::Arrow(a, b) => [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])],
    };
    let reach = 14.0 * s;
    bounds = [bounds[0] - reach, bounds[1] - reach, bounds[2] + reach, bounds[3] + reach];
    let chip = label.as_deref().map(str::trim).filter(|l| !l.is_empty()).map(|text| {
        let text: String = text.chars().take(48).collect();
        let w = painter.body_width(&text, 12.0 * s) + 26.0 * s;
        let h = 24.0 * s;
        // above-left of the anchor, kept on its monitor
        let x0 = near[0].clamp(mon.rect[0] as f32 + 4.0, (mon.rect[2] as f32 - w - 4.0).max(mon.rect[0] as f32 + 4.0));
        let mut y0 = near[1] - h - 8.0 * s;
        if y0 < mon.rect[1] as f32 + 4.0 {
            // under the shape, so the chip never hides the control it points at;
            // a shape as tall as the screen has room only inside
            let below = under + 8.0 * s;
            y0 = if below + h <= mon.rect[3] as f32 - 4.0 { below } else { near[1].max(mon.rect[1] as f32) + 8.0 * s };
        }
        ([x0, y0, x0 + w, y0 + h], text)
    });
    if let Some((r, _)) = &chip {
        bounds = union(bounds, [r[0] - 10.0 * s, r[1] - 10.0 * s, r[2] + 10.0 * s, r[3] + 12.0 * s]);
    }
    Some(Laid { geom, s, chip, bounds })
}

impl Laid {
    fn paint(&self, c: &mut Canvas, painter: &Painter, o: [f32; 2], acc: [f32; 3], a: f32) {
        let s = self.s;
        let l = |p: [f32; 2]| [p[0] - o[0], p[1] - o[1]];
        let bright = mix(acc, [1.0; 3], 0.35);
        let stroke = 1.4 * s;
        match &self.geom {
            Geom::Frame(r) => {
                let r = [r[0] - o[0], r[1] - o[1], r[2] - o[0], r[3] - o[1]];
                let radius = (8.0 * s).min((r[2] - r[0]).min(r[3] - r[1]) * 0.5);
                let b = [r[0] - 12.0 * s, r[1] - 12.0 * s, r[2] + 12.0 * s, r[3] + 12.0 * s];
                let edge = |x: f32, y: f32| round_box([x, y], r, radius).abs() - stroke;
                // faint tint inside, glow, thin rim
                c.fill_sdf(b, acc, 0.07 * a, |x, y| round_box([x, y], r, radius));
                soft_fill(c, b, acc, 0.32 * a, 4.0 * s, edge);
                c.fill_sdf(b, bright, 0.75 * a, edge);
                // Stark-lab corner brackets, brighter and thicker
                let arm = (14.0 * s).min((r[2] - r[0]) * 0.4).min((r[3] - r[1]) * 0.4);
                for (cx, cy, dx, dy) in [(r[0], r[1], 1.0, 1.0), (r[2], r[1], -1.0, 1.0), (r[0], r[3], 1.0, -1.0), (r[2], r[3], -1.0, -1.0)]
                {
                    let p = [cx, cy];
                    let (hx, hy) = ([cx + dx * arm, cy], [cx, cy + dy * arm]);
                    let cb = [cx.min(hx[0]) - 6.0 * s, cy.min(hy[1]) - 6.0 * s, cx.max(hx[0]) + 6.0 * s, cy.max(hy[1]) + 6.0 * s];
                    c.fill_sdf(cb, [1.0; 3], 0.9 * a, |x, y| seg_dist([x, y], p, hx).min(seg_dist([x, y], p, hy)) - 1.6 * s);
                }
            }
            Geom::Ring(centre, rad) => {
                let p = l(*centre);
                let b = [p[0] - rad - 14.0 * s, p[1] - rad - 14.0 * s, p[0] + rad + 14.0 * s, p[1] + rad + 14.0 * s];
                let ring = |x: f32, y: f32| (((x - p[0]).powi(2) + (y - p[1]).powi(2)).sqrt() - rad).abs() - stroke;
                soft_fill(c, b, acc, 0.35 * a, 4.5 * s, ring);
                c.fill_sdf(b, bright, 0.85 * a, ring);
                // a bright pip at the exact point
                let pip = 2.4 * s;
                c.fill_sdf([p[0] - pip - 3.0, p[1] - pip - 3.0, p[0] + pip + 3.0, p[1] + pip + 3.0], [1.0; 3], 0.9 * a, |x, y| {
                    ((x - p[0]).powi(2) + (y - p[1]).powi(2)).sqrt() - pip
                });
            }
            Geom::Arrow(from, to) => {
                let (f, t) = (l(*from), l(*to));
                let len = ((t[0] - f[0]).powi(2) + (t[1] - f[1]).powi(2)).sqrt();
                if len < 1.0 {
                    return;
                }
                let d = [(t[0] - f[0]) / len, (t[1] - f[1]) / len];
                let head = (12.0 * s).min(len * 0.5);
                let wing = |side: f32| [t[0] - d[0] * head - d[1] * head * 0.55 * side, t[1] - d[1] * head + d[0] * head * 0.55 * side];
                let (w1, w2) = (wing(1.0), wing(-1.0));
                let b = [f[0].min(t[0]) - 18.0 * s, f[1].min(t[1]) - 18.0 * s, f[0].max(t[0]) + 18.0 * s, f[1].max(t[1]) + 18.0 * s];
                let sd = |x: f32, y: f32| {
                    let q = [x, y];
                    seg_dist(q, f, t).min(seg_dist(q, t, w1)).min(seg_dist(q, t, w2)) - stroke
                };
                soft_fill(c, b, acc, 0.3 * a, 4.0 * s, sd);
                c.fill_sdf(b, bright, 0.9 * a, sd);
            }
        }
        if let Some((r, text)) = &self.chip {
            paint_chip(c, painter, [r[0] - o[0], r[1] - o[1], r[2] - o[0], r[3] - o[1]], text, acc, s, a, true);
        }
    }
}

/// Puts the marks on their own overlay window.
pub struct MarksOverlay {
    marks: Marks,
    painter: Painter,
    window: crate::platform::LayeredOverlay,
    monitors: Vec<Monitor>,
    accent: [f32; 3],
    last: Option<Instant>,
    /// The current static frame is on screen (no repaint until something changes).
    painted: bool,
    shown: bool,
    stale_monitors: bool,
}

impl MarksOverlay {
    /// The overlay window, or `None` where it cannot exist.
    pub fn new(accent: [f32; 3]) -> Option<Self> {
        let window = crate::platform::LayeredOverlay::create("KratosMarks")?;
        Some(Self {
            marks: Marks::default(),
            painter: Painter::new(),
            window,
            monitors: Vec::new(),
            accent,
            last: None,
            painted: false,
            shown: false,
            stale_monitors: true,
        })
    }

    pub fn set_accent(&mut self, accent: [f32; 3]) {
        if accent != self.accent {
            self.accent = accent;
            self.painted = false;
        }
    }

    pub fn set_monitors(&mut self, monitors: Vec<Monitor>) {
        if !monitors.is_empty() {
            self.monitors = monitors;
        }
        self.stale_monitors = false;
    }

    pub fn wants_monitors(&self) -> bool {
        self.stale_monitors
    }

    /// Bring the clock up to now before marks change (a static overlay ticks rarely).
    fn catch_up(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last {
            self.marks.step(now.duration_since(last).as_secs_f32());
        }
        self.last = Some(now);
        self.painted = false;
        self.stale_monitors = true;
    }

    /// Show-then-do marks from the engine or an MCP client (`[]` clears them).
    pub fn set(&mut self, shapes: Vec<OverlayShape>) {
        self.catch_up();
        self.marks.set(shapes);
    }

    /// Hand-drawn ink (`KratosEvent::Draw`).
    pub fn draw(&mut self, shapes: Vec<OverlayShape>, auto: bool, hold_secs: f32) {
        self.catch_up();
        self.marks.draw(shapes, auto, hold_secs);
    }

    /// Animates and presents; returns when it next needs a tick.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.marks.visible() && !self.shown {
            return None;
        }
        let dt = self.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0);
        self.last = Some(now);
        if self.marks.advance(dt) {
            self.painted = false;
        }
        if !self.painted {
            match self.marks.paint(&self.painter, self.accent, &self.monitors) {
                Some((canvas, origin)) => {
                    let bgra = canvas.to_bgra8_srgb();
                    self.shown = self.window.present(origin, canvas.width, canvas.height, &bgra);
                    self.painted = true;
                }
                None => {
                    if self.shown {
                        self.window.hide();
                        self.shown = false;
                    }
                    return None;
                }
            }
        }
        if self.marks.animating() {
            Some(now + FRAME)
        } else {
            // static: wake only when the hold runs out
            Some(now + Duration::from_secs_f32(self.marks.hold_left().clamp(0.05, 3600.0)))
        }
    }
}

impl Drop for MarksOverlay {
    fn drop(&mut self) {
        self.window.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> Vec<Monitor> {
        vec![Monitor { rect: [0, 0, 1920, 1080], scale: 1.25 }]
    }

    fn send() -> OverlayShape {
        OverlayShape::Box { x: 1500, y: 900, width: 90, height: 32, label: Some("Next: click Send".into()), color: None }
    }

    #[test]
    fn marks_draw_in_hold_still_then_fade() {
        let mut m = Marks::default();
        assert!(!m.visible());
        m.set(vec![send()]);
        assert!(m.visible() && m.animating());
        m.step(INTRO_SECS + 0.01);
        assert!(m.visible() && !m.animating(), "static after the intro: no frames");
        m.step(HOLD_SECS - INTRO_SECS - 0.1);
        assert!(m.visible() && !m.animating(), "still holding");
        m.step(0.12);
        assert!(m.visible() && m.animating(), "the hold ended: fading");
        m.step(FADE_SECS + 0.01);
        assert!(!m.visible());
    }

    #[test]
    fn a_clear_fades_and_new_marks_replace_old_ones() {
        let mut m = Marks::default();
        m.set(vec![send(), OverlayShape::Circle { x: 10, y: 10, radius: 20, label: None, ry: None, color: None }]);
        m.step(1.0);
        m.set(vec![OverlayShape::Clear]);
        assert!(m.animating());
        m.step(FADE_SECS + 0.01);
        assert!(!m.visible());
        m.set(vec![]);
        assert!(!m.visible(), "clearing nothing stays nothing");
        // new marks take the place of the ones still standing
        m.set(vec![send()]);
        m.step(1.0);
        m.set(vec![ring(100, "this one")]);
        assert_eq!(m.items.len(), 1);
        assert!(matches!(m.items[0].shape, OverlayShape::Circle { x: 100, .. }));
    }

    #[test]
    fn a_mark_that_ends_in_one_long_step_leaves_the_screen() {
        let mut m = Marks::default();
        m.set(vec![send()]);
        assert!(m.advance(INTRO_SECS + 0.01), "drawing in");
        assert!(!m.advance(1.0), "holding still: the picture stays");
        assert!(m.advance(HOLD_SECS + 60.0), "the PC slept past the hold and the fade: repaint");
        assert!(!m.visible());
    }

    #[test]
    fn an_ellipse_is_drawn_as_an_ellipse() {
        let oval = |ry| OverlayShape::Circle { x: 600, y: 500, radius: 120, ry, label: None, color: None };
        assert!(hud_look(&oval(None)) && hud_look(&oval(Some(120))));
        let mut m = Marks::default();
        m.set(vec![oval(Some(20))]);
        m.step(1.0);
        let (canvas, _) = m.paint(&Painter::new(), [0.9, 0.1, 0.15], &mon()).expect("a frame");
        assert!(canvas.height < 160, "as flat as asked, not a round ring: {}", canvas.height);
    }

    #[test]
    fn far_coordinates_never_keep_a_mark_forever() {
        let mut m = Marks::default();
        let far = |points| OverlayShape::Stroke { points, width: None, color: None };
        for shape in [
            far(vec![[100, 100], [50_100, 100]]),
            far(vec![[i32::MIN, 0], [i32::MAX, 0]]),
            OverlayShape::Arrow { from_x: -90_000, from_y: 0, to_x: 90_000, to_y: 0, label: None, color: None },
            OverlayShape::Box { x: 0, y: 0, width: i32::MAX, height: i32::MAX, label: None, color: None },
        ] {
            let secs = ink_secs(&shape);
            assert!((0.4..=0.8).contains(&secs), "{shape:?}: {secs}");
            m.draw(vec![shape], false, 5.0);
        }
        m.step(6.0);
        m.step(1.0);
        assert!(!m.visible());
    }

    #[test]
    fn marks_far_apart_on_a_wide_desktop_all_show() {
        let wide = [Monitor { rect: [0, 0, 2560, 1440], scale: 1.0 }, Monitor { rect: [2560, 0, 5120, 1440], scale: 1.0 }];
        let circle = |x| OverlayShape::Circle { x, y: 500, radius: 30, ry: None, label: None, color: None };
        let mut m = Marks::default();
        // the mark with the bad coordinate hides nothing
        m.set(vec![circle(-6000), circle(100), circle(4900)]);
        m.step(1.0);
        let (canvas, origin) = m.paint(&Painter::new(), [0.9, 0.1, 0.15], &wide).expect("a frame");
        let lit = |x: i32| (-1..=1).any(|d| canvas.alpha_at((x + d - origin[0]) as u32, (500 - origin[1]) as u32) > 0.3);
        assert!(lit(130), "left");
        assert!(lit(4930), "right");
    }

    #[test]
    fn a_bitmap_too_big_keeps_the_newest_marks() {
        let desk = [0, 0, 11_520, 2160];
        let (old, new) = ([100.0, 10.0, 200.0, 60.0], [11_000.0, 2000.0, 11_100.0, 2100.0]);
        assert_eq!(bitmap_rect([old, new].into_iter(), desk), Some([10_998, 1998, 11_102, 2102]));
        let whole = bitmap_rect([[0.0, 0.0, 11_520.0, 2160.0]].into_iter(), desk).unwrap();
        assert!(whole[2] <= MAX_SIDE && whole[3] == 2160, "{whole:?}");
        assert_eq!(bitmap_rect([[-900.0, 0.0, -100.0, 50.0]].into_iter(), desk), None);
    }

    #[test]
    fn a_label_never_covers_the_control_it_points_at() {
        let painter = Painter::new();
        let m = mon()[0];
        let boxed = |y, height| OverlayShape::Box { x: 300, y, width: 200, height, label: Some("Next: click the tab".into()), color: None };
        let chip = |shape: &OverlayShape| lay(shape, &painter, m, 1.0).unwrap().chip.unwrap().0;
        assert!(chip(&boxed(500, 30))[3] < 500.0, "normally above");
        assert!(chip(&boxed(4, 30))[1] > 34.0, "a tab at the top edge: under it");
        let ring = OverlayShape::Circle { x: 300, y: 20, radius: 18, ry: None, label: Some("here".into()), color: None };
        assert!(chip(&ring)[1] > 38.0, "under the ring");
        let c = chip(&boxed(0, 1080));
        assert!(c[1] >= 0.0 && c[3] <= 1080.0, "a full-height frame keeps its label on screen: {c:?}");
    }

    #[test]
    fn every_shape_paints_inside_the_desktop_with_its_label() {
        let painter = Painter::new();
        let mut m = Marks::default();
        m.set(vec![
            send(),
            OverlayShape::Circle { x: 5, y: 5, radius: 30, label: Some("here".into()), ry: None, color: None },
            OverlayShape::Arrow { from_x: 200, from_y: 200, to_x: 600, to_y: 420, label: Some("drag".into()), color: None },
        ]);
        m.step(INTRO_SECS);
        let (canvas, origin) = m.paint(&painter, [0.9, 0.1, 0.15], &mon()).expect("a frame");
        assert!(origin[0] >= 0 && origin[1] >= 0, "clipped to the desktop: {origin:?}");
        assert!(origin[0] + canvas.width as i32 <= 1920 && origin[1] + canvas.height as i32 <= 1080);
        // the ring around (5, 5) and the frame edge near (1500, 900) are lit
        let lit = |x: i32, y: i32| canvas.alpha_at((x - origin[0]) as u32, (y - origin[1]) as u32) > 0.3;
        assert!(lit(5 + 30, 5) || lit(5 + 31, 5) || lit(5 + 29, 5), "ring drawn");
        assert!((1490..1500).any(|x| lit(x, 916)), "frame edge drawn");
        assert!(!lit(1545, 916), "the target itself stays visible through the frame");
    }

    fn ring(x: i32, label: &str) -> OverlayShape {
        OverlayShape::Circle { x, y: 300, radius: 22, ry: None, label: Some(label.into()), color: None }
    }

    #[test]
    fn auto_marks_clear_after_their_hold_and_replace_each_other() {
        let mut m = Marks::default();
        let hold = kratos_core::ink::AUTO_HOLD_SECS;
        m.draw(vec![ring(100, "click Send")], true, hold);
        assert!(m.animating(), "the pen is drawing");
        m.step(0.85);
        assert!(m.visible() && !m.animating(), "drawn: static, no frames");
        assert!((m.hold_left() - (hold + ink_secs(&ring(100, "click Send")) - 0.85)).abs() < 1e-3, "wakes when the hold ends");
        // a new automatic mark replaces the old one (it fades)
        m.draw(vec![ring(500, "click Save")], true, hold);
        m.step(INK_FADE_SECS + 0.01);
        assert_eq!(m.items.len(), 1);
        assert!(matches!(m.items[0].shape, OverlayShape::Circle { x: 500, .. }));
        m.step(hold + 0.8 - INK_FADE_SECS);
        assert!(m.animating(), "hold over: fading");
        m.step(INK_FADE_SECS + 0.01);
        assert!(!m.visible(), "auto-cleared");
    }

    #[test]
    fn explicit_ink_adds_up_outlives_auto_marks_and_clears_with_clear() {
        let mut m = Marks::default();
        m.set(vec![send()]);
        m.draw(vec![ring(100, "a")], false, 30.0);
        m.draw(vec![ring(200, "b"), ring(300, "c")], false, 30.0);
        m.draw(vec![ring(400, "auto")], true, kratos_core::ink::AUTO_HOLD_SECS);
        assert_eq!(m.items.len(), 5, "drawings add up");
        m.step(8.0);
        assert_eq!(m.items.len(), 4, "the automatic mark went first");
        // the second shape of a batch starts after the first, like a hand moving on
        assert!(m.items[3].born > m.items[2].born);
        // the show-then-do mark clears alone; the drawings stay
        m.set(vec![]);
        m.step(FADE_SECS + 0.01);
        assert_eq!(m.items.len(), 3);
        m.draw(vec![OverlayShape::Clear], false, 30.0);
        m.step(INK_FADE_SECS + 0.01);
        assert!(!m.visible(), "clear wipes every drawing");
        // a clear followed by shapes: the old go, the new are drawn
        m.draw(vec![ring(1, "x")], false, 30.0);
        m.draw(vec![OverlayShape::Clear, ring(2, "y")], false, 30.0);
        m.step(INK_FADE_SECS + 0.01);
        assert_eq!(m.items.len(), 1);
        assert!(matches!(m.items[0].shape, OverlayShape::Circle { x: 2, .. }));
    }

    #[test]
    fn ink_is_capped_oldest_first() {
        let mut m = Marks::default();
        for i in 0..(MAX_INK as i32 + 5) {
            m.draw(vec![ring(i * 10, "")], false, 30.0);
        }
        assert_eq!(m.items.len(), MAX_INK);
        assert!(matches!(m.items[0].shape, OverlayShape::Circle { x: 50, .. }));
    }

    #[test]
    fn ink_paints_coloured_clipped_and_reveals_over_time() {
        let painter = Painter::new();
        let mut m = Marks::default();
        let shapes = vec![
            OverlayShape::Circle { x: 10, y: 10, radius: 60, ry: Some(30), label: Some("look".into()), color: Some("red".into()) },
            OverlayShape::Underline { x: 300, y: 500, width: 240, label: None, color: Some("#00ff00".into()) },
            OverlayShape::Text { x: 1700, y: 1040, text: "over the edge".into(), size: Some(30.0), color: None },
            OverlayShape::Highlight { x: 600, y: 600, width: 200, height: 24, label: None, color: Some("yellow".into()) },
            OverlayShape::Stroke { points: vec![[900, 100], [950, 160], [1010, 120]], width: None, color: None },
        ];
        m.draw(shapes, false, 30.0);
        assert!(m.paint(&painter, [0.0, 0.9, 1.0], &mon()).is_none(), "nothing before the pen touches the screen");
        m.step(0.2);
        let (early, _) = m.paint(&painter, [0.0, 0.9, 1.0], &mon()).expect("the first stroke is under way");
        m.step(3.0);
        let (canvas, origin) = m.paint(&painter, [0.0, 0.9, 1.0], &mon()).expect("a frame");
        assert!(origin[0] >= 0 && origin[1] >= 0, "clipped to the desktop: {origin:?}");
        assert!(
            origin[0] + canvas.width as i32 <= 1920 && origin[1] + canvas.height as i32 <= 1080,
            "{origin:?} {}x{}",
            canvas.width,
            canvas.height
        );
        let ink =
            |c: &Canvas| (0..c.width).flat_map(|x| (0..c.height).map(move |y| (x, y))).filter(|&(x, y)| c.alpha_at(x, y) > 0.3).count();
        assert!(ink(&canvas) > ink(&early) * 2, "the drawing grew");
        // the underline is green ink: its pixels carry the colour
        let rgba = canvas.to_rgba8();
        let at = |x: i32, y: i32| {
            let i = (((y - origin[1]) as u32 * canvas.width + (x - origin[0]) as u32) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        let green =
            (480..520).flat_map(|x| (495..506).map(move |y| (x, y))).map(|(x, y)| at(x, y)).find(|p| p[3] > 200).expect("underline ink");
        let [r, g, b, _] = green.map(u32::from);
        assert!(g > r * 3 && g > b * 3, "{green:?}");
        // the highlight lets the word under it show through
        let hl = at(700, 612);
        assert!(hl[3] > 40 && hl[3] < 160, "translucent marker: {hl:?}");
    }

    #[test]
    fn a_static_overlay_needs_no_frames_until_its_hold_ends() {
        let mut m = Marks::default();
        m.draw(vec![ring(100, "x")], false, 12.0);
        m.step(0.9);
        assert!(!m.animating());
        let left = m.hold_left();
        assert!(left > 11.0 && left <= 12.0, "{left}");
    }

    #[test]
    fn an_arrow_draws_from_its_tail_during_the_intro() {
        let painter = Painter::new();
        let arrow = OverlayShape::Arrow { from_x: 100, from_y: 100, to_x: 900, to_y: 100, label: None, color: None };
        let early = lay(&arrow, &painter, mon()[0], 0.25).unwrap();
        let done = lay(&arrow, &painter, mon()[0], 1.0).unwrap();
        assert!(early.bounds[2] < done.bounds[2], "{:?} vs {:?}", early.bounds, done.bounds);
    }
}
