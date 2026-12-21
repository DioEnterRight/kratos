//! CPU painter of the radial menu's and the caption's crisp content (line
//! glyphs, labels, curved status text, caption text) into a premultiplied,
//! linear RGBA8 bitmap the size of the overlay window, which the present
//! shader samples 1:1 and masks with each petal's unfold. Glass arcs, ticks,
//! sweep, hover light, swatches and every animation are GPU; this bitmap only
//! changes when its content does (mode, minute, colour, caption, layout).

use super::panel::{PanelItem, PanelLayout};

const DISPLAY_TTF: &[u8] = include_bytes!("../../../assets/fonts/ChakraPetch-SemiBold-kratos.ttf");
const BODY_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-Medium-kratos.ttf");

/// What the window bitmap shows; equal content paints an identical bitmap.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelContent {
    /// Mode word (`STANDBY`, `LISTENING`…), `None` while the menu is closed.
    pub mode: Option<&'static str>,
    /// Local time `HH:MM`.
    pub clock: String,
    /// The open menu's layout (glyphs, labels and the status arc).
    pub layout: Option<PanelLayout>,
    /// Caption text and its pill `[x0, y0, x1, y1]` (window px).
    pub caption: Option<(String, [f32; 4])>,
    /// Physical px per logical px.
    pub scale: f32,
    /// Bitmap size (physical px) = the window size.
    pub size: (u32, u32),
}

/// Premultiplied linear RGBA in f32 while painting.
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width: width.max(1), height: height.max(1), px: vec![[0.0; 4]; (width.max(1) * height.max(1)) as usize] }
    }

    /// Blends `color` (linear rgb) at coverage `a` over pixel (x, y).
    pub(crate) fn blend(&mut self, x: i32, y: i32, color: [f32; 3], a: f32) {
        if a <= 0.0 || x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height {
            return;
        }
        let a = a.min(1.0);
        let p = &mut self.px[(y as u32 * self.width + x as u32) as usize];
        for c in 0..3 {
            p[c] = color[c] * a + p[c] * (1.0 - a);
        }
        p[3] = a + p[3] * (1.0 - a);
    }

    #[cfg(test)]
    pub fn alpha_at(&self, x: u32, y: u32) -> f32 {
        self.px.get((y * self.width + x) as usize).map(|p| p[3]).unwrap_or(0.0)
    }

    /// RGBA8 bytes (premultiplied, linear).
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            out.extend(p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
        out
    }

    /// Premultiplied **sRGB** BGRA8 rows, top-down: what `UpdateLayeredWindow` takes.
    pub fn to_bgra8_srgb(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            if a <= 1.0 / 512.0 {
                out.extend([0, 0, 0, 0]);
                continue;
            }
            let enc = |v: f32| (linear_to_srgb((v / a).clamp(0.0, 1.0)) * a * 255.0).round().min(a * 255.0) as u8;
            out.extend([enc(p[2]), enc(p[1]), enc(p[0]), (a * 255.0).round() as u8]);
        }
        out
    }

    /// Anti-aliased SDF fill: `dist` returns the signed distance (px) of a pixel centre.
    pub(crate) fn fill_sdf(&mut self, bounds: [f32; 4], color: [f32; 3], alpha: f32, dist: impl Fn(f32, f32) -> f32) {
        let x0 = bounds[0].floor().max(0.0) as i32;
        let y0 = bounds[1].floor().max(0.0) as i32;
        let x1 = (bounds[2].ceil() as i32).min(self.width as i32);
        let y1 = (bounds[3].ceil() as i32).min(self.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = dist(x as f32 + 0.5, y as f32 + 0.5);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                self.blend(x, y, color, cov * alpha);
            }
        }
    }
}

fn seg(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let pa = [p[0] - a[0], p[1] - a[1]];
    let ba = [b[0] - a[0], b[1] - a[1]];
    let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / (ba[0] * ba[0] + ba[1] * ba[1]).max(1e-6)).clamp(0.0, 1.0);
    ((pa[0] - ba[0] * h).powi(2) + (pa[1] - ba[1] * h).powi(2)).sqrt()
}

