//! Stark / Ultron micro-detail layer: the small instruments that make the HUD read as a
//! film-grade J.A.R.V.I.S. projection. Everything is light (hairlines, ticks, micro type,
//! glow) and every value is live:
//!
//! * screen-corner crosshair brackets with tiny rotating reticles;
//! * scrolling hex columns in the far margins — 16-bit words of real telemetry counters
//!   (uptime, CPU, memory, processes, network) and runtime event sequence ids;
//! * status LEDs (brain, voice, safety, net, Cerebro), the session id, the event counter
//!   and a barcode strip generated from both;
//! * a mini radar (feed contacts by age) and an oscilloscope strip fed by the voice
//!   spectrum and the sampled audio level;
//! * a "system integrity" cluster of segmented CPU / MEM / DISK / NET micro rings;
//! * a pointer reticle with a trailing monitor-relative coordinate readout;
//! * target-lock brackets around the active-window block that snap on every switch.
//!
//! Placement comes from [`DetailLayout`], which only uses the screen space outside the
//! central band, above / below the wings' reach and away from the window controls, so
//! nothing here can overlap the core, the captions or the command capsule (see tests).
//! No heap allocation: fixed arrays, `Ink::put_fmt`, no strings built per frame.

use super::{ease_out, kind_color, polar, smoothstep, Ctx, Ink, Layout, Painter, Rect, PARALLAX_TILT, WHITE, WING_PITCH, WING_YAW};
use crate::hud::frame;
use crate::hud::state::{HISTORY_LEN, LEVEL_RATE};
use crate::hud::text::FontFace;
use crate::hud::theme::{mix, rgba, Rgb};
use std::f32::consts::{PI, TAU};

/// How much the HUD shows. `Calm` (the default) draws no decorative
/// instruments at all; `Full` adds them, and they only ever show real data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    #[default]
    Calm,
    #[allow(dead_code)] // chosen by the settings layer
    Full,
}

/// Where the detail instruments go (physical px), derived from the main [`Layout`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DetailLayout {
    /// Screen-corner bracket vertices: top-left, top-right, bottom-left, bottom-right.
    pub corners: [[f32; 2]; 4],
    /// Bracket arm length.
    pub arm: f32,
    /// LEDs, session id and session clock (above the left wing).
    pub top_left: Option<Rect>,
    /// Event counter, sequence id and barcode strip (above the right wing).
    pub top_right: Option<Rect>,
    /// Mini radar + oscilloscope strip (below the left wing).
    pub scope: Option<Rect>,
    /// System integrity micro rings (below the right wing).
    pub integrity: Option<Rect>,
    /// Hex data columns in the far margins (left, right) at the wings' rest pose; the
    /// inner edge is clamped to the live wing edge every frame.
    pub columns: [Option<Rect>; 2],
    /// Set after [`DetailLayout::compute`]; nothing below is drawn in `Calm`.
    pub density: Density,
}

/// Screen bounds a wing can reach at any cursor pose (boot and seal folds only shrink it).
pub fn wing_reach(l: &Layout, wing: usize) -> Rect {
    let w = &l.wings[wing];
    let mut pts = [[0.0f32; 2]; 16];
    let mut n = 0;
    for yaw in [WING_YAW - PARALLAX_TILT, WING_YAW + PARALLAX_TILT] {
        for pitch in [WING_PITCH - PARALLAX_TILT, WING_PITCH + PARALLAX_TILT] {
            for p in frame::wing_corners(w.rect.array(), w.hinge, yaw, pitch, &l.camera) {
                pts[n] = p;
                n += 1;
            }
        }
    }
    Rect::around(&pts)
}

/// Rough Mono advance (em) used to size the margin columns before fonts are known.
const MONO_ADVANCE_EM: f32 = 0.62;

impl DetailLayout {
    pub fn compute(l: &Layout) -> Self {
        let k = l.k;
        let m = (14.0 * k).max(8.0 * l.dpi);
        let gap = 10.0 * k;
        let lw = wing_reach(l, 0);
        let rw = wing_reach(l, 1);
        let wing_top = lw.y.min(rw.y);
        let wing_bottom = lw.bottom().max(rw.bottom());
        let tr_y = l.close.bottom() + 8.0 * k;
        let corners = [[m, m], [l.width - m, tr_y], [m, l.height - m], [l.width - m, l.height - m]];
        let zone = |x0: f32, y0: f32, x1: f32, y1: f32, min_w: f32, min_h: f32| {
            (x1 - x0 >= min_w && y1 - y0 >= min_h).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
        };
        let reticle_room = 30.0 * k;
        let top_min_h = 36.0 * l.text_k;
        let top_left = zone(m + reticle_room, m, l.band.0 - gap, wing_top - gap, 150.0 * k, top_min_h);
        let top_right = zone(l.band.1 + gap, m, l.minimize.x - gap, wing_top - gap, 150.0 * k, top_min_h);
        let bottom_y = wing_bottom + gap;
        let bottom_min_h = 26.0 * l.text_k + 16.0 * k;
        let scope = zone(m + reticle_room, bottom_y, l.capsule.x.min(l.band.0) - gap, l.height - m, 150.0 * k, bottom_min_h);
        let integrity =
            zone(l.capsule.right().max(l.band.1) + gap, bottom_y, l.width - m - reticle_room, l.height - m, 150.0 * k, bottom_min_h);
        // far margins beside the wings' outer edges (rest pose), fading at both ends
        let mono = (7.5 * l.text_k).max(l.min_text);
        let min_col = 2.0 * MONO_ADVANCE_EM * mono + 2.0;
        let lr = frame::wing_corners(l.wings[0].rect.array(), l.wings[0].hinge, WING_YAW, WING_PITCH, &l.camera);
        let rr = frame::wing_corners(l.wings[1].rect.array(), l.wings[1].hinge, WING_YAW, WING_PITCH, &l.camera);
        let lrest = Rect::around(&lr);
        let rrest = Rect::around(&rr);
        let edge = 3.0 * k;
        let col_y0 = lrest.y.max(rrest.y) + 30.0 * k;
        let col_y1 = lrest.bottom().min(rrest.bottom()) - 30.0 * k;
        let columns = [
            zone(edge, col_y0, lrest.x - 5.0 * k, col_y1, min_col, 120.0 * k),
            zone(rrest.right() + 5.0 * k, col_y0, l.width - edge, col_y1, min_col, 120.0 * k),
        ];
        Self { corners, arm: 22.0 * k, top_left, top_right, scope, integrity, columns, density: Density::default() }
    }

