//! KRATOS cursor set: clean, minimal, very rounded procedural cursors drawn in
//! Rust from signed distance fields with analytic anti-aliasing.
//!
//! Every shape has the same three layers and nothing else — no glow, no
//! noise: a smoked body with a faint tint of the orb colour, a crisp 1 px
//! light inner edge (white kissed by the orb colour) and a thin dark outline,
//! plus a barely-there contact shadow for depth. The light edge gives the
//! silhouette on dark backgrounds, the outline and body on light ones. The
//! I-beam is a light stroke with the same dark outline.
//!
//! Images are straight (non-premultiplied) sRGB RGBA, which is what both
//! `winit::window::CustomCursor::from_rgba` and Win32 alpha cursors
//! (`CreateIconIndirect` on a 32-bpp DIB) expect. Sizes follow the monitor
//! scale: 32 px at 100 %, 48 px at 150 %, 64 px at 200 % (clamped 16..=256).

/// One cursor bitmap with its hotspot (pixel coordinates inside the image).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub rgba: Vec<u8>,
    pub width: u16,
    pub height: u16,
    pub hotspot: (u16, u16),
}

impl CursorImage {
    /// Alpha of the pixel at `(x, y)` (0 outside the image).
    #[cfg(test)]
    pub fn alpha_at(&self, x: u16, y: u16) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.rgba[(usize::from(y) * usize::from(self.width) + usize::from(x)) * 4 + 3]
    }
}

/// The cursor shapes KRATOS draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CursorKind {
    /// Soft rounded-triangle arrow (normal select); hotspot at the tip.
    Arrow,
    /// Rounded pointing hand for links and buttons; hotspot at the index fingertip.
    Hand,
    /// Rounded I-beam for text; hotspot at the centre of the stem.
    Text,
    /// Clean progress ring (busy); hotspot at the centre.
    Busy,
}

/// Design grid of every cursor at 100 % scale.
pub const BASE_SIZE: f32 = 32.0;

/// Arrow outline (design units, +y down) before rounding: tip, heel, notch, wing.
const ARROW: [[f32; 2]; 4] = [[7.0, 5.0], [7.0, 23.2], [11.6, 18.9], [19.6, 18.4]];
/// Corner rounding of the arrow (design units).
const ARROW_ROUND: f32 = 1.7;
/// Where the rounded tip actually is (the hotspot), design units.
pub(crate) const ARROW_TIP: [f32; 2] = [6.6, 4.25];

/// Draws `kind` tinted with the orb `color` (sRGB 0..1, as from
/// `kratos_core::config::parse_hex_color`) at the monitor `scale`.
pub fn cursor_image(kind: CursorKind, color: [f32; 3], scale: f32) -> CursorImage {
    let mut r = Raster::new(color, scale);
    match kind {
        CursorKind::Arrow => {
            r.body(|p| arrow_sd(p, [0.0, 0.0], 1.0));
            r.hotspot = r.hotspot_of(ARROW_TIP);
        }
        CursorKind::Hand => {
            r.body(hand_sd);
            // knuckle creases: three short, soft inner lines
            for x in [15.6, 19.7, 23.5] {
                r.crease(move |p| sd_segment(p, [x, 16.2], [x, 19.0]));
            }
            r.hotspot = r.hotspot_of([12.6, 2.6]);
        }
        CursorKind::Text => {
            r.stroke(text_sd);
            r.hotspot = r.hotspot_of([16.0, 16.0]);
        }
        CursorKind::Busy => return busy_cursor_frame(color, scale, 0.0),
    }
    r.finish()
}

/// One frame of the busy ring (`phase` in turns, 0..1 wraps) for in-window
/// animation; `cursor_image(CursorKind::Busy, ..)` is frame 0.
pub fn busy_cursor_frame(color: [f32; 3], scale: f32, phase: f32) -> CursorImage {
    let mut r = Raster::new(color, scale);
    r.ring([16.0, 16.0], 8.2, 2.5, phase);
    r.hotspot = r.hotspot_of([16.0, 16.0]);
    r.finish()
}

