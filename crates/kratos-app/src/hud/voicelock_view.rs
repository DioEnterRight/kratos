//! The enrollment sheet of voice lock and the wake phrase: the Settings surface
//! with the sentence to read in large type, one dot per sentence, a live level
//! and Record / Stop. Also draws the brief flicker over the core when the voice
//! lock refuses someone. Model: [`crate::hud::voicelock`].

use super::super::settings::layout::Font;
use super::super::settings::SettingsHit;
use super::super::voicelock::EnrollHit;
use super::settings_view::{self, style, words, BACK, DANGER, FAINT, GOOD, PRIMARY, SECONDARY, WARN};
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
    let u = l.text_k;
    let margin = 20.0 * u;
    let w = (620.0 * u).min(l.width - 2.0 * margin);
    // the command bar, with its Stop button, stays visible below
    let room = l.capsule.y - 2.0 * margin;
    let h = (412.0 * u).min(room);
    let lift = (1.0 - alpha(c)) * 16.0 * u;
    Rect::new(l.cx - w * 0.5, margin + (room - h) * 0.5 + lift, w, h)
}

/// The glass under the sheet, the same as the Settings screen's.
pub(super) fn glass(c: &Ctx, glass: &mut GlassList) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let u = c.l.text_k;
    glass.push(GlassShape {
        rect: sheet_rect(c).array(),
        shape: [glass_kind::CAPSULE, 20.0 * u, 8.0 * u, 1.0],
        tint: rgba(BACK, a),
        rim: [1.0 * u, 0.2 * a, super::rim_angle(c), 1.2 * u],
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
    let st = style(ink, l.dpi, Font::Label, words(mix(c.alert, WHITE, 0.4), f));
    ink.put_center("That voice isn\u{2019}t recognised", cx, cy + r + 16.0 * k, &st);
}

/// Draw the enrollment sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.enroll;
    let view = &sheet.view;
    let (u, dpi) = (c.l.text_k, c.l.dpi);
    let t = c.st.now as f32;
    let motion = c.st.motion;
    let s = sheet_rect(c);
    // modal: dim the HUD and take every click
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.75 * a));
    region(out, EnrollHit::Sheet, full);
    p.fill(s, 20.0 * u, rgba(BACK, 0.99 * a));
    p.ring_rect(s, 20.0 * u, 1.0_f32.max(u), rgba(c.acc, 0.12 * a));

    let pad = 28.0 * u;
    let inner = s.w - 2.0 * pad;
    let recording = view.phase == EnrollPhase::Recording;
    let training = view.phase == EnrollPhase::Training;
    let done = view.phase == EnrollPhase::Done;
    let wake = view.kind == EnrollKind::WakeWord;

    // title, one line about privacy, close
    let title = style(ink, dpi, Font::Title, words(mix(c.acc, WHITE, 0.16), a));
    let note = style(ink, dpi, Font::Desc, words(SECONDARY, a));
    let mut y = s.y + 22.0 * u;
    ink.put(if wake { "Wake phrase" } else { "Only my voice" }, s.x + pad, y, &title);
    y += ink.lh(&title);
    ink.put("Your voice never leaves this PC.", s.x + pad, y, &note);
    y += ink.lh(&note);
    let size = 44.0 * u;
    let close = Rect::new(s.right() - pad * 0.6 - size, s.y + pad * 0.6, size, size);
    let hv = hover(c, EnrollHit::Cancel);
    p.fill(close.inset(4.0 * u), 10.0 * u, rgba(PRIMARY, 0.025 * hv * a));
    p.icon(
        Rect::centered(close.cx(), close.cy(), 16.0 * u, 16.0 * u),
        Icon::Cross,
        (1.6 * u).max(1.2),
        rgba(mix(SECONDARY, PRIMARY, hv), a),
    );
    region(out, EnrollHit::Cancel, close);

    // one dot per sentence
    let total = view.total.max(1);
    let gap = 24.0 * u;
    let dy = y + 26.0 * u;
    let x0 = s.cx() - gap * (total - 1) as f32 * 0.5;
    for i in 0..total {
        let x = x0 + i as f32 * gap;
        let (color, size) = if i < view.index || done {
            (GOOD, 8.0 * u)
        } else if i == view.index {
            (c.acc, 10.0 * u)
        } else {
            (FAINT, 6.0 * u)
        };
        p.fill(Rect::centered(x, dy, size, size), size * 0.5, rgba(color, a));
    }

    // what to say, or how it went
    let (prompt, sentence) = match view.phase {
        EnrollPhase::Ready | EnrollPhase::Idle => ("Press Record, then say", view.sentence.as_str()),
        EnrollPhase::Recording => ("Say", view.sentence.as_str()),
        EnrollPhase::Training if wake => ("Learning your wake phrase", "Done on this PC. Recordings are deleted after."),
        EnrollPhase::Training => ("Learning your voice", "Done on this PC. Recordings are deleted after."),
        EnrollPhase::Done if wake => ("Wake phrase is on", "Nothing is sent until KRATOS hears it."),
        EnrollPhase::Done => ("Only my voice is on", "Hold-to-talk always works."),
        EnrollPhase::Failed | EnrollPhase::Cancelled => ("Recording stopped", view.message.as_str()),
    };
    let speaking = matches!(view.phase, EnrollPhase::Ready | EnrollPhase::Recording | EnrollPhase::Idle);
    let (small, large) = (words(SECONDARY, a), words(PRIMARY, a));
    let head = style(ink, dpi, if speaking { Font::Desc } else { Font::Heading }, if speaking { small } else { large });
    let mut y = dy + 24.0 * u;
    ink.put_center(prompt, s.cx(), y, &head);
    y += ink.lh(&head) + 6.0 * u;
    let body = if speaking { ink.st(FontFace::Body, 21.0, large) } else { style(ink, dpi, Font::Desc, small) };
    let quoted = if speaking && !sentence.is_empty() { format!("\u{201c}{sentence}\u{201d}") } else { sentence.to_string() };
    for line in ink.wrap(&quoted, &body, inner).iter().take(3) {
        ink.put_center(line, s.cx(), y, &body);
        y += ink.lh(&body);
    }

    // from the bottom up: hint, buttons, feedback, meter
    let hint_y = s.bottom() - 16.0 * u - ink.lh(&note);
    let by = hint_y - 8.0 * u - size;
    let message_y = by - 12.0 * u - ink.lh(&note);
    let my = message_y - 18.0 * u;
    if training {
        let spin = if motion { t * 3.2 } else { 0.0 };
        p.arc(s.cx(), my, 12.0 * u, (2.0 * u).max(1.5), spin, spin + PI * 1.3, rgba(c.acc, a), 0.0);
    } else if speaking {
        // the live level: quiet until there is something to hear
        let track = Rect::centered(s.cx(), my, inner * 0.6, (4.0 * u).max(3.0));
        p.fill(track, track.h * 0.5, rgba(PRIMARY, 0.05 * a));
        let level = (c.st.input_level * 1.4).clamp(0.0, 1.0);
        let lit = Rect::new(track.x, track.y, (track.w * level).max(track.h), track.h);
        p.fill(lit, track.h * 0.5, rgba(if recording { c.acc } else { SECONDARY }, a));
        if recording {
            let pulse = if motion { 0.55 + 0.45 * (t * 5.0).sin().abs() } else { 1.0 };
            let dot = 8.0 * u;
            p.fill(Rect::centered(track.x - 16.0 * u, my, dot, dot), dot * 0.5, rgba(DANGER, pulse * a));
        }
    }
    if !view.message.is_empty() && !matches!(view.phase, EnrollPhase::Failed | EnrollPhase::Cancelled) {
        let color = if view.ok { SECONDARY } else { mix(WARN, WHITE, 0.2) };
        let st = style(ink, dpi, Font::Desc, words(color, a));
        let fitted = ink.fit(&view.message, &st, inner);
        ink.put_center(&fitted, s.cx(), message_y, &st);
    }

    let (main_w, cancel_w, between) = (180.0 * u, 110.0 * u, 8.0 * u);
    let cancel = view.active();
    let whole = main_w + if cancel { between + cancel_w } else { 0.0 };
    let main = Rect::new(s.cx() - whole * 0.5, by, main_w, size);
    let hv = if training { 0.0 } else { hover(c, EnrollHit::Primary) };
    let dim = if training { 0.42 } else { 1.0 };
    settings_view::button(c, a, p, ink, main.inset(4.0 * u), sheet.primary_label(), true, hv, dim);
    if !training {
        region(out, EnrollHit::Primary, main);
    }
    if cancel {
        let rect = Rect::new(main.right() + between, by, cancel_w, size);
        settings_view::button(c, a, p, ink, rect.inset(4.0 * u), "Cancel", false, hover(c, EnrollHit::Cancel), 1.0);
        region(out, EnrollHit::Cancel, rect);
        let keys = if recording { "Pause to finish. Esc cancels." } else { "Space records. Esc cancels." };
        ink.put_center(keys, s.cx(), hint_y, &note);
    }
}
