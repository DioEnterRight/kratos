//! Settings › LEARNED: a Liquid Glass sheet over SETTINGS (dimmed backdrop,
//! refracting dark pane, specular streak, corner brackets) listing what KRATOS
//! learned by itself: one row per lesson (subject chip, the lesson, use
//! count), an edit line for the selected one, and SAVE · DELETE · CLEAR ALL.
//! Model: [`crate::hud::learned`].

use super::super::learned::{LearnHit, LESSON_CHARS, PAGE_ROWS};
use super::super::settings::SettingsHit;
use super::settings_view::button;
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;
use std::f32::consts::PI;

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.learned.appear.value.clamp(0.0, 1.0)
}

fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (860.0 * k).min(l.width - 60.0 * k);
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

fn hit(h: LearnHit) -> SettingsHit {
    SettingsHit::Learned(h)
}

fn hovered(c: &Ctx, h: LearnHit) -> f32 {
    let id = Hit::Settings(hit(h));
    if c.st.hover == Some(id) {
        c.hover(id).min(1.0)
    } else {
        0.0
    }
}

fn region(out: &mut BuildOutput, h: LearnHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Settings(hit(h)), r));
}

/// The SETTINGS button that opens this sheet (drawn by the settings sheet).
pub(super) fn open_button(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, a: f32) {
    let n = c.st.settings.learned.items.len();
    let text = if n == 0 { "LEARNED ›".to_string() } else { format!("LEARNED · {n} ›") };
    button(c, p, ink, out, r, &text, hit(LearnHit::Open), false, a);
}