/// "Working in background" cursor (Windows `OCR_APPSTARTING`): the arrow with
/// a small progress ring at its heel.
pub fn working_cursor_image(color: [f32; 3], scale: f32) -> CursorImage {
    let mut r = Raster::new(color, scale);
    r.body(|p| arrow_sd(p, [-1.0, -0.6], 0.92));
    r.ring([24.6, 24.6], 4.4, 2.1, 0.1);
    // the tip of the arrow scaled by 0.92 about its outline tip, then moved
    let (o, k) = ([-1.0, -0.6], 0.92);
    r.hotspot =
        r.hotspot_of([ARROW[0][0] + (ARROW_TIP[0] - ARROW[0][0]) * k + o[0], ARROW[0][1] + (ARROW_TIP[1] - ARROW[0][1]) * k + o[1]]);
    r.finish()
}

/// Pixel side of a cursor at `scale`.
pub fn cursor_side(scale: f32) -> u16 {
    let scale = if scale.is_finite() { scale } else { 1.0 };
    (BASE_SIZE * scale).round().clamp(16.0, 256.0) as u16
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn length(a: [f32; 2]) -> f32 {
    dot(a, a).sqrt()
}

/// Exact signed distance to a simple polygon (negative inside).
fn sd_polygon(p: [f32; 2], v: &[[f32; 2]]) -> f32 {
    let mut d = dot(sub(p, v[0]), sub(p, v[0]));
    let mut s = 1.0;
    let n = v.len();
    let mut j = n - 1;
    for i in 0..n {
        let e = sub(v[j], v[i]);
        let w = sub(p, v[i]);
        let h = (dot(w, e) / dot(e, e)).clamp(0.0, 1.0);
        let b = [w[0] - e[0] * h, w[1] - e[1] * h];
        d = d.min(dot(b, b));
        let c = [p[1] >= v[i][1], p[1] < v[j][1], e[0] * w[1] > e[1] * w[0]];
        if c.iter().all(|x| *x) || c.iter().all(|x| !*x) {
            s = -s;
        }
        j = i;
    }
    s * d.sqrt()
}

fn sd_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let pa = sub(p, a);
    let ba = sub(b, a);
    let h = (dot(pa, ba) / dot(ba, ba).max(1e-6)).clamp(0.0, 1.0);
    length([pa[0] - ba[0] * h, pa[1] - ba[1] * h])
}

fn sd_capsule(p: [f32; 2], a: [f32; 2], b: [f32; 2], r: f32) -> f32 {
    sd_segment(p, a, b) - r
}

fn sd_round_box(p: [f32; 2], c: [f32; 2], h: [f32; 2], r: f32) -> f32 {
    let q = [(p[0] - c[0]).abs() - h[0] + r, (p[1] - c[1]).abs() - h[1] + r];
    length([q[0].max(0.0), q[1].max(0.0)]) + q[0].max(q[1]).min(0.0) - r
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = ((k - (a - b).abs()) / k).max(0.0);
    a.min(b) - h * h * k * 0.25
}

/// The arrow, shrunk by its rounding and inflated back (rounded corners),
/// scaled by `size` about its tip and moved by `offset`.
pub(crate) fn arrow_sd(p: [f32; 2], offset: [f32; 2], size: f32) -> f32 {
    let tip = ARROW[0];
    let q = [(p[0] - offset[0] - tip[0]) / size + tip[0], (p[1] - offset[1] - tip[1]) / size + tip[1]];
    // shrink the outline toward its centroid so the rounded result keeps its size
    let c = [ARROW.iter().map(|v| v[0]).sum::<f32>() / 4.0, ARROW.iter().map(|v| v[1]).sum::<f32>() / 4.0];
    let k = 0.93;
    let inner: [[f32; 2]; 4] = ARROW.map(|v| [c[0] + (v[0] - c[0]) * k, c[1] + (v[1] - c[1]) * k]);
    (sd_polygon(q, &inner) - ARROW_ROUND) * size
}

