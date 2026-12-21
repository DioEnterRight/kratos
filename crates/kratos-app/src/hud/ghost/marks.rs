//! Show-then-do marks: the boxes, rings, arrows and labels KRATOS (or an MCP
//! client through `overlay_annotate`) puts on screen to say "this one" before
//! acting. They draw in, hold still (no repaint while static, so a mark
//! costs nothing after its intro), and fade after [`HOLD_SECS`] or on clear.
//!
//! [`Marks`] is the pure state machine and CPU painter; [`MarksOverlay`]
//! puts it on its own click-through, capture-excluded layered window.

use super::{desktop_bounds, intersect, mix, monitor_for, paint_chip, round_box, seg_dist, soft_fill, union, Monitor};
use crate::hud::orb::paint::{Canvas, Painter};
use crate::hud::orb::render::srgb_to_linear;
use kratos_core::OverlayShape;
use std::time::{Duration, Instant};

/// Intro animation (draw-in) length.
pub const INTRO_SECS: f32 = 0.42;
/// A mark stays this long without a new one or a clear.
pub const HOLD_SECS: f32 = 45.0;
const FADE_SECS: f32 = 0.3;
/// Largest bitmap side (px): marks beyond it are clipped, never a giant render.
const MAX_SIDE: i32 = 4096;
const FRAME: Duration = Duration::from_micros(16_667);

/// What is on screen and how far its animation is.
#[derive(Debug, Default)]
pub struct Marks {
    shapes: Vec<OverlayShape>,
    /// Seconds since these shapes arrived.
    age: f32,
    /// Fading out (cleared, or held long enough).
    fading: bool,
    alpha: f32,
}

impl Marks {
    /// Replace the marks (`[]` clears them with a fade).
    pub fn set(&mut self, shapes: Vec<OverlayShape>) {
        let shapes = kratos_core::types::visible_marks(shapes);
        if shapes.is_empty() {
            self.fading = !self.shapes.is_empty();
            return;
        }
        self.shapes = shapes;
        self.age = 0.0;
        self.fading = false;
        self.alpha = 1.0;
    }

    pub fn visible(&self) -> bool {
        !self.shapes.is_empty() && self.alpha > 0.0
    }

    /// Still moving (needs frames), as opposed to holding still.
    pub fn animating(&self) -> bool {
        self.visible() && (self.age < INTRO_SECS || self.fading)
    }

    /// Seconds until the hold ends (when static).
    pub fn hold_left(&self) -> f32 {
        (HOLD_SECS - self.age).max(0.0)
    }

    pub fn step(&mut self, dt: f32) {
        if self.shapes.is_empty() {
            return;
        }
        self.age += dt.max(0.0);
        if self.age >= HOLD_SECS {
            self.fading = true;
        }
        if self.fading {
            self.alpha -= dt.max(0.0) / FADE_SECS;
            if self.alpha <= 0.0 {
                self.alpha = 0.0;
                self.shapes.clear();
                self.fading = false;
            }
        }
    }

    /// Paint every mark: the bitmap and its screen origin (`None` when nothing shows).
    pub fn paint(&self, painter: &Painter, accent: [f32; 3], monitors: &[Monitor]) -> Option<(Canvas, [i32; 2])> {
        if !self.visible() {
            return None;
        }
        let t = (self.age / INTRO_SECS).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let a = self.alpha * ease.max(0.05);
        let first = anchor(&self.shapes[0]);
        let mon = monitor_for(monitors, [first[0] as i32, first[1] as i32]);
        // each shape in virtual px, plus its label chip
        let laid: Vec<Laid> = self.shapes.iter().filter_map(|s| lay(s, painter, monitor_for(monitors, anchor_i(s)), ease)).collect();
        let bbox = laid.iter().map(|l| l.bounds).reduce(union)?;
        let want = [bbox[0].floor() as i32 - 2, bbox[1].floor() as i32 - 2, bbox[2].ceil() as i32 + 2, bbox[3].ceil() as i32 + 2];
        let around = [want[0], want[1], want[0] + MAX_SIDE, want[1] + MAX_SIDE];
        let rect = intersect(want, around).and_then(|r| intersect(r, desktop_bounds(monitors, mon.rect)))?;
        let origin = [rect[0], rect[1]];
        let mut c = Canvas::new((rect[2] - rect[0]) as u32, (rect[3] - rect[1]) as u32);
        let o = [origin[0] as f32, origin[1] as f32];
        let acc = accent.map(srgb_to_linear);
        for l in &laid {
            l.paint(&mut c, painter, o, acc, a);
        }
        Some((c, origin))
    }
}

