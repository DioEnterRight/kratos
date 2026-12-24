//! The middle column and the command bar: date, state word, status line, the
//! approval card, the bar with its menu, and the keyboard focus ring.

use super::{
    caret, chip, glass_kind, mix, rim_angle, status_key, status_line, BuildOutput, ClockText, Ctx, GlassList, GlassShape, Hit, Icon, Ink,
    Layout, Painter, Rect, Region, WHITE,
};
use crate::hud::input::{menu_rows, running_control};
use crate::hud::text::FontFace;
use crate::hud::theme::{rgba, Rgb};
use kratos_core::presence::{Issue, TaskState};
use kratos_core::{AssistantMode, SafetyMode};

/// Where the bar's controls sit for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bar {
    pub field: Rect,
    pub send: Option<Rect>,
    pub more: Rect,
    /// Stop or Resume, only while there is something to stop or resume.
    pub stop: Option<Rect>,
}

/// Right to left: stop (when needed), menu, send (with text), then the field.
pub(super) fn bar_layout(l: &Layout, has_text: bool, stop: bool) -> Bar {
    let b = l.capsule;
    let d = b.h * 0.62;
    let gap = b.h * 0.18;
    let mut right = b.right() - b.h * 0.2;
    let mut take = |w: f32| {
        let r = Rect::new(right - w, b.cy() - d * 0.5, w, d);
        right = r.x - gap;
        r
    };
    let stop = stop.then(|| take(if l.compact { d } else { d + 62.0 * l.text_k }));
    let more = take(d);
    let send = has_text.then(|| take(d));
    let x = l.mic.right() + b.h * 0.22;
    Bar { field: Rect::new(x, l.field.y, (right - x).max(24.0), l.field.h), send, more, stop }
}

/// The one word for what KRATOS is doing.
pub(super) fn state_word(c: &Ctx) -> (&'static str, Rgb) {
    let st = c.st;
    let calm = mix(c.acc, WHITE, 0.55);
    if st.confirm_pending() {
        ("Needs your OK", c.warn)
    } else if st.halted() {
        ("Stopped", c.alert)
    } else if st.sealed {
        ("Locked", calm)
    } else if st.gate_mode == SafetyMode::PausedPhysical {
        ("Paused", c.warn)
    } else {
        let word = match st.mode {
            AssistantMode::Listening => "Listening",
            AssistantMode::Thinking => "Thinking",
            AssistantMode::Executing => "Working",
            AssistantMode::Speaking => "Speaking",
            AssistantMode::Halted => "Stopped",
            AssistantMode::Idle => match st.presence.focus(st.now).map(|t| t.state) {
                Some(TaskState::Working) => "Working",
                Some(TaskState::NeedsYou) => "Needs your OK",
                _ if st.presence.issues.contains(&Issue::Offline) => "Offline",
                _ => "Ready",
            },
        };
        (word, calm)
    }
}

/// "Tuesday 22 December · 16:56" above the core.
pub(super) fn date_line(c: &Ctx, ink: &mut Ink, clock: &ClockText) {
    let l = c.l;
    // notices drop in at the same place: the date makes room for them
    let notices = c.st.toasts.iter().map(|t| t.appear.value).fold(0.0_f32, f32::max).clamp(0.0, 1.0);
    let a = c.boot * (1.0 - notices);
    if a <= 0.01 {
        return;
    }
    let st = ink.st(FontFace::Body, 15.0, rgba(c.dim, a));
    let time = clock.time.get(..5).unwrap_or(&clock.time);
    let y = (l.cy - l.r * 1.22 - ink.lh(&st)).max(10.0 * l.k);
    let line = ink.memo(super::skey(60, time, &[clock.date.len() as u64]), || format!("{} · {time}", clock.date));
    ink.put_center(&line, l.cx, y, &st);
}

