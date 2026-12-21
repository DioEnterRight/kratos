//! The MEMORY sheet: a Liquid Glass modal over the HUD (dimmed backdrop,
//! refracting pane, specular streak, corner brackets) with a neural-core
//! glyph, the three-way mode selector with its one-line explanation and the
//! "operational data stays on disk" note, telemetry counts, an underline
//! search field, the memory viewer (pin diamonds, kind tags, delete with a
//! second-click confirm, paging) and the FORGET EVERYTHING hold capsule whose
//! rim fills as it is held. Model: [`crate::hud::memory`].

use super::super::memory::{MemHit, PAGE_ROWS};
use super::super::settings::SettingsHit;
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;
use kratos_core::memview::{MEMORY_MODE_HINTS, MEMORY_MODE_LABELS, OPERATIONAL_NOTE};
use std::f32::consts::{PI, TAU};

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.memory.appear.value.clamp(0.0, 1.0)
}

fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (860.0 * k).min(l.width - 60.0 * k);
    let top = 40.0 * k;
    let bottom = l.capsule.y - 14.0 * k;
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
        shape: [glass_kind::CAPSULE, 34.0 * k, 8.0 * k, 1.0],
        tint: rgba(mix(c.acc, [0.0; 3], 0.88), 0.95 * a),
        rim: [1.8 * k, 1.15 * a, super::rim_angle(c), 2.6 * k],
    });
}

fn hover(c: &Ctx, hit: MemHit) -> f32 {
    let h = Hit::Settings(SettingsHit::Memory(hit));
    if c.st.hover == Some(h) {
        c.hover(h).min(1.0)
    } else {
        0.0
    }
}

fn region(out: &mut BuildOutput, hit: MemHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Settings(SettingsHit::Memory(hit)), r));
}

/// Neural core glyph: three orbit rings around a lit nucleus.
fn neural_core(p: &mut Painter, cx: f32, cy: f32, r: f32, t: f32, color: [f32; 4], k: f32) {
    p.glow(cx, cy, r * 1.2, [color[0], color[1], color[2], color[3] * 0.25]);
    for i in 0..3 {
        let a0 = t * (0.6 + 0.25 * i as f32) + i as f32 * TAU / 3.0;
        p.arc(cx, cy, r * (0.55 + 0.22 * i as f32), 1.1 * k, a0, a0 + PI * 1.2, color, 2.0 * k);
    }
    p.fill(Rect::centered(cx, cy, r * 0.42, r * 0.42), r, color);
}

/// A capsule button.
fn capsule_button(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, text: &str, hit: MemHit, col: [f32; 3], a: f32) {
    let k = c.l.k;
    let hv = hover(c, hit);
    p.fill(r, r.h * 0.5, rgba(col, (0.1 + 0.16 * hv) * a));
    p.ring_rect(r, r.h * 0.5, (0.9 + 0.4 * hv) * k, rgba(mix(col, WHITE, 0.3), (0.65 + 0.3 * hv) * a));
    if hv > 0.05 {
        p.glow(r.cx(), r.cy(), r.w * 0.35, rgba(col, 0.16 * hv * a));
    }
    let st = ink.st(FontFace::Display, 8.5, rgba(mix(col, WHITE, 0.7), a)).tracking(0.24);
    let fitted = ink.fit(text, &st, r.w - 8.0 * k);
    ink.put_center(&fitted, r.cx(), r.cy() - ink.lh(&st) * 0.5, &st);
    region(out, hit, r);
}