fn anchor(s: &OverlayShape) -> [f32; 2] {
    match s {
        OverlayShape::Box { x, y, width, height, .. } => [*x as f32 + *width as f32 * 0.5, *y as f32 + *height as f32 * 0.5],
        OverlayShape::Circle { x, y, .. } => [*x as f32, *y as f32],
        OverlayShape::Arrow { to_x, to_y, .. } => [*to_x as f32, *to_y as f32],
        OverlayShape::Clear => [0.0; 2],
    }
}

fn anchor_i(s: &OverlayShape) -> [i32; 2] {
    let p = anchor(s);
    [p[0].round() as i32, p[1].round() as i32]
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
    let (geom, label, near) = match shape {
        OverlayShape::Box { x, y, width, height, label } => {
            let (w, h) = ((*width).max(4) as f32, (*height).max(4) as f32);
            let c = [*x as f32 + w * 0.5, *y as f32 + h * 0.5];
            let pad = 4.0 * s;
            let (hw, hh) = (w * 0.5 * grow + pad, h * 0.5 * grow + pad);
            let r = [c[0] - hw, c[1] - hh, c[0] + hw, c[1] + hh];
            (Geom::Frame(r), label, [r[0], r[1]])
        }
        OverlayShape::Circle { x, y, radius, label } => {
            let rad = ((*radius).max(6) as f32) * grow;
            let c = [*x as f32, *y as f32];
            (Geom::Ring(c, rad), label, [c[0] + rad * 0.7, c[1] - rad * 0.7])
        }
        OverlayShape::Arrow { from_x, from_y, to_x, to_y, label } => {
            let from = [*from_x as f32, *from_y as f32];
            let to = [*to_x as f32, *to_y as f32];
            let tip = [from[0] + (to[0] - from[0]) * ease, from[1] + (to[1] - from[1]) * ease];
            (Geom::Arrow(from, tip), label, from)
        }
        OverlayShape::Clear => return None,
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
            y0 = near[1] + 8.0 * s;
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

    /// New marks from the engine or an MCP client (`[]` clears).
    pub fn set(&mut self, shapes: Vec<OverlayShape>) {
        self.marks.set(shapes);
        self.painted = false;
        self.last = None;
        self.stale_monitors = true;
    }

    /// Animates and presents; returns when it next needs a tick.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.marks.visible() && !self.shown {
            return None;
        }
        let dt = self.last.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(0.0);
        self.last = Some(now);
        let was_animating = self.marks.animating();
        self.marks.step(dt);
        if was_animating || self.marks.animating() {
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
            Some(now + Duration::from_secs_f32(self.marks.hold_left().max(0.05)))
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
        OverlayShape::Box { x: 1500, y: 900, width: 90, height: 32, label: Some("Next: click Send".into()) }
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
        m.set(vec![send(), OverlayShape::Circle { x: 10, y: 10, radius: 20, label: None }]);
        m.step(1.0);
        m.set(vec![OverlayShape::Clear]);
        assert!(m.animating());
        m.step(FADE_SECS + 0.01);
        assert!(!m.visible());
        m.set(vec![]);
        assert!(!m.visible(), "clearing nothing stays nothing");
    }

    #[test]
    fn every_shape_paints_inside_the_desktop_with_its_label() {
        let painter = Painter::new();
        let mut m = Marks::default();
        m.set(vec![
            send(),
            OverlayShape::Circle { x: 5, y: 5, radius: 30, label: Some("here".into()) },
            OverlayShape::Arrow { from_x: 200, from_y: 200, to_x: 600, to_y: 420, label: Some("drag".into()) },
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

    #[test]
    fn an_arrow_draws_from_its_tail_during_the_intro() {
        let painter = Painter::new();
        let arrow = OverlayShape::Arrow { from_x: 100, from_y: 100, to_x: 900, to_y: 100, label: None };
        let early = lay(&arrow, &painter, mon()[0], 0.25).unwrap();
        let done = lay(&arrow, &painter, mon()[0], 1.0).unwrap();
        assert!(early.bounds[2] < done.bounds[2], "{:?} vs {:?}", early.bounds, done.bounds);
    }
}
