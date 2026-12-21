//! Settings › INSTRUCTIONS: a Liquid Glass sheet over SETTINGS (dimmed
//! backdrop, refracting dark pane, specular streak, corner brackets) with one
//! large multi-line field, a live character counter, what the text is for, and
//! CLEAR · REVERT · SAVE. The newest lines stay in view while typing.
//! Model: [`crate::hud::instructions`].

use super::super::instructions::InstrHit;
use super::super::settings::SettingsHit;
use super::settings_view::button;
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;
use kratos_core::config::MAX_INSTRUCTIONS_CHARS;
use std::f32::consts::PI;

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.instructions.appear.value.clamp(0.0, 1.0)
}

fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (820.0 * k).min(l.width - 60.0 * k);
    let top = 46.0 * k;
    let bottom = l.capsule.y - 18.0 * k;
    let h = (560.0 * k).min(bottom - top).max(320.0 * k.min(1.0));
    let lift = (1.0 - alpha(c)) * 22.0 * k;
    Rect::new(l.cx - w * 0.5, top + ((bottom - top) - h) * 0.5 + lift, w, h)
}

/// The refracting glass under the sheet.
pub(super) fn glass(c: &Ctx, glass: &mut GlassList) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let k = c.l.k;
    glass.push(GlassShape {
        rect: sheet_rect(c).array(),
        shape: [glass_kind::CAPSULE, 32.0 * k, 24.0 * k, 0.93],
        tint: rgba(mix(c.acc, [0.0; 3], 0.88), 0.66 * a),
        rim: [1.7 * k, 1.1 * a, super::rim_angle(c), 2.4 * k],
    });
}

fn hit(h: InstrHit) -> SettingsHit {
    SettingsHit::Instructions(h)
}

fn region(out: &mut BuildOutput, h: InstrHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Settings(hit(h)), r));
}

/// The SETTINGS button that opens this sheet (drawn by the settings sheet).
pub(super) fn open_button(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, a: f32) {
    let n = c.st.settings.instructions.saved.trim().chars().count();
    let text = if n == 0 { "INSTRUCTIONS ›".to_string() } else { format!("INSTRUCTIONS · {n} ›") };
    button(c, p, ink, out, r, &text, hit(InstrHit::Open), false, a);
}