/// Draw the sheet (no-op while hidden).
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.memory;
    let view = &sheet.view;
    let k = c.l.k;
    let t = if c.st.motion { c.st.now as f32 } else { 0.0 };
    let s = sheet_rect(c);
    // modal: dim the HUD and take every click
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.42 * a));
    region(out, MemHit::Sheet, full);
    p.shade(s.cx(), s.bottom(), s.w * 0.42, 0.18, rgba([0.0; 3], 0.4 * a));
    p.fill_vgrad(s, 34.0 * k, rgba(mix(c.acc, [0.0; 3], 0.88), 0.4 * a), rgba([0.0; 3], 0.6 * a));
    p.brackets(s.inset(-5.0 * k), 24.0 * k, 1.5 * k, rgba(c.acc, 0.85 * a), 5.0 * k);
    p.streak(s.x + 46.0 * k, s.y + 1.5 * k, s.right() - 46.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.3 * a), 6.0 * k);

    let pad = 30.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    let mode = sheet.mode_index();
    let mode_c = match mode {
        0 => c.acc,
        1 => c.acc2,
        _ => c.faint,
    };

    // header: core glyph, title, live chip, close
    neural_core(p, x0 + 12.0 * k, s.y + 30.0 * k, 13.0 * k, t, rgba(mix(mode_c, WHITE, 0.3), a), k);
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.6).glow(0.5);
    let tw = ink.put("MEMORY", x0 + 36.0 * k, s.y + 18.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let line = ink.fit("Cerebro · what KRATOS knows about you, on this PC only", &sub, inner - tw - 150.0 * k);
    ink.put(&line, x0 + 36.0 * k + tw + 16.0 * k, s.y + 23.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 15.0 * k, 26.0 * k, 26.0 * k);
    let chv = hover(c, MemHit::Close);
    let ccol = mix(c.dim, c.alert, chv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, MemHit::Close, close);
    let chip = ["MEM · LTM", "MEM · STM", "MEM · OFF"][mode];
    let cst = ink.st(FontFace::Mono, 9.0, rgba(mix(mode_c, WHITE, 0.5), a)).tracking(0.2);
    let cw = ink.measure(chip, &cst)[0] + 18.0 * k;
    let chip_r = Rect::new(close.x - 12.0 * k - cw, s.y + 18.0 * k, cw, 20.0 * k);
    p.fill(chip_r, chip_r.h * 0.5, rgba(mode_c, 0.16 * a));
    p.ring_rect(chip_r, chip_r.h * 0.5, 0.8 * k, rgba(mode_c, 0.7 * a));
    ink.put_center(chip, chip_r.cx(), chip_r.cy() - ink.lh(&cst) * 0.5, &cst);
    let ry = s.y + 54.0 * k;
    p.rule(x0, ry, x0 + inner, ry, 0.8 * k, rgba(c.acc, 0.35 * a), 3.0 * k);

    // mode selector: three glass pills, the explanation and the operational note
    let mut y = ry + 14.0 * k;
    let seg_h = 30.0 * k;
    let gap = 8.0 * k;
    let sw = (inner - 2.0 * gap) / 3.0;
    for (i, name) in MEMORY_MODE_LABELS.iter().enumerate() {
        let r = Rect::new(x0 + i as f32 * (sw + gap), y, sw, seg_h);
        let hit = MemHit::Mode(i as u8);
        let hv = hover(c, hit);
        let on = i == mode;
        let col = [c.acc, c.acc2, c.faint][i];
        if on {
            p.fill(r, seg_h * 0.5, rgba(col, 0.24 * a));
            p.glow(r.cx(), r.cy(), r.w * 0.32, rgba(col, 0.18 * a));
            p.streak(r.x + seg_h * 0.5, r.y + 1.2 * k, r.right() - seg_h * 0.5, r.y + 1.2 * k, 0.8 * k, rgba(WHITE, 0.35 * a), 3.0 * k);
        } else if hv > 0.02 {
            p.fill(r, seg_h * 0.5, rgba(col, 0.08 * hv * a));
        }
        let ring = if on { mix(col, WHITE, 0.3) } else { mix(c.faint, col, 0.3 + 0.5 * hv) };
        p.ring_rect(r, seg_h * 0.5, if on { 1.3 } else { 0.8 } * k, rgba(ring, (if on { 0.95 } else { 0.55 }) * a));
        let st = ink.st(FontFace::Display, 10.0, rgba(if on { mix(col, WHITE, 0.75) } else { c.text }, a)).tracking(0.24);
        ink.put_center(name, r.cx(), r.cy() - ink.lh(&st) * 0.5, &st);
        region(out, hit, r);
    }
    y += seg_h + 8.0 * k;
    let hst = ink.st(FontFace::Body, 12.0, rgba(mix(mode_c, WHITE, 0.55), a));
    let fitted = ink.fit(MEMORY_MODE_HINTS[mode], &hst, inner);
    ink.put(&fitted, x0, y, &hst);
    y += ink.lh(&hst) + 2.0 * k;
    let nst = ink.st(FontFace::Body, 10.5, rgba(c.faint, a));
    let fitted = ink.fit(OPERATIONAL_NOTE, &nst, inner);
    ink.put(&fitted, x0, y, &nst);
    y += ink.lh(&nst) + 10.0 * k;

    // telemetry counts
    let counts: [(&str, String); 5] = [
        ("MEMORIES", view.memories.to_string()),
        ("PINNED", view.pinned.to_string()),
        ("TURNS", view.turns.to_string()),
        ("ON DISK", view.disk_memories.to_string()),
        ("REMINDERS", view.reminders_open.to_string()),
    ];
    let cwid = inner / counts.len() as f32;
    for (i, (label, value)) in counts.iter().enumerate() {
        let cx = x0 + cwid * i as f32;
        let vst = ink.st(FontFace::Display, 16.0, rgba(mix(c.acc, WHITE, 0.6), a)).glow(0.3);
        ink.put(value, cx, y, &vst);
        let lst = ink.st(FontFace::Mono, 8.0, rgba(c.dim, a)).tracking(0.22);
        ink.put(label, cx, y + ink.lh(&vst), &lst);
        if i > 0 {
            p.line(cx - 10.0 * k, y + 2.0 * k, cx - 10.0 * k, y + 30.0 * k, 0.7 * k, rgba(c.acc, 0.25 * a));
        }
    }
    y += 40.0 * k;

    // search field
    let field = Rect::new(x0, y, inner * 0.6, 26.0 * k);
    let focused = sheet.search_focus;
    let fhv = hover(c, MemHit::Search);
    let line_c = if focused { c.acc2 } else { mix(c.faint, c.acc, 0.35 + 0.4 * fhv) };
    if focused {
        p.fill_vgrad(field, 6.0 * k, rgba(c.acc, 0.0), rgba(c.acc, 0.09 * a));
    }
    p.rule(
        field.x,
        field.bottom(),
        field.right(),
        field.bottom(),
        if focused { 1.3 } else { 0.8 } * k,
        rgba(line_c, 0.85 * a),
        if focused { 5.0 * k } else { 0.0 },
    );
    p.diamond(field.x, field.bottom(), 4.0 * k, 0.0, rgba(line_c, 0.9 * a), 0.0);
    let qst = ink.st(FontFace::Body, 13.0, rgba(if sheet.query.is_empty() { c.faint } else { c.text }, a));
    let shown = if sheet.query.is_empty() && !focused { "Search memories · Enter".to_string() } else { sheet.query.clone() };
    let fitted = ink.fit(&shown, &qst, field.w - 16.0 * k);
    let ty = field.bottom() - ink.lh(&qst) - 4.0 * k;
    let qw = ink.put(&fitted, field.x + 8.0 * k, ty, &qst)[0];
    if focused {
        let on = if c.st.motion { 0.55 + 0.45 * (t * PI * 1.7).cos().abs() } else { 1.0 };
        let cx = if sheet.query.is_empty() { field.x + 8.0 * k } else { field.x + 8.0 * k + qw + 2.0 * k };
        p.fill(Rect::new(cx, ty + 2.0 * k, 2.0 * k, ink.lh(&qst) * 0.76), 1.0 * k, rgba(c.acc2, on * a));
    }
    region(out, MemHit::Search, field);
    // pager
    let pages = sheet.pages();
    let pst = ink.st(FontFace::Mono, 9.5, rgba(c.dim, a));
    let pager = format!("{} / {}", sheet.page + 1, pages);
    let next = Rect::new(x0 + inner - 26.0 * k, y, 26.0 * k, 26.0 * k);
    let prev = Rect::new(next.x - 80.0 * k, y, 26.0 * k, 26.0 * k);
    for (r, hit, flip) in [(prev, MemHit::Page(false), true), (next, MemHit::Page(true), false)] {
        let hv = hover(c, hit);
        p.ring(
            r.cx(),
            r.cy(),
            r.w * 0.42,
            (0.9 + 0.5 * hv) * k,
            rgba(mix(c.faint, c.acc, 0.4 + 0.6 * hv), a),
            if hv > 0.05 { 3.0 * k } else { 0.0 },
        );
        let cw = if flip { -6.0 * k } else { 6.0 * k };
        p.chevron(Rect::centered(r.cx(), r.cy(), cw, 10.0 * k), 1.3 * k, rgba(mix(c.acc, WHITE, 0.3), a));
        region(out, hit, r);
    }
    ink.put_center(&pager, (prev.right() + next.x) * 0.5, y + 13.0 * k - ink.lh(&pst) * 0.5, &pst);
    y = field.bottom() + 12.0 * k;

    // the viewer
    let foot = s.bottom() - 58.0 * k;
    let row_h = ((foot - y - 6.0 * k) / PAGE_ROWS as f32).clamp(22.0 * k, 34.0 * k);
    let rows = sheet.rows();
    if rows.is_empty() {
        let est = ink.st(FontFace::Body, 13.0, rgba(c.dim, a));
        let empty = match (mode, view.query.is_empty()) {
            (2, _) => "Memory is off. Nothing is stored or recalled.",
            (_, false) => "No memory matches that search.",
            (1, true) => "Nothing learned this session yet.",
            _ => "Nothing learned yet. Tell KRATOS about yourself, or say \"remember that …\".",
        };
        ink.put_center(empty, s.cx(), y + row_h * 2.0, &est);
    }
    for (i, m) in rows.iter().enumerate() {
        let r = Rect::new(x0, y + i as f32 * row_h, inner, row_h - 4.0 * k);
        if i % 2 == 0 {
            p.fill(r, 8.0 * k, rgba(c.acc, 0.035 * a));
        }
        // pin diamond
        let pin_hit = MemHit::Pin(m.id);
        let phv = hover(c, pin_hit);
        let pin_c = if m.pinned { c.acc2 } else { mix(c.faint, c.acc, 0.3 + 0.5 * phv) };
        let px = r.x + 14.0 * k;
        if m.pinned {
            p.glow(px, r.cy(), 9.0 * k, rgba(c.acc2, 0.28 * a));
        }
        p.diamond(
            px,
            r.cy(),
            (5.5 + 1.0 * phv) * k,
            if m.pinned { 0.0 } else { 1.0 * k },
            rgba(pin_c, a),
            if m.pinned { 2.0 * k } else { 0.0 },
        );
        region(out, pin_hit, Rect::centered(px, r.cy(), 24.0 * k, r.h));
        // kind tag
        let kst = ink.st(FontFace::Mono, 8.0, rgba(mix(c.acc, WHITE, 0.3), 0.85 * a)).tracking(0.16);
        let kind = m.kind.to_uppercase();
        let kw = ink.measure(&kind, &kst)[0] + 12.0 * k;
        let kr = Rect::new(r.x + 30.0 * k, r.cy() - 8.0 * k, kw, 16.0 * k);
        p.ring_rect(kr, 8.0 * k, 0.7 * k, rgba(c.acc, 0.45 * a));
        ink.put_center(&kind, kr.cx(), kr.cy() - ink.lh(&kst) * 0.5, &kst);
        // content
        let del_w = 72.0 * k;
        let tst = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
        let tx = kr.right() + 10.0 * k;
        let fitted = ink.fit(&m.content, &tst, (r.right() - del_w - 12.0 * k - tx).max(10.0));
        ink.put(&fitted, tx, r.cy() - ink.lh(&tst) * 0.5, &tst);
        // delete (second click confirms)
        let armed = sheet.armed_delete == Some(m.id);
        let dr = Rect::new(r.right() - del_w, r.cy() - 10.0 * k, del_w, 20.0 * k);
        capsule_button(
            c,
            p,
            ink,
            out,
            dr,
            if armed { "DELETE?" } else { "FORGET" },
            MemHit::Delete(m.id),
            if armed { c.alert } else { mix(c.acc, c.faint, 0.45) },
            a,
        );
    }

    // footer: message and the FORGET EVERYTHING hold capsule
    p.rule(x0, foot, x0 + inner, foot, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let wipe = Rect::new(x0 + inner - 230.0 * k, foot + 12.0 * k, 230.0 * k, 32.0 * k);
    let progress = sheet.hold_progress(c.st.now);
    let enabled = mode != 2;
    let whv = if enabled { hover(c, MemHit::Wipe) } else { 0.0 };
    let wcol = c.alert;
    p.fill(wipe, wipe.h * 0.5, rgba(wcol, (0.12 + 0.14 * whv + 0.3 * progress) * if enabled { 1.0 } else { 0.4 } * a));
    p.ring_rect(
        wipe,
        wipe.h * 0.5,
        (1.0 + 0.4 * whv) * k,
        rgba(mix(wcol, WHITE, 0.3), (0.55 + 0.3 * whv) * if enabled { 1.0 } else { 0.4 } * a),
    );
    if progress > 0.0 {
        // fill sweeps left to right while held
        let fill = Rect::new(wipe.x, wipe.y, wipe.w * progress, wipe.h);
        p.fill(fill, wipe.h * 0.5, rgba(wcol, 0.35 * a));
        p.glow(fill.right(), wipe.cy(), wipe.h, rgba(wcol, 0.3 * a));
    }
    let wst = ink.st(FontFace::Display, 10.0, rgba(mix(wcol, WHITE, 0.7), if enabled { a } else { 0.5 * a })).tracking(0.3);
    let wlabel = if progress > 0.0 { "KEEP HOLDING…" } else { "HOLD · FORGET EVERYTHING" };
    ink.put_center(wlabel, wipe.cx(), wipe.cy() - ink.lh(&wst) * 0.5, &wst);
    if enabled {
        region(out, MemHit::Wipe, wipe);
    }
    let (msg, ok) = if sheet.busy {
        ("Working…".to_string(), true)
    } else if view.message.is_empty() {
        let scope = if mode == 1 { "this session's memories (RAM)" } else { "every memory and the conversation log" };
        (format!("Forget everything wipes {scope}; reminders stay. Pin = always in KRATOS's prompt."), true)
    } else {
        (view.message.clone(), view.ok)
    };
    let mst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&msg, &mst, inner - wipe.w - 20.0 * k);
    ink.put(&fitted, x0, wipe.cy() - ink.lh(&mst) * 0.5, &mst);
}
