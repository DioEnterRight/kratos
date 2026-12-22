//! Where everything on the Settings screen goes. Pure: text widths come from a
//! [`Measure`], so tests can check that nothing overlaps or is cut off.
//!
//! All sizes are multiples of `unit`, the physical px of one reference px.

use super::rows::{Control, Row};
use crate::hud::ui::Rect;

pub const COLUMN_MAX: f32 = 640.0;
const RAIL: f32 = 208.0;
const PAD: f32 = 28.0;
const GAP: f32 = 16.0;
/// Narrower than this the control goes under the words.
const SIDE_BY_SIDE: f32 = 520.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Font {
    Title,
    Heading,
    Label,
    Desc,
    Button,
    Rail,
}

impl Font {
    /// Size in reference px.
    pub fn size(self) -> f32 {
        match self {
            Font::Title => 24.0,
            Font::Heading => 16.0,
            Font::Label => 15.0,
            Font::Desc | Font::Rail | Font::Button => 13.0,
        }
    }
}

pub trait Measure {
    /// Width of `text` in physical px.
    fn width(&mut self, text: &str, font: Font) -> f32;
    /// Line height in physical px.
    fn line(&mut self, font: Font) -> f32;
}

/// Lines of one text, left aligned at `rect.x`.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub lines: Vec<String>,
    pub rect: Rect,
    pub font: Font,
}

/// One clickable part of a row. `rect` is the target, `face` what is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub part: u8,
    pub rect: Rect,
    pub face: Rect,
    pub text: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    /// Index into the rows.
    pub row: usize,
    pub rect: Rect,
    pub label: Option<Block>,
    pub desc: Option<Block>,
    pub note: Option<Block>,
    /// Text inside the control: a field's value, a stepper's value.
    pub value: Option<Block>,
    pub counter: Option<Block>,
    /// Field frame, slider track, segment strip or QR square.
    pub frame: Option<Rect>,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub sheet: Rect,
    pub title: Block,
    pub close: Rect,
    pub search: Rect,
    /// The rail's viewport and one target per section (some may be outside it).
    pub rail: Rect,
    pub tabs: Vec<(Rect, Vec<String>)>,
    /// The scrolling viewport.
    pub column: Rect,
    pub rows: Vec<Placed>,
    /// How far the column can scroll, in reference px.
    pub max_scroll: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub width: f32,
    pub height: f32,
    pub unit: f32,
    pub dpi: f32,
    /// The sheet stays above this line (the command bar, with its Stop button).
    pub floor: f32,
}

impl Frame {
    /// The frame of a window, with the unit the HUD uses for text.
    pub fn window(width: f32, height: f32, dpi: f32) -> Self {
        let k = (width / 1600.0).min(height / 900.0);
        Self { width, height, unit: k.max(0.82 * dpi), dpi, floor: height }
    }

    /// Smallest target: 44 reference px, never under 44 px on screen.
    pub fn target(&self) -> f32 {
        (44.0 * self.unit).max(44.0 * self.dpi.min(self.unit / 0.82)).round()
    }
}

/// Break `text` into lines no wider than `max`, never losing a character:
/// words wrap, and a word wider than a line breaks after `: - \ / . _`, else
/// anywhere.
pub fn wrap(m: &mut dyn Measure, text: &str, font: Font, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let joined = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if m.width(&joined, font) <= max {
                line = joined;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            let mut rest: Vec<char> = word.chars().collect();
            while !rest.is_empty() && m.width(&rest.iter().collect::<String>(), font) > max {
                let mut fit = 1;
                while fit < rest.len() && m.width(&rest[..=fit].iter().collect::<String>(), font) <= max {
                    fit += 1;
                }
                let cut =
                    rest[..fit].iter().rposition(|c| ":-\\/._".contains(*c)).map_or(fit, |i| if i + 1 > fit / 2 { i + 1 } else { fit });
                lines.push(rest.drain(..cut).collect());
            }
            line = rest.into_iter().collect();
        }
        lines.push(line);
    }
    lines
}

