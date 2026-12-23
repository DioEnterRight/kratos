//! Hand-drawn ink: turns an [`OverlayShape`] into pen paths that look drawn
//! by a person (a loose oval that overshoots where it started, slightly
//! bowed lines, pressure that swells and tapers, a marker swipe, notes in a
//! handwriting-like hand) and paints them revealed up to a fraction of
//! their length (the pen still moving). The wobble is seeded per shape, so
//! a mark looks the same on every frame and every run.

use super::{union, Monitor};
use crate::hud::orb::paint::{Canvas, Painter};
use kratos_core::OverlayShape;
use std::f32::consts::{PI, TAU};

/// Stable seed of a shape (FNV-1a over its JSON).
pub fn seed_of(shape: &OverlayShape) -> u64 {
    let text = serde_json::to_string(shape).unwrap_or_default();
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// A smoked patch under a note, so it reads over the text it sits on.
fn backing(c: &mut Canvas, at: [f32; 2], width: f32, px: f32, alpha: f32) {
    let (half_w, half_h) = (width * 0.5 + px * 0.34, px * 0.70);
    let mid = [at[0] + width * 0.5, at[1] + px * 0.66];
    let radius = px * 0.42;
    let bounds = [mid[0] - half_w - 2.0, mid[1] - half_h - 2.0, mid[0] + half_w + 2.0, mid[1] + half_h + 2.0];
    c.fill_sdf(bounds, [0.006, 0.007, 0.011], 0.80 * alpha, |x, y| {
        let q = [(x - mid[0]).abs() - half_w + radius, (y - mid[1]).abs() - half_h + radius];
        q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0) - radius
    });
}

/// splitmix64: small, fast and deterministic.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `[-1, 1)`.
    fn sym(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    }

    /// Uniform in `[a, b)`.
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * (self.sym() * 0.5 + 0.5)
    }
}

/// One pen path (virtual px) and its nib width.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub pts: Vec<[f32; 2]>,
    /// Full nib width (px) at the strongest pressure.
    pub width: f32,
    /// Marker: flat pressure, no taper.
    pub flat: bool,
    /// Pressure wobble phase.
    phase: f32,
}

/// A handwritten note: top-left corner and size.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub text: String,
    pub at: [f32; 2],
    pub px: f32,
    pub width: f32,
}

/// A shape as pen work.
#[derive(Debug, Clone, PartialEq)]
pub struct Sketch {
    pub paths: Vec<Path>,
    pub note: Option<Note>,
    /// Translucent marker ink (highlight).
    pub marker: bool,
    pub bounds: [f32; 4],
    pub seed: u64,
    /// DPI scale of its monitor.
    pub s: f32,
}

fn len(p: &[[f32; 2]]) -> f32 {
    p.windows(2).map(|w| dist(w[0], w[1])).sum()
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

/// A slightly bowed, wobbly line from `a` to `b`, `over` px past both ends.
fn hand_line(rng: &mut Rng, a: [f32; 2], b: [f32; 2], s: f32, over: f32, bow: f32) -> Vec<[f32; 2]> {
    let l = dist(a, b).max(1.0);
    let d = [(b[0] - a[0]) / l, (b[1] - a[1]) / l];
    let n = [-d[1], d[0]];
    let a = [a[0] - d[0] * over * rng.range(0.2, 1.0), a[1] - d[1] * over * rng.range(0.2, 1.0)];
    let b = [b[0] + d[0] * over * rng.range(0.4, 1.0), b[1] + d[1] * over * rng.range(0.4, 1.0)];
    let l = dist(a, b);
    let bend = bow * l * rng.sym();
    let (f1, p1, f2, p2) = (rng.range(1.5, 3.5), rng.range(0.0, TAU), rng.range(4.0, 7.0), rng.range(0.0, TAU));
    let amp = 0.7 * s;
    let steps = ((l / (6.0 * s)) as usize).clamp(6, 240);
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let off = bend * 4.0 * t * (1.0 - t) + amp * ((f1 * TAU * t + p1).sin() * 0.6 + (f2 * TAU * t + p2).sin() * 0.4);
            [a[0] + (b[0] - a[0]) * t + n[0] * off, a[1] + (b[1] - a[1]) * t + n[1] * off]
        })
        .collect()
}