    /// Every fixed detail rect that exists (layout tests).
    #[cfg(test)]
    pub fn rects(&self) -> impl Iterator<Item = Rect> + '_ {
        [self.top_left, self.top_right, self.scope, self.integrity, self.columns[0], self.columns[1]].into_iter().flatten()
    }
}

/// Overall alpha of the detail layer: unfolds with boot, recedes while sealed or gated.
fn layer_alpha(c: &Ctx) -> f32 {
    c.boot * (1.0 - 0.55 * c.seal) * (1.0 - 0.5 * c.gate)
}

/// Square-wave blink (steady in reduced motion).
fn blink(c: &Ctx, hz: f32, duty: f32) -> f32 {
    if !c.st.motion || hz <= 0.0 {
        return 1.0;
    }
    if (c.t * hz).fract() < duty {
        1.0
    } else {
        0.22
    }
}

/// 64-bit mix (splitmix64 finaliser): barcode bits from real ids.
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// 16-bit FNV-1a fold of a string (target ids, contact bearings).
pub fn id16(text: &str) -> u16 {
    let mut h: u32 = 0x811C_9DC5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    ((h >> 16) ^ (h & 0xFFFF)) as u16
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// Tiny rotating reticle: a gapped ring, counter-rotating ticks, a split crosshair.
pub(super) fn reticle(p: &mut Painter, x: f32, y: f32, r: f32, rot: f32, color: Rgb, a: f32) {
    if a <= 0.01 {
        return;
    }
    let s = p.s;
    p.arc_dashed(x, y, r, 0.9 * s, rot, rot + TAU, 4.0, 0.7, rgba(color, 0.75 * a));
    p.ticks(
        x,
        y,
        r + 1.8 * s,
        r + 3.4 * s,
        -rot * 0.6,
        -rot * 0.6 + TAU,
        16.0,
        4.0,
        1.4 * s,
        0.5 * s,
        rgba(color, 0.3 * a),
        rgba(color, 0.7 * a),
    );
    let (g, e) = (r * 0.38, r * 0.82);
    for (dx, dy) in [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        p.line(x + dx * g, y + dy * g, x + dx * e, y + dy * e, 0.8 * s, rgba(color, 0.65 * a));
    }
    p.glow(x, y, 1.6 * s, rgba(color, 0.8 * a));
}

/// The whole screen-space detail layer (drawn under captions, capsule and toasts).
pub(super) fn overlay_details(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let a = layer_alpha(c);
    let d = &c.l.detail;
    if a <= 0.01 || d.density == Density::Calm {
        return;
    }
    corners(c, p, d, a);
    for side in 0..2 {
        if let Some(col) = d.columns[side] {
            data_column(c, p, ink, col, side, a);
        }
    }
    if let Some(z) = d.top_left {
        top_left(c, p, ink, z, a);
    }
    if let Some(z) = d.top_right {
        top_right(c, p, ink, z, a);
    }
    if let Some(z) = d.scope {
        scope(c, p, ink, z, a);
    }
    if let Some(z) = d.integrity {
        integrity(c, p, ink, z, a);
    }
}

fn corners(c: &Ctx, p: &mut Painter, d: &DetailLayout, a: f32) {
    let k = c.l.k;
    let rot = c.spin() * 2.4;
    for (i, &[x, y]) in d.corners.iter().enumerate() {
        let sx = if i % 2 == 0 { 1.0 } else { -1.0 };
        let sy = if i < 2 { 1.0 } else { -1.0 };
        let col = rgba(c.acc, 0.5 * a);
        p.line(x, y, x + sx * d.arm, y, 1.1 * k, col);
        p.line(x, y, x, y + sy * d.arm, 1.1 * k, col);
        // double cut: a shorter parallel hairline inside the bracket
        let o = 4.0 * k;
        p.line(x + sx * o, y + sy * o, x + sx * (o + d.arm * 0.45), y + sy * o, 0.7 * k, rgba(c.acc2, 0.32 * a));
        p.line(x + sx * o, y + sy * o, x + sx * o, y + sy * (o + d.arm * 0.45), 0.7 * k, rgba(c.acc2, 0.32 * a));
        p.diamond(x, y, 3.4 * k, 0.0, rgba(c.acc2, 0.8 * a), 1.5 * k);
        // the top-right corner sits under the window controls: bracket only
        if i != 1 {
            let dir = if i == 2 { -1.0 } else { 1.0 };
            reticle(p, x + sx * 16.0 * k, y + sy * 16.0 * k, 6.5 * k, rot * dir + i as f32, c.acc, 0.8 * a);
        }
    }
}

/// Margin hex column: newest word at the bottom (bright), older words scroll up and fade.
fn data_column(c: &Ctx, p: &mut Painter, ink: &mut Ink, col: Rect, side: usize, a: f32) {
    let k = c.l.k;
    let data = &c.st.data_cols[side];
    // clamp the inner edge to where the wing's outer edge is this frame
    let q = &c.quads[side];
    let (x0, x1) = if side == 0 {
        let outer = q.iter().map(|v| v[0]).fold(f32::MAX, f32::min);
        (col.x, col.right().min(outer - 5.0 * k))
    } else {
        let outer = q.iter().map(|v| v[0]).fold(f32::MIN, f32::max);
        (col.x.max(outer + 5.0 * k), col.right())
    };
    let st = ink.st(FontFace::Mono, 7.5, rgba(c.acc, 1.0));
    let w4 = ink.measure("0000", &st)[0];
    let w2 = ink.measure("00", &st)[0];
    let width = x1 - x0;
    let digits = if width >= w4 {
        4
    } else if width >= w2 {
        2
    } else {
        return;
    };
    let lh = ink.lh(&st) * 0.94;
    let tag_st = ink.st(FontFace::Display, 6.5, rgba(c.faint, 0.9 * a)).tracking(0.3);
    let (tx, align) = if side == 0 { (x1, 2) } else { (x0, 0) };
    // a fading hairline on the inner side, tagged with what the column carries
    let rx = if side == 0 { x1 + 2.5 * k } else { x0 - 2.5 * k };
    p.rule(rx, col.y, rx, col.bottom(), 0.6 * k, rgba(c.acc, 0.3 * a), 0.0);
    ink.put_aligned(if side == 0 { "TLM" } else { "EVT" }, tx, col.y - ink.lh(&tag_st), &tag_st, align);
    if data.is_empty() {
        let st = crate::hud::text::TextStyle { color: rgba(c.faint, 0.7 * a), ..st };
        ink.put_aligned("—", tx, col.bottom() - lh, &st, align);
        return;
    }
    let rows = ((col.h / lh) as usize).min(data.len());
    let fade_top = col.h * 0.28;
    let fade_bottom = col.h * 0.06;
    for j in 0..rows {
        let Some(word) = data.newest(j) else { break };
        let y = col.bottom() - lh * (j as f32 + 1.0) + data.lag * lh;
        if y < col.y - lh || y > col.bottom() {
            continue;
        }
        let fade = smoothstep(col.y, col.y + fade_top, y) * smoothstep(col.bottom(), col.bottom() - fade_bottom, y + lh * 0.5);
        let newest = j == 0;
        let color = if newest { mix(c.acc2, WHITE, 0.35) } else { mix(c.acc, c.dim, 0.3) };
        let alpha = if newest { 0.95 } else { 0.5 - 0.25 * (j as f32 / rows as f32) } * fade * a;
        if alpha <= 0.01 {
            continue;
        }
        let st = crate::hud::text::TextStyle { color: rgba(color, alpha), ..st };
        if digits == 4 {
            ink.put_fmt(format_args!("{word:04X}"), tx, y, &st, align);
        } else {
            ink.put_fmt(format_args!("{:02X}", word & 0xFF), tx, y, &st, align);
        }
        if newest {
            let gx = if side == 0 { x1 + 2.5 * k } else { x0 - 2.5 * k };
            p.diamond(gx, y + lh * 0.5, 3.0 * k, 0.0, rgba(c.acc2, 0.9 * a), 1.5 * k);
        }
    }
}

/// One status LED: dot + glow + hairline ring + label; returns the x after the label.
fn led(p: &mut Painter, ink: &mut Ink, x: f32, cy: f32, label: &str, color: Rgb, level: f32, label_c: Rgb, a: f32) -> f32 {
    let s = p.s;
    let lvl = level.clamp(0.0, 1.0);
    p.glow(x, cy, 3.6 * s, rgba(color, 0.55 * lvl * a));
    p.fill(Rect::centered(x, cy, 4.4 * s, 4.4 * s), 2.2 * s, rgba(mix(color, WHITE, 0.3 * lvl), (0.25 + 0.75 * lvl) * a));
    p.ring(x, cy, 4.4 * s, 0.6 * s, rgba(color, 0.4 * a), 0.0);
    let st = ink.st(FontFace::Display, 6.8, rgba(label_c, 0.9 * a)).tracking(0.3);
    let lh = ink.lh(&st);
    let w = ink.put(label, x + 8.0 * s, cy - lh * 0.5, &st)[0];
    x + 8.0 * s + w + 12.0 * s
}

fn top_left(c: &Ctx, p: &mut Painter, ink: &mut Ink, z: Rect, a: f32) {
    let k = c.l.k;
    let st = c.st;
    let head = ink.st(FontFace::Display, 7.5, rgba(mix(c.acc, WHITE, 0.25), 0.85 * a)).tracking(0.4).glow(0.3);
    let mono = ink.st(FontFace::Mono, 8.0, rgba(c.dim, 0.95 * a));
    let lab = ink.st(FontFace::Display, 6.5, rgba(c.faint, 0.95 * a)).tracking(0.3);
    let mut x = z.x;
    let block = ink.lh(&head) + 22.0 * k;
    let y = z.y + ((z.h - block) * 0.5).max(2.0 * k);
    x += ink.put("KRATOS//SYS", x, y, &head)[0] + 12.0 * k;
    let ly = y + (ink.lh(&head) - ink.lh(&lab)) * 0.5;
    x += ink.put("SID", x, ly, &lab)[0] + 4.0 * k;
    x += ink.put_fmt(format_args!("{:05X}", st.session_id), x, y, &mono, 0)[0] + 10.0 * k;
    x += ink.put("T+", x, ly, &lab)[0] + 2.0 * k;
    let secs = st.now.max(0.0) as u64;
    ink.put_fmt(format_args!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60), x, y, &mono, 0);

    // status LEDs
    let row = y + ink.lh(&head) + 9.0 * k;
    let w = st.weight_values();
    let brain = st.brain.trim();
    let brain_off = brain.is_empty() || brain.get(..7).is_some_and(|w| w.eq_ignore_ascii_case("offline"));
    let (b_col, b_lvl) = if w[2] > 0.3 {
        (c.acc2, blink(c, 3.0, 0.5))
    } else if brain_off {
        (c.warn, 0.8)
    } else {
        (c.good, 1.0)
    };
    let (v_col, v_lvl) = if st.voice_active { (c.acc, 0.55 + 0.45 * st.cadence.max(blink(c, 0.8, 0.85) - 0.2)) } else { (c.faint, 0.2) };
    let (s_col, s_lvl) = if st.halted() {
        (c.alert, blink(c, 4.0, 0.5))
    } else if st.confirm_pending() {
        (c.warn, blink(c, 2.0, 0.5))
    } else if st.sealed {
        (c.acc, 0.9)
    } else {
        (c.good, 1.0)
    };
    let tel = &st.telemetry;
    let (n_col, n_lvl) = if !tel.received {
        (c.faint, 0.2)
    } else {
        let rate = (tel.snap.download_kbps + tel.snap.upload_kbps).max(0.0) as f32;
        if rate > 1.0 {
            (c.acc2, blink(c, 1.0 + rate.log10().clamp(0.0, 4.0), 0.5))
        } else {
            (c.acc2, 0.45)
        }
    };
    let (m_col, m_lvl) = if st.memories() > 0 { (c.good, 0.55 + 0.45 * st.memory_pulse) } else { (c.faint, 0.2) };
    let mut lx = z.x + 3.0 * k;
    for (label, col, lvl) in
        [("BRN", b_col, b_lvl), ("VOX", v_col, v_lvl), ("SAF", s_col, s_lvl), ("NET", n_col, n_lvl), ("CRB", m_col, m_lvl)]
    {
        if lx > z.right() - 30.0 * k {
            break;
        }
        lx = led(p, ink, lx, row, label, col, lvl, c.dim, a);
    }
    // scanner rule under the cluster: a travelling dot on a fading hairline
    let ry = row + 10.0 * k;
    if ry < z.bottom() {
        let x1 = (z.x + 230.0 * k).min(z.right());
        p.rule(z.x, ry, x1, ry, 0.6 * k, rgba(c.acc, 0.35 * a), 0.0);
        let u = if st.motion { 0.5 + 0.5 * (c.t * 0.9).sin() } else { 0.5 };
        p.glow(z.x + (x1 - z.x) * u, ry, 2.2 * k, rgba(c.acc2, 0.7 * a));
    }
}