/// `C:\Users\…\report.xlsx`: keep the start and the end.
pub fn middle(m: &mut dyn Measure, text: &str, font: Font, max: f32) -> String {
    if m.width(text, font) <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len().min(200);
    loop {
        let head = keep / 2;
        let tail = keep - head;
        let out: String = chars[..head].iter().chain(std::iter::once(&'\u{2026}')).chain(&chars[chars.len() - tail..]).collect();
        if keep <= 2 || m.width(&out, font) <= max {
            return out;
        }
        keep -= 1;
    }
}

/// The end of a line being typed.
fn tail(m: &mut dyn Measure, text: &str, font: Font, max: f32) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut from = chars.len().saturating_sub(400);
    loop {
        let out: String = (from > 0).then_some('\u{2026}').into_iter().chain(chars[from..].iter().copied()).collect();
        if from + 1 >= chars.len() || m.width(&out, font) <= max {
            return out;
        }
        from += 1;
    }
}

fn block(m: &mut dyn Measure, lines: Vec<String>, font: Font, x: f32, y: f32, w: f32) -> Block {
    let h = m.line(font) * lines.len() as f32;
    Block { lines, rect: Rect::new(x, y, w, h), font }
}

/// Buttons side by side, wrapping. Returns the parts and the height used.
fn buttons(m: &mut dyn Measure, frame: &Frame, labels: &[String], first: u8, area: Rect, right: bool) -> (Vec<Part>, f32) {
    let (x, y, width) = (area.x, area.y, area.w);
    let (u, t) = (frame.unit, frame.target());
    let mut parts = Vec::new();
    let (mut cx, mut cy) = (x, y);
    for (i, label) in labels.iter().enumerate() {
        let text = wrap(m, label, Font::Button, width - 32.0 * u);
        let tw = text.iter().map(|l| m.width(l, Font::Button)).fold(0.0, f32::max);
        let w = (tw + 32.0 * u).max(t).min(width);
        let h = (m.line(Font::Button) * text.len() as f32 + 16.0 * u).max(t);
        if cx + w > x + width + 0.5 && cx > x {
            cx = x;
            cy += h + 4.0 * u;
        }
        let rect = Rect::new(cx, cy, w, h);
        parts.push(Part { part: first + i as u8, rect, face: rect.inset(4.0 * u), text });
        cx += w + 4.0 * u;
    }
    if right {
        // align the last line to the right edge
        let shift = parts.last().map_or(0.0, |p| x + width - p.rect.right());
        if parts.iter().all(|p| p.rect.y == y) {
            for p in &mut parts {
                p.rect.x += shift;
                p.face.x += shift;
            }
        }
    }
    let height = parts.iter().map(|p| p.rect.bottom() - y).fold(0.0, f32::max);
    (parts, height)
}

/// Width a control wants when it sits beside the words.
fn beside(m: &mut dyn Measure, frame: &Frame, control: &Control) -> Option<f32> {
    let (u, t) = (frame.unit, frame.target());
    match control {
        Control::Toggle(_) => Some(t.max(64.0 * u)),
        Control::Stepper(text) => Some((m.width(text, Font::Desc) + 24.0 * u).clamp(96.0 * u, 200.0 * u) + 2.0 * t),
        Control::Buttons(labels) => {
            let total: f32 = labels.iter().map(|l| (m.width(l, Font::Button) + 36.0 * u).max(t) + 4.0 * u).sum();
            (total <= 260.0 * u).then_some(total)
        }
        _ => None,
    }
}