/// A rounded pointing hand: index finger up, three folded fingers, palm, thumb.
fn hand_sd(p: [f32; 2]) -> f32 {
    let index = sd_capsule(p, [12.6, 5.8], [12.6, 17.0], 2.65);
    let middle = sd_capsule(p, [17.6, 13.4], [17.6, 18.0], 2.45);
    let ring = sd_capsule(p, [21.7, 14.4], [21.7, 18.6], 2.35);
    let pinky = sd_capsule(p, [25.4, 16.2], [25.4, 19.6], 2.15);
    let palm = sd_round_box(p, [19.3, 22.2], [7.6, 5.6], 4.6);
    let thumb = sd_capsule(p, [8.4, 17.8], [12.4, 23.6], 2.5);
    let fingers = smin(smin(middle, ring, 1.2), pinky, 1.2);
    smin(smin(smin(index, fingers, 1.4), palm, 2.2), thumb, 1.8)
}

/// A rounded I-beam: stem plus soft serifs.
fn text_sd(p: [f32; 2]) -> f32 {
    let stem = sd_capsule(p, [16.0, 7.6], [16.0, 24.4], 1.05);
    let top = sd_capsule(p, [12.6, 6.4], [19.4, 6.4], 1.05);
    let bottom = sd_capsule(p, [12.6, 25.6], [19.4, 25.6], 1.05);
    smin(smin(stem, top, 1.6), bottom, 1.6)
}

/// Straight sRGB painter over a premultiplied float buffer.
struct Raster {
    side: u16,
    /// Pixels per design unit.
    k: f32,
    color: [f32; 3],
    px: Vec<[f32; 4]>,
    hotspot: (u16, u16),
}

impl Raster {
    fn new(color: [f32; 3], scale: f32) -> Self {
        let side = cursor_side(scale);
        let color = color.map(|c| if c.is_finite() { c.clamp(0.0, 1.0) } else { 1.0 });
        Self { side, k: f32::from(side) / BASE_SIZE, color, px: vec![[0.0; 4]; usize::from(side) * usize::from(side)], hotspot: (0, 0) }
    }

    fn hotspot_of(&self, u: [f32; 2]) -> (u16, u16) {
        let max = self.side.saturating_sub(1);
        let x = (u[0] * self.k).floor().clamp(0.0, f32::from(max)) as u16;
        let y = (u[1] * self.k).floor().clamp(0.0, f32::from(max)) as u16;
        (x, y)
    }

    fn over(&mut self, i: usize, rgb: [f32; 3], a: f32) {
        if a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let p = &mut self.px[i];
        for c in 0..3 {
            p[c] = rgb[c] * a + p[c] * (1.0 - a);
        }
        p[3] = a + p[3] * (1.0 - a);
    }

    /// Calls `f(index, design-space point, design units per pixel)` for every pixel.
    fn each(&mut self, mut f: impl FnMut(&mut Self, usize, [f32; 2], f32)) {
        let n = usize::from(self.side);
        let aa = 1.0 / self.k;
        for y in 0..n {
            for x in 0..n {
                let p = [(x as f32 + 0.5) / self.k, (y as f32 + 0.5) / self.k];
                f(self, y * n + x, p, aa);
            }
        }
    }

    fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
    }

    /// Light edge colour: white kissed by the orb colour.
    fn edge(&self) -> [f32; 3] {
        Self::mix([1.0, 1.0, 1.0], self.color, 0.28)
    }

    /// A filled shape: contact shadow, dark outline, smoked tinted body, 1 px light inner edge.
    fn body(&mut self, sd: impl Fn([f32; 2]) -> f32) {
        let tint_top = Self::mix([0.105, 0.115, 0.135], self.color, 0.2);
        let tint_bottom = Self::mix([0.035, 0.04, 0.05], self.color, 0.1);
        let edge = self.edge();
        let outline = 0.95;
        self.each(|r, i, p, aa| {
            let d = sd(p);
            // barely-there contact shadow, offset down
            let ds = sd([p[0] - 0.2, p[1] - 0.9]);
            let shadow = (1.0 - smoothstep(-0.6, 2.2, ds)) * 0.22;
            r.over(i, [0.0, 0.0, 0.0], shadow);
            // thin dark outline
            let o = ((0.5 - (d - outline) / aa).clamp(0.0, 1.0)) * 0.92;
            r.over(i, [0.02, 0.024, 0.032], o);
            // body with a soft vertical tint gradient
            let cov = (0.5 - d / aa).clamp(0.0, 1.0);
            let t = smoothstep(3.0, 27.0, p[1]);
            r.over(i, Self::mix(tint_top, tint_bottom, t), cov);
            // crisp 1 px light inner edge
            let w = aa.max(0.75);
            let band = (0.5 - ((d + w * 0.62).abs() - w * 0.5) / aa).clamp(0.0, 1.0);
            r.over(i, edge, band * cov * 0.96);
        });
    }

    /// A soft crease line inside a body (darker than the body, never outside it).
    fn crease(&mut self, sd: impl Fn([f32; 2]) -> f32) {
        let ink = Self::mix([0.0, 0.0, 0.0], self.color, 0.06);
        let side = usize::from(self.side);
        self.each(|r, i, p, aa| {
            if r.px[i][3] < 0.99 || i % side == 0 {
                return;
            }
            let d = sd(p) - 0.32;
            let c = (0.5 - d / aa).clamp(0.0, 1.0);
            r.over(i, ink, c * 0.55);
        });
    }

    /// A light stroke shape (the I-beam) with a dark outline.
    fn stroke(&mut self, sd: impl Fn([f32; 2]) -> f32) {
        let edge = self.edge();
        let core = Self::mix([1.0, 1.0, 1.0], self.color, 0.12);
        self.each(|r, i, p, aa| {
            let d = sd(p);
            let ds = sd([p[0] - 0.2, p[1] - 0.8]);
            r.over(i, [0.0, 0.0, 0.0], (1.0 - smoothstep(-0.4, 1.8, ds)) * 0.2);
            r.over(i, [0.02, 0.024, 0.032], (0.5 - (d - 0.95) / aa).clamp(0.0, 1.0) * 0.92);
            let cov = (0.5 - d / aa).clamp(0.0, 1.0);
            r.over(i, Self::mix(core, edge, smoothstep(-1.0, 0.0, d)), cov);
        });
    }

    /// A progress ring: dark outlined track, an orb-tinted light arc fading in
    /// from its tail to a round head at `phase` (turns, clockwise from 12 o'clock).
    fn ring(&mut self, c: [f32; 2], radius: f32, thick: f32, phase: f32) {
        let phase = if phase.is_finite() { phase.rem_euclid(1.0) } else { 0.0 };
        let track = Self::mix([0.07, 0.08, 0.095], self.color, 0.14);
        let arc_c = Self::mix(self.color, [1.0, 1.0, 1.0], 0.38);
        let half = thick * 0.5;
        let span = 0.72;
        let tau = std::f32::consts::TAU;
        let head_ang = phase * tau;
        let head = [c[0] + radius * head_ang.sin(), c[1] - radius * head_ang.cos()];
        self.each(|r, i, p, aa| {
            let v = sub(p, c);
            let d = (length(v) - radius).abs() - half;
            let ds = (length(sub(p, [c[0] + 0.2, c[1] + 0.9])) - radius).abs() - half;
            r.over(i, [0.0, 0.0, 0.0], (1.0 - smoothstep(-0.4, 2.0, ds)) * 0.2);
            r.over(i, [0.02, 0.024, 0.032], (0.5 - (d - 0.95) / aa).clamp(0.0, 1.0) * 0.92);
            let cov = (0.5 - d / aa).clamp(0.0, 1.0);
            r.over(i, track, cov);
            // angle behind the head, in turns
            let ang = v[0].atan2(-v[1]).rem_euclid(tau);
            let behind = (head_ang - ang).rem_euclid(tau) / tau;
            let tail = if behind <= span { 1.0 - behind / span } else { 0.0 };
            let inner = (0.5 - (d + 0.55) / aa).clamp(0.0, 1.0);
            r.over(i, arc_c, inner * tail.powf(1.4));
            // round head cap
            let hd = length(sub(p, head)) - (half - 0.55).max(0.4);
            r.over(i, arc_c, (0.5 - hd / aa).clamp(0.0, 1.0));
        });
    }

    fn finish(&self) -> CursorImage {
        let mut rgba = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            let un = |v: f32| if a > 1e-4 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
            rgba.extend([un(p[0]), un(p[1]), un(p[2]), a].map(|v| (v * 255.0).round() as u8));
        }
        CursorImage { rgba, width: self.side, height: self.side, hotspot: self.hotspot }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CYAN: [f32; 3] = [0.0, 0.898, 1.0];
    const RED: [f32; 3] = [1.0, 0.231, 0.122];

    fn all_kinds() -> [CursorKind; 4] {
        [CursorKind::Arrow, CursorKind::Hand, CursorKind::Text, CursorKind::Busy]
    }

    #[test]
    fn sizes_follow_the_monitor_scale() {
        assert_eq!(cursor_side(1.0), 32);
        assert_eq!(cursor_side(1.5), 48);
        assert_eq!(cursor_side(2.0), 64);
        assert_eq!(cursor_side(f32::NAN), 32);
        assert_eq!(cursor_side(100.0), 256);
        for kind in all_kinds() {
            for (scale, side) in [(1.0, 32u16), (2.0, 64)] {
                let img = cursor_image(kind, CYAN, scale);
                assert_eq!((img.width, img.height), (side, side), "{kind:?}");
                assert_eq!(img.rgba.len(), usize::from(side) * usize::from(side) * 4);
            }
        }
        assert_eq!(working_cursor_image(CYAN, 2.0).width, 64);
    }

    #[test]
    fn hotspots_sit_on_the_visible_shape() {
        for scale in [1.0, 1.5, 2.0] {
            let k = f32::from(cursor_side(scale)) / BASE_SIZE;
            let arrow = cursor_image(CursorKind::Arrow, CYAN, scale);
            assert_eq!(arrow.hotspot, ((ARROW_TIP[0] * k).floor() as u16, (ARROW_TIP[1] * k).floor() as u16));
            let hand = cursor_image(CursorKind::Hand, CYAN, scale);
            let text = cursor_image(CursorKind::Text, CYAN, scale);
            let busy = cursor_image(CursorKind::Busy, CYAN, scale);
            assert_eq!(text.hotspot, busy.hotspot, "both centred");
            for (name, img) in [("arrow", &arrow), ("hand", &hand), ("text", &text), ("working", &working_cursor_image(CYAN, scale))] {
                // the hotspot pixel or its immediate neighbours are inked
                let (x, y) = img.hotspot;
                let near =
                    (0..3u16).flat_map(|dy| (0..3u16).map(move |dx| (x + dx, y + dy))).map(|(a, b)| img.alpha_at(a, b)).max().unwrap();
                assert!(near > 150, "{name} @{scale}: {near}");
            }
            // nothing is drawn above / left of the arrow tip
            let (hx, hy) = arrow.hotspot;
            assert!(arrow.alpha_at(hx.saturating_sub(2), hy.saturating_sub(2)) < 60);
            // the hand's hotspot is its topmost inked row
            let (_, hy) = hand.hotspot;
            assert!((0..hand.width).all(|x| hand.alpha_at(x, hy.saturating_sub(2)) < 40), "fingertip is the top");
        }
    }

    #[test]
    fn edges_are_anti_aliased_and_corners_transparent() {
        for kind in all_kinds() {
            let img = cursor_image(kind, RED, 2.0);
            let partial = img.rgba.chunks_exact(4).filter(|p| p[3] > 10 && p[3] < 245).count();
            assert!(partial > 40, "{kind:?}: {partial} partial pixels");
            for (x, y) in [(0, 0), (63, 0), (0, 63)] {
                assert_eq!(img.alpha_at(x, y), 0, "{kind:?} corner ({x},{y})");
            }
        }
    }

    /// Mean colour of opaque pixels: (r, g, b, luminance).
    fn mean_opaque(img: &CursorImage) -> [f32; 4] {
        let mut s = [0.0f64; 3];
        let mut n = 0.0f64;
        for p in img.rgba.chunks_exact(4).filter(|p| p[3] > 240) {
            for c in 0..3 {
                s[c] += f64::from(p[c]);
            }
            n += 1.0;
        }
        let m = s.map(|v| (v / n.max(1.0) / 255.0) as f32);
        [m[0], m[1], m[2], 0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2]]
    }

    #[test]
    fn bodies_are_dark_with_a_light_edge_and_an_orb_tint() {
        for kind in [CursorKind::Arrow, CursorKind::Hand] {
            let img = cursor_image(kind, CYAN, 2.0);
            let m = mean_opaque(&img);
            assert!(m[3] < 0.45, "{kind:?} body stays dark for contrast on light pages: {m:?}");
            // a light edge exists (silhouette on dark backgrounds)
            let bright = img.rgba.chunks_exact(4).filter(|p| p[3] > 200 && p[0] > 140 && p[1] > 190).count();
            assert!(bright > 40, "{kind:?}: {bright} light-edge pixels");
            // a dark outline exists (silhouette on light backgrounds)
            let dark = img.rgba.chunks_exact(4).filter(|p| p[3] > 180 && p[0] < 20 && p[1] < 20 && p[2] < 25).count();
            assert!(dark > 30, "{kind:?}: {dark} outline pixels");
            let cyan = mean_opaque(&img);
            let red = mean_opaque(&cursor_image(kind, RED, 2.0));
            assert!(cyan[2] > red[2] && red[0] > cyan[0], "{kind:?} tint follows the orb colour");
        }
        let beam = mean_opaque(&cursor_image(CursorKind::Text, CYAN, 2.0));
        assert!(beam[3] > 0.5, "the I-beam is a light stroke: {beam:?}");
    }

    #[test]
    fn no_glow_leaks_far_from_the_shape() {
        // pixels more than ~3 px (at 2x) away from any inked pixel stay empty
        let img = cursor_image(CursorKind::Arrow, CYAN, 2.0);
        let faint = img.rgba.chunks_exact(4).filter(|p| p[3] > 0 && p[3] < 12).count();
        let inked = img.rgba.chunks_exact(4).filter(|p| p[3] >= 12).count();
        assert!(faint < inked / 3, "{faint} faint vs {inked} inked: no haze");
    }

    #[test]
    fn busy_frames_rotate_the_sweep() {
        let a = busy_cursor_frame(CYAN, 1.0, 0.0);
        let b = busy_cursor_frame(CYAN, 1.0, 0.25);
        assert_ne!(a.rgba, b.rgba);
        assert_eq!(busy_cursor_frame(CYAN, 1.0, 1.0).rgba, a.rgba, "phase wraps");
        assert_eq!(cursor_image(CursorKind::Busy, CYAN, 1.0), a);
        assert_eq!(busy_cursor_frame(CYAN, 1.0, f32::NAN).rgba, a.rgba);
    }

    #[test]
    fn images_are_deterministic_and_nan_safe() {
        assert_eq!(cursor_image(CursorKind::Hand, RED, 1.25), cursor_image(CursorKind::Hand, RED, 1.25));
        let img = cursor_image(CursorKind::Arrow, [f32::NAN, 2.0, -1.0], 1.0);
        assert_eq!(img.width, 32);
    }

    #[test]
    fn the_polygon_distance_is_signed() {
        let sq = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        assert!((sd_polygon([5.0, 5.0], &sq) + 5.0).abs() < 1e-4);
        assert!((sd_polygon([15.0, 5.0], &sq) - 5.0).abs() < 1e-4);
        assert!(arrow_sd(ARROW_TIP, [0.0, 0.0], 1.0).abs() < 0.6, "the hotspot sits on the rounded tip");
    }
}
