//! Draws Settings from [`crate::hud::settings::layout`]: a rail of light on the
//! left, one calm column on the right. Regions come from the same rectangles,
//! so what is drawn is what can be clicked.

use super::super::settings::layout::{self, Font, Frame, Measure, Placed, Screen};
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
const BACK: Rgb = [0.0044, 0.0054, 0.0100];
const PRIMARY: Rgb = [0.87, 0.89, 0.955];
const SECONDARY: Rgb = [0.42, 0.46, 0.57];
const FAINT: Rgb = [0.20, 0.22, 0.30];

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.appear.value.clamp(0.0, 1.0)
}

fn frame(c: &Ctx) -> Frame {
    Frame { floor: c.l.capsule.y, ..Frame::window(c.l.width, c.l.height, c.l.dpi) }
}

fn style(ink: &Ink, font: Font, color: [f32; 4]) -> TextStyle {
    let face = match font {
        Font::Title | Font::Heading => FontFace::Display,
        _ => FontFace::Body,
    };
    ink.st(face, font.size(), color)
}

struct InkMeasure<'a, 'b>(&'a mut Ink<'b>);

impl Measure for InkMeasure<'_, '_> {
    fn width(&mut self, text: &str, font: Font) -> f32 {
        let st = style(self.0, font, [1.0; 4]);
        self.0.measure(text, &st)[0]
    }

    fn line(&mut self, font: Font) -> f32 {
        let st = style(self.0, font, [1.0; 4]);
        self.0.lh(&st)
    }
}

pub(super) fn glass(c: &Ctx, glass: &mut GlassList) {
    let a = alpha(c);
    if a < 0.01 || c.gate > 0.01 {
        return;
    }
    let (r, ..) = layout::sheet(&frame(c));
    let u = c.l.text_k;
    glass.push(GlassShape {
        rect: r.array(),
        shape: [glass_kind::CAPSULE, 20.0 * u, 8.0 * u, 1.0],
        tint: rgba(mix(c.acc, BACK, 0.9), a),
        rim: [1.6 * u, 0.9 * a, super::rim_angle(c), 2.2 * u],
    });
}

struct Paint<'c, 's> {
    c: &'c Ctx<'s>,
    a: f32,
    u: f32,
    /// The accent, light enough to read as text.
    accent: Rgb,
}

impl Paint<'_, '_> {
    fn hover(&self, hit: SettingsHit) -> f32 {
        if self.c.st.hover == Some(Hit::Settings(hit)) {
            self.c.hover(Hit::Settings(hit)).min(1.0)
        } else {
            0.0
        }
    }

    fn lines(&self, ink: &mut Ink, lines: &[String], rect: Rect, font: Font, color: Rgb, alpha: f32) {
        let st = style(ink, font, rgba(color, alpha * self.a));
        let lh = ink.lh(&st);
        for (i, line) in lines.iter().enumerate() {
            ink.put(line, rect.x, rect.y + lh * i as f32, &st);
        }
    }

    fn centred(&self, ink: &mut Ink, lines: &[String], rect: Rect, font: Font, color: Rgb, alpha: f32) {
        let st = style(ink, font, rgba(color, alpha * self.a));
        let lh = ink.lh(&st);
        let top = rect.cy() - lh * lines.len() as f32 * 0.5;
        for (i, line) in lines.iter().enumerate() {
            ink.put_center(line, rect.cx(), top + lh * i as f32, &st);
        }
    }

    fn focus_ring(&self, p: &mut Painter, r: Rect, radius: f32) {
        let u = self.u;
        p.ring_rect(r.inset(-3.0 * u), radius + 3.0 * u, (2.0 * u).max(2.0), rgba(mix(self.c.acc, WHITE, 0.55), self.a));
        p.glow(r.cx(), r.bottom(), r.w * 0.3, rgba(self.c.acc, 0.10 * self.a));
    }

