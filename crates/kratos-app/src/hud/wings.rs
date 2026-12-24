//! The calm wings: "Now" on the left (the task in hand, or what is coming) and
//! "Activity" on the right (what KRATOS did). Only real data, each fact once.
//! Sizes are reference px of a 340 px wide wing.

use super::{centre_says_issue, issue_line, Ctx, Hit, Ink, Painter, Rect, Region, WingOut};
use crate::hud::presence::Row;
use crate::hud::state::local_time_label;
use crate::hud::text::FontFace;
use crate::hud::theme::{rgba, Rgb};
use crate::hud::words::CardText;
use kratos_core::presence::{Issue, IssueSource, Outcome, StepState, TaskView, UpItem, UpKind};
use std::f32::consts::TAU;

const PAD: f32 = 24.0;
/// The previous step, the current one and the next three.
const STEPS_SHOWN: usize = 5;
const HEADING: f32 = 18.0;
const BODY: f32 = 15.0;
const SMALL: f32 = 13.0;
const TINY: f32 = 12.0;

/// The part of a long step list that is drawn: it keeps the current step, and
/// the one before it, on screen.
pub(super) fn step_window(total: usize, current: usize, max: usize) -> (usize, usize) {
    let max = max.max(1);
    if total <= max {
        return (0, total);
    }
    // one step of history, unless there is room for the current one alone
    let start = current.saturating_sub((max - 1).min(1)).min(total - max);
    (start, start + max)
}

/// "in 12 min" for something close, else the clock time.
pub(super) fn when(item: &UpItem, now_unix: i64) -> String {
    let secs = (item.at_unix - now_unix).max(0);
    match item.kind {
        _ if secs == 0 => "now".into(),
        UpKind::Timer if secs < 60 => format!("{secs} s"),
        _ if secs < 3600 => format!("in {} min", (secs + 59) / 60),
        _ => local_time_label(item.at_unix.max(0) as u64 * 1000).chars().take(5).collect(),
    }
}

/// A quiet edge on the hinge side and a corner mark: a hologram, not a panel.
pub(super) fn frame(c: &Ctx, p: &mut Painter, size: [f32; 2], wing: usize) {
    let s = p.s;
    let [tw, th] = size;
    let _ = th;
    let (ox, dir) = if wing == 0 { (8.0 * s, 1.0) } else { (tw - 8.0 * s, -1.0) };
    p.line(ox, 10.0 * s, ox + 22.0 * s * dir, 10.0 * s, 1.2 * s, rgba(c.acc, 0.7));
    p.line(ox, 10.0 * s, ox, 32.0 * s, 1.2 * s, rgba(c.acc, 0.7));
}

/// Wrapped text, at most `lines` lines (the last one ellipsized). Returns the y after it.
fn block(ink: &mut Ink, p: &Painter, text: &str, x: f32, y: f32, w: f32, size: f32, color: [f32; 4], lines: usize) -> f32 {
    let _ = p;
    let st = ink.st(FontFace::Body, size, color);
    let lh = ink.lh(&st);
    let wrapped = ink.wrap(text, &st, w);
    let mut y = y;
    for (i, line) in wrapped.iter().take(lines).enumerate() {
        if i + 1 == lines && wrapped.len() > lines {
            let cut = ink.fit(&format!("{line}…"), &st, w);
            ink.put(&cut, x, y, &st);
        } else {
            ink.put(line, x, y, &st);
        }
        y += lh;
    }
    y
}

fn heading(c: &Ctx, p: &mut Painter, ink: &mut Ink, text: &str, x: f32, y: f32, w: f32) -> f32 {
    let s = p.s;
    let st = ink.st(FontFace::Body, HEADING, rgba(c.text, 1.0));
    ink.put(text, x, y, &st);
    let rule = y + ink.lh(&st) + 6.0 * s;
    p.rule(x, rule, x + w, rule, 0.6 * s, rgba(c.acc, 0.25), 0.0);
    rule + 12.0 * s
}