pub(super) fn word_and_status(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let l = c.l;
    let st = c.st;
    let a = c.boot * (1.0 - c.gate);
    if a <= 0.01 {
        return;
    }
    let (word, colour) = state_word(c);
    let wst = ink.st(FontFace::Display, 28.0, rgba(colour, a)).glow(0.3 + 0.4 * st.cadence);
    let sst = ink.st(FontFace::Body, 15.0, rgba(c.dim, a));
    let width = l.captions.w;
    let line = ink.memo(status_key(st), || status_line(st));
    // one line: the captions start right under it
    let line = ink.fit(&line, &sst, width);
    // soft dark band: legible over the ground rings
    let dark = mix(st.theme.bg_bottom, [0.0; 3], 0.6);
    let half = width * 0.5;
    let top = l.mode_y;
    let bottom = l.captions.bottom();
    p.shade(l.cx, (top + bottom) * 0.5, half * 0.62, (bottom - top) * 0.55 / (half * 0.62), rgba(dark, 0.6 * a));
    ink.put_center(word, l.cx, l.mode_y, &wst);
    ink.put_center(&line, l.cx, l.status_y, &sst);
}

/// Lines of the approval card at one text size, and its height.
fn card_text(ink: &mut Ink, c: &Ctx, width: f32, max_h: f32, summary: &str, a: f32) -> (f32, std::rc::Rc<[String]>) {
    let mut size = 18.0;
    loop {
        let st = ink.st(FontFace::Body, size, rgba(c.text, a));
        let lines = ink.wrap(summary, &st, width);
        if size <= 12.0 || lines.len() as f32 * ink.lh(&st) <= max_h {
            return (size, lines);
        }
        size -= 3.0;
    }
}

/// The approval card: what will happen, why it asks, and two plain buttons.
/// The summary wraps and is never cut.
pub(super) fn approval(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, glass: &mut GlassList) {
    let l = c.l;
    let st = c.st;
    let k = l.k;
    let Some(card) = st.confirm.as_ref() else { return };
    let a = c.gate * card.appear.value.clamp(0.0, 1.0);
    let colour = if card.sent {
        c.good
    } else if card.expired {
        c.dim
    } else {
        c.warn
    };
    let pad = 24.0 * k;
    let w = (640.0 * k).max(360.0 * l.text_k).min(l.width - 40.0 * k);
    let bottom = l.capsule.y - 14.0 * k;
    let title_st = ink.st(FontFace::Body, 13.0, rgba(colour, a));
    let small = ink.st(FontFace::Body, 13.0, rgba(c.dim, a));
    let reason = ink.wrap(&card.view.reason, &small, w - 2.0 * pad);
    let button_h = (40.0 * k).max(32.0 * l.dpi);
    let fixed = 2.0 * pad + ink.lh(&title_st) + reason.len().min(3) as f32 * ink.lh(&small) + button_h + ink.lh(&small) + 40.0 * k;
    let (size, lines) = card_text(ink, c, w - 2.0 * pad, bottom - 40.0 * k - fixed, &card.view.summary, a);
    let body = ink.st(FontFace::Body, size, rgba(c.text, a));
    let h = fixed + lines.len() as f32 * ink.lh(&body);
    let r = Rect::new(l.cx - w * 0.5, (bottom - h).max(8.0 * k), w, h);
    let fill = mix(st.theme.bg_bottom, [0.0; 3], 0.4);
    p.fill(r, 20.0 * k, rgba(fill, 0.94 * a));
    glass.push(GlassShape {
        rect: r.array(),
        shape: [glass_kind::CAPSULE, 20.0 * k, 12.0 * k, 0.8],
        tint: rgba(mix(colour, [0.0; 3], 0.8), 0.25 * a),
        rim: [1.4 * k, 0.9 * a, rim_angle(c), 1.8 * k],
    });
    p.ring_rect(r, 20.0 * k, 1.2 * k, rgba(colour, 0.8 * a));

    let secs = card.remaining(st.now).ceil().max(0.0) as u64;
    let title = if card.sent {
        "Approved".to_string()
    } else if card.expired {
        "Approval expired. Nothing ran.".to_string()
    } else if card.holding() {
        "Approving".to_string()
    } else {
        format!("Needs your OK · {secs} s")
    };
    let mut y = r.y + pad;
    ink.put_center(&title, l.cx, y, &title_st);
    y += ink.lh(&title_st) + 10.0 * k;
    for line in lines.iter() {
        ink.put_center(line, l.cx, y, &body);
        y += ink.lh(&body);
    }
    y += 6.0 * k;
    for line in reason.iter().take(3) {
        ink.put_center(line, l.cx, y, &small);
        y += ink.lh(&small);
    }
    y += 14.0 * k;

    if !card.actionable() {
        return;
    }
    let hold_w = 220.0 * l.text_k;
    let cancel_w = 120.0 * l.text_k;
    let gap = 12.0 * k;
    let hold = Rect::new(l.cx - (hold_w + gap + cancel_w) * 0.5, y, hold_w, button_h);
    let cancel = Rect::new(hold.right() + gap, y, cancel_w, button_h);
    let hv = c.hover(Hit::ConfirmHold);
    p.fill(hold, button_h * 0.5, rgba(colour, (0.16 + 0.12 * hv) * a));
    let held = card.hold.clamp(0.0, 1.0);
    if held > 0.0 {
        p.fill(Rect::new(hold.x, hold.y, (hold.w * held).max(hold.h), hold.h), button_h * 0.5, rgba(colour, 0.6 * a));
    }
    p.ring_rect(hold, button_h * 0.5, (1.4 + hv) * k, rgba(colour, a));
    let hv = c.hover(Hit::ConfirmCancel);
    p.fill(cancel, button_h * 0.5, rgba(c.text, (0.04 + 0.1 * hv) * a));
    p.ring_rect(cancel, button_h * 0.5, (1.0 + hv) * k, rgba(c.dim, a));
    let label = ink.st(FontFace::Body, 15.0, rgba(c.text, a));
    let ty = y + (button_h - ink.lh(&label)) * 0.5;
    ink.put_center("Hold to approve", hold.cx(), ty, &label.color(rgba(WHITE, a)));
    ink.put_center("Cancel", cancel.cx(), ty, &label);
    y += button_h + 10.0 * k;
    ink.put_center("Ctrl + Enter also approves · Esc cancels", l.cx, y, &small);
    out.regions.push(Region::screen(Hit::ConfirmHold, hold));
    out.regions.push(Region::screen(Hit::ConfirmCancel, cancel));
    // holding the core approves too
    let core = l.r * st.core_scale.value;
    if r.y > l.cy {
        let reach = core.min(r.y - l.cy);
        out.regions.push(Region::round(Hit::ConfirmHold, Rect::centered(l.cx, l.cy, reach * 2.0, reach * 2.0)));
    }
}

