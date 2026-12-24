//! The SETTINGS sheet: one large Liquid Glass pane floating over the core
//! (refracting the reactor behind it, specular rim, corner brackets), four
//! sections separated by light rails instead of boxes — KEYS, VOICE, BRAIN,
//! APPEARANCE — with underline fields, glass pill segments, chevron steppers
//! and lens swatches. Model and behaviour: [`crate::hud::settings`].

use super::super::settings::{patience_notch, Field, SettingsHit, KEY_FIELDS, PATIENCE_STOPS};
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::{mix, Rgb};
use crate::hud::ui::BuildOutput;
use kratos_core::config::parse_hex_color;
use kratos_core::persona::STYLES;
use kratos_core::settings::{KEY_SLOTS, ORB_SWATCHES};
use std::f32::consts::PI;

/// What the full-access switch does and what it cannot rule out.
const FULL_ACCESS_NOTE: &str = "Runs as admin from a protected copy · one Windows prompt, again after an update · payment and delete asks stay. A program already running under your account could still steer KRATOS: use it only on a PC you trust.";

/// Where the sheet sits (physical px) for the layout.
pub(super) fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (1180.0 * k).min(l.width - 80.0 * k).max(640.0 * k.min(1.0));
    let top = 46.0 * k;
    let bottom = l.capsule.y - 18.0 * k;
    let h = (612.0 * k).min(bottom - top).max(320.0 * k.min(1.0));
    let lift = (1.0 - c.st.settings.appear.value.clamp(0.0, 1.0)) * 26.0 * k;
    Rect::new(l.cx - w * 0.5, top + ((bottom - top) - h) * 0.5 + lift, w, h)
}

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.appear.value.clamp(0.0, 1.0)
}

/// The refracting glass under the sheet (pushed early so it always gets a slot).
pub(super) fn glass(c: &Ctx, glass: &mut GlassList) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let r = sheet_rect(c);
    let k = c.l.k;
    glass.push(GlassShape {
        rect: r.array(),
        shape: [glass_kind::CAPSULE, 30.0 * k, 8.0 * k, 1.0],
        tint: rgba(mix(c.acc, [0.0; 3], 0.88), a),
        rim: [1.6 * k, 1.05 * a, super::rim_angle(c), 2.2 * k],
    });
}

fn hover(c: &Ctx, hit: SettingsHit) -> f32 {
    if c.st.hover == Some(Hit::Settings(hit)) {
        c.hover(Hit::Settings(hit)).min(1.0)
    } else {
        0.0
    }
}

fn region(out: &mut BuildOutput, hit: SettingsHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Settings(hit), r));
}

/// Section heading: index, title and a tick rail.
fn heading(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, index: &str, title: &str, a: f32) -> f32 {
    let k = c.l.k;
    let ist = ink.st(FontFace::Mono, 9.5, rgba(c.acc, 0.9 * a));
    let iw = ink.put(index, x, y, &ist)[0];
    let tst = ink.st(FontFace::Display, 12.0, rgba(mix(c.acc, WHITE, 0.55), a)).tracking(0.34).glow(0.3);
    let th = ink.lh(&tst);
    ink.put(title, x + iw + 8.0 * k, y - 1.0 * k, &tst);
    let ry = y + th + 6.0 * k;
    p.rule(x, ry, x + w, ry, 0.8 * k, rgba(c.acc, 0.45 * a), 3.0 * k);
    let n = (w / (14.0 * k)).floor().max(1.0) as usize;
    for i in 0..=n {
        let tx = x + w * i as f32 / n as f32;
        let tall = if i % 4 == 0 { 5.0 } else { 2.5 } * k;
        p.line(tx, ry, tx, ry + tall, 0.7 * k, rgba(c.acc, 0.35 * a));
    }
    ry + 16.0 * k
}

fn label(c: &Ctx, ink: &mut Ink, x: f32, y: f32, text: &str, a: f32) -> f32 {
    let st = ink.st(FontFace::Display, 8.5, rgba(c.dim, 0.95 * a)).tracking(0.2);
    ink.put(text, x, y, &st);
    y + ink.lh(&st) + 3.0 * c.l.k
}