/// Colour is never the only signal: every state has its own shape.
fn step_mark(c: &Ctx, p: &mut Painter, state: StepState, x: f32, y: f32) {
    let s = p.s;
    match state {
        StepState::Done | StepState::Checked => check(p, x, y, rgba(c.dim, 1.0)),
        StepState::Doing => {
            let pulse = if c.st.motion { 0.75 + 0.25 * (c.t * 4.0).sin() } else { 1.0 };
            p.arc(x, y, 2.0 * s, 4.0 * s, 0.0, TAU, rgba(c.acc, pulse), 4.0 * s);
        }
        StepState::Waiting => p.arc(x, y, 4.0 * s, 1.2 * s, 0.0, TAU, rgba(c.faint, 1.0), 0.0),
        StepState::Unsure => dashed_ring(p, x, y, rgba(c.warn, 1.0)),
        StepState::Failed => cross(p, x, y, rgba(c.alert, 1.0)),
        StepState::NeedsYou => p.diamond(x, y, 10.0 * s, 0.0, rgba(c.warn, 1.0), 3.0 * s),
    }
}

fn check(p: &mut Painter, x: f32, y: f32, color: [f32; 4]) {
    let s = p.s;
    p.line(x - 4.0 * s, y, x - 1.2 * s, y + 3.0 * s, 1.6 * s, color);
    p.line(x - 1.2 * s, y + 3.0 * s, x + 4.5 * s, y - 3.5 * s, 1.6 * s, color);
}

fn cross(p: &mut Painter, x: f32, y: f32, color: [f32; 4]) {
    let s = p.s;
    let r = 3.5 * s;
    p.line(x - r, y - r, x + r, y + r, 1.6 * s, color);
    p.line(x - r, y + r, x + r, y - r, 1.6 * s, color);
}

fn dashed_ring(p: &mut Painter, x: f32, y: f32, color: [f32; 4]) {
    let s = p.s;
    for i in 0..4 {
        let a = i as f32 * TAU / 4.0;
        p.arc(x, y, 4.5 * s, 1.4 * s, a, a + TAU / 7.0, color, 0.0);
    }
}

fn outcome_mark(c: &Ctx, p: &mut Painter, outcome: Outcome, x: f32, y: f32) {
    let s = p.s;
    let colour = rgba(outcome_colour(c, outcome), 1.0);
    match outcome {
        Outcome::Checked => check(p, x, y, colour),
        Outcome::Done => p.arc(x, y, 1.5 * s, 3.0 * s, 0.0, TAU, colour, 0.0),
        Outcome::Unsure => dashed_ring(p, x, y, colour),
        Outcome::Failed => cross(p, x, y, colour),
        Outcome::NeedsYou => p.diamond(x, y, 9.0 * s, 0.0, colour, 0.0),
    }
}

fn outcome_colour(c: &Ctx, outcome: Outcome) -> Rgb {
    match outcome {
        Outcome::Done => c.dim,
        Outcome::Checked => c.good,
        Outcome::Unsure | Outcome::NeedsYou => c.warn,
        Outcome::Failed => c.alert,
    }
}

// ---------------------------------------------------------------- Now ------