/// Lay one row out at `(x, y)` in a column `width` wide.
pub fn place(m: &mut dyn Measure, frame: &Frame, index: usize, row: &Row, x: f32, y: f32, width: f32) -> Placed {
    let (u, t) = (frame.unit, frame.target());
    let pad = 12.0 * u;
    let inner = width - 2.0 * pad;
    let (x0, mut cy) = (x + pad, y + 10.0 * u);
    let mut out = Placed {
        row: index,
        rect: Rect::new(x, y, width, 0.0),
        label: None,
        desc: None,
        note: None,
        value: None,
        counter: None,
        frame: None,
        parts: Vec::new(),
    };

    if let Control::Disclosure(open) = row.control {
        let text = if open { "Less" } else { "More" };
        let (parts, h) = buttons(m, frame, &[text.to_string()], 0, Rect::new(x0, cy, inner, 0.0), false);
        out.parts = parts;
        out.rect.h = h + 20.0 * u;
        return out;
    }
    if row.control == Control::Heading {
        cy = y + 22.0 * u;
        let lines = wrap(m, &row.label, Font::Heading, inner);
        let b = block(m, lines, Font::Heading, x0, cy, inner);
        out.rect.h = b.rect.bottom() + 6.0 * u - y;
        out.label = Some(b);
        return out;
    }

    let side = if width >= SIDE_BY_SIDE * u * 0.9 { beside(m, frame, &row.control) } else { None };
    let words = side.map_or(inner, |w| inner - w - GAP * u);
    if !row.label.is_empty() {
        let lines = wrap(m, &row.label, Font::Label, words);
        let b = block(m, lines, Font::Label, x0, cy, words);
        cy = b.rect.bottom() + 2.0 * u;
        out.label = Some(b);
    }
    if !row.desc.is_empty() {
        let lines = wrap(m, &row.desc, Font::Desc, words);
        let b = block(m, lines, Font::Desc, x0, cy, words);
        cy = b.rect.bottom() + 2.0 * u;
        out.desc = Some(b);
    }
    let words_bottom = cy;
    // where a control below the words starts
    let below = if out.label.is_some() || out.desc.is_some() { words_bottom + 6.0 * u } else { words_bottom };
    let beside_x = side.map(|w| x0 + inner - w);
    let mut bottom = words_bottom;

    match &row.control {
        Control::Info | Control::Heading | Control::Disclosure(_) => {}
        Control::Toggle(_) => {
            let (bx, by) = match beside_x {
                Some(bx) => (bx + side.unwrap_or(t) - t.max(64.0 * u), y + 8.0 * u),
                None => (x0, below),
            };
            let rect = Rect::new(bx, by, t.max(64.0 * u), t);
            let face = Rect::new(rect.right() - 54.0 * u, rect.cy() - 15.0 * u, 52.0 * u, 30.0 * u);
            out.parts.push(Part { part: 0, rect, face, text: Vec::new() });
            bottom = bottom.max(rect.bottom());
        }
        Control::Stepper(text) => {
            let (sx, sy, sw) = match beside_x {
                Some(bx) => (bx, y + 8.0 * u, side.unwrap_or(inner)),
                None => (x0, below, inner.min(360.0 * u)),
            };
            let vw = sw - 2.0 * t;
            let lines = wrap(m, text, Font::Desc, vw - 12.0 * u);
            let h = (m.line(Font::Desc) * lines.len() as f32 + 16.0 * u).max(t);
            let left = Rect::new(sx, sy, t, h);
            let right = Rect::new(sx + sw - t, sy, t, h);
            out.parts.push(Part { part: 0, rect: left, face: left.inset(5.0 * u), text: vec!["\u{2039}".into()] });
            out.parts.push(Part { part: 1, rect: right, face: right.inset(5.0 * u), text: vec!["\u{203a}".into()] });
            let th = m.line(Font::Desc) * lines.len() as f32;
            out.value = Some(block(m, lines, Font::Desc, sx + t, sy + (h - th) * 0.5, vw));
            out.frame = Some(Rect::new(sx, sy, sw, h).inset(3.0 * u));
            bottom = bottom.max(sy + h);
        }
        Control::Segments { options, .. } => {
            let (parts, h) = buttons(m, frame, options, 0, Rect::new(x0, below, inner, 0.0), false);
            out.parts = parts;
            bottom = below + h;
        }
        Control::Buttons(labels) => {
            let (bx, by, bw) = match beside_x {
                Some(bx) => (bx, y + 8.0 * u, side.unwrap_or(inner)),
                None => (x0, below, inner),
            };
            let (parts, h) = buttons(m, frame, labels, 0, Rect::new(bx, by, bw, 0.0), beside_x.is_some());
            out.parts = parts;
            bottom = bottom.max(by + h);
        }
        Control::Slider { text, notches, .. } => {
            let value_w = 72.0 * u;
            let track_w = (inner - value_w - GAP * u).min(360.0 * u);
            let track = Rect::new(x0, below, track_w, t);
            let n = (*notches).max(1);
            let step = track_w / n as f32;
            for i in 0..n {
                let rect = Rect::new(x0 + step * i as f32, below, step, t);
                out.parts.push(Part { part: i as u8, rect, face: rect, text: Vec::new() });
            }
            out.frame = Some(track);
            let lines = wrap(m, text, Font::Desc, value_w);
            let vy = below + (t - m.line(Font::Desc)) * 0.5;
            out.value = Some(block(m, lines, Font::Desc, track.right() + GAP * u, vy, value_w));
            bottom = below + t;
        }
        Control::Field { text, placeholder, secret, path, editing, buttons: labels } => {
            let fw = inner.min(520.0 * u);
            let box_rect = Rect::new(x0, below, fw, t);
            let room = fw - 24.0 * u;
            let shown = match secret {
                Some(0) => placeholder.clone(),
                Some(n) => "\u{2022}".repeat((*n).min(18)),
                None if text.is_empty() => placeholder.clone(),
                None => text.clone(),
            };
            let shown = if *editing && secret.is_none() {
                if text.is_empty() {
                    String::new()
                } else {
                    tail(m, &shown, Font::Desc, room)
                }
            } else if *path {
                middle(m, &shown, Font::Desc, room)
            } else {
                shown
            };
            let lines = wrap(m, &shown, Font::Desc, room);
            let th = m.line(Font::Desc) * lines.len() as f32;
            let box_rect = Rect::new(box_rect.x, box_rect.y, box_rect.w, (th + 20.0 * u).max(t));
            out.value = Some(block(m, lines, Font::Desc, x0 + 12.0 * u, box_rect.y + (box_rect.h - th) * 0.5, room));
            out.frame = Some(box_rect);
            out.parts.push(Part { part: 0, rect: box_rect, face: box_rect, text: Vec::new() });
            bottom = box_rect.bottom();
            if !labels.is_empty() {
                let (parts, h) = buttons(m, frame, labels, 1, Rect::new(x0, bottom + 6.0 * u, inner, 0.0), false);
                out.parts.extend(parts);
                bottom += 6.0 * u + h;
            }
        }
        Control::Multiline { text, placeholder, editing, counter, buttons: labels } => {
            let fw = inner;
            let room = fw - 24.0 * u;
            let line = m.line(Font::Desc);
            let all = wrap(m, if text.is_empty() && !*editing { placeholder } else { text }, Font::Desc, room);
            // at most ten lines: the end while typing, the start otherwise
            let count = all.len().min(10);
            let shown: Vec<String> = if *editing { all[all.len() - count..].to_vec() } else { all[..count].to_vec() };
            let h = line * shown.len().max(4) as f32 + 20.0 * u;
            let box_rect = Rect::new(x0, below, fw, h);
            out.value = Some(block(m, shown, Font::Desc, x0 + 12.0 * u, below + 10.0 * u, room));
            out.frame = Some(box_rect);
            out.parts.push(Part { part: 0, rect: box_rect, face: box_rect, text: Vec::new() });
            let mut count_text = counter.clone();
            if all.len() > count {
                count_text = format!("{} more lines. {counter}", all.len() - count);
            }
            let lines = wrap(m, &count_text, Font::Desc, fw);
            let c = block(m, lines, Font::Desc, x0, box_rect.bottom() + 4.0 * u, fw);
            bottom = c.rect.bottom();
            out.counter = Some(c);
            if !labels.is_empty() {
                let (parts, h) = buttons(m, frame, labels, 1, Rect::new(x0, bottom + 6.0 * u, inner, 0.0), false);
                out.parts.extend(parts);
                bottom += 6.0 * u + h;
            }
        }
        Control::Swatches { colors, .. } => {
            let per = ((inner / t).floor() as usize).max(1);
            for i in 0..colors.len() {
                let rect = Rect::new(x0 + t * (i % per) as f32, below + t * (i / per) as f32, t, t);
                out.parts.push(Part {
                    part: i as u8,
                    rect,
                    face: Rect::centered(rect.cx(), rect.cy(), 26.0 * u, 26.0 * u),
                    text: Vec::new(),
                });
            }
            bottom = out.parts.last().map_or(below, |p| p.rect.bottom());
        }
        Control::Qr(_) => {
            let side = (220.0 * u).min(inner);
            out.frame = Some(Rect::new(x0, below, side, side));
            bottom = below + side;
        }
    }

    if let Some((_, text)) = &row.note {
        let lines = wrap(m, text, Font::Desc, inner);
        let ny = if bottom > y + 10.0 * u { bottom + 4.0 * u } else { bottom };
        let b = block(m, lines, Font::Desc, x0, ny, inner);
        bottom = b.rect.bottom();
        out.note = Some(b);
    }
    out.rect.h = bottom + 10.0 * u - y;
    out
}

