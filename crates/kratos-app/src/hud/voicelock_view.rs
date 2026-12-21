//! The voice lock enrollment sheet: a Liquid Glass modal floating over the HUD
//! (dimmed backdrop, refracting pane, specular streak, corner brackets), a
//! glowing padlock, the sentence to read in large type, a segmented live input
//! meter, progress dots, quality feedback and the RECORD / STOP capsule. Also
//! draws the brief "locked" flicker over the core when the voice lock refuses
//! someone. Model: [`crate::hud::voicelock`].

use super::super::settings::SettingsHit;
use super::super::voicelock::EnrollHit;
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;
use kratos_core::voicelock::{EnrollKind, EnrollPhase};
use std::f32::consts::{PI, TAU};

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.enroll.appear.value.clamp(0.0, 1.0)
}

fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (720.0 * k).min(l.width - 60.0 * k);
    let top = 46.0 * k;
    let bottom = l.capsule.y - 18.0 * k;
    let h = (420.0 * k).min(bottom - top).max(280.0 * k.min(1.0));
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
        shape: [glass_kind::CAPSULE, 34.0 * k, 8.0 * k, 1.0],
        tint: rgba(mix(c.acc, [0.0; 3], 0.88), 0.95 * a),
        rim: [1.8 * k, 1.15 * a, super::rim_angle(c), 2.6 * k],
    });
}

fn hover(c: &Ctx, hit: EnrollHit) -> f32 {
    let h = Hit::Settings(SettingsHit::Enroll(hit));
    if c.st.hover == Some(h) {
        c.hover(h).min(1.0)
    } else {
        0.0
    }
}

fn region(out: &mut BuildOutput, hit: EnrollHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Enroll(hit)), r));
}

/// A padlock: shackle arc over a rounded body, keyhole, optional halo.
fn padlock(p: &mut Painter, cx: f32, cy: f32, size: f32, color: [f32; 4], open: f32, glow: f32) {
    let bw = size;
    let bh = size * 0.78;
    let body = Rect::new(cx - bw * 0.5, cy - bh * 0.15, bw, bh);
    let sr = bw * 0.3;
    let lift = open * size * 0.22;
    let scy = body.y - lift;
    p.arc(cx, scy, sr, size * 0.09, PI, TAU, color, glow);
    p.line(cx - sr, scy, cx - sr, body.y + size * 0.04, size * 0.09, color);
    p.line(cx + sr, scy, cx + sr, body.y + size * 0.04 - lift, size * 0.09, color);
    p.fill(body, size * 0.16, [color[0], color[1], color[2], color[3] * 0.22]);
    p.ring_rect(body, size * 0.16, size * 0.07, color);
    p.fill(Rect::centered(cx, body.cy() - size * 0.04, size * 0.16, size * 0.16), size, color);
    p.fill(Rect::centered(cx, body.cy() + size * 0.1, size * 0.07, size * 0.2), size * 0.04, color);
}

/// The "locked" flicker over the core after a refusal (drawn even with the sheet closed).
pub(super) fn denied(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let f = c.st.settings.enroll.denied_flash(c.st.now);
    if f <= 0.01 {
        return;
    }
    let l = c.l;
    let k = l.k;
    let (cx, cy) = (l.cx, l.cy);
    let r = l.heart_radius() * 1.35;
    p.ring(cx, cy, r, 2.0 * k, rgba(c.alert, 0.75 * f), 8.0 * k);
    p.arc_dashed(cx, cy, r + 9.0 * k, 1.2 * k, 0.0, TAU, 36.0, 0.5, rgba(c.alert, 0.5 * f));
    p.glow(cx, cy, r * 0.9, rgba(c.alert, 0.22 * f));
    padlock(p, cx, cy - 6.0 * k, 34.0 * k, rgba(mix(c.alert, WHITE, 0.25), f), 0.0, 3.0 * k);
    let st = ink.st(FontFace::Display, 11.0, rgba(mix(c.alert, WHITE, 0.4), f)).tracking(0.5).glow(0.6);
    ink.put_center("LOCKED · NOT OWNER", cx, cy + r + 16.0 * k, &st);
}

