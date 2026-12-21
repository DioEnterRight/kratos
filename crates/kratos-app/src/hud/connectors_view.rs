//! The CONNECTORS sheet: the same refracting Liquid Glass pane as SETTINGS
//! (specular rim, corner brackets, light rails between sections) with three
//! sections — ACTIVE (built-ins and configured servers), CATALOG and KEYS &
//! CUSTOM — rows with glowing status chips and glass pill actions.
//! Model: [`crate::hud::connectors`].

use super::super::connectors::{is_custom, removable, row_action, CField, ConnectorsHit, RowAction};
use super::{rgba, Ctx, GlassList, Icon, Ink, Painter, Rect, WHITE};
use crate::hud::frame::{glass_kind, GlassShape};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::{mix, Rgb};
use crate::hud::ui::BuildOutput;
use kratos_core::connectors::{ConnState, ConnectorStatus};
use std::f32::consts::PI;

pub(super) fn sheet_rect(c: &Ctx) -> Rect {
    let l = c.l;
    let k = l.k;
    let w = (1180.0 * k).min(l.width - 80.0 * k).max(640.0 * k.min(1.0));
    let top = 46.0 * k;
    let bottom = l.capsule.y - 18.0 * k;
    let h = (600.0 * k).min(bottom - top).max(320.0 * k.min(1.0));
    let lift = (1.0 - c.st.connectors.appear.value.clamp(0.0, 1.0)) * 26.0 * k;
    Rect::new(l.cx - w * 0.5, top + ((bottom - top) - h) * 0.5 + lift, w, h)
}

fn alpha(c: &Ctx) -> f32 {
    c.st.connectors.appear.value.clamp(0.0, 1.0)
}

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
        tint: rgba(mix(c.acc, [0.0; 3], 0.86), 0.95 * a),
        rim: [1.6 * k, 1.05 * a, super::rim_angle(c), 2.2 * k],
    });
}

fn hover(c: &Ctx, hit: ConnectorsHit) -> f32 {
    if c.st.hover == Some(Hit::Connectors(hit)) {
        c.hover(Hit::Connectors(hit)).min(1.0)
    } else {
        0.0
    }
}

fn region(out: &mut BuildOutput, hit: ConnectorsHit, r: Rect) {
    out.regions.push(Region::screen(Hit::Connectors(hit), r));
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
    ry + 14.0 * k
}

fn label(c: &Ctx, ink: &mut Ink, x: f32, y: f32, text: &str, a: f32) -> f32 {
    let st = ink.st(FontFace::Display, 8.5, rgba(c.dim, 0.95 * a)).tracking(0.2);
    ink.put(text, x, y, &st);
    y + ink.lh(&st) + 2.0 * c.l.k
}

fn hint(ink: &mut Ink, x: f32, y: f32, w: f32, text: &str, color: Rgb, a: f32) -> f32 {
    let st = ink.st(FontFace::Body, 10.0, rgba(color, 0.9 * a));
    let fitted = ink.fit(text, &st, w);
    ink.put(&fitted, x, y, &st);
    y + ink.lh(&st)
}

fn chip_color(c: &Ctx, state: ConnState) -> Rgb {
    match state {
        ConnState::Connected => c.good,
        ConnState::NeedsSignIn | ConnState::NeedsSetup => c.warn,
        ConnState::Error => c.alert,
        ConnState::Connecting | ConnState::Available => c.acc,
        ConnState::Disabled => c.faint,
    }
}