/// Draw the sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.instructions;
    let k = c.l.k;
    let t = if c.st.motion { c.st.now as f32 } else { 0.0 };
    let s = sheet_rect(c);
    // modal over SETTINGS: dim and take every click
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.4 * a));
    region(out, InstrHit::Sheet, full);
    p.shade(s.cx(), s.bottom(), s.w * 0.42, 0.18, rgba([0.0; 3], 0.4 * a));
    p.fill_vgrad(s, 32.0 * k, rgba(mix(c.acc, [0.0; 3], 0.88), 0.4 * a), rgba([0.0; 3], 0.6 * a));
    p.brackets(s.inset(-5.0 * k), 24.0 * k, 1.5 * k, rgba(c.acc, 0.85 * a), 5.0 * k);
    p.streak(s.x + 46.0 * k, s.y + 1.5 * k, s.right() - 46.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.3 * a), 6.0 * k);

    let pad = 28.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    // header
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.6).glow(0.5);
    let tw = ink.put("INSTRUCTIONS", x0, s.y + 18.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let line = ink.fit("What KRATOS should always do · text and voice · stored in kratos.toml", &sub, inner - tw - 70.0 * k);
    ink.put(&line, x0 + tw + 16.0 * k, s.y + 23.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 15.0 * k, 26.0 * k, 26.0 * k);
    let hv =
        if c.st.hover == Some(Hit::Settings(hit(InstrHit::Close))) { c.hover(Hit::Settings(hit(InstrHit::Close))).min(1.0) } else { 0.0 };
    let ccol = mix(c.dim, c.alert, hv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, InstrHit::Close, close);
    let ry = s.y + 54.0 * k;
    p.rule(x0, ry, x0 + inner, ry, 0.8 * k, rgba(c.acc, 0.35 * a), 3.0 * k);

    // explanation
    let hst = ink.st(FontFace::Body, 11.5, rgba(c.dim, a));
    let mut y = ry + 14.0 * k;
    for line in ink.wrap(
        "KRATOS always follows these, in every text turn and voice session, after its own safety rules. They can add to those rules, never switch off confirmations, the hard stop or the voice lock. Not a secret: do not put passwords here.",
        &hst,
        inner,
    ).iter() {
        ink.put(line, x0, y, &hst);
        y += ink.lh(&hst) + 1.0 * k;
    }
    y += 8.0 * k;

    // the field
    let footer_h = 58.0 * k;
    let field = Rect::new(x0, y, inner, (s.bottom() - footer_h - y).max(60.0 * k));
    let focused = sheet.focus;
    let fhv =
        if c.st.hover == Some(Hit::Settings(hit(InstrHit::Field))) { c.hover(Hit::Settings(hit(InstrHit::Field))).min(1.0) } else { 0.0 };
    let line_c = if focused { c.acc2 } else { mix(c.faint, c.acc, 0.35 + 0.4 * fhv) };
    p.fill(field, 14.0 * k, rgba([0.0; 3], 0.42 * a));
    if focused {
        p.fill_vgrad(field, 14.0 * k, rgba(c.acc, 0.0), rgba(c.acc, 0.07 * a));
    }
    p.ring_rect(
        field,
        14.0 * k,
        if focused { 1.3 } else { 0.8 } * k,
        rgba(line_c, (0.55 + 0.3 * fhv + if focused { 0.2 } else { 0.0 }) * a),
    );
    let tx = field.x + 16.0 * k;
    let tw_max = field.w - 32.0 * k;
    let st = ink.st(FontFace::Body, 13.0, rgba(c.text, a));
    let lh = ink.lh(&st) + 3.0 * k;
    let area_h = field.h - 28.0 * k;
    let rows = ((area_h / lh).floor() as usize).max(1);
    if sheet.text.is_empty() {
        let ph = ink.st(FontFace::Body, 13.0, rgba(c.faint, a));
        ink.put("Examples: \"Always answer in Hindi.\"  ·  \"I'm a Roblox developer; prefer Luau examples.\"  ·  \"Never end with a question.\"", tx, field.y + 14.0 * k, &ph);
    }
    let lines = ink.wrap(&sheet.text, &st, tw_max);
    let first = lines.len().saturating_sub(rows);
    let mut ly = field.y + 14.0 * k;
    let mut last_w = 0.0;
    for line in lines.iter().skip(first) {
        last_w = if line.is_empty() { 0.0 } else { ink.put(line, tx, ly, &st)[0] };
        ly += lh;
    }
    if focused {
        let on = if c.st.motion { 0.55 + 0.45 * (t * PI * 1.7).cos().abs() } else { 1.0 };
        let shown = (lines.len() - first).max(1);
        let cy = field.y + 14.0 * k + (shown - 1) as f32 * lh;
        let cx = tx + last_w + if last_w > 0.0 { 2.0 * k } else { 0.0 };
        p.fill(Rect::new(cx, cy + 1.0 * k, 2.0 * k, ink.lh(&st) * 0.84), 1.0 * k, rgba(c.acc2, on * a));
    }
    if first > 0 {
        let more = ink.st(FontFace::Mono, 9.0, rgba(c.faint, a));
        ink.put_right(
            &format!("▲ {first} more line{} above", if first == 1 { "" } else { "s" }),
            field.right() - 14.0 * k,
            field.y + 3.0 * k,
            &more,
        );
    }
    region(out, InstrHit::Field, field);
    // counter
    let n = sheet.chars();
    let near = sheet.remaining() < MAX_INSTRUCTIONS_CHARS / 10;
    let cst = ink.st(
        FontFace::Mono,
        10.0,
        rgba(
            if sheet.remaining() == 0 {
                c.alert
            } else if near {
                c.warn
            } else {
                c.dim
            },
            a,
        ),
    );
    ink.put_right(&format!("{n} / {MAX_INSTRUCTIONS_CHARS}"), field.right() - 14.0 * k, field.bottom() - ink.lh(&cst) - 6.0 * k, &cst);

    // footer: status and buttons
    let fy = s.bottom() - footer_h + 8.0 * k;
    p.rule(x0, fy, x0 + inner, fy, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let by = fy + 12.0 * k;
    let save = Rect::new(x0 + inner - 150.0 * k, by, 150.0 * k, 30.0 * k);
    button(c, p, ink, out, save, if sheet.saving { "SAVING…" } else { "SAVE" }, hit(InstrHit::Save), sheet.dirty(), a);
    let revert = Rect::new(save.x - 10.0 * k - 110.0 * k, by + 3.0 * k, 110.0 * k, 24.0 * k);
    button(c, p, ink, out, revert, "REVERT", hit(InstrHit::Revert), false, a);
    let clear = Rect::new(revert.x - 10.0 * k - 100.0 * k, by + 3.0 * k, 100.0 * k, 24.0 * k);
    button(c, p, ink, out, clear, "CLEAR", hit(InstrHit::Clear), false, a);
    let (status, ok) = match &sheet.status {
        Some((m, ok)) => (m.clone(), *ok),
        None if sheet.dirty() => ("Unsaved changes · Ctrl+Enter save · Esc close".to_string(), true),
        None => ("Enter new line · Ctrl+V paste · Ctrl+Enter save · Esc close".to_string(), true),
    };
    let sst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&status, &sst, clear.x - x0 - 14.0 * k);
    ink.put(&fitted, x0, save.cy() - ink.lh(&sst) * 0.5, &sst);
}
