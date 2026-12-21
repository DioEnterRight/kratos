//! The WAKE · STARTUP sheet: a Liquid Glass pane floating over SETTINGS
//! (refracting the reactor, specular rim, corner brackets), three sections
//! split by light rails — WAKE WORD (a live "listening" ring around the
//! phrase), SPEECH TO TEXT (glass route cards with one-line hints) and
//! STARTUP (capsule switches with the activity log's privacy wording).
//! Model and behaviour: [`crate::hud::wake`].

use super::super::settings::SettingsHit;
use super::super::wake::{WakeField, WakeHit};
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;
use kratos_core::voicelock::SENSITIVITIES;
use kratos_core::wakeprefs::{STT_HINTS, STT_LABELS};
use std::f32::consts::{PI, TAU};

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.wake.appear.value.clamp(0.0, 1.0)
}

fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (1040.0 * k).min(l.width - 70.0 * k);
    let top = 52.0 * k;
    let bottom = l.capsule.y - 22.0 * k;
    let h = (520.0 * k).min(bottom - top).max(300.0 * k.min(1.0));
    let lift = (1.0 - alpha(c)) * 24.0 * k;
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
        shape: [glass_kind::CAPSULE, 32.0 * k, 8.0 * k, 1.0],
        tint: rgba(mix(c.acc, [0.0; 3], 0.88), 0.95 * a),
        rim: [1.7 * k, 1.1 * a, super::rim_angle(c), 2.4 * k],
    });
}

fn hit_of(h: WakeHit) -> Hit {
    Hit::Settings(SettingsHit::Wake(h))
}

fn hover(c: &Ctx, h: WakeHit) -> f32 {
    if c.st.hover == Some(hit_of(h)) {
        c.hover(hit_of(h)).min(1.0)
    } else {
        0.0
    }
}

fn region(out: &mut BuildOutput, h: WakeHit, r: Rect) {
    out.regions.push(Region::screen(hit_of(h), r));
}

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

fn hint(ink: &mut Ink, x: f32, y: f32, w: f32, text: &str, color: [f32; 3], a: f32) -> f32 {
    let st = ink.st(FontFace::Body, 10.5, rgba(color, 0.9 * a));
    let mut y = y;
    for line in ink.wrap(text, &st, w).iter().take(3) {
        ink.put(line, x, y, &st);
        y += ink.lh(&st);
    }
    y
}

fn toggle(c: &Ctx, p: &mut Painter, out: &mut BuildOutput, x: f32, y: f32, on: bool, h: WakeHit, a: f32) -> Rect {
    let k = c.l.k;
    let r = Rect::new(x, y, 40.0 * k, 20.0 * k);
    let hv = hover(c, h);
    let col = if on { c.acc } else { c.faint };
    p.fill(r, r.h * 0.5, rgba(col, (if on { 0.32 } else { 0.12 } + 0.1 * hv) * a));
    p.ring_rect(r, r.h * 0.5, 0.9 * k, rgba(mix(col, WHITE, 0.25), 0.8 * a));
    let kx = if on { r.right() - r.h * 0.5 } else { r.x + r.h * 0.5 };
    p.fill(Rect::centered(kx, r.cy(), r.h - 6.0 * k, r.h - 6.0 * k), r.h, rgba(mix(col, WHITE, 0.65), a));
    if on {
        p.glow(kx, r.cy(), r.h * 0.6, rgba(c.acc, 0.3 * a));
    }
    region(out, h, r);
    r
}

/// A switch with its label; returns the row bottom.
#[allow(clippy::too_many_arguments)]
fn switch_row(
    c: &Ctx,
    p: &mut Painter,
    ink: &mut Ink,
    out: &mut BuildOutput,
    x: f32,
    y: f32,
    w: f32,
    on: bool,
    h: WakeHit,
    text: &str,
    a: f32,
) -> f32 {
    let k = c.l.k;
    let r = toggle(c, p, out, x, y, on, h, a);
    let st = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
    let fitted = ink.fit(text, &st, (w - r.w - 10.0 * k).max(0.0));
    ink.put(&fitted, r.right() + 10.0 * k, r.cy() - ink.lh(&st) * 0.5, &st);
    // the label is clickable too
    region(out, h, Rect::new(x, y - 2.0 * k, w, r.h + 4.0 * k));
    r.bottom()
}

#[allow(clippy::too_many_arguments)]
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
    hit: impl Fn(u8) -> WakeHit,
    a: f32,
) -> f32 {
    let k = c.l.k;
    let h = 26.0 * k;
    let gap = 6.0 * k;
    let n = options.len().max(1) as f32;
    let sw = (w - gap * (n - 1.0)) / n;
    for (i, name) in options.iter().enumerate() {
        let r = Rect::new(x + i as f32 * (sw + gap), y, sw, h);
        let id = hit(i as u8);
        let hv = hover(c, id);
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
        region(out, id, r);
    }
    y + h
}

