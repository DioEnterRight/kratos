//! Draws Settings from [`crate::hud::settings::layout`]: near-black glass, a
//! rail of light ticks on the left, one calm column on the right. Regions come
//! from the same rectangles, so what is drawn is what can be clicked.

use super::super::settings::layout::{self, Font, Frame, Measure, Part, Placed, Screen, MIN_TEXT};
use super::super::settings::rows::{Control, Row, Tone};
use super::super::settings::{Section, SettingsHit, SettingsPanel};
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::{FontFace, TextStyle};
use crate::hud::theme::{mix, Rgb};
use crate::hud::ui::BuildOutput;

// Colours are linear light (blending happens before the sRGB encode), so the
// alphas for hairlines and washes are far smaller than they would be in sRGB.
pub(super) const BACK: Rgb = [0.0030, 0.0036, 0.0070];
pub(super) const PRIMARY: Rgb = [0.87, 0.89, 0.955];
pub(super) const SECONDARY: Rgb = [0.34, 0.38, 0.48];
pub(super) const FAINT: Rgb = [0.225, 0.245, 0.315];
// Meaning has its own colours; the accent never says that something is wrong.
pub(super) const DANGER: Rgb = [1.0, 0.11, 0.09];
pub(super) const GOOD: Rgb = [0.10, 0.70, 0.32];
pub(super) const WARN: Rgb = [1.0, 0.50, 0.06];

/// A colour for text: the text renderer takes sRGB, everything else here is
/// linear light.
pub(super) fn words(c: Rgb, a: f32) -> [f32; 4] {
    let up = |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.min(1.0).powf(1.0 / 2.4) - 0.055 };
    [up(c[0]), up(c[1]), up(c[2]), a]
}

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.appear.value.clamp(0.0, 1.0)
}

fn frame(c: &Ctx) -> Frame {
    Frame { floor: c.l.capsule.y, ..Frame::window(c.l.width, c.l.height, c.l.dpi) }
}

pub(super) fn style(ink: &Ink, dpi: f32, font: Font, color: [f32; 4]) -> TextStyle {
    let face = if font == Font::Title { FontFace::Display } else { FontFace::Body };
    let mut st = ink.st(face, font.size(), color);
    st.size_px = st.size_px.max(MIN_TEXT * dpi);
    st
}

struct InkMeasure<'a, 'b>(&'a mut Ink<'b>, f32);

impl Measure for InkMeasure<'_, '_> {
    fn width(&mut self, text: &str, font: Font) -> f32 {
        let st = style(self.0, self.1, font, [1.0; 4]);
        self.0.measure(text, &st)[0]
    }

    fn line(&mut self, font: Font) -> f32 {
        let st = style(self.0, self.1, font, [1.0; 4]);
        self.0.lh(&st)
    }
}