fn hint(ink: &mut Ink, x: f32, y: f32, w: f32, text: &str, color: Rgb, a: f32) -> f32 {
    let st = ink.st(FontFace::Body, 10.5, rgba(color, 0.9 * a));
    let fitted = ink.fit(text, &st, w);
    ink.put(&fitted, x, y, &st);
    y + ink.lh(&st)
}

/// [`hint`] over as many lines as it needs, for text that must be read to the end.
fn note(ink: &mut Ink, x: f32, mut y: f32, w: f32, text: &str, color: Rgb, a: f32) -> f32 {
    let st = ink.st(FontFace::Body, 10.5, rgba(color, 0.9 * a));
    for line in ink.wrap(text, &st, w).iter() {
        ink.put(line, x, y, &st);
        y += ink.lh(&st);
    }
    y
}

/// An underline text field with caret; `badge` = stored-key state on the right.
fn field(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, f: Field, text: &str, badge: Option<bool>, a: f32) {
    let k = c.l.k;
    let panel = &c.st.settings;
    let focused = panel.focus == Some(f);
    let hv = hover(c, SettingsHit::Field(f));
    let line_c = if focused { c.acc2 } else { mix(c.faint, c.acc, 0.35 + 0.4 * hv) };
    if focused {
        p.glow(r.cx(), r.bottom(), r.w * 0.22, rgba(c.acc, 0.1 * a));
        p.fill_vgrad(r, 6.0 * k, rgba(c.acc, 0.0), rgba(c.acc, 0.09 * a));
    }
    p.rule(
        r.x,
        r.bottom(),
        r.right(),
        r.bottom(),
        if focused { 1.3 } else { 0.8 } * k,
        rgba(line_c, (0.6 + 0.4 * hv) * a),
        if focused { 5.0 * k } else { 0.0 },
    );
    p.diamond(r.x, r.bottom(), 4.0 * k, 0.0, rgba(line_c, 0.9 * a), 0.0);
    let (color, face) = match badge {
        Some(true) => (c.good, FontFace::Display),
        Some(false) => (c.faint, FontFace::Display),
        None => (c.text, if matches!(f, Field::Key(_)) { FontFace::Mono } else { FontFace::Body }),
    };
    let st = ink.st(face, if badge.is_some() { 10.0 } else { 13.0 }, rgba(color, a));
    let st = if badge.is_some() { st.tracking(0.18) } else { st };
    let lh = ink.lh(&st);
    let ty = r.bottom() - lh - 4.0 * k;
    let tw = r.w - 12.0 * k;
    let fitted = ink.fit(text, &st, tw);
    let w = ink.put(&fitted, r.x + 8.0 * k, ty, &st)[0];
    if focused && badge != Some(true) || focused && badge.is_none() {
        let since = (c.st.now - c.st.line.last_edit).max(0.0) as f32;
        let on = if !c.st.motion { 1.0 } else { 0.55 + 0.45 * (since * PI * 1.7).cos().abs() };
        let cx = if badge.is_some() { r.x + 8.0 * k } else { r.x + 8.0 * k + w + 2.0 * k };
        p.fill(Rect::new(cx, ty + lh * 0.12, 2.0 * k, lh * 0.76), 1.0 * k, rgba(c.acc2, on * a));
    }
    region(out, SettingsHit::Field(f), r);
}