fn top_right(c: &Ctx, p: &mut Painter, ink: &mut Ink, z: Rect, a: f32) {
    let k = c.l.k;
    let st = c.st;
    let mono = ink.st(FontFace::Mono, 8.0, rgba(c.text, 0.85 * a));
    let lab = ink.st(FontFace::Display, 6.5, rgba(c.faint, 0.95 * a)).tracking(0.3);
    let right = z.right();
    let small_h = ink.lh(&ink.st(FontFace::Mono, 6.5, [1.0; 4]));
    let block = ink.lh(&mono) + 20.0 * k + small_h;
    let y = z.y + ((z.h - block) * 0.5).max(2.0 * k);
    let ly = y + (ink.lh(&mono) - ink.lh(&lab)) * 0.5;
    // right → left: SEQ word, EVT count
    let mut x = right;
    let seq = st.data_cols[1].newest(0);
    x -= match seq {
        Some(word) => ink.put_fmt(format_args!("{word:04X}"), x, y, &mono, 2)[0],
        None => ink.put_right("—", x, y, &mono)[0],
    } + 4.0 * k;
    x -= ink.put_right("SEQ", x, ly, &lab)[0] + 12.0 * k;
    x -= ink.put_fmt(format_args!("{:06}", st.events_seen), x, y, &mono, 2)[0] + 4.0 * k;
    ink.put_right("EVT", x, ly, &lab);

    // barcode generated from the session id and the event count
    let bh = 11.0 * k;
    let by = y + ink.lh(&mono) + 6.0 * k;
    if by + bh > z.bottom() {
        return;
    }
    let bw = (150.0 * k).min(z.w);
    let code = mix64((u64::from(st.session_id) << 32) ^ st.events_seen);
    const BARS: usize = 44;
    let units: f32 = (0..BARS).map(|i| 2.0 + ((code >> (i % 64)) & 1) as f32).sum::<f32>() + 1.0;
    let u = bw / units;
    let mut bx = right - bw;
    let scan = 1.0 - st.event_pulse;
    for i in 0..BARS {
        let wide = (code >> (i % 64)) & 1 == 1;
        let bwid = if wide { 2.0 * u } else { u };
        let tall = if i % 11 == 0 { 1.0 } else { 0.78 };
        let lit = st.event_pulse > 0.0 && ((bx - (right - bw)) / bw - scan).abs() < 0.08;
        let col = if lit { mix(c.acc2, WHITE, 0.5) } else { c.acc };
        p.line(
            bx + bwid * 0.5,
            by + bh * (1.0 - tall),
            bx + bwid * 0.5,
            by + bh,
            bwid * 0.8,
            rgba(col, (if lit { 0.95 } else { 0.55 }) * a),
        );
        bx += bwid + u;
    }
    if st.event_pulse > 0.0 {
        let sx = right - bw + bw * scan;
        p.streak(sx, by - 2.0 * k, sx, by + bh + 2.0 * k, 1.0 * k, rgba(mix(c.acc2, WHITE, 0.5), 0.9 * st.event_pulse * a), 3.0 * k);
    }
    // human-readable line under the bars
    let hy = by + bh + 3.0 * k;
    let small = ink.st(FontFace::Mono, 6.5, rgba(c.faint, 0.95 * a)).tracking(0.12);
    if hy + ink.lh(&small) <= z.bottom() + 2.0 * k {
        ink.put_fmt(format_args!("{:05} · {:08X}", st.session_id, (code >> 32) as u32), right, hy, &small, 2);
    }
}