fn circle(p: [f32; 2], c: [f32; 2], r: f32) -> f32 {
    (((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2)).sqrt() - r).abs()
}

/// Distance to an arc of radius `r` around `c` spanning angles (screen, +y down) outside the gap around `gap_dir`.
fn arc(p: [f32; 2], c: [f32; 2], r: f32, gap_dir: [f32; 2], gap_cos: f32) -> f32 {
    let v = [p[0] - c[0], p[1] - c[1]];
    let len = (v[0] * v[0] + v[1] * v[1]).sqrt().max(1e-6);
    let cosang = (v[0] * gap_dir[0] + v[1] * gap_dir[1]) / len;
    if cosang > gap_cos {
        // in the gap: distance to the nearer end point
        let side = (gap_cos.acos()).sin();
        let perp = [-gap_dir[1], gap_dir[0]];
        let sgn = if v[0] * perp[0] + v[1] * perp[1] >= 0.0 { 1.0 } else { -1.0 };
        let e = [c[0] + r * (gap_dir[0] * gap_cos + perp[0] * side * sgn), c[1] + r * (gap_dir[1] * gap_cos + perp[1] * side * sgn)];
        ((p[0] - e[0]).powi(2) + (p[1] - e[1]).powi(2)).sqrt()
    } else {
        (len - r).abs()
    }
}

/// Line glyph of a petal: distance to its centre line in glyph units (±1 box, +y down).
fn icon_distance(item: PanelItem, q: [f32; 2]) -> f32 {
    match item {
        PanelItem::Listen => {
            // microphone: capsule body, cradle arc, stem
            let body = (seg(q, [0.0, -0.55], [0.0, -0.05]) - 0.3).abs();
            let cradle = if q[1] > -0.2 { (((q[0]).powi(2) + (q[1] + 0.2).powi(2)).sqrt() - 0.58).abs() } else { 1e3 };
            let stem = seg(q, [0.0, 0.4], [0.0, 0.72]);
            body.min(cradle).min(stem)
        }
        PanelItem::OpenHud => {
            // a targeting frame: four corner brackets around a centre pip
            let a = [q[0].abs(), q[1].abs()];
            let brackets = seg(a, [0.72, 0.72], [0.72, 0.3]).min(seg(a, [0.72, 0.72], [0.3, 0.72]));
            brackets.min(circle(q, [0.0, 0.0], 0.14))
        }
        PanelItem::Settings => {
            // gear: hub ring + eight teeth
            let r = (q[0] * q[0] + q[1] * q[1]).sqrt();
            let hub = circle(q, [0.0, 0.0], 0.24);
            let a = q[1].atan2(q[0]);
            let k = std::f32::consts::TAU / 8.0;
            let local = (a / k).round() * k;
            let tooth = seg(q, [0.52 * local.cos(), 0.52 * local.sin()], [0.8 * local.cos(), 0.8 * local.sin()]);
            let rim = if r < 0.62 { (r - 0.52).abs() } else { 1e3 };
            hub.min(tooth).min(rim)
        }
        PanelItem::Colour => {
            // three overlapping lenses
            let c1 = circle(q, [0.0, -0.3], 0.38);
            let c2 = circle(q, [-0.3, 0.22], 0.38);
            let c3 = circle(q, [0.3, 0.22], 0.38);
            c1.min(c2).min(c3)
        }
        PanelItem::Hide => {
            // fold away: chevron down onto a base line
            let chevron = seg(q, [-0.48, -0.36], [0.0, 0.08]).min(seg(q, [0.0, 0.08], [0.48, -0.36]));
            chevron.min(seg(q, [-0.52, 0.56], [0.52, 0.56]))
        }
        PanelItem::Quit => {
            // power: open ring + bar
            let ring = arc(q, [0.0, 0.06], 0.62, [0.0, -1.0], 0.82);
            ring.min(seg(q, [0.0, -0.74], [0.0, -0.06]))
        }
        PanelItem::Swatch(_) => 1e3,
    }
}