    /// A pill with a label; `selected` fills it with the accent.
    fn pill(
        &self,
        p: &mut Painter,
        ink: &mut Ink,
        face: Rect,
        text: &[String],
        selected: bool,
        hover: f32,
        held: f32,
        danger: bool,
        dim: f32,
    ) {
        let a = self.a * dim;
        let col = if danger { self.c.alert } else { self.c.acc };
        let radius = (face.h * 0.5).min(12.0 * self.u);
        let base = if selected { 0.20 } else { 0.008 };
        p.fill(face, radius, rgba(if selected || danger { col } else { PRIMARY }, (base + 0.025 * hover) * a));
        if held > 0.0 {
            p.fill(Rect::new(face.x, face.y, (face.w * held).max(radius), face.h), radius, rgba(col, 0.55 * a));
        }
        let edge = if selected {
            0.85
        } else if danger {
            0.22 + 0.4 * hover
        } else {
            0.05 + 0.20 * hover
        };
        p.ring_rect(face, radius, 1.0_f32.max(self.u), rgba(if selected || danger { col } else { PRIMARY }, edge * a));
        let color = if danger {
            mix(self.c.alert, WHITE, 0.3)
        } else if selected {
            PRIMARY
        } else {
            mix(SECONDARY, PRIMARY, 0.6 + 0.4 * hover)
        };
        self.centred(ink, text, face, Font::Button, color, dim * if selected { 1.0 } else { 0.92 });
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
                p.rule(
                    r.x + 12.0 * u,
                    b.rect.bottom() + 4.0 * u,
                    r.right() - 12.0 * u,
                    b.rect.bottom() + 4.0 * u,
                    1.0_f32.max(u),
                    rgba(c.acc, 0.10 * self.a),
                    0.0,
                );
            } else {
                self.lines(ink, &b.lines, b.rect, b.font, PRIMARY, dim);
            }
        }
        if let Some(b) = &placed.desc {
            self.lines(ink, &b.lines, b.rect, b.font, SECONDARY, dim);
        }
        if let (Some(b), Some((tone, _))) = (&placed.note, &row.note) {
            let color = match tone {
                Tone::Info => SECONDARY,
                Tone::Good => mix(c.good, WHITE, 0.35),
                Tone::Warn => mix(c.warn, WHITE, 0.25),
                Tone::Error => mix(c.alert, WHITE, 0.4),
            };
            self.lines(ink, &b.lines, b.rect, b.font, color, 1.0);
        }
        if !heading {
            p.rule(r.x + 12.0 * u, r.bottom() - 0.5, r.right() - 12.0 * u, r.bottom() - 0.5, 1.0, rgba(PRIMARY, 0.014 * self.a), 0.0);
        }

        let focus = panel.focus.filter(|f| f.0 == row.id).map(|f| f.1);
        match (&row.control, placed.frame) {
            (Control::Field { editing, text, secret, .. }, Some(f)) => {
                let empty = secret.map_or(text.is_empty(), |n| n == 0);
                p.fill(f, 12.0 * u, rgba(PRIMARY, 0.006 * self.a));
                let hv = self.hover(SettingsHit::Row(row.id, 0));
                let edge = if *editing { 0.9 } else { 0.05 + 0.15 * hv };
                p.ring_rect(f, 12.0 * u, 1.0_f32.max(u), rgba(if *editing { c.acc } else { PRIMARY }, edge * self.a * dim));
                if let Some(b) = &placed.value {
                    self.lines(ink, &b.lines, b.rect, b.font, if empty { FAINT } else { PRIMARY }, dim);
                    if *editing {
                        self.caret(p, ink, &b.lines, b.rect, empty);
                    }
                }
            }
            (Control::Multiline { editing, text, .. }, Some(f)) => {
                p.fill(f, 12.0 * u, rgba(PRIMARY, 0.006 * self.a));
                p.ring_rect(
                    f,
                    12.0 * u,
                    1.0_f32.max(u),
                    rgba(if *editing { c.acc } else { PRIMARY }, if *editing { 0.9 } else { 0.05 } * self.a),
                );
                if let Some(b) = &placed.value {
                    self.lines(ink, &b.lines, b.rect, b.font, if text.is_empty() { FAINT } else { PRIMARY }, dim);
                    if *editing {
                        self.caret(p, ink, &b.lines, b.rect, text.is_empty());
                    }
                }
                if let Some(b) = &placed.counter {
                    let full = text.chars().count() >= kratos_core::config::MAX_INSTRUCTIONS_CHARS;
                    self.lines(ink, &b.lines, b.rect, b.font, if full { c.alert } else { FAINT }, 1.0);
                }
            }
            (Control::Stepper(_), Some(f)) => {
                p.fill(f, 12.0 * u, rgba(PRIMARY, 0.006 * self.a));
                p.ring_rect(f, 12.0 * u, 1.0_f32.max(u), rgba(PRIMARY, 0.045 * self.a * dim));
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
                p.glow(knob, f.cy(), 12.0 * u, rgba(c.acc, 0.25 * self.a * dim));
                let size = 18.0 * u;
                p.fill(Rect::centered(knob, f.cy(), size, size), size * 0.5, rgba(mix(c.acc, WHITE, 0.75), self.a * dim));
                if focus.is_some() {
                    p.ring(knob, f.cy(), size * 0.5 + 4.0 * u, (2.0 * u).max(2.0), rgba(mix(c.acc, WHITE, 0.55), self.a), 0.0);
                }
                if let Some(b) = &placed.value {
                    self.lines(ink, &b.lines, b.rect, b.font, PRIMARY, dim);
                }
            }
            (Control::Qr(link), Some(f)) => self.qr(p, link, f),
            _ => {}
        }

        for part in &placed.parts {
            let hit = SettingsHit::Row(row.id, part.part);
            let hv = self.hover(hit);
            let focused = focus == Some(part.part);
            let held = panel.hold_progress(row.id, part.part, c.st.now);
            match &row.control {
                Control::Toggle(on) => {
                    let f = part.face;
                    let col = if *on { c.acc } else { PRIMARY };
                    p.fill(f, f.h * 0.5, rgba(col, (if *on { 0.55 } else { 0.015 } + 0.04 * hv) * self.a * dim));
                    p.ring_rect(f, f.h * 0.5, 1.0_f32.max(u), rgba(col, if *on { 0.9 } else { 0.12 } * self.a * dim));
                    let d = f.h - 8.0 * u;
                    let kx = if *on { f.right() - f.h * 0.5 } else { f.x + f.h * 0.5 };
                    let knob = if *on { mix(c.acc, WHITE, 0.8) } else { SECONDARY };
                    p.fill(Rect::centered(kx, f.cy(), d, d), d * 0.5, rgba(knob, self.a * dim));
                    if focused {
                        self.focus_ring(p, f, f.h * 0.5);
                    }
                }
                Control::Segments { selected, .. } => {
                    self.pill(p, ink, part.face, &part.text, *selected == Some(usize::from(part.part)), hv, held, false, dim);
                    if focused {
                        self.focus_ring(p, part.face, 12.0 * u);
                    }
                }
                Control::Swatches { colors, selected } => {
                    let Some(rgb) = colors.get(usize::from(part.part)) else { continue };
                    let col = [f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0];
                    let f = part.face;
                    p.glow(f.cx(), f.cy(), f.w * 0.7, rgba(col, (0.18 + 0.2 * hv) * self.a));
                    p.fill(f, f.w * 0.5, rgba(col, self.a));
                    if *selected == Some(usize::from(part.part)) {
                        p.ring(f.cx(), f.cy(), f.w * 0.5 + 5.0 * u, (2.0 * u).max(2.0), rgba(PRIMARY, self.a), 0.0);
                    }
                    if focused {
                        p.ring(f.cx(), f.cy(), f.w * 0.5 + 9.0 * u, 1.0_f32.max(u), rgba(mix(c.acc, WHITE, 0.55), self.a), 0.0);
                    }
                }
                Control::Slider { .. } => {}
                Control::Stepper(_) => {
                    if hv > 0.01 {
                        p.fill(part.face, 10.0 * u, rgba(PRIMARY, 0.03 * hv * self.a));
                    }
                    self.centred(ink, &part.text, part.face, Font::Title, self.accent, dim);
                    if focused {
                        self.focus_ring(p, part.face, 10.0 * u);
                    }
                }
                Control::Field { .. } | Control::Multiline { .. } if part.part == 0 => {
                    if focused && !matches!(&row.control, Control::Field { editing: true, .. } | Control::Multiline { editing: true, .. }) {
                        self.focus_ring(p, part.face, 12.0 * u);
                    }
                }
                _ => {
                    let danger = row.held(part.part);
                    let strong = part.text.first().is_some_and(|t| t == "Save");
                    self.pill(p, ink, part.face, &part.text, strong, hv, held, danger, dim);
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
        let st = style(ink, Font::Desc, [1.0; 4]);
        let lh = ink.lh(&st);
        let last = lines.len().max(1) - 1;
        let w = if empty { 0.0 } else { lines.last().map_or(0.0, |l| ink.measure(l, &st)[0]) };
        let x = rect.x + w + 1.0;
        let y = rect.y + lh * last as f32;
        p.line(x, y + lh * 0.15, x, y + lh * 0.85, (1.5 * self.u).max(1.0), rgba(self.accent, self.a));
    }

    fn qr(&self, p: &mut Painter, link: &str, f: Rect) {
        let Ok(code) = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Medium) else { return };
        p.fill(f, 12.0 * self.u, rgba(WHITE, self.a));
        let n = code.size();
        let cell = (f.w / (n + 8) as f32).floor().max(1.0);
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
                p.fill(r, 0.0, rgba([0.02, 0.02, 0.04], self.a));
            }
        }
    }

    fn rail(&self, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, s: &Screen) {
        let (c, u, panel) = (self.c, self.u, &self.c.st.settings);
        p.clip(Some(s.rail));
        ink.set_clip(Some(s.rail));
        let x = s.rail.x + 10.0 * u;
        if let (Some((first, _)), Some((last, _))) = (s.tabs.first(), s.tabs.last()) {
            p.rule(x, first.cy(), x, last.cy(), 1.0_f32.max(u), rgba(c.acc, 0.14 * self.a), 2.0 * u);
        }
        // the marker slides between sections
        let at = panel.rail.value.clamp(0.0, s.tabs.len().saturating_sub(1) as f32);
        let (i, t) = (at.floor() as usize, at.fract());
        if let Some((here, _)) = s.tabs.get(i) {
            let next = s.tabs.get(i + 1).map_or(here.cy(), |(r, _)| r.cy());
            let y = here.cy() + (next - here.cy()) * t;
            p.glow(x, y, 16.0 * u, rgba(c.acc, 0.45 * self.a));
            p.rule(x, y - 12.0 * u, x, y + 12.0 * u, (3.0 * u).max(2.0), rgba(mix(c.acc, WHITE, 0.6), self.a), 6.0 * u);
            p.fill(Rect::new(x + 6.0 * u, y - here.h * 0.42, s.rail.w - 22.0 * u, here.h * 0.84), 10.0 * u, rgba(c.acc, 0.06 * self.a));
        }
        for (index, (r, lines)) in s.tabs.iter().enumerate() {
            let hit = SettingsHit::Rail(index as u8);
            let hv = self.hover(hit);
            let chosen = index == panel.section.index() && panel.search.is_empty();
            p.rule(x - 3.0 * u, r.cy(), x + 3.0 * u, r.cy(), 1.0_f32.max(u), rgba(c.acc, 0.18 * self.a), 0.0);
            let color = if chosen { PRIMARY } else { mix(SECONDARY, PRIMARY, hv) };
            let st = style(ink, Font::Rail, rgba(color, self.a));
            let lh = ink.lh(&st);
            let top = r.cy() - lh * lines.len() as f32 * 0.5;
            for (n, line) in lines.iter().enumerate() {
                ink.put(line, x + 16.0 * u, top + lh * n as f32, &st);
            }
            let top = r.y.max(s.rail.y);
            let bottom = r.bottom().min(s.rail.bottom());
            if bottom - top > 4.0 {
                out.regions.push(Region::screen(Hit::Settings(hit), Rect::new(r.x, top, r.w, bottom - top)));
            }
        }
        p.clip(None);
        ink.set_clip(None);
    }
}

pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 || c.gate > 0.01 {
        return;
    }
    let panel: &SettingsPanel = &c.st.settings;
    let u = c.l.text_k;
    let paint = Paint { c, a, u, accent: mix(c.acc, WHITE, 0.16) };
    let rows = panel.rows();
    let titles: Vec<&str> = Section::ALL.iter().map(|s| s.title()).collect();
    let mut measure = InkMeasure(ink);
    let mut s = layout::screen(&mut measure, frame(c), &titles, panel.section.index(), &rows, panel.scroll.get());
    panel.unit.set(u);
    panel.max_scroll.set(s.max_scroll);
    // bring the focused row into view, once
    if panel.reveal.replace(false) {
        if let Some(placed) = panel.focus.and_then(|f| s.rows.iter().find(|p| rows[p.row].id == f.0)) {
            let over = (placed.rect.bottom() - s.column.bottom()).max(0.0);
            let under = (placed.rect.y - s.column.y).min(0.0);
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
    p.ring_rect(sheet, 20.0 * u, 1.0_f32.max(u), rgba(c.acc, 0.20 * a));
    p.streak(sheet.x + 40.0 * u, sheet.y + 1.0, sheet.right() - 40.0 * u, sheet.y + 1.0, 1.0_f32.max(u), rgba(WHITE, 0.05 * a), 3.0 * u);

    paint.lines(ink, &s.title.lines, s.title.rect, Font::Title, paint.accent, 1.0);
    paint.rail(p, ink, out, &s);

    let hv = paint.hover(SettingsHit::Close);
    let col = mix(SECONDARY, c.alert, hv);
    let mark = Rect::centered(s.close.cx(), s.close.cy(), 16.0 * u, 16.0 * u);
    p.fill(s.close.inset(4.0 * u), 10.0 * u, rgba(col, 0.06 * hv * a));
    p.icon(mark, Icon::Cross, (1.6 * u).max(1.2), rgba(col, a));
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Close), s.close));

    let field = s.search.inset(3.0 * u);
    let searching = !panel.search.is_empty();
    p.fill(field, field.h * 0.5, rgba(PRIMARY, 0.006 * a));
    let edge = if searching { 0.9 } else { 0.045 + 0.15 * paint.hover(SettingsHit::Search) };
    p.ring_rect(field, field.h * 0.5, 1.0_f32.max(u), rgba(if searching { c.acc } else { PRIMARY }, edge * a));
    let shown = if searching { panel.search.clone() } else { "Type to find a setting".to_string() };
    let st = style(ink, Font::Label, rgba(if searching { PRIMARY } else { FAINT }, a));
    let text_x = field.x + 16.0 * u;
    let fitted = ink.fit(&shown, &st, field.w - 32.0 * u);
    let lh = ink.lh(&st);
    let w = ink.put(&fitted, text_x, field.cy() - lh * 0.5, &st)[0];
    if searching {
        p.line(
            text_x + w + 2.0,
            field.cy() - lh * 0.35,
            text_x + w + 2.0,
            field.cy() + lh * 0.35,
            (1.5 * u).max(1.0),
            rgba(paint.accent, a),
        );
    }
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Search), s.search));

    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Column), s.column));
    p.clip(Some(s.column));
    ink.set_clip(Some(s.column));
    for placed in &s.rows {
        if placed.rect.bottom() < s.column.y || placed.rect.y > s.column.bottom() {
            continue;
        }
        paint.row(p, ink, out, s.column, &rows[placed.row], placed);
    }
    p.clip(None);
    ink.set_clip(None);

    if s.max_scroll > 0.0 {
        let total = s.column.h + s.max_scroll * u;
        let h = (s.column.h * s.column.h / total).max(32.0 * u);
        let y = s.column.y + (s.column.h - h) * (panel.scroll.get() / s.max_scroll).clamp(0.0, 1.0);
        let w = (4.0 * u).max(3.0);
        p.fill(Rect::new(s.column.right() + 6.0 * u, y, w, h), w * 0.5, rgba(c.acc, 0.35 * a));
    }
}