/// Mini radar (feed contacts by age) + oscilloscope strip (spectrum + level history).
fn scope(c: &Ctx, p: &mut Painter, ink: &mut Ink, z: Rect, a: f32) {
    let k = c.l.k;
    let st = c.st;
    let r = (z.h * 0.42).min(44.0 * k);
    let (cx, cy) = (z.x + r + 4.0 * k, z.cy());
    // radar body
    p.glow(cx, cy, r * 0.9, rgba(mix(c.acc, [0.0; 3], 0.5), 0.08 * a));
    for f in [1.0f32, 0.66, 0.33] {
        p.ring(cx, cy, r * f, 0.6 * k, rgba(c.acc, (0.18 + 0.12 * f) * a), 0.0);
    }
    p.line(cx - r, cy, cx + r, cy, 0.5 * k, rgba(c.acc, 0.16 * a));
    p.line(cx, cy - r, cx, cy + r, 0.5 * k, rgba(c.acc, 0.16 * a));
    p.ticks(cx, cy, r + 2.0 * k, r + 4.5 * k, 0.0, TAU, 72.0, 6.0, 2.0 * k, 0.5 * k, rgba(c.acc, 0.3 * a), rgba(c.acc2, 0.7 * a));
    let sweep = (c.spin() * 12.0).rem_euclid(TAU);
    // trailing wedge: a thick butt-ended arc with a colour sweep
    p.arc_prim(cx, cy, r * 0.5, r, sweep - 1.0, sweep, rgba(c.acc, 0.0), rgba(c.acc, 0.3 * a), 0.0, 0.0, false, 0.0, true);
    let tip = polar(cx, cy, r, sweep);
    p.line_glow(cx, cy, tip[0], tip[1], 0.9 * k, rgba(mix(c.acc2, WHITE, 0.3), 0.85 * a), 2.0 * k);
    // contacts: feed entries, bearing from their title, range by age (2 min full scale)
    const RANGE_SECS: f32 = 120.0;
    let mut contacts = 0u32;
    for item in st.feed.iter().take(12) {
        let age = (st.now - item.born).max(0.0) as f32;
        if age > RANGE_SECS {
            continue;
        }
        contacts += 1;
        let bearing = f32::from(id16(&item.entry.title)) / 65_535.0 * TAU;
        let pos = polar(cx, cy, r * (0.12 + 0.85 * age / RANGE_SECS), bearing);
        let since = (sweep - bearing).rem_euclid(TAU);
        let lit = (-since * 1.4).exp();
        let col = kind_color(c, item.entry.kind, item.entry.ok);
        p.glow(pos[0], pos[1], (1.8 + 2.0 * lit) * k, rgba(col, (0.35 + 0.65 * lit) * a));
        p.fill(Rect::centered(pos[0], pos[1], 2.6 * k, 2.6 * k), 1.3 * k, rgba(mix(col, WHITE, 0.4), (0.5 + 0.5 * lit) * a));
    }
    p.glow(cx, cy, 1.8 * k, rgba(c.acc2, 0.9 * a));

    // oscilloscope strip
    let ox0 = cx + r + 16.0 * k;
    let ox1 = z.right();
    if ox1 - ox0 < 80.0 * k {
        return;
    }
    let head = ink.st(FontFace::Display, 7.0, rgba(mix(c.acc, WHITE, 0.2), 0.9 * a)).tracking(0.38);
    let mono = ink.st(FontFace::Mono, 7.5, rgba(c.dim, 0.95 * a));
    let lab = ink.st(FontFace::Display, 6.2, rgba(c.faint, 0.95 * a)).tracking(0.3);
    let hy = z.y + 1.0 * k;
    let mut hx = ox0;
    hx += ink.put("OSC", hx, hy, &head)[0] + 6.0 * k;
    let src = if st.spectrum_mix.value > 0.5 { "SPEECH OUT" } else { "MIC IN" };
    let lab_y = hy + (ink.lh(&head) - ink.lh(&lab)) * 0.5;
    hx += ink.put(src, hx, lab_y, &lab)[0] + 10.0 * k;
    ink.put("CONTACTS", hx, lab_y, &lab);
    let cw = ink.measure("CONTACTS", &lab)[0];
    ink.put_fmt(format_args!(" {contacts:02}"), hx + cw, hy, &mono, 0);
    let peak = st.level_hist.max();
    ink.put_fmt(format_args!("PK {:02.0}%", (peak * 100.0).min(99.0)), ox1, hy, &mono, 2);

    let top = hy + ink.lh(&head) + 4.0 * k;
    let bars_h = 10.0 * k;
    let bottom = z.bottom() - bars_h - 3.0 * k;
    if bottom - top < 12.0 * k {
        return;
    }
    let mid = (top + bottom) * 0.5;
    let half = (bottom - top) * 0.5;
    // graticule: fading top/bottom rules, dashed centre line, tenth ticks
    p.rule(ox0, top, ox1, top, 0.5 * k, rgba(c.acc, 0.25 * a), 0.0);
    p.rule(ox0, bottom, ox1, bottom, 0.5 * k, rgba(c.acc, 0.25 * a), 0.0);
    let dash = (ox1 - ox0) / 40.0;
    for i in 0..40 {
        let x = ox0 + i as f32 * dash;
        p.line(x, mid, x + dash * 0.45, mid, 0.5 * k, rgba(c.acc, 0.16 * a));
    }
    for i in 0..=10 {
        let x = ox0 + (ox1 - ox0) * i as f32 / 10.0;
        let len = if i % 5 == 0 { 4.0 * k } else { 2.0 * k };
        p.line(x, bottom, x, bottom - len, 0.5 * k, rgba(c.acc, 0.35 * a));
    }
    // trace: the live spectrum resynthesised as a waveform (12 bands of 4 bins)
    let mut amp = [0.0f32; 12];
    for (b, slot) in amp.iter_mut().enumerate() {
        *slot = st.spectrum[b * 4..b * 4 + 4].iter().sum::<f32>() * 0.25;
    }
    let total: f32 = amp.iter().sum::<f32>().max(1e-4);
    let gain = half * 0.92 * (total * 2.2).min(1.0) / total;
    let live = (total * 4.0).min(1.0);
    const N: usize = 72;
    let mut prev = [ox0, mid];
    let col = mix(c.acc, c.acc2, 0.35);
    for i in 0..=N {
        let u = i as f32 / N as f32;
        let mut v = 0.0;
        for (b, &ab) in amp.iter().enumerate() {
            if ab > 1e-4 {
                let f = b as f32 + 1.0;
                v += ab * (TAU * f * 0.75 * u + c.t * (2.0 + 1.3 * f)).sin();
            }
        }
        let taper = (PI * u).sin().sqrt();
        let pt = [ox0 + (ox1 - ox0) * u, mid - v * gain * taper];
        if i > 0 {
            p.line_glow(prev[0], prev[1], pt[0], pt[1], 0.9 * k, rgba(col, (0.55 + 0.4 * live) * a), (1.2 + 1.6 * live) * k);
        }
        prev = pt;
    }
    // level history: the active level sampled at LEVEL_RATE, newest on the right
    let n = st.level_hist.len();
    let span = (ox1 - ox0) / HISTORY_LEN as f32;
    let base = z.bottom();
    p.line(ox0, base, ox1, base, 0.5 * k, rgba(c.acc, 0.22 * a));
    for i in 0..n {
        let v = st.level_hist.get(i);
        if v < 0.01 {
            continue;
        }
        let x = ox1 - (n - i) as f32 * span + span * 0.5;
        p.line(x, base, x, base - bars_h * v.min(1.0), span * 0.55, rgba(c.acc2, (0.35 + 0.5 * v) * a));
    }
    let secs = HISTORY_LEN as f64 / LEVEL_RATE;
    ink.put_fmt(format_args!("{secs:.1}S"), ox0, base - bars_h - ink.lh(&lab) * 0.2, &lab, 0);
}

