//! Settings › ROUTINES & ALERTS: a Liquid Glass sheet over SETTINGS (dimmed
//! backdrop, refracting pane, specular streak, corner brackets). Left: the
//! alerts master switch, spoken alerts, KRATOS do-not-disturb and one glass
//! switch per alert type with quiet hours and the heartbeat period. Right:
//! the stored routines as telemetry rows (trigger chip, steps, next run) with
//! RUN · PAUSE/RESUME · DELETE. Model: [`crate::hud::routines`].

use super::super::routines::{RoutinesHit, MAX_ROWS};
use super::super::settings::SettingsHit;
use super::settings_view::{button, toggle};
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;

fn alpha(c: &Ctx) -> f32 {
    c.st.settings.routines.appear.value.clamp(0.0, 1.0)
}

fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (980.0 * k).min(l.width - 60.0 * k);
    let top = 46.0 * k;
    let bottom = l.capsule.y - 18.0 * k;
    let h = (540.0 * k).min(bottom - top).max(300.0 * k.min(1.0));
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

fn hit(h: RoutinesHit) -> SettingsHit {
    SettingsHit::Routines(h)
}

fn region(out: &mut BuildOutput, h: RoutinesHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Settings(hit(h)), r));
}

/// The SETTINGS button that opens this sheet (drawn by the settings sheet).
pub(super) fn open_button(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, a: f32) {
    button(c, p, ink, out, r, "ROUTINES & ALERTS ›", hit(RoutinesHit::Open), false, a);
}

fn switch_row(
    c: &Ctx,
    p: &mut Painter,
    ink: &mut Ink,
    out: &mut BuildOutput,
    x: f32,
    y: f32,
    w: f32,
    on: bool,
    h: RoutinesHit,
    text: &str,
    a: f32,
) -> f32 {
    let k = c.l.k;
    let r = toggle(c, p, out, x, y, on, hit(h), a);
    let st = ink.st(FontFace::Body, 12.0, rgba(if on { c.text } else { c.dim }, a));
    let fitted = ink.fit(text, &st, (x + w - r.right() - 10.0 * k).max(0.0));
    ink.put(&fitted, r.right() + 10.0 * k, r.cy() - ink.lh(&st) * 0.5, &st);
    r.bottom() + 8.0 * k
}