/// Mic, field, send when there is text, the menu, and Stop while something runs.
pub(super) fn bar(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let l = c.l;
    let st = c.st;
    let k = l.k;
    let b = l.capsule;
    if st.drop_hover {
        p.rule(b.x + b.h * 0.5, b.y - 3.0 * k, b.right() - b.h * 0.5, b.y - 3.0 * k, 1.5 * k, rgba(c.acc2, 0.9), 6.0 * k);
    }
    mic(c, p, out);
    let control = running_control(st);
    let line = &st.line;
    let at = bar_layout(l, !line.text.trim().is_empty(), control.is_some());

    let f = at.field;
    let tx = f.x + 4.0 * k;
    let tw = (f.right() - tx).max(10.0);
    let fst = ink.st(FontFace::Body, 16.0, rgba(c.text, 1.0));
    let lh = ink.lh(&fst);
    let ty = f.cy() - lh * 0.5;
    let clip = Rect::new(tx - 2.0 * k, f.y, tw + 4.0 * k, f.h);
    if line.text.is_empty() && line.preedit.is_empty() {
        let ph = ink.st(FontFace::Body, 15.0, rgba(c.faint, 1.0));
        let text = if st.drop_hover {
            "Drop to add the file".to_string()
        } else if st.sealed {
            kratos_core::firsthour::sealed_hint(&super::hotkey_label(&st.prefs.hotkey))
        } else {
            "Type what you need, or paste a key".to_string()
        };
        let fitted = ink.fit(&text, &ph, tw);
        ink.put(&fitted, tx, f.cy() - ink.lh(&ph) * 0.5, &ph);
        if line.focused {
            caret(c, p, tx, ty, lh);
        }
        out.ime_area = Some(Rect::new(tx, ty, 2.0 * k, lh));
        out.field_scroll = 0.0;
    } else {
        let caret_x = ink.measure(&line.text[..line.cursor.min(line.text.len())], &fst)[0];
        let pre_w = if line.preedit.is_empty() { 0.0 } else { ink.measure(&line.preedit, &fst)[0] };
        let mut scroll = line.scroll;
        let edge = 10.0 * k;
        if caret_x + pre_w - scroll > tw - edge {
            scroll = caret_x + pre_w - tw + edge;
        }
        if caret_x - scroll < 0.0 {
            scroll = caret_x;
        }
        scroll = scroll.max(0.0);
        out.field_scroll = scroll;
        p.clip(Some(clip));
        ink.set_clip(Some(clip));
        let (head, tail) = line.text.split_at(line.cursor.min(line.text.len()));
        ink.put(head, tx - scroll, ty, &fst);
        let mut cx = tx - scroll + caret_x;
        if !line.preedit.is_empty() {
            let pst = ink.st(FontFace::Body, 16.0, rgba(c.acc, 1.0));
            ink.put(&line.preedit, cx, ty, &pst);
            p.line(cx, ty + lh - 2.0 * k, cx + pre_w, ty + lh - 2.0 * k, 1.0 * k, rgba(c.acc, 0.9));
            cx += pre_w;
        }
        ink.put(tail, cx, ty, &fst);
        if line.focused {
            caret(c, p, tx - scroll + caret_x + pre_w, ty, lh);
        }
        p.clip(None);
        ink.set_clip(None);
        out.ime_area = Some(Rect::new(tx - scroll + caret_x, ty, 2.0 * k, lh));
    }
    out.regions.push(Region::screen(Hit::Field, f));

    if let Some(send) = at.send {
        chip(c, p, ink, out, send, Hit::Send, Icon::Play, "", false, c.acc);
    }
    more_button(c, p, out, at.more);
    if let (Some(r), Some(hit)) = (at.stop, control) {
        let resume = hit == Hit::Resume;
        let colour = if resume {
            c.good
        } else if st.theme.is_orb() || st.theme.name == "crimson" {
            c.alert
        } else {
            st.theme.bad
        };
        let (icon, word) = if resume { (Icon::Play, "Resume") } else { (Icon::Stop, "Stop") };
        chip(c, p, ink, out, r, hit, icon, word, resume, colour);
    }
    if st.menu_open {
        menu(c, p, ink, out, at.more);
    }
}