pub(super) fn now(c: &Ctx, p: &mut Painter, ink: &mut Ink, size: [f32; 2]) {
    let s = p.s;
    let [tw, th] = size;
    let x = PAD * s;
    let w = tw - 2.0 * x;
    let lh = ink.lh(&ink.st(FontFace::Mono, TINY, [1.0; 4]));
    let foot_h = lh * if c.st.battery.is_some() { 2.0 } else { 1.0 } + 9.0 * s;
    let limit = th - 18.0 * s - foot_h - 12.0 * s;
    let mut y = heading(c, p, ink, "Now", x, 22.0 * s, w);
    let presence = &c.st.presence;
    let mut task = presence.focus(c.st.now);
    // an approval has the floor: one thing to decide at a time
    let quiet = c.st.confirm_pending();
    let mut shown = false;
    if let Some(note) = presence.card.as_ref().filter(|_| !quiet) {
        // with work in hand the card keeps to the upper half
        let room = if task.is_some() { y + (limit - y) * 0.5 } else { limit };
        y = card(c, p, ink, &note.text, x, y, w, room) + 14.0 * s;
        shown = true;
    } else if let Some(receipt) = presence.finished(c.st.now).filter(|_| !quiet) {
        // the receipt says what the finished task's steps would say, and how sure
        y = card(c, p, ink, receipt, x, y, w, limit) + 14.0 * s;
        shown = true;
        task = None;
    }
    let end = match task {
        Some(task) => task_block(c, p, ink, task, x, y, w, limit),
        None if shown && (presence.up_next.is_empty() || y + 80.0 * s > limit) => y - 14.0 * s,
        None => up_next(c, p, ink, x, y, w, limit),
    };
    machine_line(c, p, ink, x, end.min(limit) + 16.0 * s, w);
}

/// A framed note: title, marked lines, how many more, and what to say.
#[allow(clippy::too_many_arguments)]
fn card(c: &Ctx, p: &mut Painter, ink: &mut Ink, text: &CardText, x: f32, y: f32, w: f32, limit: f32) -> f32 {
    let s = p.s;
    let top = y;
    let pad = 12.0 * s;
    let (cx, cw) = (x + pad, w - 2.0 * pad);
    let tone = if text.alarm { c.alert } else { c.text };
    let small = ink.lh(&ink.st(FontFace::Body, SMALL, [1.0; 4]));
    let tiny = ink.lh(&ink.st(FontFace::Body, TINY, [1.0; 4]));
    // what to do about it always keeps its place
    let foot = if text.foot.is_empty() { 0.0 } else { 2.0 * tiny + 4.0 * s };
    let end = limit - pad - foot;
    let mut y = block(ink, p, &text.title, cx, top + pad, cw, BODY, rgba(tone, 1.0), 2) + 6.0 * s;
    let mut left = text.more;
    for (i, line) in text.lines.iter().enumerate() {
        if y + small + tiny > end {
            left += text.lines.len() - i;
            break;
        }
        let indent = if let Some(outcome) = line.outcome {
            outcome_mark(c, p, outcome, cx + 5.0 * s, y + small * 0.5);
            18.0 * s
        } else {
            0.0
        };
        y = block(ink, p, &line.text, cx + indent, y, cw - indent, SMALL, rgba(c.text, 1.0), 2);
        if !line.note.is_empty() {
            let colour = line.outcome.map_or(c.dim, |o| outcome_colour(c, o));
            y = block(ink, p, &line.note, cx + indent, y, cw - indent, TINY, rgba(colour, 1.0), 1);
        }
        y += 5.0 * s;
    }
    if left > 0 && y + tiny <= end {
        let st = ink.st(FontFace::Body, TINY, rgba(c.faint, 1.0));
        ink.put_fmt(format_args!("+{left} more"), cx, y, &st, 0);
        y += tiny + 4.0 * s;
    }
    if !text.foot.is_empty() {
        y = block(ink, p, &text.foot, cx, y, cw, TINY, rgba(c.dim, 1.0), 2);
    }
    let r = Rect::new(x, top, w, y + pad - top);
    p.fill(r, 10.0 * s, rgba(c.text, 0.04));
    p.ring_rect(r, 10.0 * s, 1.0 * s, rgba(if text.alarm { c.alert } else { c.acc }, if text.alarm { 0.8 } else { 0.3 }));
    r.bottom()
}