/// Draw the sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.learned;
    let k = c.l.k;
    let t = if c.st.motion { c.st.now as f32 } else { 0.0 };
    let s = sheet_rect(c);
    // modal over SETTINGS: dim and take every click
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.4 * a));
    region(out, LearnHit::Sheet, full);
    p.shade(s.cx(), s.bottom(), s.w * 0.42, 0.18, rgba([0.0; 3], 0.4 * a));
    p.fill_vgrad(s, 32.0 * k, rgba(mix(c.acc, [0.0; 3], 0.88), 0.4 * a), rgba([0.0; 3], 0.6 * a));
    p.brackets(s.inset(-5.0 * k), 24.0 * k, 1.5 * k, rgba(c.acc, 0.85 * a), 5.0 * k);
    p.streak(s.x + 46.0 * k, s.y + 1.5 * k, s.right() - 46.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.3 * a), 6.0 * k);

    let pad = 28.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    // header
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.6).glow(0.5);
    let tw = ink.put("LEARNED", x0, s.y + 18.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let line = ink.fit("What KRATOS taught itself · app paths and how to talk to people · local only", &sub, inner - tw - 70.0 * k);
    ink.put(&line, x0 + tw + 16.0 * k, s.y + 23.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 15.0 * k, 26.0 * k, 26.0 * k);
    let chv = hovered(c, LearnHit::Close);
    let ccol = mix(c.dim, c.alert, chv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, LearnHit::Close, close);
    let ry = s.y + 54.0 * k;
    p.rule(x0, ry, x0 + inner, ry, 0.8 * k, rgba(c.acc, 0.35 * a), 3.0 * k);

    // list
    let memory_off = c.st.settings.memory.mode_index() == 2;
    let row_h = 38.0 * k;
    let list_top = ry + 14.0 * k;
    let rows = sheet.visible();
    if rows.is_empty() {
        let est = ink.st(FontFace::Body, 12.5, rgba(c.faint, a));
        let msg = if memory_off {
            "Memory is off, so nothing is learned. Turn it on in MEMORY to let KRATOS keep lessons."
        } else {
            "Nothing learned yet. As KRATOS works it keeps how it reached things in apps and how to talk to people."
        };
        let lines = ink.wrap(msg, &est, inner);
        let mut y = list_top + 8.0 * k;
        for l in lines.iter() {
            ink.put(l, x0, y, &est);
            y += ink.lh(&est) + 2.0 * k;
        }
    }
    for (i, e) in rows.iter().enumerate() {
        let r = Rect::new(x0, list_top + i as f32 * row_h, inner, row_h - 4.0 * k);
        let on = sheet.selected == Some(e.id);
        let hv = hovered(c, LearnHit::Row(i as u8));
        if on {
            p.fill(r, 10.0 * k, rgba(c.acc, 0.16 * a));
            p.glow(r.cx(), r.cy(), r.w * 0.3, rgba(c.acc, 0.08 * a));
        } else if hv > 0.02 {
            p.fill(r, 10.0 * k, rgba(c.acc, 0.07 * hv * a));
        }
        p.ring_rect(
            r,
            10.0 * k,
            if on { 1.2 } else { 0.7 } * k,
            rgba(mix(c.faint, c.acc, if on { 0.8 } else { 0.3 + 0.4 * hv }), (if on { 0.9 } else { 0.5 }) * a),
        );
        let sst = ink.st(FontFace::Mono, 9.5, rgba(mix(c.acc, WHITE, 0.5), a)).tracking(0.1);
        let subject = ink.fit(&e.subject, &sst, 150.0 * k);
        ink.put(&subject, r.x + 14.0 * k, r.cy() - ink.lh(&sst) * 0.5, &sst);
        let meta = format!("used {} · {}", e.uses, e.source);
        let mst = ink.st(FontFace::Mono, 9.0, rgba(c.faint, a));
        let mw = ink.measure(&meta, &mst)[0];
        ink.put(&meta, r.right() - 14.0 * k - mw, r.cy() - ink.lh(&mst) * 0.5, &mst);
        let lst = ink.st(FontFace::Body, 12.5, rgba(c.text, a));
        let lx = r.x + 14.0 * k + 160.0 * k;
        let lesson = ink.fit(&e.lesson, &lst, (r.right() - lx - mw - 28.0 * k).max(40.0 * k));
        ink.put(&lesson, lx, r.cy() - ink.lh(&lst) * 0.5, &lst);
        region(out, LearnHit::Row(i as u8), r);
    }
    // pager
    let py = list_top + PAGE_ROWS as f32 * row_h + 2.0 * k;
    let pst = ink.st(FontFace::Mono, 9.5, rgba(c.dim, a));
    let pager =
        format!("{} / {}  ·  {} lesson{}", sheet.page + 1, sheet.pages(), sheet.items.len(), if sheet.items.len() == 1 { "" } else { "s" });
    let next = Rect::new(x0 + inner - 70.0 * k, py, 70.0 * k, 24.0 * k);
    let prev = Rect::new(next.x - 8.0 * k - 70.0 * k, py, 70.0 * k, 24.0 * k);
    button(c, p, ink, out, prev, "PREV", hit(LearnHit::Page(false)), false, a);
    button(c, p, ink, out, next, "NEXT", hit(LearnHit::Page(true)), false, a);
    ink.put_right(&pager, prev.x - 14.0 * k, py + 5.0 * k, &pst);

    // edit line
    let ey = py + 36.0 * k;
    let label = ink.st(FontFace::Display, 8.5, rgba(c.dim, 0.95 * a)).tracking(0.2);
    ink.put("EDIT LESSON", x0, ey, &label);
    let count = format!("{} / {LESSON_CHARS}", sheet.text.chars().count());
    let cst = ink.st(FontFace::Mono, 9.5, rgba(c.dim, a));
    ink.put_right(&count, x0 + inner, ey, &cst);
    let field = Rect::new(x0, ey + ink.lh(&label) + 4.0 * k, inner, 28.0 * k);
    let can_edit = sheet.selected.is_some();
    let fhv = hovered(c, LearnHit::Field);
    let focused = sheet.focus && can_edit;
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
    let est = ink.st(FontFace::Body, 13.0, rgba(if can_edit { c.text } else { c.faint }, a));
    let shown = if can_edit { sheet.text.clone() } else { "Select a lesson above to edit it".to_string() };
    let fitted = ink.fit(&shown, &est, field.w - 20.0 * k);
    let ty = field.bottom() - ink.lh(&est) - 4.0 * k;
    let qw = ink.put(&fitted, field.x + 8.0 * k, ty, &est)[0];
    if focused {
        let on = if c.st.motion { 0.55 + 0.45 * (t * PI * 1.7).cos().abs() } else { 1.0 };
        p.fill(Rect::new(field.x + 8.0 * k + qw + 2.0 * k, ty + 2.0 * k, 2.0 * k, ink.lh(&est) * 0.76), 1.0 * k, rgba(c.acc2, on * a));
    }
    region(out, LearnHit::Field, field);

    // footer
    let fy = s.bottom() - 58.0 * k + 8.0 * k;
    p.rule(x0, fy, x0 + inner, fy, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let by = fy + 12.0 * k;
    let save = Rect::new(x0 + inner - 130.0 * k, by, 130.0 * k, 30.0 * k);
    button(c, p, ink, out, save, "SAVE", hit(LearnHit::Save), can_edit && sheet.dirty(), a);
    let del = Rect::new(save.x - 10.0 * k - 110.0 * k, by + 3.0 * k, 110.0 * k, 24.0 * k);
    button(c, p, ink, out, del, "DELETE", hit(LearnHit::Delete), false, a);
    let clear = Rect::new(del.x - 10.0 * k - 130.0 * k, by + 3.0 * k, 130.0 * k, 24.0 * k);
    button(c, p, ink, out, clear, if sheet.clear_armed { "SURE? CLEAR" } else { "CLEAR ALL" }, hit(LearnHit::Clear), sheet.clear_armed, a);
    let (status, ok) = match &sheet.status {
        Some((m, ok)) => (m.clone(), *ok),
        None if memory_off => ("Memory is off: nothing is saved or offered to tasks".to_string(), false),
        None => ("Up/Down choose · Enter save · Delete remove · Esc close · lessons stay on this PC".to_string(), true),
    };
    let sst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&status, &sst, clear.x - x0 - 14.0 * k);
    ink.put(&fitted, x0, save.cy() - ink.lh(&sst) * 0.5, &sst);
}