/// Linear → sRGB transfer (0..1).
pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Straight sRGB → linear.
fn lin(c: [f32; 3]) -> [f32; 3] {
    c.map(super::render::srgb_to_linear)
}

/// Fonts + layout of the panel content.
pub struct Painter {
    display: Option<fontdue::Font>,
    body: Option<fontdue::Font>,
}

#[derive(Clone, Copy)]
enum Face {
    Display,
    Body,
}

impl Default for Painter {
    fn default() -> Self {
        Self::new()
    }
}

impl Painter {
    pub fn new() -> Self {
        let load = |bytes: &[u8]| fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok();
        Self { display: load(DISPLAY_TTF), body: load(BODY_TTF) }
    }

    fn font(&self, face: Face) -> Option<&fontdue::Font> {
        match face {
            Face::Display => self.display.as_ref(),
            Face::Body => self.body.as_ref(),
        }
    }

    /// Advance width of `text` (px) at `px` with `tracking` (em).
    #[cfg(test)]
    pub fn measure(&self, face_display: bool, text: &str, px: f32, tracking: f32) -> f32 {
        self.measure_face(if face_display { Face::Display } else { Face::Body }, text, px, tracking)
    }

    fn measure_face(&self, face: Face, text: &str, px: f32, tracking: f32) -> f32 {
        let Some(font) = self.font(face) else { return 0.0 };
        let mut w = 0.0;
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                w += font.horizontal_kern(p, ch, px).unwrap_or(0.0);
            }
            w += font.metrics(ch, px).advance_width + tracking * px;
            prev = Some(ch);
        }
        if prev.is_some() {
            w -= tracking * px;
        }
        w
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        canvas: &mut Canvas,
        face: Face,
        text: &str,
        px: f32,
        x: f32,
        baseline: f32,
        tracking: f32,
        color: [f32; 3],
        alpha: f32,
    ) {
        let Some(font) = self.font(face) else { return };
        let mut pen = x;
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                pen += font.horizontal_kern(p, ch, px).unwrap_or(0.0);
            }
            let (m, bitmap) = font.rasterize(ch, px);
            // whole-pixel pen keeps stems crisp; the fraction is carried on
            let gx = pen.round() as i32 + m.xmin;
            let gy = (baseline - (m.ymin as f32 + m.height as f32)).round() as i32;
            for row in 0..m.height {
                for col in 0..m.width {
                    let cov = f32::from(bitmap[row * m.width + col]) / 255.0;
                    canvas.blend(gx + col as i32, gy + row as i32, color, cov * alpha);
                }
            }
            pen += m.advance_width + tracking * px;
            prev = Some(ch);
        }
    }

    /// One glyph rotated by `angle` (rad) around its own centre, centred at `at`.
    #[allow(clippy::too_many_arguments)]
    fn rotated_glyph(&self, canvas: &mut Canvas, face: Face, ch: char, px: f32, at: [f32; 2], angle: f32, color: [f32; 3], alpha: f32) {
        let Some(font) = self.font(face) else { return };
        let (m, bitmap) = font.rasterize(ch, px);
        if m.width == 0 || m.height == 0 {
            return;
        }
        // glyph box centre relative to the pen at the baseline: the advance's middle, half the cap height up
        let cap = px * 0.36;
        let ox = m.xmin as f32 - m.advance_width * 0.5;
        let oy = -(m.ymin as f32 + m.height as f32) + cap;
        let (sn, cs) = angle.sin_cos();
        let reach = ((m.width * m.width + m.height * m.height) as f32).sqrt() * 0.5 + m.advance_width * 0.5 + 2.0;
        let sample = |gx: f32, gy: f32| -> f32 {
            let (x0, y0) = (gx.floor(), gy.floor());
            let (fx, fy) = (gx - x0, gy - y0);
            let at = |x: f32, y: f32| -> f32 {
                if x < 0.0 || y < 0.0 || x >= m.width as f32 || y >= m.height as f32 {
                    0.0
                } else {
                    f32::from(bitmap[y as usize * m.width + x as usize]) / 255.0
                }
            };
            let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1.0, y0) * fx;
            let bot = at(x0, y0 + 1.0) * (1.0 - fx) + at(x0 + 1.0, y0 + 1.0) * fx;
            top * (1.0 - fy) + bot * fy
        };
        for y in (at[1] - reach).floor() as i32..(at[1] + reach).ceil() as i32 {
            for x in (at[0] - reach).floor() as i32..(at[0] + reach).ceil() as i32 {
                // back into the upright glyph's frame (pen at the advance's middle, on the baseline + cap/2)
                let d = [x as f32 + 0.5 - at[0], y as f32 + 0.5 - at[1]];
                let u = d[0] * cs + d[1] * sn;
                let v = -d[0] * sn + d[1] * cs;
                let cov = sample(u - ox - 0.5, v - oy - 0.5);
                canvas.blend(x, y, color, cov * alpha);
            }
        }
    }

    /// Text set along an arc of `radius` around `c`, centred on `mid` (rad,
    /// screen convention); upright-reading on both halves of the circle.
    #[allow(clippy::too_many_arguments)]
    fn arc_text(
        &self,
        canvas: &mut Canvas,
        face: Face,
        text: &str,
        px: f32,
        c: [f32; 2],
        radius: f32,
        mid: f32,
        tracking: f32,
        color: [f32; 3],
        alpha: f32,
    ) {
        let Some(font) = self.font(face) else { return };
        let total = self.measure_face(face, text, px, tracking);
        // over the top (sin < 0) letters run clockwise; under the orb counter-clockwise
        let dir = if mid.sin() <= 0.15 { 1.0 } else { -1.0 };
        let mut pen = -total * 0.5;
        for ch in text.chars() {
            let adv = font.metrics(ch, px).advance_width + tracking * px;
            let centre = pen + font.metrics(ch, px).advance_width * 0.5;
            let a = mid + dir * centre / radius.max(1.0);
            let at = [c[0] + radius * a.cos(), c[1] + radius * a.sin()];
            let rot = a + dir * std::f32::consts::FRAC_PI_2;
            if !ch.is_whitespace() {
                self.rotated_glyph(canvas, face, ch, px, at, rot, color, alpha);
            }
            pen += adv;
        }
    }

    /// Paints the window bitmap: petal glyphs + labels and the curved status
    /// while the menu is out, the caption text while it shows.
    pub fn paint(&self, content: &PanelContent, accent: [f32; 3]) -> Canvas {
        let (w, h) = content.size;
        let mut c = Canvas::new(w, h);
        let s = content.scale.max(0.25);
        let white = [1.0, 1.0, 1.0];
        let soft_accent = lin([accent[0] * 0.55 + 0.45, accent[1] * 0.55 + 0.45, accent[2] * 0.55 + 0.45]);
        if let Some(l) = &content.layout {
            for p in &l.petals {
                let a = l.absolute(p.mid_angle());
                let r = p.mid_radius();
                let ctr = [l.orb[0] + r * a.cos(), l.orb[1] + r * a.sin()];
                let icon = 15.0 * s;
                let half = icon * 0.5;
                let ic = [ctr[0], ctr[1] - 5.0 * s];
                let stroke = 0.8 * s;
                let item = p.item;
                let alpha = if item == PanelItem::Listen { 1.0 } else { 0.9 };
                c.fill_sdf([ic[0] - half - 2.0, ic[1] - half - 2.0, ic[0] + half + 2.0, ic[1] + half + 2.0], white, alpha, |x, y| {
                    icon_distance(item, [(x - ic[0]) / half, (y - ic[1]) / half]) * half - stroke
                });
                let label_px = 7.0 * s;
                let lw = self.measure_face(Face::Display, item.label(), label_px, 0.16);
                self.text(&mut c, Face::Display, item.label(), label_px, ctr[0] - lw * 0.5, ctr[1] + 11.0 * s, 0.16, soft_accent, 0.86);
            }
            if let Some(mode) = content.mode {
                let px = 7.5 * s;
                let arc_len = 2.0 * l.half_span * l.text_r;
                let full = format!("{mode}  ·  {}", content.clock);
                let text = if self.measure_face(Face::Display, &full, px, 0.22) <= arc_len * 0.9 { full } else { mode.to_string() };
                self.arc_text(&mut c, Face::Display, &text, px, l.orb, l.text_r, l.fan, 0.22, soft_accent, 0.95);
            }
        }
        if let Some((text, pill)) = &content.caption {
            let px = super::panel::CAPTION_PX * s;
            let tw = self.measure_face(Face::Body, text, px, 0.0);
            let cx = (pill[0] + pill[2]) * 0.5;
            let base = (pill[1] + pill[3]) * 0.5 + px * 0.36;
            self.text(&mut c, Face::Body, text, px, cx - tw * 0.5, base, 0.0, white, 0.95);
        }
        c
    }

    /// Width (px) of `text` in the body face at `px`.
    pub fn body_width(&self, text: &str, px: f32) -> f32 {
        self.measure_face(Face::Body, text, px, 0.0)
    }

    /// `text` in the body face (`color` linear rgb) with its baseline at `baseline`.
    #[allow(clippy::too_many_arguments)]
    pub fn body_text(&self, canvas: &mut Canvas, text: &str, px: f32, x: f32, baseline: f32, color: [f32; 3], alpha: f32) {
        self.text(canvas, Face::Body, text, px, x, baseline, 0.0, color, alpha);
    }

    /// Width (px) of a caption at `scale`.
    pub fn caption_width(&self, text: &str, scale: f32) -> f32 {
        self.measure_face(Face::Body, text, super::panel::CAPTION_PX * scale.max(0.25), 0.0)
    }

    /// Width (px) of handwritten `text` at `px` (as [`Painter::hand_text`] sets it).
    pub fn hand_width(&self, text: &str, px: f32) -> f32 {
        self.measure_face(Face::Body, text, px, 0.02)
    }

    /// `text` set by hand: each glyph slightly turned, lifted and resized
    /// (stable for a `seed`), only the first `shown` glyphs (the pen is still
    /// writing). A soft dark shadow keeps it legible on light and dark screens.
    #[allow(clippy::too_many_arguments)]
    pub fn hand_text(
        &self,
        canvas: &mut Canvas,
        text: &str,
        px: f32,
        x: f32,
        baseline: f32,
        color: [f32; 3],
        alpha: f32,
        seed: u64,
        shown: usize,
    ) {
        let Some(font) = self.font(Face::Body) else { return };
        let mut pen = x;
        let mut state = seed | 1;
        let mut rand = move || {
            // xorshift: a fixed wobble per glyph for this seed
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0
        };
        let shadow = 0.9_f32.max(px * 0.05);
        for (i, ch) in text.chars().enumerate() {
            let (turn, lift, grow) = (rand() * 0.075, rand() * px * 0.045, 1.0 + rand() * 0.05);
            let adv = font.metrics(ch, px).advance_width + 0.02 * px;
            if i >= shown {
                break;
            }
            if !ch.is_whitespace() {
                let size = px * grow;
                let at = [pen + adv * 0.5, baseline - px * 0.36 + lift];
                self.rotated_glyph(canvas, Face::Body, ch, size, [at[0] + shadow, at[1] + shadow], turn, [0.01, 0.01, 0.015], alpha * 0.55);
                self.rotated_glyph(canvas, Face::Body, ch, size, at, turn, color, alpha);
            }
            pen += adv;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink(c: &Canvas, rect: [f32; 4]) -> usize {
        let mut n = 0;
        for y in rect[1].max(0.0) as u32..(rect[3] as u32).min(c.height) {
            for x in rect[0].max(0.0) as u32..(rect[2] as u32).min(c.width) {
                if c.alpha_at(x, y) > 0.4 {
                    n += 1;
                }
            }
        }
        n
    }

    fn layout() -> PanelLayout {
        PanelLayout::compute([0, 0, 1920, 1032], [1920 - 30 - 150, 1032 - 30 - 150], 150, 1.25, 6)
    }

    #[test]
    fn fonts_load_and_measure() {
        let p = Painter::new();
        let w = p.measure(false, "Open HUD", 13.5, 0.0);
        assert!(w > 40.0 && w < 80.0, "{w}");
        assert!(p.measure(true, "KRATOS", 13.0, 0.32) > p.measure(true, "KRATOS", 13.0, 0.0));
    }

    #[test]
    fn the_menu_paints_a_glyph_in_every_petal_and_nothing_outside_the_fan() {
        let p = Painter::new();
        let l = layout();
        let (w, h) = l.window_size();
        let content = PanelContent {
            mode: Some("STANDBY"),
            clock: "21:46".into(),
            layout: Some(l.clone()),
            caption: None,
            scale: 1.25,
            size: (w, h),
        };
        let c = p.paint(&content, [1.0, 0.23, 0.12]);
        assert_eq!((c.width, c.height), (w, h));
        for petal in &l.petals {
            let a = l.absolute(petal.mid_angle());
            let r = petal.mid_radius();
            let ctr = [l.orb[0] + r * a.cos(), l.orb[1] + r * a.sin()];
            assert!(ink(&c, [ctr[0] - 16.0, ctr[1] - 16.0, ctr[0] + 16.0, ctr[1] + 18.0]) > 25, "{:?}", petal.item);
        }
        // the status arc has ink near the fan centre on the text radius
        let a = l.fan;
        let t = [l.orb[0] + l.text_r * a.cos(), l.orb[1] + l.text_r * a.sin()];
        assert!(ink(&c, [t[0] - 14.0, t[1] - 14.0, t[0] + 14.0, t[1] + 14.0]) > 6);
        // no stray labels: every inked pixel lies inside the menu fan
        for y in 0..h {
            for x in 0..w {
                if c.alpha_at(x, y) > 0.05 {
                    let pos = [x as f32 + 0.5, y as f32 + 0.5];
                    assert!(l.in_menu(pos), "ink outside the fan at {pos:?}");
                }
            }
        }
        let bytes = c.to_rgba8();
        assert!(bytes.chunks_exact(4).all(|p| p[0] <= p[3].saturating_add(1) && p[2] <= p[3].saturating_add(1)));
    }

    #[test]
    fn the_caption_paints_centred_in_its_pill() {
        let p = Painter::new();
        let pill = [10.0, 160.0, 210.0, 185.0];
        let content = PanelContent {
            mode: None,
            clock: String::new(),
            layout: None,
            caption: Some(("Opened Spotify".into(), pill)),
            scale: 1.25,
            size: (220, 190),
        };
        let c = p.paint(&content, [1.0, 0.23, 0.12]);
        assert!(ink(&c, pill) > 40);
        assert_eq!(ink(&c, [0.0, 0.0, 220.0, 150.0]), 0, "nothing above the pill");
        assert!(p.caption_width("Opened Spotify", 1.25) > 60.0);
    }

    #[test]
    fn glyphs_are_distinct_strokes() {
        let at = |item, q| icon_distance(item, q);
        assert!(at(PanelItem::OpenHud, [0.72, 0.5]) < 0.01);
        assert!(at(PanelItem::Quit, [0.0, -0.4]) < 0.01);
        assert!(at(PanelItem::Hide, [0.0, 0.56]) < 0.01);
        assert!(at(PanelItem::Listen, [0.0, 0.6]) < 0.01);
        assert!(at(PanelItem::Settings, [0.24, 0.0]) < 0.01);
        assert!(at(PanelItem::Colour, [0.0, 0.08]) < 0.01);
        assert!(at(PanelItem::Swatch(0), [0.0, 0.0]) > 10.0);
    }
}