#[allow(clippy::too_many_arguments)]
fn button(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, text: &str, h: WakeHit, strong: bool, a: f32) {
    let k = c.l.k;
    let hv = hover(c, h);
    let col = if strong { c.acc } else { mix(c.acc, c.faint, 0.4) };
    p.fill(r, r.h * 0.5, rgba(col, (if strong { 0.3 } else { 0.1 } + 0.15 * hv) * a));
    p.ring_rect(r, r.h * 0.5, (1.0 + 0.4 * hv) * k, rgba(mix(col, WHITE, 0.35), (0.75 + 0.25 * hv) * a));
    if strong || hv > 0.05 {
        p.glow(r.cx(), r.cy(), r.w * 0.35, rgba(c.acc, (0.12 + 0.18 * hv) * a));
    }
    let st = ink.st(FontFace::Display, 10.0, rgba(mix(col, WHITE, 0.7), a)).tracking(0.3);
    ink.put_center(text, r.cx(), r.cy() - ink.lh(&st) * 0.5, &st);
    region(out, h, r);
}

#[allow(clippy::too_many_arguments)]
fn field(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, f: WakeField, text: &str, enabled: bool, a: f32) {
    let k = c.l.k;
    let sheet = &c.st.settings.wake;
    let focused = sheet.focus == Some(f);
    let hv = hover(c, WakeHit::Field(f));
    let line_c = if focused { c.acc2 } else { mix(c.faint, c.acc, 0.35 + 0.4 * hv) };
    let fade = if enabled || focused { 1.0 } else { 0.5 };
    if focused {
        p.glow(r.cx(), r.bottom(), r.w * 0.22, rgba(c.acc, 0.1 * a));
        p.fill_vgrad(r, 6.0 * k, rgba(c.acc, 0.0), rgba(c.acc, 0.09 * a));
    }
    p.rule(r.x, r.bottom(), r.right(), r.bottom(), if focused { 1.3 } else { 0.8 } * k, rgba(line_c, (0.6 + 0.4 * hv) * a * fade), 0.0);
    p.diamond(r.x, r.bottom(), 4.0 * k, 0.0, rgba(line_c, 0.9 * a * fade), 0.0);
    let st = ink.st(if f == WakeField::Whisper { FontFace::Mono } else { FontFace::Body }, 12.5, rgba(c.text, a * fade));
    let lh = ink.lh(&st);
    let ty = r.bottom() - lh - 4.0 * k;
    let fitted = ink.fit(text, &st, r.w - 14.0 * k);
    let w = ink.put(&fitted, r.x + 8.0 * k, ty, &st)[0];
    if focused {
        let since = (c.st.now - c.st.line.last_edit).max(0.0) as f32;
        let on = if !c.st.motion { 1.0 } else { 0.55 + 0.45 * (since * PI * 1.7).cos().abs() };
        p.fill(Rect::new(r.x + 8.0 * k + w + 2.0 * k, ty + lh * 0.12, 2.0 * k, lh * 0.76), 1.0 * k, rgba(c.acc2, on * a));
    }
    region(out, WakeHit::Field(f), r);
}

/// The phrase inside a slowly turning "listening" ring (brighter while armed).
fn wake_emblem(c: &Ctx, p: &mut Painter, ink: &mut Ink, cx: f32, cy: f32, radius: f32, armed: bool, phrase: &str, a: f32) {
    let k = c.l.k;
    let t = if c.st.motion { c.st.now as f32 } else { 0.0 };
    let col = if armed { c.acc } else { mix(c.faint, c.acc, 0.35) };
    p.glow(cx, cy, radius * 1.1, rgba(col, (if armed { 0.22 } else { 0.08 }) * a));
    p.ring(cx, cy, radius, 1.2 * k, rgba(mix(col, WHITE, 0.25), 0.85 * a), if armed { 4.0 * k } else { 0.0 });
    // three rotating arcs: the spotter's "ear"
    for i in 0..3 {
        let start = t * 0.6 + i as f32 * TAU / 3.0;
        p.arc(cx, cy, radius + 6.0 * k, 1.6 * k, start, start + 0.9, rgba(col, 0.8 * a), 3.0 * k);
    }
    p.ticks(cx, cy, radius - 5.0 * k, radius - 2.0 * k, 0.0, TAU, 36.0, 6.0, 1.2 * k, 0.6 * k, rgba(col, 0.35 * a), rgba(col, 0.8 * a));
    let st = ink.st(FontFace::Display, 11.0, rgba(mix(col, WHITE, 0.75), a)).tracking(0.3).glow(if armed { 0.5 } else { 0.0 });
    let fitted = ink.fit(&phrase.to_uppercase(), &st, radius * 1.7);
    ink.put_center(&fitted, cx, cy - ink.lh(&st) * 0.5, &st);
}