/// Value colour of a 0..1 load: accent, then warning, then alert.
fn load_color(c: &Ctx, v: f32) -> Rgb {
    if v >= 0.9 {
        c.alert
    } else if v >= 0.75 {
        mix(c.acc, c.warn, ((v - 0.75) / 0.15).clamp(0.0, 1.0))
    } else {
        c.acc
    }
}

fn integrity(c: &Ctx, p: &mut Painter, ink: &mut Ink, z: Rect, a: f32) {
    let k = c.l.k;
    let st = c.st;
    let tel = &st.telemetry;
    let head = ink.st(FontFace::Display, 7.0, rgba(mix(c.acc, WHITE, 0.2), 0.9 * a)).tracking(0.38);
    let lab = ink.st(FontFace::Display, 6.2, rgba(c.dim, 0.95 * a)).tracking(0.3);
    let head_h = ink.lh(&head) + 4.0 * k;
    let lab_h = ink.lh(&lab);
    let r = (15.0 * k).min((z.h - head_h - lab_h - 12.0 * k) * 0.5);
    if r < 7.0 * k {
        return;
    }
    let pitch = 2.0 * r + 24.0 * k;
    let total = 4.0 * pitch - 24.0 * k;
    if total > z.w {
        return;
    }
    let x_left = z.right() - total;
    let cy = z.y + head_h + r + 5.0 * k;
    // header: title left, verdict right (from the live peak load)
    let peak = tel.cpu.value.max(tel.mem.value).max(tel.disk.value);
    let (verdict, vcol) = if !tel.received {
        ("ACQUIRING", c.faint)
    } else if peak >= 0.9 {
        ("CRITICAL", c.alert)
    } else if peak >= 0.75 {
        ("ELEVATED", c.warn)
    } else {
        ("NOMINAL", c.good)
    };
    let vst = ink.st(FontFace::Display, 6.5, rgba(vcol, 0.95 * a)).tracking(0.34).glow(0.25);
    let vy = z.y + (ink.lh(&head) - ink.lh(&vst)) * 0.5;
    let vw = ink.put_right(verdict, z.right(), vy, &vst)[0];
    let room = total - vw - 18.0 * k;
    let title = if ink.measure("SYSTEM INTEGRITY", &head)[0] <= room { "SYSTEM INTEGRITY" } else { "INTEGRITY" };
    ink.put(title, x_left, z.y, &head);
    let led_a = if tel.received { blink(c, 0.6, 0.8) } else { blink(c, 2.0, 0.5) };
    p.glow(z.right() - vw - 8.0 * k, vy + ink.lh(&vst) * 0.5, 2.4 * k, rgba(vcol, 0.8 * led_a * a));
    let ry = z.y + ink.lh(&head) + 1.0 * k;
    p.rule(x_left, ry, z.right(), ry, 0.5 * k, rgba(c.acc, 0.3 * a), 0.0);

    let mono = ink.st(FontFace::Mono, 7.5, rgba(c.text, 0.95 * a));
    let net_kbps = (tel.snap.download_kbps + tel.snap.upload_kbps).max(0.0);
    let metrics = [("CPU", tel.cpu.value), ("MEM", tel.mem.value), ("DSK", tel.disk.value), ("NET", tel.net.value)];
    const SEGMENTS: f32 = 24.0;
    for (i, (label, v)) in metrics.iter().enumerate() {
        let v = v.clamp(0.0, 1.0);
        let cx = x_left + r + i as f32 * pitch;
        let col = load_color(c, v);
        p.arc_dashed(cx, cy, r, 2.2 * k, 0.0, TAU, SEGMENTS, 0.62, rgba(c.acc, 0.16 * a));
        let lit = if tel.received { (v * SEGMENTS).round() } else { 0.0 };
        if lit >= 1.0 {
            let end = lit / SEGMENTS * TAU;
            p.arc_dashed(cx, cy, r, 2.2 * k, 0.0, end, lit, 0.62, rgba(col, 0.92 * a));
            let hp = polar(cx, cy, r, end);
            p.glow(hp[0], hp[1], 2.6 * k, rgba(col, 0.6 * a));
        }
        p.ring(cx, cy, r + 4.0 * k, 0.5 * k, rgba(c.acc, 0.22 * a), 0.0);
        p.ticks(cx, cy, r + 4.5 * k, r + 6.0 * k, 0.0, TAU, 8.0, 2.0, 1.0 * k, 0.5 * k, rgba(c.acc, 0.3 * a), rgba(c.acc2, 0.6 * a));
        // orbiting marker: faster with load
        let orbit = c.spin() * (2.0 + 10.0 * v) + i as f32 * 1.7;
        let mp = polar(cx, cy, r + 4.0 * k, orbit);
        p.diamond(mp[0], mp[1], 2.6 * k, 0.0, rgba(c.acc2, 0.85 * a), 1.0 * k);
        let ty = cy - ink.lh(&mono) * 0.5;
        if !tel.received {
            ink.put_center("—", cx, ty, &mono);
        } else if *label == "NET" {
            if net_kbps < 1000.0 {
                ink.put_fmt(format_args!("{net_kbps:.0}K"), cx, ty, &mono, 1);
            } else {
                ink.put_fmt(format_args!("{:.1}M", net_kbps / 1000.0), cx, ty, &mono, 1);
            }
        } else {
            ink.put_fmt(format_args!("{:02.0}", (v * 100.0).min(99.0)), cx, ty, &mono, 1);
        }
        ink.put_center(label, cx, cy + r + 7.0 * k, &lab);
    }
}

