//! SETTINGS › APPEARANCE › MOMENT EFFECTS: the master switch and a compact
//! grid of glass chips, one per effect ([`kratos_core::moments::MomentKind`]).
//! Model: [`crate::hud::settings::SettingsPanel::effects`].

use super::super::settings::SettingsHit;
use super::{rgba, Ctx, Ink, Painter, Rect, WHITE};
use crate::hud::input::Region;
use crate::hud::state::Hit;
use crate::hud::text::FontFace;
use crate::hud::theme::mix;
use crate::hud::ui::BuildOutput;
use kratos_core::moments::MomentKind;

fn hover(c: &Ctx, hit: SettingsHit) -> f32 {
    if c.st.hover == Some(Hit::Settings(hit)) {
        c.hover(Hit::Settings(hit)).min(1.0)
    } else {
        0.0
    }
}

/// Draws the group from `y` down, never below `bottom`; returns where it ended.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, x: f32, y: f32, w: f32, bottom: f32, a: f32) -> f32 {
    let k = c.l.k;
    let fx = c.st.settings.effects;
    if y + 20.0 * k > bottom {
        return y;
    }
    // master switch row
    let r = super::settings_view::toggle(c, p, out, x, y, fx.enabled, SettingsHit::Effects, a);
    let tst = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
    let fitted = ink.fit("Moment effects", &tst, (x + w - r.right() - 10.0 * k).max(0.0));
    ink.put(&fitted, r.right() + 10.0 * k, r.cy() - ink.lh(&tst) * 0.5, &tst);
    let mut y = r.bottom() + 8.0 * k;
    // two columns of chips
    let gap = 6.0 * k;
    let cw = ((w - gap) * 0.5).max(10.0);
    let ch = 19.0 * k;
    let master = if fx.enabled { 1.0 } else { 0.45 };
    let lst = |ink: &mut Ink, col| ink.st(FontFace::Display, 8.0, col).tracking(0.2);
    for (i, kind) in MomentKind::ALL.iter().enumerate() {
        let row = (i / 2) as f32;
        let cy = y + row * (ch + gap);
        if cy + ch > bottom {
            break;
        }
        let cr = Rect::new(x + (i % 2) as f32 * (cw + gap), cy, cw, ch);
        let hit = SettingsHit::Effect(i as u8);
        let hv = hover(c, hit);
        let on = fx.get(*kind);
        let col = if on { c.acc } else { c.faint };
        let aa = a * master;
        p.fill(cr, cr.h * 0.5, rgba(col, (if on { 0.22 } else { 0.07 } + 0.12 * hv) * aa));
        p.ring_rect(cr, cr.h * 0.5, (0.8 + 0.4 * hv) * k, rgba(mix(col, WHITE, 0.3), (if on { 0.85 } else { 0.45 } + 0.15 * hv) * aa));
        // status dot: lit when on
        let dx = cr.x + 9.0 * k;
        p.fill(Rect::centered(dx, cr.cy(), 5.0 * k, 5.0 * k), 5.0 * k, rgba(mix(col, WHITE, if on { 0.6 } else { 0.1 }), aa));
        if on {
            p.glow(dx, cr.cy(), 7.0 * k, rgba(c.acc, 0.35 * aa));
        }
        let st = lst(ink, rgba(if on { mix(c.acc, WHITE, 0.7) } else { c.dim }, aa));
        let text = ink.fit(kind.label(), &st, cr.w - 22.0 * k);
        ink.put(&text, cr.x + 17.0 * k, cr.cy() - ink.lh(&st) * 0.5, &st);
        out.regions.push(Region::screen(Hit::Settings(hit), cr));
    }
    let rows = MomentKind::COUNT.div_ceil(2) as f32;
    y += rows * (ch + gap);
    y.min(bottom)
}