/// A glowing status pill; returns its width.
fn chip(c: &Ctx, p: &mut Painter, ink: &mut Ink, right: f32, cy: f32, state: ConnState, a: f32) -> f32 {
    let k = c.l.k;
    let col = chip_color(c, state);
    let st = ink.st(FontFace::Display, 8.0, rgba(mix(col, WHITE, 0.55), a)).tracking(0.16);
    let text = state.chip().to_uppercase();
    let tw = ink.measure(&text, &st)[0];
    let w = tw + 22.0 * k;
    let r = Rect::new(right - w, cy - 9.0 * k, w, 18.0 * k);
    p.fill(r, r.h * 0.5, rgba(col, 0.16 * a));
    p.ring_rect(r, r.h * 0.5, 0.8 * k, rgba(mix(col, WHITE, 0.2), 0.7 * a));
    let pulse = if state == ConnState::Connecting && c.st.motion { 0.5 + 0.5 * (c.t * PI * 2.0).sin() } else { 1.0 };
    p.glow(r.x + 9.0 * k, r.cy(), 6.0 * k, rgba(col, 0.5 * pulse * a));
    p.fill(Rect::centered(r.x + 9.0 * k, r.cy(), 4.0 * k, 4.0 * k), 4.0 * k, rgba(mix(col, WHITE, 0.3), a));
    ink.put(&text, r.x + 16.0 * k, r.cy() - ink.lh(&st) * 0.5, &st);
    w
}

fn button(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, text: &str, hit: ConnectorsHit, strong: bool, a: f32) {
    let k = c.l.k;
    let hv = hover(c, hit);
    let col = if strong { c.acc } else { mix(c.acc, c.faint, 0.4) };
    p.fill(r, r.h * 0.5, rgba(col, (if strong { 0.3 } else { 0.1 } + 0.15 * hv) * a));
    p.ring_rect(r, r.h * 0.5, (1.0 + 0.4 * hv) * k, rgba(mix(col, WHITE, 0.35), (0.75 + 0.25 * hv) * a));
    if strong || hv > 0.05 {
        p.glow(r.cx(), r.cy(), r.w * 0.35, rgba(c.acc, (0.12 + 0.18 * hv) * a));
    }
    let st = ink.st(FontFace::Display, 9.0, rgba(mix(col, WHITE, 0.7), a)).tracking(0.26);
    let fitted = ink.fit(text, &st, r.w - 8.0 * k);
    ink.put_center(&fitted, r.cx(), r.cy() - ink.lh(&st) * 0.5, &st);
    region(out, hit, r);
}

/// One connector row: name, needs/detail, chip, action (and × for custom servers).
fn row(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, i: usize, item: &ConnectorStatus, a: f32) {
    let k = c.l.k;
    let hit = ConnectorsHit::Row(i as u8);
    let hv = hover(c, hit);
    let col = chip_color(c, item.state);
    if hv > 0.02 {
        p.fill(r.inset(-3.0 * k), 10.0 * k, rgba(c.acc, 0.06 * hv * a));
    }
    // a light edge in the state colour
    p.fill(Rect::new(r.x, r.y + 6.0 * k, 2.0 * k, r.h - 12.0 * k), 1.0 * k, rgba(col, 0.75 * a));
    let removable = removable(item);
    let action = row_action(item);
    // a learned app's row is its on/off switch
    let action_label = match (item.kind.as_str(), action) {
        ("ui", RowAction::Disconnect) => "TURN OFF",
        ("ui", RowAction::Connect) => "TURN ON",
        _ => action.label(),
    };
    let bw = 78.0 * k;
    let rx = if removable { r.right() - 22.0 * k } else { r.right() };
    let br = Rect::new(rx - bw, r.cy() - 11.0 * k, bw, 22.0 * k);
    button(
        c,
        p,
        ink,
        out,
        br,
        action_label,
        hit,
        matches!(action, RowAction::SignIn | RowAction::Connect | RowAction::Setup(_) | RowAction::TurnOn),
        a,
    );
    if removable {
        let xr = Rect::centered(r.right() - 9.0 * k, r.cy(), 16.0 * k, 16.0 * k);
        let rh = ConnectorsHit::Remove(i as u8);
        let xv = hover(c, rh);
        let xc = mix(c.dim, c.alert, xv);
        p.ring(xr.cx(), xr.cy(), xr.w * 0.5, 0.8 * k, rgba(xc, 0.8 * a), 0.0);
        p.icon(Rect::centered(xr.cx(), xr.cy(), xr.w * 0.5, xr.w * 0.5), Icon::Cross, 1.1 * k, rgba(xc, a));
        region(out, rh, xr);
    }
    let cw = chip(c, p, ink, br.x - 8.0 * k, r.y + 13.0 * k, item.state, a);
    let text_w = (br.x - cw - 16.0 * k - (r.x + 10.0 * k)).max(10.0 * k);
    let nst = ink.st(FontFace::Display, 10.5, rgba(mix(c.text, WHITE, 0.2), a)).tracking(0.08);
    let name = if item.tools > 0 { format!("{} · {} tools", item.name, item.tools) } else { item.name.clone() };
    let fitted = ink.fit(&name, &nst, text_w);
    ink.put(&fitted, r.x + 10.0 * k, r.y + 5.0 * k, &nst);
    let dst = ink.st(FontFace::Body, 9.5, rgba(c.dim, 0.95 * a));
    let detail = if item.needs.is_empty() {
        item.detail.clone()
    } else if item.detail.is_empty() {
        format!("needs: {}", item.needs)
    } else {
        format!("{} · needs: {}", item.detail, item.needs)
    };
    let fitted = ink.fit(&detail, &dst, br.x - 8.0 * k - (r.x + 10.0 * k));
    ink.put(&fitted, r.x + 10.0 * k, r.y + 22.0 * k, &dst);
    p.rule(r.x + 10.0 * k, r.bottom(), r.right(), r.bottom(), 0.6 * k, rgba(c.faint, 0.35 * a), 0.0);
}