#[allow(clippy::too_many_arguments)]
fn task_block(c: &Ctx, p: &mut Painter, ink: &mut Ink, task: &TaskView, x: f32, y: f32, w: f32, limit: f32) -> f32 {
    let s = p.s;
    let mut y = y;
    if !task.goal.is_empty() {
        y = block(ink, p, &task.goal, x, y, w, BODY, rgba(c.text, 1.0), 2) + 10.0 * s;
    }
    if let Some(eta) = c.st.presence.eta().filter(|_| !task.state.over()) {
        y = block(ink, p, eta, x, y, w, TINY, rgba(c.dim, 1.0), 1) + 6.0 * s;
    }
    // a long task knows its length; a turn does not
    if task.id >> 63 == 1 {
        let (done, total) = task.progress();
        let st = ink.st(FontFace::Body, TINY, rgba(c.dim, 1.0));
        ink.put_fmt(format_args!("{done} of {total} steps"), x, y, &st, 0);
        y += ink.lh(&st) + 6.0 * s;
    }
    let row = ink.lh(&ink.st(FontFace::Body, SMALL, [1.0; 4]));
    // two text lines per step at most
    let fit = ((limit - y - row) / (row * 2.0 + 6.0 * s)).floor().max(1.0) as usize;
    let (start, end) = step_window(task.steps.len(), task.current().unwrap_or(0), fit.min(STEPS_SHOWN));
    if start > 0 {
        let st = ink.st(FontFace::Body, TINY, rgba(c.faint, 1.0));
        ink.put_fmt(format_args!("{start} earlier"), x + 18.0 * s, y, &st, 0);
        y += ink.lh(&st) + 4.0 * s;
    }
    for step in &task.steps[start..end] {
        if y + row > limit {
            break;
        }
        // the approval card asks; the list does not ask again
        if step.state == StepState::NeedsYou && c.st.confirm_pending() {
            continue;
        }
        step_mark(c, p, step.state, x + 5.0 * s, y + row * 0.5);
        let colour = match step.state {
            StepState::Doing => rgba(c.text, 1.0),
            StepState::NeedsYou => rgba(c.warn, 1.0),
            StepState::Failed => rgba(c.alert, 1.0),
            _ => rgba(c.dim, 1.0),
        };
        y = block(ink, p, &step.label, x + 18.0 * s, y, w - 18.0 * s, SMALL, colour, 2) + 6.0 * s;
    }
    let more = task.steps.len() - end;
    if more > 0 {
        let st = ink.st(FontFace::Body, TINY, rgba(c.faint, 1.0));
        ink.put_fmt(format_args!("+{more} more"), x + 18.0 * s, y, &st, 0);
        y += ink.lh(&st);
    }
    y
}

#[allow(clippy::too_many_arguments)]
fn up_next(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, limit: f32) -> f32 {
    let s = p.s;
    let items = &c.st.presence.up_next;
    if items.is_empty() {
        let y = block(ink, p, "Nothing scheduled.", x, y, w, BODY, rgba(c.text, 1.0), 2) + 6.0 * s;
        return block(ink, p, "Say “remind me at 6 to call back”.", x, y, w, SMALL, rgba(c.dim, 1.0), 2);
    }
    let st = ink.st(FontFace::Body, SMALL, rgba(c.dim, 1.0));
    ink.put("Up next", x, y, &st);
    let mut y = y + ink.lh(&st) + 8.0 * s;
    let now_unix = chrono::Utc::now().timestamp();
    for item in items.iter().take(3) {
        let time = ink.st(FontFace::Mono, TINY, rgba(c.dim, 1.0));
        let body = ink.lh(&ink.st(FontFace::Body, BODY, [1.0; 4]));
        if y + ink.lh(&time) + body > limit {
            break;
        }
        ink.put(&when(item, now_unix), x, y, &time);
        y += ink.lh(&time);
        y = block(ink, p, &item.label, x, y, w, BODY, rgba(c.text, 1.0), 2) + 10.0 * s;
    }
    y
}