/// Chaikin corner cutting: a freehand polyline made smooth.
fn smooth(mut pts: Vec<[f32; 2]>, rounds: usize) -> Vec<[f32; 2]> {
    for _ in 0..rounds {
        if pts.len() < 3 {
            break;
        }
        let mut out = Vec::with_capacity(pts.len() * 2);
        out.push(pts[0]);
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            out.push([a[0] * 0.75 + b[0] * 0.25, a[1] * 0.75 + b[1] * 0.25]);
            out.push([a[0] * 0.25 + b[0] * 0.75, a[1] * 0.25 + b[1] * 0.75]);
        }
        out.push(pts[pts.len() - 1]);
        pts = out;
    }
    pts
}

/// Lay `shape` out as pen work on its monitor (`None` for `Clear` or nothing to draw).
pub fn sketch(shape: &OverlayShape, painter: &Painter, mon: Monitor) -> Option<Sketch> {
    let s = mon.scale;
    let seed = seed_of(shape);
    let mut rng = Rng(seed);
    let nib = 3.6 * s;
    let path = |pts: Vec<[f32; 2]>, width: f32, flat: bool, rng: &mut Rng| Path { pts, width, flat, phase: rng.range(0.0, TAU) };
    let mut paths = Vec::new();
    let mut marker = false;
    // where a label goes: (left x, top y) proposed
    let near: [f32; 2];
    let mut text_note: Option<(String, f32)> = None;
    match shape {
        OverlayShape::Circle { x, y, radius, ry, .. } => {
            let c = [*x as f32, *y as f32];
            let rx = (*radius).max(4) as f32;
            let ry = ry.unwrap_or(*radius).max(4) as f32;
            let start = rng.range(-2.7, -1.8);
            let sweep = TAU + rng.range(0.35, 0.65);
            let spiral = rng.range(-0.07, 0.07);
            let tilt = rng.range(-0.09, 0.09);
            let (w1, w2) = (rng.range(0.0, TAU), rng.range(0.0, TAU));
            let perim = PI * (rx + ry);
            let steps = ((perim * sweep / TAU / (5.0 * s)) as usize).clamp(28, 480);
            let (st, ct) = tilt.sin_cos();
            let pts = (0..=steps)
                .map(|i| {
                    let t = i as f32 / steps as f32;
                    let a = start + sweep * t;
                    let k = (1.0 + spiral * t) * (1.0 + 0.03 * (3.0 * a + w1).sin() + 0.018 * (5.0 * a + w2).sin());
                    let (px, py) = (rx * k * a.cos(), ry * k * a.sin());
                    [c[0] + px * ct - py * st, c[1] + px * st + py * ct]
                })
                .collect();
            paths.push(path(pts, nib, false, &mut rng));
            near = [c[0] + rx * 0.72, c[1] - ry * 0.95];
        }
        OverlayShape::Box { x, y, width, height, .. } => {
            let (l, t) = (*x as f32, *y as f32);
            let (r, b) = (l + (*width).max(4) as f32, t + (*height).max(4) as f32);
            let mut j = || [rng.sym() * 2.0 * s, rng.sym() * 2.0 * s];
            let corners = [[l, t], [r, t], [r, b], [l, b]].map(|p| {
                let o = j();
                [p[0] + o[0], p[1] + o[1]]
            });
            for i in 0..4 {
                let pts = hand_line(&mut rng, corners[i], corners[(i + 1) % 4], s, 6.0 * s, 0.012);
                paths.push(path(pts, nib * 0.9, false, &mut rng));
            }
            near = [l, t];
        }
        OverlayShape::Arrow { from_x, from_y, to_x, to_y, .. } => {
            let (f, t) = ([*from_x as f32, *from_y as f32], [*to_x as f32, *to_y as f32]);
            let l = dist(f, t).max(1.0);
            let shaft = hand_line(&mut rng, f, t, s, 0.0, 0.05);
            // the head follows the shaft's last direction
            let n = shaft.len();
            let (p, q) = (shaft[n.saturating_sub(4)], shaft[n - 1]);
            let dl = dist(p, q).max(1e-3);
            let d = [(q[0] - p[0]) / dl, (q[1] - p[1]) / dl];
            let head = (20.0 * s).min(l * 0.4);
            paths.push(path(shaft, nib, false, &mut rng));
            for side in [1.0_f32, -1.0] {
                let a = (0.5 + rng.range(-0.08, 0.08)) * side;
                let (sa, ca) = a.sin_cos();
                let back = [-(d[0] * ca - d[1] * sa), -(d[0] * sa + d[1] * ca)];
                let end = [q[0] + back[0] * head, q[1] + back[1] * head];
                paths.push(path(hand_line(&mut rng, q, end, s, 0.0, 0.03), nib * 0.9, false, &mut rng));
            }
            near = f;
        }
        OverlayShape::Underline { x, y, width, .. } => {
            let a = [*x as f32, *y as f32];
            let w = (*width).max(8) as f32;
            let b = [a[0] + w, a[1] + w * rng.range(-0.015, 0.01)];
            paths.push(path(hand_line(&mut rng, a, b, s, 4.0 * s, 0.01), nib, false, &mut rng));
            near = [a[0], a[1] + 6.0 * s];
        }
        OverlayShape::Highlight { x, y, width, height, .. } => {
            marker = true;
            let (l, t) = (*x as f32, *y as f32);
            let (w, h) = ((*width).max(4) as f32, (*height).max(4) as f32);
            // tall areas take several back-and-forth swipes
            let rows = (h / (34.0 * s)).ceil().max(1.0) as usize;
            let rh = h / rows as f32;
            for i in 0..rows {
                let cy = t + rh * (i as f32 + 0.5);
                let (a, b) = ([l, cy + rng.sym() * rh * 0.06], [l + w, cy + rng.sym() * rh * 0.06]);
                let (a, b) = if i % 2 == 0 { (a, b) } else { (b, a) };
                paths.push(path(hand_line(&mut rng, a, b, s, 2.0 * s, 0.004), rh * 1.12, true, &mut rng));
            }
            near = [l, t];
        }
        OverlayShape::Stroke { points, width, .. } => {
            let raw: Vec<[f32; 2]> = points.iter().map(|p| [p[0] as f32, p[1] as f32]).collect();
            if raw.len() < 2 {
                return None;
            }
            let pts: Vec<[f32; 2]> = smooth(raw, 2).into_iter().map(|p| [p[0] + rng.sym() * 0.5 * s, p[1] + rng.sym() * 0.5 * s]).collect();
            near = pts[0];
            paths.push(path(pts, width.unwrap_or(4.0) * s, false, &mut rng));
        }
        OverlayShape::Text { x, y, text, size, .. } => {
            let px = size.unwrap_or(26.0 * s).max(8.0);
            text_note = Some((text.clone(), px));
            near = [*x as f32, *y as f32];
        }
        OverlayShape::Clear => return None,
    }
    let label = shape.label().map(str::trim).filter(|l| !l.is_empty()).map(|l| (l.chars().take(48).collect::<String>(), 20.0 * s));
    let note = text_note.or(label).map(|(text, px)| {
        let width = painter.hand_width(&text, px) + px * 0.2;
        let mut at = near;
        if !matches!(shape, OverlayShape::Text { .. }) {
            at = match shape {
                OverlayShape::Underline { .. } => near,
                OverlayShape::Arrow { .. } => [near[0] - width * 0.5, near[1] - px * 1.3],
                _ => [near[0], near[1] - px * 1.35],
            };
            // kept on its monitor
            let (l, r) = (mon.rect[0] as f32 + 4.0, mon.rect[2] as f32 - width - 4.0);
            at[0] = at[0].clamp(l, r.max(l));
            if at[1] < mon.rect[1] as f32 + 4.0 {
                at[1] = mon.rect[1] as f32 + 4.0;
            }
        }
        Note { text, at, px, width }
    });
    let mut bounds: Option<[f32; 4]> = None;
    for p in &paths {
        for q in &p.pts {
            let r = [q[0], q[1], q[0], q[1]];
            bounds = Some(bounds.map_or(r, |b| union(b, r)));
        }
    }
    let pad = paths.iter().map(|p| p.width).fold(0.0_f32, f32::max) * 0.6 + 3.0 * s;
    let mut bounds = bounds.map(|b| [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad]);
    if let Some(n) = &note {
        let r = [n.at[0] - 4.0 * s, n.at[1] - n.px * 0.3, n.at[0] + n.width + 4.0 * s, n.at[1] + n.px * 1.5];
        bounds = Some(bounds.map_or(r, |b| union(b, r)));
    }
    Some(Sketch { paths, note, marker, bounds: bounds?, seed, s })
}