fn more_button(c: &Ctx, p: &mut Painter, out: &mut BuildOutput, r: Rect) {
    let k = c.l.k;
    let hv = c.hover(Hit::More);
    let open = c.st.menu_open;
    p.fill(r, r.h * 0.5, rgba(c.text, if open { 0.16 } else { 0.1 * hv }));
    for i in -1..=1 {
        let dot = 3.6 * k;
        p.fill(Rect::centered(r.cx() + i as f32 * 7.0 * k, r.cy(), dot, dot), dot * 0.5, rgba(c.text, 1.0));
    }
    out.regions.push(Region::round(Hit::More, r));
}

fn menu(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, anchor: Rect) {
    let l = c.l;
    let k = l.k;
    let rows = menu_rows(c.st);
    let st = ink.st(FontFace::Body, 15.0, rgba(c.text, 1.0));
    let row_h = ink.lh(&st) + 14.0 * k;
    let w = 240.0 * l.text_k;
    let h = rows.len() as f32 * row_h + 12.0 * k;
    let x = (anchor.right() - w).clamp(8.0 * k, l.width - w - 8.0 * k);
    let panel = Rect::new(x, l.capsule.y - 10.0 * k - h, w, h);
    p.fill(panel, 12.0 * k, rgba(mix(c.st.theme.bg_bottom, [0.0; 3], 0.35), 0.97));
    p.ring_rect(panel, 12.0 * k, 1.0 * k, rgba(c.acc, 0.6));
    for (i, (hit, label)) in rows.iter().enumerate() {
        let row = Rect::new(panel.x + 6.0 * k, panel.y + 6.0 * k + i as f32 * row_h, panel.w - 12.0 * k, row_h);
        let hv = c.hover(*hit);
        if hv > 0.02 {
            p.fill(row, 8.0 * k, rgba(c.acc, 0.22 * hv));
        }
        ink.put(label, row.x + 12.0 * k, row.cy() - ink.lh(&st) * 0.5, &st);
        out.regions.push(Region::screen(*hit, row));
    }
}