/// CPU, memory, disk and battery, from `top` down.
fn machine_line(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, top: f32, w: f32) {
    let s = p.s;
    let t = &c.st.telemetry;
    let st = ink.st(FontFace::Mono, TINY, rgba(c.dim, 1.0));
    p.rule(x, top, x + w, top, 0.6 * s, rgba(c.acc, 0.2), 0.0);
    let y = top + 8.0 * s;
    let cells = [("CPU", t.cpu.value), ("Memory", t.mem.value), ("Disk", t.disk.value)];
    for (i, (name, value)) in cells.into_iter().enumerate() {
        let cx = x + i as f32 * w / 3.0;
        let colour = st.color(rgba(if t.received && value > 0.9 { c.warn } else { c.dim }, 1.0));
        if t.received {
            ink.put_fmt(format_args!("{name} {:.0}%", value * 100.0), cx, y, &colour, 0);
        } else {
            ink.put_fmt(format_args!("{name} —"), cx, y, &colour, 0);
        }
    }
    if let Some(b) = c.st.battery {
        let low = b.percent < 15.0 && !b.charging;
        let colour = st.color(rgba(if low { c.warn } else { c.dim }, 1.0));
        let word = if b.charging { "Charging" } else { "Battery" };
        ink.put_fmt(format_args!("{word} {:.0}%", b.percent), x, y + ink.lh(&st), &colour, 0);
    }
}

// ------------------------------------------------------------ Activity -----

pub(super) fn activity(c: &Ctx, p: &mut Painter, ink: &mut Ink, size: [f32; 2], wo: &mut WingOut) {
    let s = p.s;
    let [tw, th] = size;
    let x = PAD * s;
    let w = tw - 2.0 * x;
    let status = status_lines(c, ink, w);
    let foot_h = status.len() as f32 * ink.lh(&ink.st(FontFace::Body, TINY, [1.0; 4])) + 9.0 * s;
    let limit = th - 18.0 * s - foot_h - 12.0 * s;
    let y = heading(c, p, ink, "Activity", x, 22.0 * s, w);
    let area = Rect::new(x - 8.0 * s, y - 4.0 * s, w + 16.0 * s, (limit - y).max(0.0));
    wo.regions.push(Region::wing(wo.wing, Hit::Feed, area));
    let rows = &c.st.presence.activity;
    if rows.is_empty() {
        let end = block(ink, p, "What KRATOS does will show here.", x, y, w, BODY, rgba(c.dim, 1.0), 2);
        status_foot(c, p, ink, &status, x, end + 16.0 * s, w);
        return;
    }
    p.clip(Some(area));
    ink.set_clip(Some(area));
    let skip = (c.st.feed_scroll.max(0.0).round() as usize).min(rows.len() - 1);
    let mut y = y;
    for (i, row) in rows.iter().enumerate().skip(skip) {
        if y >= area.bottom() - ink.lh(&ink.st(FontFace::Body, SMALL, [1.0; 4])) {
            break;
        }
        // the approval card is the one place that asks
        if i < 3 && row.item.outcome == Outcome::NeedsYou && c.st.confirm_pending() {
            continue;
        }
        y = activity_row(c, p, ink, row, i == 0, x, y, w) + 12.0 * s;
    }
    p.clip(None);
    ink.set_clip(None);
    status_foot(c, p, ink, &status, x, y.min(limit) + 4.0 * s, w);
}