impl Sketch {
    /// Total pen travel (px) of the paths.
    pub fn length(&self) -> f32 {
        self.paths.iter().map(|p| len(&p.pts)).sum()
    }

    /// Paint revealed up to `reveal` (0..1, the paths first, then the note)
    /// at `alpha`, `o` = the canvas origin in virtual px.
    pub fn paint(&self, c: &mut Canvas, painter: &Painter, o: [f32; 2], color: [f32; 3], alpha: f32, reveal: f32) {
        let reveal = reveal.clamp(0.0, 1.0);
        if reveal <= 0.0 || alpha <= 0.0 {
            return;
        }
        let (pen_share, note_share): (f32, f32) = match (self.paths.is_empty(), self.note.is_some()) {
            (true, _) => (0.0, 1.0),
            (false, true) => (0.75, 0.25),
            (false, false) => (1.0, 0.0),
        };
        if !self.paths.is_empty() {
            let upto = self.length() * (reveal / pen_share).min(1.0);
            self.ink(c, o, color, alpha, upto);
        }
        if let Some(n) = &self.note {
            let t = ((reveal - pen_share) / note_share.max(1e-6)).clamp(0.0, 1.0);
            let count = n.text.chars().count();
            let shown = (t * count as f32).ceil() as usize;
            if shown > 0 {
                let baseline = n.at[1] - o[1] + n.px * 0.95;
                backing(c, [n.at[0] - o[0], n.at[1] - o[1]], n.width * t, n.px, alpha);
                painter.hand_text(c, &n.text, n.px, n.at[0] - o[0], baseline, color, alpha, self.seed, shown);
            }
        }
    }