/// Glass pill segments; returns the row's bottom.
fn segments(
    c: &Ctx,
    p: &mut Painter,
    ink: &mut Ink,
    out: &mut BuildOutput,
    x: f32,
    y: f32,
    w: f32,
    options: &[&str],
    selected: usize,
    hit: impl Fn(u8) -> SettingsHit,
    a: f32,
) -> f32 {
    let k = c.l.k;
    let h = 26.0 * k;
    let gap = 6.0 * k;
    let n = options.len().max(1) as f32;
    let sw = (w - gap * (n - 1.0)) / n;
    for (i, name) in options.iter().enumerate() {
        let r = Rect::new(x + i as f32 * (sw + gap), y, sw, h);
        let h_id = hit(i as u8);
        let hv = hover(c, h_id);
        let on = i == selected;
        if on {
            p.fill(r, h * 0.5, rgba(c.acc, 0.2 * a));
            p.glow(r.cx(), r.cy(), r.w * 0.35, rgba(c.acc, 0.16 * a));
        } else if hv > 0.02 {
            p.fill(r, h * 0.5, rgba(c.acc, 0.08 * hv * a));
        }
        let ring = if on { mix(c.acc, WHITE, 0.3) } else { mix(c.faint, c.acc, 0.3 + 0.5 * hv) };
        p.ring_rect(r, h * 0.5, if on { 1.3 } else { 0.8 } * k, rgba(ring, (if on { 0.95 } else { 0.55 }) * a));
        let st = ink.st(FontFace::Display, 9.0, rgba(if on { mix(c.acc, WHITE, 0.7) } else { c.text }, a)).tracking(0.18);
        let fitted = ink.fit(name, &st, sw - 10.0 * k);
        ink.put_center(&fitted, r.cx(), r.cy() - ink.lh(&st) * 0.5, &st);
        region(out, h_id, r);
    }
    y + h
}

/// `‹ value ›` stepper.
fn stepper(
    c: &Ctx,
    p: &mut Painter,
    ink: &mut Ink,
    out: &mut BuildOutput,
    x: f32,
    y: f32,
    w: f32,
    value: &str,
    prev: SettingsHit,
    next: SettingsHit,
    a: f32,
) -> f32 {
    let k = c.l.k;
    let h = 26.0 * k;
    let b = h;
    for (hit, rx, flip) in [(prev, x, true), (next, x + w - b, false)] {
        let r = Rect::new(rx, y, b, h);
        let hv = hover(c, hit);
        p.ring(
            r.cx(),
            r.cy(),
            b * 0.42,
            (0.9 + 0.5 * hv) * k,
            rgba(mix(c.faint, c.acc, 0.4 + 0.6 * hv), a),
            if hv > 0.05 { 3.0 * k } else { 0.0 },
        );
        let cw = if flip { -6.0 * k } else { 6.0 * k };
        p.chevron(Rect::centered(r.cx(), r.cy(), cw, 10.0 * k), 1.3 * k, rgba(mix(c.acc, WHITE, 0.3), a));
        region(out, hit, r);
    }
    let st = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
    let fitted = ink.fit(value, &st, w - 2.0 * b - 12.0 * k);
    ink.put_center(&fitted, x + w * 0.5, y + h * 0.5 - ink.lh(&st) * 0.5, &st);
    p.rule(x + b + 4.0 * k, y + h, x + w - b - 4.0 * k, y + h, 0.6 * k, rgba(c.faint, 0.5 * a), 0.0);
    y + h
}

/// A notched slider: a light track, a lit run up to the knob and one click
/// target per notch; returns the row's bottom.
fn slider(
    c: &Ctx,
    p: &mut Painter,
    out: &mut BuildOutput,
    x: f32,
    y: f32,
    w: f32,
    selected: usize,
    notches: usize,
    hit: impl Fn(u8) -> SettingsHit,
    a: f32,
) -> f32 {
    let k = c.l.k;
    let h = 22.0 * k;
    let n = notches.max(2);
    let pad = 8.0 * k;
    let span = w - 2.0 * pad;
    let at = |i: usize| x + pad + span * i as f32 / (n - 1) as f32;
    let cy = y + h * 0.5;
    p.rule(x + pad, cy, x + w - pad, cy, 1.0 * k, rgba(c.faint, 0.6 * a), 0.0);
    let knob = at(selected.min(n - 1));
    p.rule(x + pad, cy, knob, cy, 1.6 * k, rgba(c.acc, 0.95 * a), 4.0 * k);
    let cell = span / (n - 1) as f32;
    for i in 0..n {
        let tx = at(i);
        let h_id = hit(i as u8);
        let hv = hover(c, h_id);
        let lit = i <= selected;
        let tall = if i == 0 || i == n - 1 { 6.0 } else { 4.0 } * k;
        p.line(tx, cy - tall, tx, cy + tall, 0.8 * k, rgba(if lit { c.acc } else { c.faint }, (0.55 + 0.45 * hv) * a));
        if hv > 0.02 && i != selected {
            p.glow(tx, cy, 9.0 * k, rgba(c.acc, 0.18 * hv * a));
        }
        region(out, h_id, Rect::new(tx - cell * 0.5, y, cell, h));
    }
    p.glow(knob, cy, 12.0 * k, rgba(c.acc, 0.3 * a));
    p.fill(Rect::centered(knob, cy, 12.0 * k, 12.0 * k), 6.0 * k, rgba(mix(c.acc, WHITE, 0.65), a));
    p.ring(knob, cy, 7.5 * k, 1.0 * k, rgba(mix(c.acc, WHITE, 0.3), 0.9 * a), 3.0 * k);
    y + h
}