#[allow(clippy::too_many_arguments)]
fn activity_row(c: &Ctx, p: &mut Painter, ink: &mut Ink, row: &Row, newest: bool, x: f32, y: f32, w: f32) -> f32 {
    let s = p.s;
    let item = &row.item;
    let time = ink.st(FontFace::Mono, TINY, rgba(c.faint, 1.0));
    let label = local_time_label(item.at_unix_ms);
    ink.put(label.get(..5).unwrap_or(""), x, y + 1.0 * s, &time);
    let tx = x + 46.0 * s;
    let tw = w - 46.0 * s;
    let mut y = if row.count > 1 {
        let text = format!("{} ({} times)", item.sentence, row.count);
        block(ink, p, &text, tx, y, tw, SMALL, rgba(c.text, 1.0), 2)
    } else {
        block(ink, p, &item.sentence, tx, y, tw, SMALL, rgba(c.text, 1.0), 2)
    };
    // a plain notice has nothing to claim; a result says how sure it is
    if item.outcome != Outcome::Done || !item.asked.is_empty() {
        let colour = rgba(outcome_colour(c, item.outcome), 1.0);
        let st = ink.st(FontFace::Body, TINY, colour);
        let my = y + ink.lh(&st) * 0.5;
        outcome_mark(c, p, item.outcome, tx + 4.0 * s, my);
        ink.put(item.outcome.word(), tx + 14.0 * s, y, &st);
        y += ink.lh(&st);
    }
    if newest && !item.asked.is_empty() {
        let st = ink.st(FontFace::Body, TINY, rgba(c.faint, 1.0));
        let line = ink.fit(&format!("You asked: {}", item.asked), &st, tw);
        ink.put(&line, tx, y, &st);
        y += ink.lh(&st);
    }
    y
}

/// What is wrong, most urgent first; or that all is well.
fn status_lines(c: &Ctx, ink: &mut Ink, w: f32) -> Vec<(String, Rgb)> {
    let st = ink.st(FontFace::Body, TINY, rgba(c.dim, 1.0));
    let issues = &c.st.presence.issues;
    let mut lines: Vec<(String, Rgb)> = Vec::new();
    let said = usize::from(centre_says_issue(c.st));
    for issue in issues.iter().skip(said).take(2) {
        for line in ink.wrap(&issue_line(issue), &st, w).iter().take(2) {
            lines.push((line.clone(), c.warn));
        }
    }
    if lines.is_empty() && issues.is_empty() {
        lines.push((ready_line(c.st.voice_active, &c.st.voice_route, issues).into(), c.dim));
    }
    lines
}

fn status_foot(c: &Ctx, p: &mut Painter, ink: &mut Ink, lines: &[(String, Rgb)], x: f32, top: f32, w: f32) {
    if lines.is_empty() {
        return;
    }
    let s = p.s;
    let st = ink.st(FontFace::Body, TINY, rgba(c.dim, 1.0));
    let lh = ink.lh(&st);
    p.rule(x, top, x + w, top, 0.6 * s, rgba(c.acc, 0.2), 0.0);
    for (i, (line, colour)) in lines.iter().enumerate() {
        ink.put(line, x, top + 8.0 * s + i as f32 * lh, &st.color(rgba(*colour, 1.0)));
    }
}

fn ready_line(voice_active: bool, route: &str, issues: &[Issue]) -> &'static str {
    let voice_off = !voice_active && (route.is_empty() || route.starts_with("unavailable") || route.starts_with("off"));
    let brain_fine = !issues.iter().any(|i| i.source() == IssueSource::Brain);
    match (voice_off, brain_fine) {
        (false, true) => "Voice ready · Brain ready",
        (true, true) => "Voice off · Brain ready",
        (false, false) => "Voice ready",
        (true, false) => "Voice off",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_step_list_keeps_the_current_step_on_screen() {
        for (total, current, max) in [(3, 0, 5), (40, 0, 5), (40, 20, 5), (40, 39, 5), (40, 20, 1), (0, 0, 4)] {
            let (start, end) = step_window(total, current, max);
            assert!(end <= total && end - start <= max.max(1));
            assert!(total == 0 || (start..end).contains(&current), "{total} {current} {max}: {start}..{end}");
        }
    }

    #[test]
    fn upcoming_times_read_like_a_person_says_them() {
        let item = |kind, at_unix| UpItem { kind, label: "Tea".into(), at_unix };
        assert_eq!(when(&item(UpKind::Timer, 1_030), 1_000), "30 s");
        assert_eq!(when(&item(UpKind::Timer, 1_700), 1_000), "in 12 min");
        assert_eq!(when(&item(UpKind::Reminder, 999), 1_000), "now");
        assert_eq!(when(&item(UpKind::Meeting, 90_000), 1_000).len(), 5);
    }
}