/// Draw the enrollment sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.enroll;
    let view = &sheet.view;
    let k = c.l.k;
    let t = c.st.now as f32;
    let motion = c.st.motion;
    let s = sheet_rect(c);
    // modal: dim the HUD and take every click
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.42 * a));
    region(out, EnrollHit::Sheet, full);
    p.shade(s.cx(), s.bottom(), s.w * 0.42, 0.18, rgba([0.0; 3], 0.4 * a));
    p.fill_vgrad(s, 34.0 * k, rgba(mix(c.acc, [0.0; 3], 0.88), 0.4 * a), rgba([0.0; 3], 0.6 * a));
    p.brackets(s.inset(-5.0 * k), 24.0 * k, 1.5 * k, rgba(c.acc, 0.85 * a), 5.0 * k);
    p.streak(s.x + 46.0 * k, s.y + 1.5 * k, s.right() - 46.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.3 * a), 6.0 * k);

    let pad = 30.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;

    // header: padlock, title, privacy line, close
    let recording = view.phase == EnrollPhase::Recording;
    let done = view.phase == EnrollPhase::Done;
    let lock_c = if done { c.good } else { mix(c.acc, WHITE, 0.35) };
    padlock(p, x0 + 12.0 * k, s.y + 30.0 * k, 20.0 * k, rgba(lock_c, a), if done { 0.0 } else { 0.35 }, 2.0 * k);
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.6).glow(0.5);
    let wake = view.kind == EnrollKind::WakeWord;
    let tw = ink.put(if wake { "WAKE WORD" } else { "VOICE LOCK" }, x0 + 36.0 * k, s.y + 18.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let line = ink.fit("Enrollment · your voice never leaves this PC · free", &sub, inner - tw - 90.0 * k);
    ink.put(&line, x0 + 36.0 * k + tw + 16.0 * k, s.y + 23.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 15.0 * k, 26.0 * k, 26.0 * k);
    let chv = hover(c, EnrollHit::Cancel);
    let ccol = mix(c.dim, c.alert, chv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, EnrollHit::Cancel, close);
    let ry = s.y + 54.0 * k;
    p.rule(x0, ry, x0 + inner, ry, 0.8 * k, rgba(c.acc, 0.35 * a), 3.0 * k);

    // progress dots 1..N
    let total = view.total.max(1);
    let dot_gap = 30.0 * k;
    let dots_w = dot_gap * (total - 1) as f32;
    let dy = ry + 26.0 * k;
    let dx0 = s.cx() - dots_w * 0.5;
    for i in 0..total {
        let x = dx0 + i as f32 * dot_gap;
        if i + 1 < total {
            let filled = i < view.index;
            p.line(
                x + 7.0 * k,
                dy,
                x + dot_gap - 7.0 * k,
                dy,
                1.0 * k,
                rgba(if filled { c.acc } else { c.faint }, (if filled { 0.8 } else { 0.4 }) * a),
            );
        }
        let state_c = if i < view.index || done {
            c.good
        } else if i == view.index {
            c.acc2
        } else {
            c.faint
        };
        if i < view.index || done {
            p.fill(Rect::centered(x, dy, 10.0 * k, 10.0 * k), 10.0 * k, rgba(state_c, 0.95 * a));
            p.glow(x, dy, 8.0 * k, rgba(state_c, 0.3 * a));
        } else if i == view.index {
            let pulse = if motion { 0.6 + 0.4 * (t * 4.0).sin().abs() } else { 1.0 };
            p.ring(x, dy, 6.0 * k, 1.4 * k, rgba(state_c, pulse * a), 4.0 * k);
            p.fill(Rect::centered(x, dy, 5.0 * k, 5.0 * k), 5.0 * k, rgba(state_c, pulse * a));
        } else {
            p.ring(x, dy, 5.0 * k, 1.0 * k, rgba(state_c, 0.6 * a), 0.0);
        }
        let nst = ink.st(FontFace::Mono, 8.5, rgba(state_c, 0.8 * a));
        ink.put_center(&format!("{}", i + 1), x, dy + 10.0 * k, &nst);
    }

    // prompt + sentence (or the training / done / failed state)
    let py = dy + 34.0 * k;
    let (prompt, sentence) = match view.phase {
        EnrollPhase::Ready | EnrollPhase::Idle => ("PRESS RECORD AND SAY:", view.sentence.as_str()),
        EnrollPhase::Recording => ("SAY:", view.sentence.as_str()),
        EnrollPhase::Training if wake => {
            ("BUILDING YOUR WAKE WORD…", "Templates are built on this PC. The recordings are discarded afterwards.")
        }
        EnrollPhase::Done if wake => ("WAKE WORD ON ✓", "Say it any time. Nothing is sent anywhere until KRATOS hears it."),
        EnrollPhase::Training => ("TRAINING YOUR VOICEPRINT…", "Building the model on this PC. The recordings are discarded afterwards."),
        EnrollPhase::Done => ("VOICE LOCK ON ✓", "Only your voice is sent on. Push-to-talk stays the bulletproof option."),
        EnrollPhase::Failed | EnrollPhase::Cancelled => ("ENROLLMENT STOPPED", view.message.as_str()),
    };
    let pst = ink.st(FontFace::Display, 9.5, rgba(if done { c.good } else { c.dim }, a)).tracking(0.3);
    ink.put_center(prompt, s.cx(), py, &pst);
    let big = matches!(view.phase, EnrollPhase::Ready | EnrollPhase::Recording | EnrollPhase::Idle);
    let sst =
        ink.st(FontFace::Body, if big { 21.0 } else { 14.0 }, rgba(if big { WHITE } else { c.text }, a)).glow(if big { 0.25 } else { 0.0 });
    let quoted = if big && !sentence.is_empty() { format!("“{sentence}”") } else { sentence.to_string() };
    let lines = ink.wrap(&quoted, &sst, inner - 40.0 * k);
    let mut y = py + ink.lh(&pst) + 10.0 * k;
    for l in lines.iter().take(3) {
        ink.put_center(l, s.cx(), y, &sst);
        y += ink.lh(&sst);
    }

    // live input meter (or the training spinner)
    let my = s.bottom() - 112.0 * k;
    if view.phase == EnrollPhase::Training {
        let r = 13.0 * k;
        let spin = if motion { t * 3.2 } else { 0.0 };
        p.arc(s.cx(), my + 6.0 * k, r, 2.0 * k, spin, spin + PI * 1.3, rgba(c.acc2, a), 4.0 * k);
        p.arc_dashed(s.cx(), my + 6.0 * k, r + 6.0 * k, 1.0 * k, 0.0, TAU, 24.0, 0.45, rgba(c.acc, 0.5 * a));
    } else if !done {
        let segs = 36usize;
        let mw = inner * 0.62;
        let mx = s.cx() - mw * 0.5;
        let sw = mw / segs as f32;
        let level = if recording { c.st.input_level.clamp(0.0, 1.0) } else { c.st.input_level.clamp(0.0, 1.0) * 0.5 };
        let lit = (level * segs as f32 * 1.4).round() as usize;
        for i in 0..segs {
            let on = i < lit;
            let hot = i as f32 / segs as f32;
            let col = if hot > 0.85 {
                c.alert
            } else if hot > 0.65 {
                c.warn
            } else {
                c.acc
            };
            let h = (6.0 + 10.0 * (1.0 - (hot - 0.5).abs() * 1.2).max(0.3)) * k;
            let r = Rect::new(mx + i as f32 * sw + 1.0 * k, my + 8.0 * k - h * 0.5, sw - 2.0 * k, h);
            p.fill(r, 1.5 * k, rgba(col, (if on { 0.9 } else { 0.12 }) * a));
        }
        let lst = ink.st(FontFace::Mono, 8.5, rgba(c.dim, a)).tracking(0.2);
        ink.put_right("MIC", mx - 10.0 * k, my + 3.0 * k, &lst);
        if recording {
            let pulse = if motion { 0.55 + 0.45 * (t * 5.0).sin().abs() } else { 1.0 };
            p.fill(Rect::centered(mx + mw + 14.0 * k, my + 8.0 * k, 8.0 * k, 8.0 * k), 8.0 * k, rgba(c.alert, pulse * a));
            p.glow(mx + mw + 14.0 * k, my + 8.0 * k, 7.0 * k, rgba(c.alert, 0.35 * pulse * a));
            let rst = ink.st(FontFace::Mono, 8.5, rgba(c.alert, a)).tracking(0.2);
            ink.put("REC", mx + mw + 24.0 * k, my + 3.0 * k, &rst);
        }
    }

    // feedback line
    let fy = my + 26.0 * k;
    if !view.message.is_empty() && !matches!(view.phase, EnrollPhase::Failed | EnrollPhase::Cancelled) {
        let mst = ink.st(FontFace::Body, 12.0, rgba(if view.ok { c.good } else { c.warn }, a));
        let fitted = ink.fit(&view.message, &mst, inner);
        ink.put_center(&fitted, s.cx(), fy, &mst);
    }

    // buttons: primary (RECORD / STOP / DONE …) and CANCEL
    let by = s.bottom() - 52.0 * k;
    let pw = 170.0 * k;
    let bh = 32.0 * k;
    let cancel_w = 120.0 * k;
    let show_cancel = view.active();
    let total_w = pw + if show_cancel { cancel_w + 14.0 * k } else { 0.0 };
    let primary = Rect::new(s.cx() - total_w * 0.5, by, pw, bh);
    let busy = view.phase == EnrollPhase::Training;
    let hv = if busy { 0.0 } else { hover(c, EnrollHit::Primary) };
    let col = if recording {
        c.alert
    } else if done {
        c.good
    } else {
        c.acc
    };
    p.fill(primary, bh * 0.5, rgba(col, (0.28 + 0.16 * hv) * if busy { 0.5 } else { 1.0 } * a));
    p.ring_rect(primary, bh * 0.5, (1.1 + 0.4 * hv) * k, rgba(mix(col, WHITE, 0.35), (0.8 + 0.2 * hv) * a));
    p.glow(primary.cx(), primary.cy(), primary.w * 0.35, rgba(col, (0.14 + 0.2 * hv) * a));
    let bst = ink.st(FontFace::Display, 11.0, rgba(mix(col, WHITE, 0.75), a)).tracking(0.34);
    let label = sheet.primary_label();
    if recording {
        p.fill(Rect::centered(primary.x + 26.0 * k, primary.cy(), 9.0 * k, 9.0 * k), 1.5 * k, rgba(mix(col, WHITE, 0.6), a));
    } else if matches!(view.phase, EnrollPhase::Ready | EnrollPhase::Idle) {
        p.fill(Rect::centered(primary.x + 26.0 * k, primary.cy(), 10.0 * k, 10.0 * k), 10.0 * k, rgba(c.alert, 0.95 * a));
    }
    ink.put_center(label, primary.cx() + 8.0 * k, primary.cy() - ink.lh(&bst) * 0.5, &bst);
    if !busy {
        region(out, EnrollHit::Primary, primary);
    }
    if show_cancel {
        let cancel = Rect::new(primary.right() + 14.0 * k, by, cancel_w, bh);
        let hv = hover(c, EnrollHit::Cancel);
        let ccol = mix(c.acc, c.faint, 0.45);
        p.fill(cancel, bh * 0.5, rgba(ccol, (0.08 + 0.14 * hv) * a));
        p.ring_rect(cancel, bh * 0.5, (0.9 + 0.4 * hv) * k, rgba(mix(ccol, WHITE, 0.3), (0.6 + 0.3 * hv) * a));
        let cst = ink.st(FontFace::Display, 10.0, rgba(mix(ccol, WHITE, 0.6), a)).tracking(0.3);
        ink.put_center("CANCEL", cancel.cx(), cancel.cy() - ink.lh(&cst) * 0.5, &cst);
        region(out, EnrollHit::Cancel, cancel);
    }
    let kst = ink.st(FontFace::Body, 10.0, rgba(c.faint, a));
    let keys = if recording { "Pause for a second to stop · Esc cancels" } else { "Enter or Space records · Esc cancels" };
    if show_cancel {
        ink.put_center(keys, s.cx(), by + bh + 6.0 * k, &kst);
    }
}