/// Draw the sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.wake;
    let prefs = &sheet.prefs;
    let k = c.l.k;
    let s = sheet_rect(c);
    // dim what is behind (SETTINGS) and absorb clicks
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.38 * a));
    region(out, WakeHit::Sheet, full);
    p.shade(s.cx(), s.bottom(), s.w * 0.4, 0.18, rgba([0.0; 3], 0.35 * a));
    p.fill_vgrad(s, 30.0 * k, rgba(mix(c.acc, [0.0; 3], 0.9), 0.4 * a), rgba([0.0; 3], 0.6 * a));
    p.brackets(s.inset(-4.0 * k), 22.0 * k, 1.4 * k, rgba(c.acc, 0.8 * a), 4.0 * k);
    p.streak(s.x + 40.0 * k, s.y + 1.5 * k, s.right() - 40.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.28 * a), 6.0 * k);

    let pad = 28.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.6).glow(0.5);
    let tw = ink.put("WAKE · STARTUP", x0, s.y + 20.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let line = ink.fit("Wake word, speech to text and what happens when Windows starts.", &sub, inner - tw - 70.0 * k);
    ink.put(&line, x0 + tw + 18.0 * k, s.y + 25.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 16.0 * k, 26.0 * k, 26.0 * k);
    let chv = hover(c, WakeHit::Close);
    let ccol = mix(c.dim, c.alert, chv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, WakeHit::Close, close);

    let top = s.y + 66.0 * k;
    let weights = [1.1f32, 1.0, 1.05];
    let gap = 30.0 * k;
    let total: f32 = weights.iter().sum();
    let avail = inner - gap * 2.0;
    let mut cols = [Rect::default(); 3];
    let mut cx = x0;
    for (i, w) in weights.iter().enumerate() {
        let cw = avail * w / total;
        cols[i] = Rect::new(cx, top, cw, s.bottom() - 70.0 * k - top);
        cx += cw + gap;
        if i < 2 {
            let rx = cx - gap * 0.5;
            p.streak(rx, top + 6.0 * k, rx, cols[i].bottom(), 0.8 * k, rgba(c.acc, 0.22 * a), 3.0 * k);
            p.diamond(rx, top + 6.0 * k, 5.0 * k, 0.0, rgba(c.acc, 0.6 * a), 2.0 * k);
        }
    }

    // 01 WAKE WORD
    let col = cols[0];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "01", "WAKE WORD", a);
    let armed = prefs.wake_word && prefs.enrolled;
    let er = (30.0 * k).min(col.w * 0.16);
    wake_emblem(c, p, ink, col.x + er + 8.0 * k, y + er + 6.0 * k, er, armed, prefs.phrase.trim(), a);
    let tx = col.x + 2.0 * er + 24.0 * k;
    let tw = col.right() - tx;
    let ry = switch_row(c, p, ink, out, tx, y + er - 4.0 * k, tw, prefs.wake_word, WakeHit::WakeWord, &sheet.wake_label(), a);
    y = (y + 2.0 * er + 14.0 * k).max(ry + 10.0 * k);
    y = label(c, ink, col.x, y, "PHRASE (YOURS: SAY IT AS YOU LIKE)", a);
    let r = Rect::new(col.x, y, col.w, 26.0 * k);
    field(c, p, ink, out, r, WakeField::Phrase, sheet.field_text(WakeField::Phrase), true, a);
    y = r.bottom() + 12.0 * k;
    y = label(c, ink, col.x, y, "SENSITIVITY", a);
    y = segments(c, p, ink, out, col.x, y, col.w, &["STRICT", "NORMAL", "RELAXED"], sheet.sensitivity_index(), WakeHit::Sensitivity, a)
        + 12.0 * k;
    debug_assert_eq!(SENSITIVITIES.len(), 3);
    let del = Rect::new(col.right() - 70.0 * k, y, 70.0 * k, 24.0 * k);
    let enr = Rect::new(del.x - 8.0 * k - 104.0 * k, y, 104.0 * k, 24.0 * k);
    button(c, p, ink, out, enr, if prefs.enrolled { "RE-ENROLL" } else { "ENROLL" }, WakeHit::Enroll, !prefs.enrolled, a);
    if prefs.enrolled {
        button(c, p, ink, out, del, "DELETE", WakeHit::Delete, false, a);
    }
    y = del.bottom() + 8.0 * k;
    hint(ink, col.x, y, col.w, sheet.wake_hint(), if armed { c.good } else { c.faint }, a);

    // 02 SPEECH TO TEXT
    let col = cols[1];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "02", "SPEECH TO TEXT", a);
    let chosen = prefs.stt_index();
    for (i, (name, why)) in STT_LABELS.iter().zip(STT_HINTS.iter()).enumerate() {
        let r = Rect::new(col.x, y, col.w, 46.0 * k);
        let id = WakeHit::Stt(i as u8);
        let hv = hover(c, id);
        let on = i == chosen;
        p.fill(r, 14.0 * k, rgba(c.acc, (if on { 0.16 } else { 0.04 } + 0.06 * hv) * a));
        p.ring_rect(
            r,
            14.0 * k,
            if on { 1.3 } else { 0.7 } * k,
            rgba(if on { mix(c.acc, WHITE, 0.3) } else { mix(c.faint, c.acc, 0.3 + 0.5 * hv) }, 0.8 * a),
        );
        if on {
            p.glow(r.x + 16.0 * k, r.cy(), 14.0 * k, rgba(c.acc, 0.25 * a));
        }
        // radio dot
        p.ring(r.x + 16.0 * k, r.cy(), 6.0 * k, 1.1 * k, rgba(mix(c.acc, WHITE, 0.3), 0.9 * a), 0.0);
        if on {
            p.fill(Rect::centered(r.x + 16.0 * k, r.cy(), 7.0 * k, 7.0 * k), 7.0 * k, rgba(mix(c.acc, WHITE, 0.6), a));
        }
        let nst = ink.st(FontFace::Display, 10.0, rgba(if on { mix(c.acc, WHITE, 0.75) } else { c.text }, a)).tracking(0.22);
        ink.put(name, r.x + 32.0 * k, r.y + 8.0 * k, &nst);
        let hst = ink.st(FontFace::Body, 10.0, rgba(c.dim, a));
        let fitted = ink.fit(why, &hst, r.w - 42.0 * k);
        ink.put(&fitted, r.x + 32.0 * k, r.y + 9.0 * k + ink.lh(&nst), &hst);
        region(out, id, r);
        y = r.bottom() + 8.0 * k;
    }
    y += 4.0 * k;
    y = label(c, ink, col.x, y, "WHISPER SERVER URL (ADVANCED)", a);
    let r = Rect::new(col.x, y, col.w, 26.0 * k);
    field(c, p, ink, out, r, WakeField::Whisper, sheet.field_text(WakeField::Whisper), chosen == 2, a);
    y = r.bottom() + 6.0 * k;
    hint(ink, col.x, y, col.w, "Gemini is used when its key is set; the doctor shows the route in use.", c.faint, a);

    // 03 STARTUP
    let col = cols[2];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "03", "STARTUP", a);
    let rows: [(bool, WakeHit, &str); 2] = [
        (prefs.start_with_windows, WakeHit::StartWithWindows, "Start with Windows"),
        (prefs.startup_briefing, WakeHit::Briefing, "Briefing on startup"),
    ];
    for (on, h, text) in rows {
        y = switch_row(c, p, ink, out, col.x, y, col.w, on, h, text, a) + 12.0 * k;
    }
    let state = if prefs.startup_registered {
        "Registered with Windows ✓ · starts quietly, wakes, briefs"
    } else if prefs.start_with_windows {
        "Registers on SAVE (no admin) · Task Manager can still turn it off"
    } else {
        "Off · KRATOS starts when you open it"
    };
    y = hint(ink, col.x, y - 6.0 * k, col.w, state, if prefs.startup_registered { c.good } else { c.faint }, a) + 10.0 * k;
    y = switch_row(c, p, ink, out, col.x, y, col.w, prefs.activity_log, WakeHit::Activity, "Remember my activity", a) + 6.0 * k;
    y = hint(
        ink,
        col.x,
        y,
        col.w,
        "Foreground app + window title once a minute, on this PC only, kept 7 days. Never uploaded; only summarized for your morning briefing. Off deletes it.",
        c.faint,
        a,
    ) + 12.0 * k;
    y = switch_row(c, p, ink, out, col.x, y, col.w, prefs.wake_animation, WakeHit::Animation, "Wake animation", a) + 12.0 * k;
    switch_row(c, p, ink, out, col.x, y, col.w, prefs.reduce_motion, WakeHit::ReduceMotion, "Reduce motion", a);

    // footer
    let fy = s.bottom() - 52.0 * k;
    p.rule(x0, fy, x0 + inner, fy, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let save = Rect::new(x0 + inner - 150.0 * k, fy + 12.0 * k, 150.0 * k, 30.0 * k);
    button(c, p, ink, out, save, if sheet.saving { "SAVING…" } else { "SAVE" }, WakeHit::Save, true, a);
    let (status, ok) = match &sheet.status {
        Some((m, ok)) => (m.clone(), *ok),
        None => ("Enter save · Tab next field · Esc back".to_string(), true),
    };
    let sst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&status, &sst, inner - save.w - 20.0 * k);
    ink.put(&fitted, x0, save.cy() - ink.lh(&sst) * 0.5, &sst);
}