/// The mic button with its live spectrum crown.
fn mic(c: &Ctx, p: &mut Painter, out: &mut BuildOutput) {
    let l = c.l;
    let st = c.st;
    let k = l.k;
    let m = l.mic;
    let listening = st.voice_active || st.mode == AssistantMode::Listening;
    let hv = c.hover(Hit::Mic);
    let (mx, my, mr) = (m.cx(), m.cy(), m.w * 0.5);
    if listening {
        p.glow(mx, my, mr * 1.6, rgba(c.acc, 0.25 + 0.5 * st.level));
        for i in 0..24 {
            let band = st.spectrum[i * 2].max(st.spectrum[i * 2 + 1]);
            let a = i as f32 / 24.0 * std::f32::consts::TAU;
            let r0 = mr + 3.0 * k;
            let r1 = r0 + (2.0 + 12.0 * band) * k;
            let [x0, y0] = super::polar(mx, my, r0, a);
            let [x1, y1] = super::polar(mx, my, r1, a);
            p.line(x0, y0, x1, y1, 1.6 * k, rgba(mix(c.acc, c.acc2, band), 0.5 + 0.5 * band));
        }
    }
    p.ring(mx, my, mr - 1.0 * k, (1.2 + 0.6 * hv) * k, rgba(c.acc, 0.6 + 0.35 * hv), if listening { 4.0 * k } else { 0.0 });
    if hv > 0.0 || listening {
        p.glow(mx, my, mr * 0.9, rgba(c.acc, 0.12 + 0.2 * hv));
    }
    p.mic(m.inset(m.w * 0.24), 1.7 * k, listening, rgba(if listening { mix(c.acc, WHITE, 0.75) } else { c.text }, 1.0));
    out.regions.push(Region::round(Hit::Mic, m));
}

/// A ring round whatever the keyboard is on.
pub(super) fn focus_ring(c: &Ctx, p: &mut Painter, out: &BuildOutput) {
    let Some(focus) = c.st.kb_focus else { return };
    let Some(region) =
        out.regions.iter().rev().find(|r| r.hit == focus && !r.round).or_else(|| out.regions.iter().find(|r| r.hit == focus))
    else {
        return;
    };
    let k = c.l.k;
    let r = region.rect.inset(-4.0 * k);
    let radius = if region.round { r.w * 0.5 } else { (r.h * 0.5).min(14.0 * k) };
    p.ring_rect(r, radius, 2.0 * k, rgba(mix(c.acc, WHITE, 0.7), 1.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_controls_never_overlap_at_any_supported_size() {
        for (w, h, dpi) in [(960.0, 600.0, 1.0), (1280.0, 720.0, 1.0), (1600.0, 900.0, 1.0), (2560.0, 1440.0, 2.0)] {
            let l = Layout::compute(w, h, dpi);
            for (text, stop) in [(false, false), (true, false), (false, true), (true, true)] {
                let b = bar_layout(&l, text, stop);
                let mut rects = vec![l.mic, b.field, b.more];
                rects.extend(b.send);
                rects.extend(b.stop);
                for (i, x) in rects.iter().enumerate() {
                    assert!(x.x >= l.capsule.x && x.right() <= l.capsule.right() + 0.5, "{w}x{h}: {x:?} leaves the bar");
                    for y in &rects[i + 1..] {
                        assert!(!x.intersects(y), "{w}x{h}: {x:?} overlaps {y:?}");
                    }
                }
                assert!(b.field.w >= 200.0, "{w}x{h}: the field is only {} px", b.field.w);
            }
        }
    }
}