    /// The paths' coverage in one buffer (joints never double up), then one
    /// blend: a soft dark edge under the ink, the ink on top.
    fn ink(&self, c: &mut Canvas, o: [f32; 2], color: [f32; 3], alpha: f32, upto: f32) {
        let x0 = ((self.bounds[0] - o[0]).floor() as i32).max(0);
        let y0 = ((self.bounds[1] - o[1]).floor() as i32).max(0);
        let x1 = ((self.bounds[2] - o[0]).ceil() as i32).min(c.width as i32);
        let y1 = ((self.bounds[3] - o[1]).ceil() as i32).min(c.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let mut ink = vec![0.0_f32; w * h];
        let mut edge = vec![0.0_f32; w * h];
        let halo = if self.marker { 0.0 } else { 1.3 * self.s };
        let mut left = upto;
        for p in &self.paths {
            if left <= 0.0 {
                break;
            }
            let total = len(&p.pts).max(1e-3);
            let mut run = 0.0;
            for seg in p.pts.windows(2) {
                if left <= 0.0 {
                    break;
                }
                let (a, mut b) = (seg[0], seg[1]);
                let sl = dist(a, b);
                let (t0, mut t1) = (run / total, (run + sl) / total);
                if sl > left {
                    let f = left / sl.max(1e-6);
                    b = [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f];
                    t1 = (run + left) / total;
                }
                let (hw0, hw1) = (p.half_width(t0), p.half_width(t1));
                let a = [a[0] - o[0], a[1] - o[1]];
                let b = [b[0] - o[0], b[1] - o[1]];
                let reach = hw0.max(hw1) + halo + 1.5;
                let bx0 = ((a[0].min(b[0]) - reach).floor() as i32).max(x0);
                let by0 = ((a[1].min(b[1]) - reach).floor() as i32).max(y0);
                let bx1 = ((a[0].max(b[0]) + reach).ceil() as i32).min(x1);
                let by1 = ((a[1].max(b[1]) + reach).ceil() as i32).min(y1);
                let ba = [b[0] - a[0], b[1] - a[1]];
                let bb = (ba[0] * ba[0] + ba[1] * ba[1]).max(1e-6);
                for y in by0..by1 {
                    for x in bx0..bx1 {
                        let q = [x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]];
                        let k = ((q[0] * ba[0] + q[1] * ba[1]) / bb).clamp(0.0, 1.0);
                        let d = ((q[0] - ba[0] * k).powi(2) + (q[1] - ba[1] * k).powi(2)).sqrt() - (hw0 + (hw1 - hw0) * k);
                        let i = (y - y0) as usize * w + (x - x0) as usize;
                        ink[i] = ink[i].max((0.5 - d).clamp(0.0, 1.0));
                        if halo > 0.0 {
                            edge[i] = edge[i].max((0.5 - (d - halo)).clamp(0.0, 1.0));
                        }
                    }
                }
                run += dist(seg[0], seg[1]);
                left -= sl;
            }
        }
        let ink_alpha = if self.marker { 0.36 } else { 0.95 } * alpha;
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let (px, py) = (x0 + x as i32, y0 + y as i32);
                if edge[i] > 0.0 {
                    c.blend(px, py, [0.01, 0.01, 0.015], edge[i] * 0.4 * alpha);
                }
                if ink[i] > 0.0 {
                    c.blend(px, py, color, ink[i] * ink_alpha);
                }
            }
        }
    }
}