/// A capsule switch.
pub(super) fn toggle(c: &Ctx, p: &mut Painter, out: &mut BuildOutput, x: f32, y: f32, on: bool, hit: SettingsHit, a: f32) -> Rect {
    let k = c.l.k;
    let r = Rect::new(x, y, 40.0 * k, 20.0 * k);
    let hv = hover(c, hit);
    let col = if on { c.acc } else { c.faint };
    p.fill(r, r.h * 0.5, rgba(col, (if on { 0.32 } else { 0.12 } + 0.1 * hv) * a));
    p.ring_rect(r, r.h * 0.5, 0.9 * k, rgba(mix(col, WHITE, 0.25), 0.8 * a));
    let kx = if on { r.right() - r.h * 0.5 } else { r.x + r.h * 0.5 };
    p.fill(Rect::centered(kx, r.cy(), r.h - 6.0 * k, r.h - 6.0 * k), r.h, rgba(mix(col, WHITE, 0.65), a));
    if on {
        p.glow(kx, r.cy(), r.h * 0.6, rgba(c.acc, 0.3 * a));
    }
    region(out, hit, r);
    r
}

/// A small glass button with a label.
pub(super) fn button(
    c: &Ctx,
    p: &mut Painter,
    ink: &mut Ink,
    out: &mut BuildOutput,
    r: Rect,
    text: &str,
    hit: SettingsHit,
    strong: bool,
    a: f32,
) {
    let k = c.l.k;
    let hv = hover(c, hit);
    let col = if strong { c.acc } else { mix(c.acc, c.faint, 0.4) };
    p.fill(r, r.h * 0.5, rgba(col, (if strong { 0.3 } else { 0.1 } + 0.15 * hv) * a));
    p.ring_rect(r, r.h * 0.5, (1.0 + 0.4 * hv) * k, rgba(mix(col, WHITE, 0.35), (0.75 + 0.25 * hv) * a));
    if strong || hv > 0.05 {
        p.glow(r.cx(), r.cy(), r.w * 0.35, rgba(c.acc, (0.12 + 0.18 * hv) * a));
    }
    let st = ink.st(FontFace::Display, 10.0, rgba(mix(col, WHITE, 0.7), a)).tracking(0.3);
    ink.put_center(text, r.cx(), r.cy() - ink.lh(&st) * 0.5, &st);
    region(out, hit, r);
}