/// Pointer reticle + coordinate readout trailing it on a leader line (screen space, drawn
/// on top of the overlay; hidden over interactive controls).
pub(super) fn pointer(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let st = c.st;
    let vis = st.pointer_vis.value.clamp(0.0, 1.0) * c.boot;
    let Some([px, py]) = st.pointer else { return };
    if vis <= 0.01 || c.l.detail.density == Density::Calm {
        return;
    }
    let l = c.l;
    let k = l.k;
    let over_control = st.hover.is_some();
    let rot = c.spin() * 3.0 + c.t * 0.4;
    reticle(p, px, py, 12.0 * k, rot, mix(c.acc, WHITE, 0.15), (if over_control { 0.3 } else { 0.75 }) * vis);
    if over_control {
        return;
    }
    // the readout trails the pointer (spring), joined to it by a leader line
    let tx = st.pointer_trail[0].value;
    let ty = st.pointer_trail[1].value;
    let sx = if tx > l.width - 150.0 * k { -1.0 } else { 1.0 };
    let sy = if ty < 70.0 * k { 1.0 } else { -1.0 };
    let elbow = [tx + sx * 20.0 * k, ty + sy * 20.0 * k];
    let shelf = 86.0 * k;
    let end = [elbow[0] + sx * shelf, elbow[1]];
    let a = 0.85 * vis;
    // leader starts at the reticle ring, not under the cursor
    let dx = elbow[0] - px;
    let dy = elbow[1] - py;
    let len = (dx * dx + dy * dy).sqrt().max(1e-3);
    let start = [px + dx / len * 15.0 * k, py + dy / len * 15.0 * k];
    if len > 16.0 * k {
        p.line(start[0], start[1], elbow[0], elbow[1], 0.7 * k, rgba(c.acc, 0.55 * a));
    }
    p.rule(elbow[0], elbow[1], end[0], end[1], 0.8 * k, rgba(c.acc, 0.7 * a), 0.0);
    p.diamond(elbow[0], elbow[1], 3.2 * k, 0.0, rgba(c.acc2, 0.9 * a), 1.2 * k);
    let (ox, oy, frame_lab) = match st.screen_origin {
        Some([ox, oy]) => (ox, oy, "MON"),
        None => (0.0, 0.0, "WIN"),
    };
    let mono = ink.st(FontFace::Mono, 8.5, rgba(mix(c.text, c.acc, 0.2), a)).glow(0.25);
    let lab = ink.st(FontFace::Display, 6.2, rgba(c.faint, a)).tracking(0.3);
    let (align, x) = if sx > 0.0 { (0u8, elbow[0] + 4.0 * k) } else { (2u8, elbow[0] - 4.0 * k) };
    let mh = ink.lh(&mono);
    let (ty_text, ty_lab) =
        if sy < 0.0 { (elbow[1] - mh - 1.0 * k, elbow[1] + 2.0 * k) } else { (elbow[1] + 2.0 * k, elbow[1] - ink.lh(&lab) - 1.0 * k) };
    let gx = (ox + px).round().max(0.0) as u32;
    let gy = (oy + py).round().max(0.0) as u32;
    ink.put_fmt(format_args!("X {gx:04}  Y {gy:04}"), x, ty_text, &mono, align);
    ink.put_fmt(format_args!("{frame_lab} · {:.2}x", l.dpi), x, ty_lab, &lab, align);
}