impl Path {
    /// Half the nib at `t` (0..1 along the path): pressure swells in, wobbles and tapers off.
    fn half_width(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if self.flat {
            return self.width * 0.5 * (0.94 + 0.06 * (t * 9.0 + self.phase).sin());
        }
        let swell = (PI * t).sin().max(0.0).powf(0.45);
        let wobble = 1.0 + 0.12 * (t * 11.0 + self.phase).sin() + 0.06 * (t * 23.0 + self.phase * 1.7).sin();
        (self.width * 0.5 * (0.42 + 0.58 * swell) * wobble).max(0.45)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> Monitor {
        Monitor { rect: [0, 0, 1920, 1080], scale: 1.0 }
    }

    fn ring() -> OverlayShape {
        OverlayShape::Circle { x: 300, y: 300, radius: 60, ry: Some(30), label: Some("Send".into()), color: Some("red".into()) }
    }

    #[test]
    fn the_wobble_is_stable_per_shape_and_differs_between_shapes() {
        let p = Painter::new();
        let a = sketch(&ring(), &p, mon()).unwrap();
        let b = sketch(&ring(), &p, mon()).unwrap();
        assert_eq!(a, b, "same shape, same hand");
        let other =
            OverlayShape::Circle { x: 301, y: 300, radius: 60, ry: Some(30), label: Some("Send".into()), color: Some("red".into()) };
        let c = sketch(&other, &p, mon()).unwrap();
        let moved_back: Vec<[f32; 2]> = c.paths[0].pts.iter().map(|q| [q[0] - 1.0, q[1]]).collect();
        assert_ne!(a.paths[0].pts, moved_back, "another shape, another wobble");
        assert_ne!(seed_of(&ring()), seed_of(&other));
    }

    #[test]
    fn a_hand_drawn_oval_overshoots_its_start_and_stays_near_the_ellipse() {
        let p = Painter::new();
        let sk = sketch(&ring(), &p, mon()).unwrap();
        let pts = &sk.paths[0].pts;
        let angle = |q: [f32; 2]| ((q[1] - 300.0) / 30.0).atan2((q[0] - 300.0) / 60.0);
        let mut swept = 0.0;
        for w in pts.windows(2) {
            let mut d = angle(w[1]) - angle(w[0]);
            if d > PI {
                d -= TAU;
            }
            if d < -PI {
                d += TAU;
            }
            swept += d;
        }
        assert!(swept > TAU + 0.2, "the pen goes past where it started: {swept}");
        for q in pts {
            let r = (((q[0] - 300.0) / 60.0).powi(2) + ((q[1] - 300.0) / 30.0).powi(2)).sqrt();
            assert!((0.8..1.2).contains(&r), "near the ellipse: {r}");
        }
        assert!(sk.note.is_some(), "the label is written beside it");
    }

    #[test]
    fn pressure_swells_and_tapers() {
        let p = Path { pts: vec![[0.0, 0.0], [100.0, 0.0]], width: 4.0, flat: false, phase: 0.3 };
        assert!(p.half_width(0.5) > p.half_width(0.0) * 1.4);
        assert!(p.half_width(0.5) > p.half_width(1.0) * 1.4);
        let widths: Vec<f32> = (0..20).map(|i| p.half_width(0.3 + i as f32 * 0.02)).collect();
        assert!(widths.windows(2).any(|w| (w[0] - w[1]).abs() > 1e-3), "not a ruler line");
    }

    #[test]
    fn ink_reveals_along_the_stroke() {
        let p = Painter::new();
        let arrow = OverlayShape::Arrow { from_x: 20, from_y: 50, to_x: 380, to_y: 50, label: None, color: None };
        let sk = sketch(&arrow, &p, mon()).unwrap();
        let o = [0.0, 0.0];
        let lit = |reveal: f32| {
            let mut c = Canvas::new(400, 100);
            sk.paint(&mut c, &p, o, [1.0, 0.2, 0.2], 1.0, reveal);
            let tail = (18..40).any(|x| c.alpha_at(x, 50) > 0.5);
            let tip = (360..380).any(|x| (44..57).any(|y| c.alpha_at(x, y) > 0.5));
            let n = (0..400).flat_map(|x| (0..100).map(move |y| (x, y))).filter(|&(x, y)| c.alpha_at(x, y) > 0.3).count();
            (tail, tip, n)
        };
        let (early_tail, early_tip, early_n) = lit(0.3);
        let (_, done_tip, done_n) = lit(1.0);
        assert!(early_tail && !early_tip, "the pen starts at the tail");
        assert!(done_tip && done_n > early_n * 2, "{early_n} → {done_n}");
        assert_eq!(lit(0.0).2, 0, "nothing before the pen moves");
    }

    #[test]
    fn every_shape_sketches_inside_its_bounds() {
        let p = Painter::new();
        let shapes = [
            ring(),
            OverlayShape::Box { x: 100, y: 100, width: 80, height: 30, label: None, color: None },
            OverlayShape::Underline { x: 50, y: 400, width: 200, label: Some("this".into()), color: None },
            OverlayShape::Highlight { x: 50, y: 500, width: 300, height: 90, label: None, color: Some("yellow".into()) },
            OverlayShape::Stroke { points: vec![[10, 10], [60, 40], [120, 20], [200, 80]], width: Some(6.0), color: None },
            OverlayShape::Text { x: 600, y: 200, text: "Click here".into(), size: Some(30.0), color: None },
        ];
        for shape in &shapes {
            let sk = sketch(shape, &p, mon()).unwrap_or_else(|| panic!("{shape:?}"));
            for path in &sk.paths {
                for q in &path.pts {
                    assert!(q[0] >= sk.bounds[0] && q[0] <= sk.bounds[2] && q[1] >= sk.bounds[1] && q[1] <= sk.bounds[3]);
                }
            }
        }
        assert!(sketch(&OverlayShape::Clear, &p, mon()).is_none());
        assert!(sketch(&OverlayShape::Stroke { points: vec![[1, 1]], width: None, color: None }, &p, mon()).is_none());
        let hl = sketch(&shapes[3], &p, mon()).unwrap();
        assert!(hl.marker && hl.paths.len() >= 2, "a tall highlight takes several swipes");
    }
}