pub(super) fn glass(c: &Ctx, glass: &mut GlassList) {
    // an empty pane behind the recording sheet would only be in the way
    let a = alpha(c) * (1.0 - c.st.settings.enroll.appear.value.clamp(0.0, 1.0));
    if a < 0.01 || c.gate > 0.01 {
        return;
    }
    let (r, ..) = layout::sheet(&frame(c));
    let u = c.l.text_k;
    glass.push(GlassShape {
        rect: r.array(),
        shape: [glass_kind::CAPSULE, 20.0 * u, 8.0 * u, 1.0],
        tint: rgba(BACK, a),
        rim: [1.0 * u, 0.2 * a, super::rim_angle(c), 1.2 * u],
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Quiet,
    Primary,
    Danger,
}

/// The same button on a sheet of its own (`main` = its one main action).
#[allow(clippy::too_many_arguments)]
pub(super) fn button(c: &Ctx, a: f32, p: &mut Painter, ink: &mut Ink, face: Rect, text: &str, main: bool, hover: f32, dim: f32) {
    let paint = Paint { c, a, u: c.l.text_k, accent: mix(c.acc, WHITE, 0.16), fade: Fade::NONE };
    let look = if main { Look::Primary } else { Look::Quiet };
    paint.pill(p, ink, face, &[text.to_string()], look, hover, 0.0, dim);
}

/// Where the column starts to fade so no glyph is ever cut in half.
#[derive(Clone, Copy)]
struct Fade {
    top: f32,
    bottom: f32,
    band: f32,
    above: bool,
    below: bool,
}

impl Fade {
    const NONE: Fade = Fade { top: 0.0, bottom: 0.0, band: 1.0, above: false, below: false };

    fn at(&self, y: f32, h: f32) -> f32 {
        let mut a = 1.0f32;
        if self.above {
            a = a.min((y - self.top) / self.band);
        }
        if self.below {
            a = a.min((self.bottom - (y + h)) / self.band);
        }
        a.clamp(0.0, 1.0)
    }
}

struct Paint<'c, 's> {
    c: &'c Ctx<'s>,
    a: f32,
    u: f32,
    /// The accent, light enough to read as text.
    accent: Rgb,
    fade: Fade,
}

impl Paint<'_, '_> {
    fn hover(&self, hit: SettingsHit) -> f32 {
        if self.c.st.hover == Some(Hit::Settings(hit)) {
            self.c.hover(Hit::Settings(hit)).min(1.0)
        } else {
            0.0
        }
    }

    fn style(&self, ink: &Ink, font: Font, color: [f32; 4]) -> TextStyle {
        style(ink, self.c.l.dpi, font, color)
    }

    fn lines(&self, ink: &mut Ink, lines: &[String], rect: Rect, font: Font, color: Rgb, alpha: f32) {
        let mut st = self.style(ink, font, words(color, 1.0));
        let lh = ink.lh(&st);
        for (i, line) in lines.iter().enumerate() {
            let y = rect.y + lh * i as f32;
            st.color = words(color, alpha * self.a * self.fade.at(y, lh));
            ink.put(line, rect.x, y, &st);
        }
    }

    fn centred(&self, ink: &mut Ink, lines: &[String], rect: Rect, font: Font, color: Rgb, alpha: f32) {
        let mut st = self.style(ink, font, words(color, 1.0));
        let lh = ink.lh(&st);
        let top = rect.cy() - lh * lines.len() as f32 * 0.5;
        for (i, line) in lines.iter().enumerate() {
            let y = top + lh * i as f32;
            st.color = words(color, alpha * self.a * self.fade.at(y, lh));
            ink.put_center(line, rect.cx(), y, &st);
        }
    }

    fn focus_ring(&self, p: &mut Painter, r: Rect, radius: f32) {
        let u = self.u;
        p.ring_rect(r.inset(-3.0 * u), radius + 3.0 * u, (2.0 * u).max(2.0), rgba(PRIMARY, 0.85 * self.a));
    }

    fn chevron(&self, p: &mut Painter, cx: f32, cy: f32, dir: [f32; 2], color: [f32; 4]) {
        let (s, w) = (4.5 * self.u, (1.6 * self.u).max(1.2));
        // two strokes meeting at the tip, which points along `dir`
        let tip = [cx + dir[0] * s * 0.6, cy + dir[1] * s * 0.6];
        for side in [-1.0f32, 1.0] {
            let end = [cx - dir[0] * s * 0.6 + dir[1] * s * side, cy - dir[1] * s * 0.6 + dir[0] * s * side];
            p.line(end[0], end[1], tip[0], tip[1], w, color);
        }
    }

    /// The one button shape.
    fn pill(&self, p: &mut Painter, ink: &mut Ink, face: Rect, text: &[String], look: Look, hover: f32, held: f32, dim: f32) {
        let a = self.a * dim;
        let radius = (face.h * 0.5).min(12.0 * self.u);
        let (fill, edge, words) = match look {
            Look::Quiet => (
                rgba(PRIMARY, (0.008 + 0.022 * hover) * a),
                rgba(PRIMARY, (0.055 + 0.18 * hover) * a),
                mix(SECONDARY, PRIMARY, 0.75 + 0.25 * hover),
            ),
            Look::Primary => (rgba(self.c.acc, (0.22 + 0.10 * hover) * a), rgba(self.c.acc, (0.85 + 0.15 * hover) * a), PRIMARY),
            Look::Danger => (rgba(DANGER, (0.012 + 0.03 * hover) * a), rgba(DANGER, (0.28 + 0.4 * hover) * a), mix(DANGER, WHITE, 0.3)),
        };
        p.fill(face, radius, fill);
        if held > 0.0 {
            p.fill(Rect::new(face.x, face.y, (face.w * held).max(radius), face.h), radius, rgba(DANGER, 0.55 * a));
        }
        p.ring_rect(face, radius, 1.0_f32.max(self.u), edge);
        let words = if held > 0.0 { PRIMARY } else { words };
        self.centred(ink, text, face, Font::Button, words, dim);
    }

    /// The joined track behind a row of segments.
    fn track(&self, p: &mut Painter, parts: &[Part], dim: f32) {
        let mut at = 0;
        while at < parts.len() {
            let y = parts[at].face.y;
            let end = at + parts[at..].iter().take_while(|q| q.face.y == y).count();
            let (first, last) = (parts[at].face, parts[end - 1].face);
            let r = Rect::new(first.x, y, last.right() - first.x, first.h);
            p.fill(r, 12.0 * self.u, rgba(PRIMARY, 0.006 * self.a));
            p.ring_rect(r, 12.0 * self.u, 1.0_f32.max(self.u), rgba(PRIMARY, 0.05 * self.a * dim));
            at = end;
        }
    }

    fn row(&self, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, view: Rect, row: &Row, placed: &Placed) {
        let (c, u) = (self.c, self.u);
        let panel = &c.st.settings;
        let dim = if row.enabled { 1.0 } else { 0.42 };
        let r = placed.rect;
        let heading = row.control == Control::Heading;
        if let Some(b) = &placed.label {
            if heading {
                self.lines(ink, &b.lines, b.rect, b.font, self.accent, 1.0);
                let y = b.rect.bottom() + 4.0 * u;
                p.rule(r.x + 12.0 * u, y, r.right() - 12.0 * u, y, 1.0_f32.max(u), rgba(c.acc, 0.10 * self.a * self.fade.at(y, 1.0)), 0.0);
            } else {
                self.lines(ink, &b.lines, b.rect, b.font, if row.quiet { SECONDARY } else { PRIMARY }, dim);
            }
        }
        if let Some(b) = &placed.desc {
            self.lines(ink, &b.lines, b.rect, b.font, if row.quiet { mix(SECONDARY, PRIMARY, 0.5) } else { SECONDARY }, dim);
        }
        if let (Some(b), Some((tone, _))) = (&placed.note, &row.note) {
            let color = match tone {
                Tone::Info => SECONDARY,
                Tone::Good => mix(GOOD, WHITE, 0.25),
                Tone::Warn => mix(WARN, WHITE, 0.2),
                Tone::Error => mix(DANGER, WHITE, 0.3),
            };
            self.lines(ink, &b.lines, b.rect, b.font, color, 1.0);
        }
        if !heading && !matches!(row.control, Control::Disclosure(_)) {
            let y = r.bottom() - 0.5;
            p.rule(r.x + 12.0 * u, y, r.right() - 12.0 * u, y, 1.0, rgba(PRIMARY, 0.012 * self.a * self.fade.at(y, 1.0)), 0.0);
        }

        let focus = panel.focus.filter(|f| f.0 == row.id).map(|f| f.1);
        match (&row.control, placed.frame) {
            (Control::Field { editing, text, secret, .. }, Some(f)) => {
                let empty = secret.map_or(text.is_empty(), |n| n == 0);
                p.fill(f, 12.0 * u, rgba(PRIMARY, 0.005 * self.a));
                let hv = self.hover(SettingsHit::Row(row.id, 0));
                let (edge, color) = if *editing { (0.9, c.acc) } else { (0.05 + 0.15 * hv, PRIMARY) };
                p.ring_rect(f, 12.0 * u, 1.0_f32.max(u), rgba(color, edge * self.a * dim));
                if let Some(b) = &placed.value {
                    self.lines(ink, &b.lines, b.rect, b.font, if empty { FAINT } else { PRIMARY }, dim);
                    if *editing {
                        self.caret(p, ink, &b.lines, b.rect, empty);
                    }
                }
            }
            (Control::Multiline { editing, text, .. }, Some(f)) => {
                p.fill(f, 12.0 * u, rgba(PRIMARY, 0.005 * self.a));
                let (edge, color) = if *editing { (0.9, c.acc) } else { (0.05, PRIMARY) };
                p.ring_rect(f, 12.0 * u, 1.0_f32.max(u), rgba(color, edge * self.a));
                if let Some(b) = &placed.value {
                    self.lines(ink, &b.lines, b.rect, b.font, if text.is_empty() { FAINT } else { PRIMARY }, dim);
                    if *editing {
                        self.caret(p, ink, &b.lines, b.rect, text.is_empty());
                    }
                    if placed.scroll_max > 0 {
                        // where the visible lines sit in the whole text
                        let shown = b.lines.len() as f32;
                        let total = shown + placed.scroll_max as f32;
                        let start = panel.area.get().min(placed.scroll_max) as f32;
                        let inner = f.h - 16.0 * u;
                        let bar = Rect::new(
                            f.right() - 8.0 * u,
                            f.y + 8.0 * u + inner * start / total,
                            (3.0 * u).max(3.0),
                            inner * shown / total,
                        );
                        p.fill(bar, bar.w * 0.5, rgba(PRIMARY, 0.12 * self.a));
                    }
                }
                if let Some(b) = &placed.counter {
                    let full = text.chars().count() >= kratos_core::config::MAX_INSTRUCTIONS_CHARS;
                    self.lines(ink, &b.lines, b.rect, b.font, if full { mix(DANGER, WHITE, 0.3) } else { FAINT }, 1.0);
                }
            }
            (Control::Stepper(_), Some(f)) => {
                p.fill(f, 12.0 * u, rgba(PRIMARY, 0.006 * self.a));
                p.ring_rect(f, 12.0 * u, 1.0_f32.max(u), rgba(PRIMARY, 0.05 * self.a * dim));
                if let Some(b) = &placed.value {
                    self.centred(ink, &b.lines, b.rect, b.font, PRIMARY, dim);
                }
            }
            (Control::Slider { at, notches, .. }, Some(f)) => {
                let n = (*notches).max(1);
                let knob = f.x + f.w * (*at as f32 + 0.5) / n as f32;
                let h = (4.0 * u).max(3.0);
                let track = Rect::new(f.x, f.cy() - h * 0.5, f.w, h);
                p.fill(track, h * 0.5, rgba(PRIMARY, 0.04 * self.a * dim));
                p.fill(Rect::new(f.x, track.y, knob - f.x, h), h * 0.5, rgba(c.acc, 0.85 * self.a * dim));
                let size = 18.0 * u;
                p.fill(Rect::centered(knob, f.cy(), size, size), size * 0.5, rgba(mix(c.acc, WHITE, 0.7), self.a * dim));
                if focus.is_some() {
                    p.ring(knob, f.cy(), size * 0.5 + 4.0 * u, (2.0 * u).max(2.0), rgba(PRIMARY, 0.85 * self.a), 0.0);
                }
                if let Some(b) = &placed.value {
                    let mut st = self.style(ink, b.font, words(PRIMARY, 1.0));
                    st.color = words(PRIMARY, dim * self.a * self.fade.at(b.rect.y, b.rect.h));
                    for line in &b.lines {
                        ink.put_right(line, b.rect.right(), b.rect.y, &st);
                    }
                }
            }
            (Control::Qr(link), Some(f)) => self.qr(p, link, f),
            (Control::Segments { .. }, _) => self.track(p, &placed.parts, dim),
            _ => {}
        }

        for part in &placed.parts {
            let hit = SettingsHit::Row(row.id, part.part);
            let hv = self.hover(hit);
            let focused = focus == Some(part.part);
            let held = panel.hold_progress(row.id, part.part, c.st.now);
            let i = usize::from(part.part);
            match &row.control {
                Control::Toggle(on) => {
                    let f = part.face;
                    let col = if *on { c.acc } else { PRIMARY };
                    p.fill(f, f.h * 0.5, rgba(col, (if *on { 0.55 } else { 0.015 } + 0.04 * hv) * self.a * dim));
                    p.ring_rect(f, f.h * 0.5, 1.0_f32.max(u), rgba(col, if *on { 0.9 } else { 0.14 } * self.a * dim));
                    let d = f.h - 8.0 * u;
                    let kx = if *on { f.right() - f.h * 0.5 } else { f.x + f.h * 0.5 };
                    let knob = if *on { PRIMARY } else { SECONDARY };
                    p.fill(Rect::centered(kx, f.cy(), d, d), d * 0.5, rgba(knob, self.a * dim));
                    if focused {
                        self.focus_ring(p, f, f.h * 0.5);
                    }
                }
                Control::Segments { selected, .. } => {
                    let chosen = *selected == Some(i);
                    let face = Rect::new(part.face.x + 3.0 * u, part.face.y + 3.0 * u, part.face.w - 6.0 * u, part.face.h - 6.0 * u);
                    if chosen {
                        p.fill(face, 9.0 * u, rgba(c.acc, 0.24 * self.a * dim));
                        p.ring_rect(face, 9.0 * u, 1.0_f32.max(u), rgba(c.acc, 0.9 * self.a * dim));
                    } else if hv > 0.01 {
                        p.fill(face, 9.0 * u, rgba(PRIMARY, 0.02 * hv * self.a));
                    }
                    let words = if chosen { PRIMARY } else { mix(SECONDARY, PRIMARY, hv) };
                    self.centred(ink, &part.text, part.face, Font::Button, words, dim);
                    if focused {
                        self.focus_ring(p, face, 9.0 * u);
                    }
                }
                Control::Chips { on, .. } => {
                    let lit = on.get(i).copied().unwrap_or(false);
                    let f = part.face;
                    let (fill, edge) = if lit { (rgba(c.acc, 0.13 + 0.05 * hv), 0.7) } else { (rgba(PRIMARY, 0.005 + 0.02 * hv), 0.04) };
                    p.fill(f, 12.0 * u, [fill[0], fill[1], fill[2], fill[3] * self.a]);
                    p.ring_rect(f, 12.0 * u, 1.0_f32.max(u), rgba(if lit { c.acc } else { PRIMARY }, edge * self.a));
                    self.centred(ink, &part.text, f, Font::Button, if lit { PRIMARY } else { FAINT }, dim);
                    if focused {
                        self.focus_ring(p, f, 12.0 * u);
                    }
                }
                Control::Swatches { colors, selected, .. } => {
                    let Some(rgb) = colors.get(i) else { continue };
                    let col = [linear(rgb[0]), linear(rgb[1]), linear(rgb[2])];
                    let f = part.face;
                    let a = self.a * self.fade.at(f.y, f.h);
                    p.fill(f, f.w * 0.5, rgba(col, a));
                    let chosen = *selected == Some(i);
                    if chosen {
                        p.ring(f.cx(), f.cy(), f.w * 0.5 + 4.0 * u, (2.0 * u).max(2.0), rgba(PRIMARY, a), 0.0);
                    } else if hv > 0.01 {
                        p.ring(f.cx(), f.cy(), f.w * 0.5 + 4.0 * u, 1.0_f32.max(u), rgba(PRIMARY, 0.3 * hv * a), 0.0);
                    }
                    let below = Rect::new(part.rect.x, f.bottom() + 6.0 * u, part.rect.w, part.rect.bottom() - f.bottom() - 6.0 * u);
                    let mut st = self.style(ink, Font::Desc, words(PRIMARY, 1.0));
                    let lh = ink.lh(&st);
                    for (n, line) in part.text.iter().enumerate() {
                        let y = below.y + lh * n as f32;
                        st.color = words(if chosen { PRIMARY } else { SECONDARY }, dim * self.a * self.fade.at(y, lh));
                        ink.put_center(line, below.cx(), y, &st);
                    }
                    if focused {
                        self.focus_ring(p, part.rect.inset(2.0 * u), 12.0 * u);
                    }
                }
                Control::Link => {
                    let r = part.rect;
                    if hv > 0.01 || focused {
                        p.fill(r.inset(2.0 * u), 12.0 * u, rgba(PRIMARY, 0.010 * self.a));
                    }
                    if focused {
                        self.focus_ring(p, r.inset(5.0 * u), 12.0 * u);
                    }
                    let col = mix(SECONDARY, PRIMARY, hv);
                    self.chevron(p, r.right() - 16.0 * u, r.cy(), [1.0, 0.0], rgba(col, self.a * self.fade.at(r.cy() - 6.0 * u, 12.0 * u)));
                }
                Control::Disclosure(open) => {
                    let col = mix(SECONDARY, PRIMARY, hv);
                    let mut st = self.style(ink, Font::Button, words(col, 1.0));
                    let lh = ink.lh(&st);
                    let y = part.rect.cy() - lh * 0.5;
                    let seen = self.a * self.fade.at(y, lh);
                    st.color = words(col, seen);
                    let w = part.text.first().map_or(0.0, |t| ink.put(t, part.rect.x, y, &st)[0]);
                    let dir = if *open { [0.0, -1.0] } else { [0.0, 1.0] };
                    self.chevron(p, part.rect.x + w + 14.0 * u, part.rect.cy(), dir, rgba(col, seen));
                    if focused {
                        self.focus_ring(p, part.rect.inset(4.0 * u), 10.0 * u);
                    }
                }
                Control::Stepper(_) => {
                    if hv > 0.01 {
                        p.fill(part.face, 10.0 * u, rgba(PRIMARY, 0.03 * hv * self.a));
                    }
                    let dir = if part.part == 0 { [-1.0, 0.0] } else { [1.0, 0.0] };
                    let col = rgba(mix(SECONDARY, PRIMARY, hv), self.a * dim * self.fade.at(part.face.y, part.face.h));
                    self.chevron(p, part.face.cx(), part.face.cy(), dir, col);
                    if focused {
                        self.focus_ring(p, part.face, 10.0 * u);
                    }
                }
                Control::Slider { .. } => {}
                Control::Field { editing, .. } | Control::Multiline { editing, .. } if part.part == 0 => {
                    if focused && !editing {
                        self.focus_ring(p, part.face, 12.0 * u);
                    }
                }
                _ if row.linked(part.part) => {
                    let mut st = self.style(ink, Font::Button, words(self.accent, 1.0));
                    let lh = ink.lh(&st);
                    let top = part.face.cy() - lh * part.text.len() as f32 * 0.5;
                    for (n, line) in part.text.iter().enumerate() {
                        let y = top + lh * n as f32;
                        let (col, seen) = (mix(self.accent, PRIMARY, hv), self.a * self.fade.at(y, lh));
                        st.color = words(col, seen);
                        let w = ink.measure(line, &st)[0];
                        // starts where the words above it start
                        ink.put(line, part.face.x, y, &st);
                        p.line(part.face.x, y + lh * 0.9, part.face.x + w, y + lh * 0.9, 1.0, rgba(col, seen));
                    }
                    if focused {
                        self.focus_ring(p, part.face, 8.0 * u);
                    }
                }
                _ => {
                    let look = if row.dangerous(part.part) {
                        Look::Danger
                    } else if part.text.first().is_some_and(|t| t == "Save") || (row.primary && part.part == 0) {
                        Look::Primary
                    } else {
                        Look::Quiet
                    };
                    self.pill(p, ink, part.face, &part.text, look, hv, held, dim);
                    if focused {
                        self.focus_ring(p, part.face, 12.0 * u);
                    }
                }
            }
            // targets never reach outside the scrolling column
            if row.enabled {
                let top = part.rect.y.max(view.y);
                let bottom = part.rect.bottom().min(view.bottom());
                if bottom - top > 4.0 {
                    out.regions.push(Region::screen(Hit::Settings(hit), Rect::new(part.rect.x, top, part.rect.w, bottom - top)));
                }
            }
        }
    }

    fn caret(&self, p: &mut Painter, ink: &mut Ink, lines: &[String], rect: Rect, empty: bool) {
        let st = self.style(ink, Font::Desc, [1.0; 4]);
        let lh = ink.lh(&st);
        let last = lines.len().max(1) - 1;
        let w = if empty { 0.0 } else { lines.last().map_or(0.0, |l| ink.measure(l, &st)[0]) };
        let x = rect.x + w + 1.0;
        let y = rect.y + lh * last as f32;
        p.line(x, y + lh * 0.15, x, y + lh * 0.85, (1.5 * self.u).max(1.0), rgba(self.accent, self.a));
    }

    fn qr(&self, p: &mut Painter, link: &str, f: Rect) {
        let Ok(code) = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Medium) else { return };
        let n = code.size();
        // the layout made the square a whole number of pixels per module
        let cell = (f.w / (n + 8) as f32).round().max(1.0);
        p.fill(f, 12.0 * self.u, rgba(WHITE, self.a));
        let origin = [(f.cx() - cell * n as f32 * 0.5).round(), (f.cy() - cell * n as f32 * 0.5).round()];
        for y in 0..n {
            // one rectangle per run of dark modules
            let mut x = 0;
            while x < n {
                if !code.get_module(x, y) {
                    x += 1;
                    continue;
                }
                let from = x;
                while x < n && code.get_module(x, y) {
                    x += 1;
                }
                let r = Rect::new(origin[0] + from as f32 * cell, origin[1] + y as f32 * cell, (x - from) as f32 * cell, cell);
                p.fill(r, 0.0, rgba([0.0; 3], self.a));
            }
        }
    }

    /// A line with one tick per section; the chosen one is lit and slides.
    fn rail(&self, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, s: &Screen) {
        let (c, u, panel) = (self.c, self.u, &self.c.st.settings);
        let searching = !panel.search.is_empty();
        p.clip(Some(s.rail));
        ink.set_clip(Some(s.rail));
        let x = s.rail.x + 12.0 * u;
        if let (Some((first, _)), Some((last, _))) = (s.tabs.first(), s.tabs.last()) {
            p.rule(x, first.cy(), x, last.cy(), 1.0, rgba(PRIMARY, 0.035 * self.a), 0.0);
        }
        for (index, (r, lines)) in s.tabs.iter().enumerate() {
            let hit = SettingsHit::Rail(index as u8);
            let hv = self.hover(hit);
            let chosen = index == panel.section.index() && !searching;
            p.rule(x, r.cy(), x + 7.0 * u, r.cy(), 1.0, rgba(PRIMARY, (0.07 + 0.2 * hv) * self.a), 0.0);
            let color = if chosen { PRIMARY } else { mix(SECONDARY, PRIMARY, hv) };
            let st = self.style(ink, Font::Rail, words(color, self.a));
            let lh = ink.lh(&st);
            let top = r.cy() - lh * lines.len() as f32 * 0.5;
            for (n, line) in lines.iter().enumerate() {
                ink.put(line, x + 22.0 * u, top + lh * n as f32, &st);
            }
            let top = r.y.max(s.rail.y);
            let bottom = r.bottom().min(s.rail.bottom());
            if bottom - top > 4.0 {
                out.regions.push(Region::screen(Hit::Settings(hit), Rect::new(r.x, top, r.w, bottom - top)));
            }
        }
        if !searching {
            let at = panel.rail.value.clamp(0.0, s.tabs.len().saturating_sub(1) as f32);
            let (i, t) = (at.floor() as usize, at.fract());
            if let Some((here, _)) = s.tabs.get(i) {
                let next = s.tabs.get(i + 1).map_or(here.cy(), |(r, _)| r.cy());
                let y = here.cy() + (next - here.cy()) * t;
                p.line(x, y, x + 13.0 * u, y, (2.0 * u).max(2.0), rgba(mix(c.acc, WHITE, 0.3), self.a));
                p.line(x, y - 9.0 * u, x, y + 9.0 * u, (2.0 * u).max(2.0), rgba(mix(c.acc, WHITE, 0.3), self.a));
            }
        }
        p.clip(None);
        ink.set_clip(None);
    }
}

/// sRGB byte to linear light, so a swatch shows its true colour.
fn linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 || c.gate > 0.01 {
        return;
    }
    let panel: &SettingsPanel = &c.st.settings;
    let u = c.l.text_k;
    let mut paint = Paint { c, a, u, accent: mix(c.acc, WHITE, 0.16), fade: Fade::NONE };
    let rows = panel.rows();
    let titles: Vec<&str> = Section::ALL.iter().map(|s| s.title()).collect();
    let mut measure = InkMeasure(ink, c.l.dpi);
    let mut s = layout::screen(&mut measure, frame(c), &titles, panel.section.index(), &rows, panel.scroll.get());
    panel.unit.set(u);
    panel.max_scroll.set(s.max_scroll);
    panel.area_max.set(s.rows.iter().map(|r| r.scroll_max).max().unwrap_or(0));
    // bring the focused row into view, once
    if panel.reveal.replace(false) {
        if let Some(placed) = panel.focus.and_then(|f| s.rows.iter().find(|p| rows[p.row].id == f.0)) {
            let over = (placed.rect.bottom() - s.column.bottom() + 24.0 * u).max(0.0);
            let under = (placed.rect.y - s.column.y - 24.0 * u).min(0.0);
            let shift = if under < 0.0 { under } else { over.min(placed.rect.y - s.column.y) };
            if shift != 0.0 {
                let to = (panel.scroll.get() + shift / u).clamp(0.0, s.max_scroll);
                panel.scroll.set(to);
                panel.scroll_to.set(to);
                s = layout::screen(&mut measure, frame(c), &titles, panel.section.index(), &rows, to);
            }
        }
    }
    if panel.scroll.get() > s.max_scroll {
        panel.scroll.set(s.max_scroll);
        panel.scroll_to.set(s.max_scroll);
    }

    // the screen behind is out of reach while Settings is open
    let whole = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(whole, 0.0, rgba([0.0; 3], 0.75 * a));
    let sheet = s.sheet;
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Sheet), sheet));
    p.shade(sheet.cx(), sheet.bottom(), sheet.w * 0.45, 0.2, rgba([0.0; 3], 0.45 * a));
    p.fill(sheet, 20.0 * u, rgba(BACK, 0.99 * a));
    p.ring_rect(sheet, 20.0 * u, 1.0_f32.max(u), rgba(c.acc, 0.12 * a));

    paint.lines(ink, &s.title.lines, s.title.rect, Font::Title, paint.accent, 1.0);
    paint.rail(p, ink, out, &s);

    let hv = paint.hover(SettingsHit::Close);
    let col = mix(SECONDARY, PRIMARY, hv);
    let mark = Rect::centered(s.close.cx(), s.close.cy(), 16.0 * u, 16.0 * u);
    p.fill(s.close.inset(4.0 * u), 10.0 * u, rgba(PRIMARY, 0.025 * hv * a));
    p.icon(mark, Icon::Cross, (1.6 * u).max(1.2), rgba(col, a));
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Close), s.close));

    let field = s.search.inset(3.0 * u);
    let searching = !panel.search.is_empty();
    p.fill(field, field.h * 0.5, rgba(PRIMARY, 0.005 * a));
    let (edge, col) = if searching { (0.9, c.acc) } else { (0.05 + 0.15 * paint.hover(SettingsHit::Search), PRIMARY) };
    p.ring_rect(field, field.h * 0.5, 1.0_f32.max(u), rgba(col, edge * a));
    let shown = if searching { panel.search.clone() } else { "Type to find a setting".to_string() };
    let st = paint.style(ink, Font::Label, words(if searching { PRIMARY } else { FAINT }, a));
    let text_x = field.x + 16.0 * u;
    let fitted = ink.fit(&shown, &st, field.w - 32.0 * u - if searching { field.h } else { 0.0 });
    let lh = ink.lh(&st);
    let w = ink.put(&fitted, text_x, field.cy() - lh * 0.5, &st)[0];
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Search), s.search));
    if searching {
        p.line(
            text_x + w + 2.0,
            field.cy() - lh * 0.35,
            text_x + w + 2.0,
            field.cy() + lh * 0.35,
            (1.5 * u).max(1.0),
            rgba(paint.accent, a),
        );
        let clear = Rect::new(s.search.right() - s.search.h, s.search.y, s.search.h, s.search.h);
        let hv = paint.hover(SettingsHit::Clear);
        let mark = Rect::centered(clear.cx(), clear.cy(), 12.0 * u, 12.0 * u);
        p.icon(mark, Icon::Cross, (1.6 * u).max(1.2), rgba(mix(SECONDARY, PRIMARY, hv), a));
        out.regions.push(Region::screen(Hit::Settings(SettingsHit::Clear), clear));
    }

    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Column), s.column));
    let scroll = panel.scroll.get().min(s.max_scroll);
    let fade = Fade { top: s.column.y, bottom: s.column.bottom(), band: 20.0 * u, above: scroll > 0.5, below: s.max_scroll - scroll > 0.5 };
    paint.fade = fade;
    p.clip(Some(s.column));
    ink.set_clip(Some(s.column));
    for placed in &s.rows {
        if placed.rect.bottom() < s.column.y || placed.rect.y > s.column.bottom() {
            continue;
        }
        paint.row(p, ink, out, s.column, &rows[placed.row], placed);
    }
    // shapes melt into the surface at the same edges the words fade at
    let (clear, solid) = (rgba(BACK, 0.0), rgba(BACK, a));
    if fade.below {
        p.fill_vgrad(Rect::new(s.column.x, s.column.bottom() - fade.band * 1.6, s.column.w, fade.band * 1.6), 0.0, clear, solid);
    }
    if fade.above {
        p.fill_vgrad(Rect::new(s.column.x, s.column.y, s.column.w, fade.band * 1.6), 0.0, solid, clear);
    }
    p.clip(None);
    ink.set_clip(None);

    if s.max_scroll > 0.0 {
        let total = s.column.h + s.max_scroll * u;
        let h = (s.column.h * s.column.h / total).max(32.0 * u);
        let y = s.column.y + (s.column.h - h) * (scroll / s.max_scroll).clamp(0.0, 1.0);
        let w = (3.0 * u).max(3.0);
        p.fill(Rect::new(s.column.right() + 6.0 * u, y, w, h), w * 0.5, rgba(PRIMARY, 0.08 * a));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast; the colours here are already linear light.
    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let y = |c: Rgb| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2] + 0.05;
        (y(a) / y(b)).max(y(b) / y(a))
    }

    #[test]
    fn text_colours_reach_the_renderer_as_srgb() {
        // #A66BFF in linear light comes back as itself
        let violet = words([linear(0xA6), linear(0x6B), 1.0], 0.5);
        for (got, want) in violet.iter().zip([0.651, 0.4196, 1.0, 0.5]) {
            assert!((got - want).abs() < 0.002, "{violet:?}");
        }
    }

    #[test]
    fn every_text_colour_reads_on_the_sheet() {
        // a field is a little lighter than the sheet
        let field = BACK.map(|v| v + 0.005);
        assert!(contrast(FAINT, field) >= 4.5, "placeholder: {:.1}", contrast(FAINT, field));
        for (name, color) in [
            ("text", PRIMARY),
            ("descriptions", SECONDARY),
            ("placeholders and counters", FAINT),
            ("errors", mix(DANGER, WHITE, 0.3)),
            ("warnings", mix(WARN, WHITE, 0.2)),
            ("saved", mix(GOOD, WHITE, 0.25)),
        ] {
            assert!(contrast(color, BACK) >= 4.5, "{name}: {:.1}", contrast(color, BACK));
        }
    }
}