/// Draw the sheet.
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let sheet = &c.st.settings.routines;
    let view = &sheet.view;
    let k = c.l.k;
    let s = sheet_rect(c);
    // modal over SETTINGS: dim and take every click
    let full = Rect::new(0.0, 0.0, c.l.width, c.l.height);
    p.fill(full, 0.0, rgba([0.0; 3], 0.36 * a));
    region(out, RoutinesHit::Sheet, full);
    p.shade(s.cx(), s.bottom(), s.w * 0.42, 0.18, rgba([0.0; 3], 0.4 * a));
    p.fill_vgrad(s, 32.0 * k, rgba(mix(c.acc, [0.0; 3], 0.88), 0.4 * a), rgba([0.0; 3], 0.6 * a));
    p.brackets(s.inset(-5.0 * k), 24.0 * k, 1.5 * k, rgba(c.acc, 0.85 * a), 5.0 * k);
    p.streak(s.x + 46.0 * k, s.y + 1.5 * k, s.right() - 46.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.3 * a), 6.0 * k);

    let pad = 28.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.6).glow(0.5);
    let tw = ink.put("ROUTINES & ALERTS", x0, s.y + 18.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let line = ink.fit("Proactive KRATOS · stored on this PC in every memory mode", &sub, inner - tw - 70.0 * k);
    ink.put(&line, x0 + tw + 16.0 * k, s.y + 23.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 15.0 * k, 26.0 * k, 26.0 * k);
    let hv = if c.st.hover == Some(Hit::Settings(hit(RoutinesHit::Close))) {
        c.hover(Hit::Settings(hit(RoutinesHit::Close))).min(1.0)
    } else {
        0.0
    };
    let ccol = mix(c.dim, c.alert, hv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, RoutinesHit::Close, close);
    let ry = s.y + 54.0 * k;
    p.rule(x0, ry, x0 + inner, ry, 0.8 * k, rgba(c.acc, 0.35 * a), 3.0 * k);

    // left column: alerts
    let lw = inner * 0.36;
    let mut y = ry + 16.0 * k;
    let lab = ink.st(FontFace::Display, 8.5, rgba(c.dim, 0.95 * a)).tracking(0.2);
    ink.put("ALERTS", x0, y, &lab);
    y += ink.lh(&lab) + 6.0 * k;
    y = switch_row(c, p, ink, out, x0, y, lw, view.enabled, RoutinesHit::Enabled, "Proactive alerts armed", a);
    y = switch_row(c, p, ink, out, x0, y, lw, view.speak, RoutinesHit::Speak, "Speak alerts (else silent toasts)", a);
    y = switch_row(c, p, ink, out, x0, y, lw, view.dnd, RoutinesHit::Dnd, "Do not disturb", a);
    y += 4.0 * k;
    p.rule(x0, y, x0 + lw, y, 0.6 * k, rgba(c.acc, 0.22 * a), 0.0);
    y += 10.0 * k;
    let half = (lw - 12.0 * k) * 0.5;
    for (i, t) in view.alerts.iter().enumerate().take(12) {
        let col_x = x0 + if i % 2 == 0 { 0.0 } else { half + 12.0 * k };
        let row_y = y + (i / 2) as f32 * 28.0 * k;
        switch_row(c, p, ink, out, col_x, row_y, half, t.on && view.enabled, RoutinesHit::Alert(i as u8), &t.label, a);
    }
    y += view.alerts.len().div_ceil(2) as f32 * 28.0 * k + 6.0 * k;
    let hst = ink.st(FontFace::Body, 10.5, rgba(c.faint, a));
    let quiet = if view.quiet_hours.trim().is_empty() { "none".to_string() } else { view.quiet_hours.clone() };
    let beat = if view.heartbeat_minutes == 0 { "off".to_string() } else { format!("every {} min", view.heartbeat_minutes) };
    let info = ink.fit(&format!("Quiet hours {quiet} · heartbeat {beat} · kratos.toml [proactive]"), &hst, lw);
    ink.put(&info, x0, y, &hst);

    // rail
    let rx = x0 + lw + 22.0 * k;
    p.streak(rx, ry + 14.0 * k, rx, s.bottom() - 54.0 * k, 0.8 * k, rgba(c.acc, 0.22 * a), 3.0 * k);
    p.diamond(rx, ry + 14.0 * k, 5.0 * k, 0.0, rgba(c.acc, 0.6 * a), 2.0 * k);

    // right column: routines
    let x1 = rx + 22.0 * k;
    let rw = x0 + inner - x1;
    let mut y = ry + 16.0 * k;
    ink.put(&format!("ROUTINES · {}", view.routines.len()), x1, y, &lab);
    y += ink.lh(&lab) + 8.0 * k;
    if view.routines.is_empty() {
        let est = ink.st(FontFace::Body, 13.0, rgba(c.text, a));
        ink.put("No routines yet. Say or type:", x1, y, &est);
        y += ink.lh(&est) + 6.0 * k;
        let ex = ink.st(FontFace::Mono, 11.0, rgba(mix(c.acc, WHITE, 0.45), a));
        for e in [
            "every morning at 9 open GitHub and brief me",
            "when I plug in my headphones play lofi",
            "when battery is below 20% tell me",
            "when I open VS Code turn on do not disturb",
        ] {
            let fitted = ink.fit(&format!("› {e}"), &ex, rw);
            ink.put(&fitted, x1, y, &ex);
            y += ink.lh(&ex) + 4.0 * k;
        }
    }
    let row_h = 52.0 * k;
    for (i, r) in view.routines.iter().enumerate().take(MAX_ROWS) {
        let row = Rect::new(x1, y, rw, row_h - 8.0 * k);
        let live = r.enabled;
        p.fill(row, 10.0 * k, rgba(mix(c.acc, [0.0; 3], 0.8), if live { 0.22 } else { 0.1 } * a));
        p.ring_rect(row, 10.0 * k, 0.7 * k, rgba(c.acc, if live { 0.35 } else { 0.15 } * a));
        p.diamond(
            row.x + 12.0 * k,
            row.y + 14.0 * k,
            4.0 * k,
            0.0,
            rgba(if live { c.good } else { c.faint }, a),
            if live { 3.0 * k } else { 0.0 },
        );
        let bw = 64.0 * k;
        let bx = row.right() - 3.0 * bw - 16.0 * k;
        let nst = ink.st(FontFace::Display, 11.5, rgba(if live { mix(c.acc, WHITE, 0.55) } else { c.dim }, a)).tracking(0.12);
        let title = format!("#{} {}  ·  {}", r.id, r.name, r.trigger);
        let fitted = ink.fit(&title, &nst, bx - row.x - 32.0 * k);
        ink.put(&fitted, row.x + 24.0 * k, row.y + 6.0 * k, &nst);
        let dst = ink.st(FontFace::Mono, 10.0, rgba(c.dim, a));
        let next = r.next_run.as_deref().map(|n| format!("  [next {n}]")).unwrap_or_default();
        let detail = ink.fit(&format!("{}{next}", r.steps), &dst, bx - row.x - 32.0 * k);
        ink.put(&detail, row.x + 24.0 * k, row.y + 24.0 * k, &dst);
        let by = row.cy() - 12.0 * k;
        button(c, p, ink, out, Rect::new(bx, by, bw, 24.0 * k), "RUN", hit(RoutinesHit::Run(i as u8)), live, a);
        button(
            c,
            p,
            ink,
            out,
            Rect::new(bx + bw + 6.0 * k, by, bw, 24.0 * k),
            if live { "PAUSE" } else { "RESUME" },
            hit(RoutinesHit::Pause(i as u8)),
            false,
            a,
        );
        button(
            c,
            p,
            ink,
            out,
            Rect::new(bx + 2.0 * (bw + 6.0 * k), by, bw, 24.0 * k),
            "DELETE",
            hit(RoutinesHit::Delete(i as u8)),
            false,
            a,
        );
        y += row_h;
    }
    if view.routines.len() > MAX_ROWS {
        let more = ink.st(FontFace::Body, 10.5, rgba(c.faint, a));
        ink.put(&format!("+{} more · say \"list my routines\"", view.routines.len() - MAX_ROWS), x1, y, &more);
    }

    // footer: status
    let fy = s.bottom() - 40.0 * k;
    p.rule(x0, fy, x0 + inner, fy, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let (status, ok) = if view.status.is_empty() {
        ("Create by voice or text · destructive steps always ask to hold-confirm · Esc close".to_string(), true)
    } else {
        (view.status.clone(), view.ok)
    };
    let sst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&status, &sst, inner);
    ink.put(&fitted, x0, fy + 12.0 * k, &sst);
}