/// Draw the whole sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let st = c.st;
    let panel = &st.settings;
    let k = c.l.k;
    let s = sheet_rect(c);
    // the sheet absorbs clicks between controls
    region(out, SettingsHit::Sheet, s);
    // depth: a soft shadow under the glass, brackets and a top specular streak
    p.shade(s.cx(), s.bottom(), s.w * 0.4, 0.18, rgba([0.0; 3], 0.35 * a));
    p.fill_vgrad(s, 30.0 * k, rgba(mix(c.acc, [0.0; 3], 0.9), 0.35 * a), rgba([0.0; 3], 0.55 * a));
    p.brackets(s.inset(-4.0 * k), 22.0 * k, 1.4 * k, rgba(c.acc, 0.8 * a), 4.0 * k);
    p.streak(s.x + 40.0 * k, s.y + 1.5 * k, s.right() - 40.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.28 * a), 6.0 * k);

    // header
    let pad = 28.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.62).glow(0.5);
    let tw = ink.put("SETTINGS", x0, s.y + 20.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    ink.put("Keys go to your Windows vault (DPAPI) — never into kratos.toml.", x0 + tw + 18.0 * k, s.y + 25.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 16.0 * k, 26.0 * k, 26.0 * k);
    let chv = hover(c, SettingsHit::Close);
    let ccol = mix(c.dim, c.alert, chv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, SettingsHit::Close, close);
    let conn = Rect::new(close.x - 146.0 * k, s.y + 17.0 * k, 132.0 * k, 24.0 * k);
    button(c, p, ink, out, conn, "CONNECTORS ›", SettingsHit::Connectors, false, a);

    // columns
    let top = s.y + 66.0 * k;
    let weights = [1.3f32, 1.3, 1.05, 0.75];
    let gap = 30.0 * k;
    let total: f32 = weights.iter().sum();
    let avail = inner - gap * 3.0;
    let mut cols = [Rect::default(); 4];
    let mut cx = x0;
    for (i, w) in weights.iter().enumerate() {
        let cw = avail * w / total;
        cols[i] = Rect::new(cx, top, cw, s.bottom() - 70.0 * k - top);
        cx += cw + gap;
        if i < 3 {
            // light rail between sections
            let rx = cx - gap * 0.5;
            p.streak(rx, top + 6.0 * k, rx, cols[i].bottom(), 0.8 * k, rgba(c.acc, 0.22 * a), 3.0 * k);
            p.diamond(rx, top + 6.0 * k, 5.0 * k, 0.0, rgba(c.acc, 0.6 * a), 2.0 * k);
        }
    }

    // 01 KEYS
    let col = cols[0];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "01", "KEYS", a);
    for (i, slot) in KEY_SLOTS.iter().enumerate().take(KEY_FIELDS) {
        y = label(c, ink, col.x, y, slot.label, a);
        let (text, badge) = panel.key_display(i);
        let f = Field::Key(i as u8);
        let shown_badge = if panel.focus == Some(f) && panel.key_chars(i) == 0 { badge.filter(|set| *set) } else { badge };
        let text = if panel.focus == Some(f) && panel.key_chars(i) == 0 && badge != Some(true) { String::new() } else { text };
        let r = Rect::new(col.x, y, col.w, 26.0 * k);
        field(c, p, ink, out, r, f, &text, shown_badge, a);
        y = r.bottom() + 4.0 * k;
        let hint_c = if i == 0 { mix(c.acc, WHITE, 0.35) } else { c.faint };
        y = hint(ink, col.x, y, col.w, slot.hint, hint_c, a) + 10.0 * k;
    }
    hint(ink, col.x, y, col.w, "Paste with Ctrl+V · saved keys show set ✓", c.faint, a);

    // 02 VOICE
    let col = cols[1];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "02", "VOICE", a);
    y = label(c, ink, col.x, y, "LISTENING", a);
    y = segments(c, p, ink, out, col.x, y, col.w, &["PUSH TO TALK", "AUTO", "WAKE WORD"], panel.voice_mode, SettingsHit::Mode, a)
        + 10.0 * k;
    let r = toggle(c, p, out, col.x, y, panel.speak, SettingsHit::Speak, a);
    let tst = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
    ink.put("Speak replies to typed directives", r.right() + 10.0 * k, r.cy() - ink.lh(&tst) * 0.5, &tst);
    y = r.bottom() + 12.0 * k;
    y = label(c, ink, col.x, y, "GEMINI LIVE VOICE", a);
    y = stepper(
        c,
        p,
        ink,
        out,
        col.x,
        y,
        col.w,
        panel.gemini_voice_name(),
        SettingsHit::GeminiVoice(false),
        SettingsHit::GeminiVoice(true),
        a,
    ) + 10.0 * k;
    y = label(c, ink, col.x, y, "WINDOWS VOICE (NO KEY)", a);
    let name = panel.tts_voice_name();
    y = stepper(c, p, ink, out, col.x, y, col.w, &name, SettingsHit::TtsVoice(false), SettingsHit::TtsVoice(true), a) + 10.0 * k;
    let half = (col.w - 12.0 * k) * 0.5;
    let ly = label(c, ink, col.x, y, "RATE", a);
    label(c, ink, col.x + half + 12.0 * k, y, "PITCH", a);
    let rate = format!("{:.2}×", panel.tts_rate);
    let pitch = format!("{:.2}", panel.tts_pitch);
    stepper(c, p, ink, out, col.x, ly, half, &rate, SettingsHit::Rate(false), SettingsHit::Rate(true), a);
    y = stepper(c, p, ink, out, col.x + half + 12.0 * k, ly, half, &pitch, SettingsHit::Pitch(false), SettingsHit::Pitch(true), a)
        + 10.0 * k;
    y = label(c, ink, col.x, y, "HOLD-TO-TALK KEYS", a);
    let r = Rect::new(col.x, y, col.w * 0.62, 26.0 * k);
    field(c, p, ink, out, r, Field::Ptt, &panel.field_text(Field::Ptt), None, a);
    let tb = Rect::new(r.right() + 10.0 * k, y + 1.0 * k, col.right() - r.right() - 10.0 * k, 24.0 * k);
    button(c, p, ink, out, tb, "TEST VOICE", SettingsHit::TestVoice, false, a);
    y = r.bottom() + 4.0 * k;
    y = hint(ink, col.x, y, col.w, "Click, then press the combo · hold to talk in any mode", c.faint, a) + 12.0 * k;
    // voice lock: owner-only voice, verified on this PC before anything is sent
    y = label(c, ink, col.x, y, "VOICE LOCK · OWNER ONLY", a);
    let r = toggle(c, p, out, col.x, y + 3.0 * k, panel.voice_lock, SettingsHit::VoiceLock, a);
    let sx = r.right() + 12.0 * k;
    y = segments(
        c,
        p,
        ink,
        out,
        sx,
        y,
        col.right() - sx,
        &["STRICT", "NORMAL", "RELAXED"],
        panel.lock_sensitivity,
        SettingsHit::LockSensitivity,
        a,
    ) + 8.0 * k;
    let reset = Rect::new(col.right() - 62.0 * k, y, 62.0 * k, 24.0 * k);
    let again = Rect::new(reset.x - 6.0 * k - 84.0 * k, y, 84.0 * k, 24.0 * k);
    let enrolled = panel.snapshot.voiceprint;
    button(c, p, ink, out, again, if enrolled { "RE-ENROLL" } else { "ENROLL" }, SettingsHit::ReEnroll, !enrolled, a);
    button(c, p, ink, out, reset, "RESET", SettingsHit::ResetLock, false, a);
    let r = toggle(c, p, out, col.x, y + 2.0 * k, panel.lock_ptt, SettingsHit::LockPtt, a);
    let pst = ink.st(FontFace::Body, 11.0, rgba(c.text, a));
    let ptt = ink.fit("Push-to-talk too", &pst, again.x - r.right() - 14.0 * k);
    ink.put(&ptt, r.right() + 8.0 * k, r.cy() - ink.lh(&pst) * 0.5, &pst);
    y = reset.bottom() + 4.0 * k;
    let on = panel.voice_lock && enrolled;
    hint(ink, col.x, y, col.w, panel.lock_hint(), if on { c.good } else { c.faint }, a);

    // 03 BRAIN
    let col = cols[2];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "03", "BRAIN", a);
    y = label(c, ink, col.x, y, "REPLY STYLE", a);
    let names: Vec<String> = STYLES.iter().map(|s| s.to_uppercase()).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    y = segments(c, p, ink, out, col.x, y, col.w, &refs, panel.style, SettingsHit::Style, a) + 6.0 * k;
    let style_hint = match panel.style {
        0 => "≤12 words. Facts first.",
        1 => "Two short sentences.",
        _ => "Calm J.A.R.V.I.S. register.",
    };
    y = hint(ink, col.x, y, col.w, style_hint, c.faint, a) + 12.0 * k;
    y = label(c, ink, col.x, y, "PROVIDER CHAIN", a);
    let cst = ink.st(FontFace::Mono, 10.5, rgba(mix(c.acc, WHITE, 0.5), a));
    let chain = if panel.snapshot.brain_chain.is_empty() { "—".to_string() } else { panel.snapshot.brain_chain.clone() };
    let lines = ink.wrap(&chain, &cst, col.w);
    for line in lines.iter().take(3) {
        ink.put(line, col.x, y, &cst);
        y += ink.lh(&cst);
    }
    y += 12.0 * k;
    y = label(c, ink, col.x, y, "OLLAMA URL", a);
    let r = Rect::new(col.x, y, col.w, 26.0 * k);
    field(c, p, ink, out, r, Field::Ollama, &panel.field_text(Field::Ollama), None, a);
    let t = toggle(c, p, out, col.x, r.bottom() + 6.0 * k, panel.local_model, SettingsHit::LocalModel, a);
    let lst = ink.st(FontFace::Body, 11.5, rgba(c.text, a));
    let fitted = ink.fit("Use a local model (ollama.com)", &lst, (col.right() - t.right() - 10.0 * k).max(0.0));
    ink.put(&fitted, t.right() + 10.0 * k, t.cy() - ink.lh(&lst) * 0.5, &lst);
    y = t.bottom() + 12.0 * k;
    y = label(c, ink, col.x, y, "VOICE ROUTE", a);
    let rst = ink.st(FontFace::Mono, 10.5, rgba(c.text, a));
    let route = if panel.snapshot.voice_route.is_empty() { "—".to_string() } else { panel.snapshot.voice_route.clone() };
    let fitted = ink.fit(&route, &rst, col.w);
    ink.put(&fitted, col.x, y, &rst);
    y += ink.lh(&rst) + 14.0 * k;
    // patience: how long a pause lasts before KRATOS answers
    let ly = label(c, ink, col.x, y, "PATIENCE · PAUSE BEFORE REPLY", a);
    let vst = ink.st(FontFace::Mono, 10.0, rgba(mix(c.acc, WHITE, 0.55), a));
    let value = format!("{:.1} s", panel.patience_ms as f32 / 1000.0);
    ink.put_right(&value, col.right(), y - 1.0 * k, &vst);
    y = slider(c, p, out, col.x, ly, col.w, patience_notch(panel.patience_ms), PATIENCE_STOPS.len(), SettingsHit::Patience, a) + 4.0 * k;
    let y = hint(ink, col.x, y, col.w, "Longer = waits while you think mid-sentence", c.faint, a) + 14.0 * k;
    // full access: run as administrator so admin windows never block KRATOS
    let ly = label(c, ink, col.x, y, "FULL ACCESS · ADMIN", a);
    let r = toggle(c, p, out, col.x, ly, panel.full_access, SettingsHit::FullAccess, a);
    let fst = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
    let fitted = ink.fit("Control every window", &fst, (col.right() - r.right() - 10.0 * k).max(0.0));
    ink.put(&fitted, r.right() + 10.0 * k, r.cy() - ink.lh(&fst) * 0.5, &fst);
    note(ink, col.x, r.bottom() + 6.0 * k, col.w, FULL_ACCESS_NOTE, mix(c.dim, c.text, 0.6), a);

    // 04 APPEARANCE
    let col = cols[3];
    let y = heading(c, p, ink, col.x, col.y, col.w, "04", "APPEARANCE", a);
    let y = label(c, ink, col.x, y, "ORB COLOUR", a);
    let d = ((col.w - 2.0 * 12.0 * k) / 3.0).min(40.0 * k);
    for (i, hex) in ORB_SWATCHES.iter().enumerate() {
        let rgb = parse_hex_color(hex).unwrap_or(c.acc);
        let cx = col.x + d * 0.5 + (i % 3) as f32 * (d + 12.0 * k);
        let cy = y + d * 0.5 + 4.0 * k + (i / 3) as f32 * (d + 14.0 * k);
        let hit = SettingsHit::Swatch(i as u8);
        let hv = hover(c, hit);
        let on = panel.orb == i;
        p.glow(cx, cy, d * (0.45 + 0.2 * hv + if on { 0.25 } else { 0.0 }), rgba(rgb, (0.25 + 0.2 * hv + if on { 0.3 } else { 0.0 }) * a));
        p.fill(Rect::centered(cx, cy, d * 0.62, d * 0.62), d, rgba(rgb, 0.92 * a));
        p.fill(Rect::centered(cx - d * 0.09, cy - d * 0.11, d * 0.2, d * 0.12), d, rgba(WHITE, 0.45 * a));
        p.ring(
            cx,
            cy,
            d * 0.5 - 1.0 * k,
            if on { 1.6 } else { 0.8 } * k,
            rgba(mix(rgb, WHITE, 0.4), (if on { 1.0 } else { 0.45 + 0.4 * hv }) * a),
            if on { 4.0 * k } else { 0.0 },
        );
        if on {
            p.ticks(
                cx,
                cy,
                d * 0.5 + 2.0 * k,
                d * 0.5 + 5.0 * k,
                0.0,
                2.0 * PI,
                16.0,
                4.0,
                1.5 * k,
                0.6 * k,
                rgba(rgb, 0.5 * a),
                rgba(rgb, 0.9 * a),
            );
        }
        region(out, hit, Rect::centered(cx, cy, d, d));
    }
    let hy = y + 2.0 * (d + 14.0 * k) + 10.0 * k;
    let hy = hint(ink, col.x, hy, col.w, "Applies live to HUD, orb and cursor", c.faint, a) + 14.0 * k;
    let r = toggle(c, p, out, col.x, hy, panel.agent_cursor, SettingsHit::AgentCursor, a);
    let tst = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
    let fitted = ink.fit("Ghost cursor shows KRATOS clicks", &tst, (col.x + col.w - r.right() - 10.0 * k).max(0.0));
    ink.put(&fitted, r.right() + 10.0 * k, r.cy() - ink.lh(&tst) * 0.5, &tst);
    let r = toggle(c, p, out, col.x, r.bottom() + 10.0 * k, panel.auto_draw, SettingsHit::AutoDraw, a);
    let fitted = ink.fit("KRATOS draws on screen to show", &tst, (col.x + col.w - r.right() - 10.0 * k).max(0.0));
    ink.put(&fitted, r.right() + 10.0 * k, r.cy() - ink.lh(&tst) * 0.5, &tst);
    let rb = Rect::new(col.x, r.bottom() + 16.0 * k, col.w, 26.0 * k);
    super::routines_view::open_button(c, p, ink, out, rb, a);
    let ib = Rect::new(col.x, rb.bottom() + 8.0 * k, col.w, 26.0 * k);
    super::instructions_view::open_button(c, p, ink, out, ib, a);
    let lb = Rect::new(col.x, ib.bottom() + 8.0 * k, col.w, 26.0 * k);
    super::learned_view::open_button(c, p, ink, out, lb, a);
    let ey = label(c, ink, col.x, lb.bottom() + 14.0 * k, "MOMENT EFFECTS", a);
    super::moments_view::draw(c, p, ink, out, col.x, ey, col.w, s.bottom() - 60.0 * k, a);

    // footer: status, keys, SAVE
    let fy = s.bottom() - 52.0 * k;
    p.rule(x0, fy, x0 + inner, fy, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let save = Rect::new(x0 + inner - 150.0 * k, fy + 12.0 * k, 150.0 * k, 30.0 * k);
    let label_text = if panel.saving { "SAVING…" } else { "SAVE" };
    button(c, p, ink, out, save, label_text, SettingsHit::Save, true, a);
    let wake_btn = Rect::new(save.x - 14.0 * k - 176.0 * k, save.y + 3.0 * k, 176.0 * k, 24.0 * k);
    button(c, p, ink, out, wake_btn, "WAKE · STARTUP ›", SettingsHit::OpenWake, false, a);
    let mem = Rect::new(wake_btn.x - 12.0 * k - 150.0 * k, save.y + 3.0 * k, 150.0 * k, 24.0 * k);
    let chip = ["MEMORY · LTM", "MEMORY · STM", "MEMORY · OFF"][panel.memory.mode_index()];
    button(c, p, ink, out, mem, chip, SettingsHit::OpenMemory, false, a);
    let (status, ok) = match &panel.status {
        Some((m, ok)) => (m.clone(), *ok),
        None => ("Enter save · Tab next field · Esc close".to_string(), true),
    };
    let sst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&status, &sst, inner - save.w - 372.0 * k);
    ink.put(&fitted, x0, save.cy() - ink.lh(&sst) * 0.5, &sst);
}