/// The sheet, the rail's width and the column's width.
pub fn sheet(frame: &Frame) -> (Rect, f32, f32) {
    let u = frame.unit;
    let pad = PAD * u;
    let margin = (20.0 * u).min(frame.width * 0.02);
    let rail_w = RAIL * u;
    let column_w = (COLUMN_MAX * u).min(frame.width - 2.0 * margin - rail_w - pad * 3.0);
    let w = rail_w + column_w + pad * 3.0;
    let floor = frame.floor.min(frame.height);
    let h = (floor - 2.0 * margin).min(900.0 * u);
    (Rect::new(((frame.width - w) * 0.5).round(), ((floor - h) * 0.5).round(), w.round(), h.round()), rail_w, column_w)
}

/// The whole screen. `scroll` is in reference px; `selected` keeps the rail's
/// marked section in view.
#[allow(clippy::too_many_arguments)]
pub fn screen(m: &mut dyn Measure, frame: Frame, titles: &[&str], selected: usize, rows: &[Row], scroll: f32) -> Screen {
    let (u, t) = (frame.unit, frame.target());
    let pad = PAD * u;
    let (sheet, rail_w, column_w) = sheet(&frame);
    let title_lines = vec!["Settings".to_string()];
    let title = block(m, title_lines, Font::Title, sheet.x + pad, sheet.y + pad * 0.8, rail_w - pad);
    let rail_top = title.rect.bottom() + 14.0 * u;
    let rail = Rect::new(sheet.x + pad * 0.5, rail_top, rail_w, sheet.bottom() - pad * 0.6 - rail_top);

    let mut tabs = Vec::new();
    let mut ty = 0.0;
    for name in titles {
        let lines = wrap(m, name, Font::Rail, rail_w - 34.0 * u);
        let th = (m.line(Font::Rail) * lines.len() as f32 + 14.0 * u).max(t);
        tabs.push((Rect::new(rail.x, ty, rail_w, th), lines));
        ty += th;
    }
    // the rail scrolls just enough to show the chosen section
    let shift = tabs.get(selected).map_or(0.0, |(r, _)| (r.bottom() - rail.h).max(0.0));
    for (r, _) in &mut tabs {
        r.y += rail.y - shift;
    }

    let cx = sheet.x + pad * 0.5 + rail_w + pad;
    let close = Rect::new(sheet.right() - pad * 0.6 - t, sheet.y + pad * 0.6, t, t);
    let search = Rect::new(cx, close.y, (close.x - 12.0 * u - cx).min(column_w), t);
    let top = search.bottom() + 10.0 * u;
    let column = Rect::new(cx, top, column_w, sheet.bottom() - pad * 0.6 - top);

    let mut placed = Vec::new();
    let mut y = 0.0;
    for (i, row) in rows.iter().enumerate() {
        let p = place(m, &frame, i, row, column.x, column.y + y, column.w);
        y += p.rect.h;
        placed.push(p);
    }
    let max_scroll = ((y - column.h) / u).max(0.0);
    let scroll = scroll.clamp(0.0, max_scroll) * u;
    for p in &mut placed {
        shift_up(p, scroll.round());
    }
    Screen { sheet, title, close, search, rail, tabs, column, rows: placed, max_scroll }
}

fn shift_up(p: &mut Placed, dy: f32) {
    p.rect.y -= dy;
    for b in [&mut p.label, &mut p.desc, &mut p.note, &mut p.value, &mut p.counter].into_iter().flatten() {
        b.rect.y -= dy;
    }
    if let Some(f) = &mut p.frame {
        f.y -= dy;
    }
    for part in &mut p.parts {
        part.rect.y -= dy;
        part.face.y -= dy;
    }
}