/// Target-lock brackets around the active-window block (wing-local px): they snap in
/// with an overshoot every time the foreground app or title changes.
pub(super) fn target_lock(c: &Ctx, p: &mut Painter, ink: &mut Ink, r: Rect, app: &str) {
    if c.l.detail.density == Density::Calm {
        return;
    }
    let s = p.s;
    let st = c.st;
    let tst = ink.st(FontFace::Mono, 6.5, rgba(c.faint, 0.95)).tracking(0.1);
    let lh = ink.lh(&tst);
    if app.trim().is_empty() {
        // nothing in the foreground to lock onto: open brackets, searching
        p.brackets(r, 7.0 * s, 0.8 * s, rgba(c.acc, 0.3), 0.0);
        let scan = if st.motion { (c.t * 1.5).fract() } else { 0.5 };
        let y = r.y + r.h * scan;
        p.rule(r.x + 4.0 * s, y, r.right() - 4.0 * s, y, 0.6 * s, rgba(c.acc, 0.35), 2.0 * s);
        ink.put_right("TGT ---- · SCAN", r.right() - 8.0 * s, r.bottom() - lh - 3.0 * s, &tst);
        return;
    }
    let since = st.context_switched_at.map(|at| (st.now - at).max(0.0) as f32).unwrap_or(10.0);
    let kf = if st.motion { (since / 0.38).clamp(0.0, 1.0) } else { 1.0 };
    let grow = (1.0 - ease_out_back(kf)) * 18.0 * s;
    let flash = 1.0 - ease_out(kf);
    let rr = r.inset(-grow);
    p.brackets(rr, 14.0 * s, 1.5 * s, rgba(mix(c.acc, WHITE, 0.25 + 0.4 * flash), 0.8 + 0.2 * flash), (3.0 + 4.0 * flash) * s);
    if flash > 0.01 {
        p.glow_wide(rr.cx(), rr.cy(), rr.w * 0.4, 0.3, rgba(c.acc, 0.12 * flash));
    }
    reticle(p, rr.right(), rr.y, 4.5 * s, c.spin() * 4.0, c.acc2, 0.9);
    ink.put_fmt(format_args!("TGT {:04X} · LOCK", id16(app)), rr.right() - 8.0 * s, rr.bottom() - lh - 3.0 * s, &tst, 2);
}