/// An underline text field; `badge` = stored-credential state.
fn field(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, r: Rect, f: CField, a: f32) {
    let k = c.l.k;
    let panel = &c.st.connectors;
    let focused = panel.focus == Some(f);
    let hit = ConnectorsHit::Field(f);
    let hv = hover(c, hit);
    let (text, badge) = panel.display(f);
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
    let typed = panel.chars(f) > 0;
    let (color, face, size) = match badge {
        Some(true) => (c.good, FontFace::Display, 9.5),
        Some(false) => (c.faint, FontFace::Display, 9.5),
        None => (c.text, if f.secret() { FontFace::Mono } else { FontFace::Body }, 12.0),
    };
    let shown = if focused && !typed && badge != Some(true) { String::new() } else { text };
    let st = ink.st(face, size, rgba(color, a));
    let lh = ink.lh(&st);
    let ty = r.bottom() - lh - 3.0 * k;
    let fitted = ink.fit(&shown, &st, r.w - 12.0 * k);
    let w = ink.put(&fitted, r.x + 8.0 * k, ty, &st)[0];
    if focused {
        let since = (c.st.now - c.st.line.last_edit).max(0.0) as f32;
        let on = if !c.st.motion { 1.0 } else { 0.55 + 0.45 * (since * PI * 1.7).cos().abs() };
        let cx = if badge.is_some() && !typed { r.x + 8.0 * k } else { r.x + 8.0 * k + w + 2.0 * k };
        p.fill(Rect::new(cx, ty + lh * 0.12, 2.0 * k, lh * 0.76), 1.0 * k, rgba(c.acc2, on * a));
    }
    region(out, hit, r);
}

pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let a = alpha(c);
    if a < 0.01 {
        return;
    }
    let panel = &c.st.connectors;
    let k = c.l.k;
    let s = sheet_rect(c);
    region(out, ConnectorsHit::Sheet, s);
    p.shade(s.cx(), s.bottom(), s.w * 0.4, 0.18, rgba([0.0; 3], 0.35 * a));
    p.fill_vgrad(s, 30.0 * k, rgba(mix(c.acc, [0.0; 3], 0.9), 0.35 * a), rgba([0.0; 3], 0.55 * a));
    p.brackets(s.inset(-4.0 * k), 22.0 * k, 1.4 * k, rgba(c.acc, 0.8 * a), 4.0 * k);
    p.streak(s.x + 40.0 * k, s.y + 1.5 * k, s.right() - 40.0 * k, s.y + 1.5 * k, 1.0 * k, rgba(WHITE, 0.28 * a), 6.0 * k);

    let pad = 28.0 * k;
    let x0 = s.x + pad;
    let inner = s.w - 2.0 * pad;
    let tst = ink.st(FontFace::Display, 17.0, rgba(mix(c.acc, WHITE, 0.6), a)).tracking(0.62).glow(0.5);
    let tw = ink.put("CONNECTORS", x0, s.y + 20.0 * k, &tst)[0];
    let sub = ink.st(FontFace::Body, 11.0, rgba(c.dim, a));
    let subtitle = ink.fit(
        "Sign-ins and tokens live in your Windows vault (DPAPI). Anything that sends or changes data asks on the HUD first.",
        &sub,
        inner - tw - 60.0 * k,
    );
    ink.put(&subtitle, x0 + tw + 18.0 * k, s.y + 25.0 * k, &sub);
    let close = Rect::new(s.right() - pad - 26.0 * k, s.y + 16.0 * k, 26.0 * k, 26.0 * k);
    let chv = hover(c, ConnectorsHit::Close);
    let ccol = mix(c.dim, c.alert, chv);
    p.ring(close.cx(), close.cy(), close.w * 0.5 - 1.0 * k, 1.0 * k, rgba(ccol, 0.8 * a), 0.0);
    p.icon(Rect::centered(close.cx(), close.cy(), close.w * 0.55, close.w * 0.55), Icon::Cross, 1.4 * k, rgba(mix(ccol, WHITE, 0.2), a));
    region(out, ConnectorsHit::Close, close);

    let top = s.y + 64.0 * k;
    let bottom = s.bottom() - 50.0 * k;
    let weights = [1.2f32, 1.1, 0.9];
    let gap = 30.0 * k;
    let total: f32 = weights.iter().sum();
    let avail = inner - gap * 2.0;
    let mut cols = [Rect::default(); 3];
    let mut cx = x0;
    for (i, w) in weights.iter().enumerate() {
        let cw = avail * w / total;
        cols[i] = Rect::new(cx, top, cw, bottom - top);
        cx += cw + gap;
        if i < 2 {
            let rx = cx - gap * 0.5;
            p.streak(rx, top + 6.0 * k, rx, bottom, 0.8 * k, rgba(c.acc, 0.22 * a), 3.0 * k);
            p.diamond(rx, top + 6.0 * k, 5.0 * k, 0.0, rgba(c.acc, 0.6 * a), 2.0 * k);
        }
    }
    let row_h = 40.0 * k;

    // 01 ACTIVE
    let col = cols[0];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "01", "ACTIVE", a);
    let mut hidden = 0;
    // "Learned apps" (UI connectors) keep their own band at the bottom of the column
    let learned: Vec<(usize, &ConnectorStatus)> = panel.snapshot.items.iter().enumerate().filter(|(_, it)| it.kind == "ui").collect();
    let band = if learned.is_empty() { 0.0 } else { (learned.len().min(3) as f32 * (row_h + 4.0 * k)) + 24.0 * k };
    for (i, item) in panel.snapshot.items.iter().enumerate().filter(|(_, it)| it.kind != "catalog" && it.kind != "ui" && !is_custom(it)) {
        if y + row_h > col.bottom() - band {
            hidden += 1;
            continue;
        }
        row(c, p, ink, out, Rect::new(col.x, y, col.w, row_h), i, item, a);
        y += row_h + 4.0 * k;
    }
    // CUSTOM: connectors built from websites ("make a connector for X"); off until turned on.
    let custom: Vec<(usize, &ConnectorStatus)> = panel.snapshot.items.iter().enumerate().filter(|(_, it)| is_custom(it)).collect();
    if !custom.is_empty() && y + 18.0 * k + row_h <= col.bottom() - band {
        let sst = ink.st(FontFace::Display, 9.5, rgba(mix(c.acc, WHITE, 0.45), a)).tracking(0.28);
        ink.put("CUSTOM · BUILT FROM SITES", col.x, y + 4.0 * k, &sst);
        y += ink.lh(&sst) + 10.0 * k;
    }
    for (i, item) in custom {
        if y + row_h > col.bottom() - band {
            hidden += 1;
            continue;
        }
        row(c, p, ink, out, Rect::new(col.x, y, col.w, row_h), i, item, a);
        y += row_h + 4.0 * k;
    }
    if hidden > 0 {
        hint(ink, col.x, y, col.w, &format!("+{hidden} more in kratos.toml"), c.faint, a);
    }
    if !learned.is_empty() {
        let mut ly = label(c, ink, col.x, (col.bottom() - band).max(y), "LEARNED APPS · UI CONNECTORS", a);
        let mut left = learned.len();
        for (i, item) in learned {
            if ly + row_h > col.bottom() {
                break;
            }
            row(c, p, ink, out, Rect::new(col.x, ly, col.w, row_h), i, item, a);
            ly += row_h + 4.0 * k;
            left -= 1;
        }
        if left > 0 {
            hint(ink, col.x, ly, col.w, &format!("+{left} more learned apps (say “list learned apps”)"), c.faint, a);
        }
    }

    // 02 CATALOG
    let col = cols[1];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "02", "CATALOG · ONE CLICK", a);
    let catalog: Vec<(usize, &ConnectorStatus)> = panel.snapshot.items.iter().enumerate().filter(|(_, it)| it.kind == "catalog").collect();
    if catalog.is_empty() {
        hint(ink, col.x, y, col.w, "Every catalog server is configured.", c.faint, a);
    }
    for (i, item) in catalog {
        if y + row_h > col.bottom() {
            break;
        }
        row(c, p, ink, out, Rect::new(col.x, y, col.w, row_h), i, item, a);
        y += row_h + 4.0 * k;
    }

    // 03 KEYS & CUSTOM
    let col = cols[2];
    let mut y = heading(c, p, ink, col.x, col.y, col.w, "03", "KEYS & CUSTOM", a);
    let fh = 22.0 * k;
    for f in [CField::GoogleId, CField::GoogleSecret] {
        y = label(c, ink, col.x, y, f.label(), a);
        field(c, p, ink, out, Rect::new(col.x, y, col.w, fh), f, a);
        y += fh + 6.0 * k;
    }
    y = hint(ink, col.x, y, col.w, "free: console.cloud.google.com → Credentials → OAuth client → Desktop app", mix(c.acc, WHITE, 0.35), a)
        + 8.0 * k;
    let half = (col.w - 10.0 * k) * 0.5;
    let ly = label(c, ink, col.x, y, CField::GithubToken.label(), a);
    label(c, ink, col.x + half + 10.0 * k, y, CField::SpotifyId.label(), a);
    field(c, p, ink, out, Rect::new(col.x, ly, half, fh), CField::GithubToken, a);
    field(c, p, ink, out, Rect::new(col.x + half + 10.0 * k, ly, half, fh), CField::SpotifyId, a);
    y = ly + fh + 8.0 * k;
    button(c, p, ink, out, Rect::new(col.x, y, col.w, 24.0 * k), "SAVE KEYS TO VAULT", ConnectorsHit::SaveKeys, true, a);
    y += 24.0 * k + 14.0 * k;
    let sst = ink.st(FontFace::Display, 9.5, rgba(mix(c.acc, WHITE, 0.45), a)).tracking(0.28);
    ink.put("ADD CUSTOM MCP SERVER", col.x, y, &sst);
    y += ink.lh(&sst) + 6.0 * k;
    let nw = col.w * 0.34;
    let ly = label(c, ink, col.x, y, CField::CustomName.label(), a);
    label(c, ink, col.x + nw + 10.0 * k, y, CField::CustomTarget.label(), a);
    field(c, p, ink, out, Rect::new(col.x, ly, nw, fh), CField::CustomName, a);
    field(c, p, ink, out, Rect::new(col.x + nw + 10.0 * k, ly, col.w - nw - 10.0 * k, fh), CField::CustomTarget, a);
    y = ly + fh + 8.0 * k;
    button(c, p, ink, out, Rect::new(col.x, y, col.w, 24.0 * k), "ADD & CONNECT", ConnectorsHit::Add, false, a);

    // footer: the last result
    let fy = s.bottom() - 42.0 * k;
    p.rule(x0, fy, x0 + inner, fy, 0.7 * k, rgba(c.acc, 0.25 * a), 0.0);
    let (msg, ok) =
        panel.message().unwrap_or_else(|| ("Tab next field · Enter save or add · Esc close · type “connectors” to reopen".into(), true));
    let mst = ink.st(FontFace::Body, 11.5, rgba(if ok { c.dim } else { c.warn }, a));
    let fitted = ink.fit(&msg, &mst, inner);
    ink.put(&fitted, x0, fy + 14.0 * k, &mst);
}