/// Thin vertical sweep across the left wing on every telemetry sample (wing-local px).
pub(super) fn telemetry_sweep(c: &Ctx, p: &mut Painter, size: [f32; 2]) {
    let pulse = c.st.telemetry_pulse;
    if pulse <= 0.02 || !c.st.motion || c.l.detail.density == Density::Calm {
        return;
    }
    let s = p.s;
    let [tw, th] = size;
    let x = 10.0 * s + (tw - 20.0 * s) * (1.0 - pulse);
    p.streak(x, 12.0 * s, x, th - 12.0 * s, 0.8 * s, rgba(mix(c.acc2, WHITE, 0.3), 0.22 * pulse), 3.0 * s);
    let trail = (24.0 * s).min(x);
    p.fill_hgrad(Rect::new(x - trail, 12.0 * s, trail, th - 24.0 * s), rgba(c.acc, 0.0), rgba(c.acc, 0.05 * pulse));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::ui::tests::layouts;

    fn forbidden(l: &Layout) -> Vec<(&'static str, Rect)> {
        let r = l.r * 1.06;
        vec![
            ("core", Rect::centered(l.cx, l.cy, 2.0 * r, 2.0 * r)),
            ("captions", l.captions),
            ("capsule", l.capsule),
            ("toast", Rect::new(l.toast.x, l.toast.y, l.toast.w, l.toast.h * 4.0)),
            ("minimize", l.minimize),
            ("close", l.close),
            ("left wing", wing_reach(l, 0)),
            ("right wing", wing_reach(l, 1)),
            ("band", Rect::new(l.band.0, 0.0, l.band.1 - l.band.0, l.height)),
        ]
    }

    #[test]
    fn detail_zones_never_overlap_core_captions_capsule_wings_or_controls() {
        for l in layouts() {
            let d = &l.detail;
            for zone in d.rects().filter(|z| d.columns.iter().all(|c| c.as_ref() != Some(z))) {
                assert!(zone.w > 0.0 && zone.h > 0.0);
                assert!(zone.x >= 0.0 && zone.y >= 0.0 && zone.right() <= l.width && zone.bottom() <= l.height, "{zone:?} off screen");
                for (name, f) in forbidden(&l) {
                    assert!(!zone.intersects(&f), "{zone:?} overlaps the {name} {f:?} at {}×{}", l.width, l.height);
                }
            }
            for col in d.columns.iter().flatten() {
                for (name, f) in forbidden(&l).into_iter().filter(|(n, _)| !n.ends_with("wing")) {
                    assert!(!col.intersects(&f), "column {col:?} overlaps the {name} at {}×{}", l.width, l.height);
                }
            }
            // the zones are disjoint from each other
            let zones: Vec<Rect> = d.rects().collect();
            for (i, a) in zones.iter().enumerate() {
                for b in zones.iter().skip(i + 1) {
                    assert!(!a.intersects(b), "{a:?} overlaps {b:?}");
                }
            }
        }
    }

    #[test]
    fn the_reference_layout_has_every_instrument() {
        let l = Layout::compute(1600.0, 900.0, 1.0);
        let d = &l.detail;
        assert!(d.top_left.is_some() && d.top_right.is_some(), "{d:?}");
        assert!(d.scope.is_some() && d.integrity.is_some(), "{d:?}");
        assert!(d.columns.iter().all(Option::is_some), "{d:?}");
        let big = Layout::compute(3840.0, 2160.0, 2.0);
        assert!(big.detail.rects().count() == 6, "{:?}", big.detail);
    }

    #[test]
    fn rest_pose_columns_stay_outside_the_wing_at_rest() {
        for l in layouts() {
            if let Some(col) = l.detail.columns[0] {
                let c = frame::wing_corners(l.wings[0].rect.array(), l.wings[0].hinge, WING_YAW, WING_PITCH, &l.camera);
                assert!(c.iter().all(|p| p[0] >= col.right()), "left column under the wing");
            }
            if let Some(col) = l.detail.columns[1] {
                let c = frame::wing_corners(l.wings[1].rect.array(), l.wings[1].hinge, WING_YAW, WING_PITCH, &l.camera);
                assert!(c.iter().all(|p| p[0] <= col.x), "right column under the wing");
            }
        }
    }

    /// Visual check with the pointer inside the window and a context switch in flight:
    /// `KRATOS_DETAIL_OUT=/path.png cargo test -p kratos-app render_detail_preview -- --ignored`.
    #[test]
    #[ignore = "renders with the software GPU"]
    fn render_detail_preview() {
        use crate::hud::state::{AudioFrame, HudState, Prefs};
        use kratos_core::{ActiveContext, AssistantMode, FeedEntry, FeedKind, KratosConfig, KratosEvent};
        let out = std::env::var("KRATOS_DETAIL_OUT").unwrap_or_else(|_| "/tmp/kratos-detail.png".into());
        let mode = match std::env::var("KRATOS_DETAIL_MODE").as_deref() {
            Ok("listening") => AssistantMode::Listening,
            Ok("executing") => AssistantMode::Executing,
            Ok("halted") => AssistantMode::Halted,
            _ => AssistantMode::Idle,
        };
        let cfg = KratosConfig::default();
        let live = crate::live::collect(&cfg, std::path::Path::new("kratos.toml"));
        let orb = crate::hud::theme::DEFAULT_ORB_SRGB;
        let (theme, _) = crate::hud::theme::Theme::resolve("orb", orb);
        let mut state = HudState::new(live.info(), theme, true, AssistantMode::Idle);
        state.configure(Prefs { lock_on_start: false, ..Prefs::from_config(&cfg) });
        let mut t = 0.0;
        let mut step = |state: &mut HudState, secs: f64| {
            for _ in 0..(secs * 60.0) as usize {
                t += 1.0 / 60.0;
                state.tick(t, &AudioFrame::SILENT);
            }
        };
        step(&mut state, 1.6);
        for event in live.events() {
            state.apply(event);
        }
        for (i, title) in ["Briefing", "Telemetry", "Open editor"].iter().enumerate() {
            state.apply(KratosEvent::Feed {
                entry: FeedEntry {
                    kind: if i == 2 { FeedKind::Tool } else { FeedKind::Info },
                    title: (*title).into(),
                    detail: String::new(),
                    ok: Some(true),
                    elapsed_ms: Some(12.0 * i as f32),
                    at_unix_ms: 0,
                },
            });
            step(&mut state, 3.0);
        }
        state.apply(KratosEvent::Mode { mode });
        state.apply(KratosEvent::Context {
            context: ActiveContext {
                app: "Code".into(),
                title: "detail.rs — kratos".into(),
                category: "coding".into(),
                focus_secs: 754,
                overdrive: false,
            },
        });
        state.set_pointer(Some([1050.0, 300.0]), [1600.0, 900.0]);
        step(&mut state, 0.2);
        state.set_pointer(Some([1120.0, 260.0]), [1600.0, 900.0]);
        step(&mut state, 0.12);
        let (device, queue, _) = crate::hud::gpu::headless_device().expect("software adapter");
        crate::hud::render_png(std::path::Path::new(&out), 1600, 900, &mut state, 6000, orb, false, (device, queue)).expect("render");
    }

    #[test]
    fn ids_are_stable_and_spread() {
        assert_eq!(id16("Code"), id16("Code"));
        assert_ne!(id16("Code"), id16("Chrome"));
        assert_ne!(mix64(1), mix64(2));
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5 && ease_out_back(0.0).abs() < 1e-5);
        // the overshoot is what makes the brackets "snap"
        assert!((0..100).map(|i| ease_out_back(i as f32 / 100.0)).any(|v| v > 1.0));
    }
}
