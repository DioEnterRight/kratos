//! Spatial HUD layout and frame assembly (HUD Mark II).
//!
//! No top bar, no cards: the composition is the arc core in the middle, two
//! perspective-tilted holographic wings hinged at their inner edges, orbit
//! callouts on radial vectors, the clock riding the core's top arc, captions
//! floating under it and a Liquid Glass command capsule. Structure comes from
//! light — corner brackets, tick rails, luminous rules, radial gauges — never
//! from boxes.
//!
//! [`build`] turns the [`HudState`] into, per frame: UI primitives + text for
//! the two wing textures (wing-local px) and for the screen-space overlay, the
//! core uniforms ([`CoreParams`]), the compositor uniforms ([`FxParams`]: wing
//! homographies with cursor parallax, glass shapes) and the particle heart
//! input. Every number drawn comes from the state (live events, `bus.levels`,
//! config, clock); before a source reports, "—" is drawn.

// Painter/ink helpers take explicit geometry + style arguments by design.
#![allow(clippy::too_many_arguments)]

use super::frame::{self, glass_kind, CoreParams, FxParams, GlassShape, Hinge, WingCamera, WingFx, MAX_GLASS};
use super::gpu::{FrameData, Prim, UiUniforms, LAYER_OVERLAY, LAYER_WING_L, MAX_CLIPS};
use super::input::{Region, WingMap};
use super::orb::OrbInput;
use super::state::{ease_in_out, Caption, FeedItem, Hit, HudState, Kinetic, HISTORY_LEN, HOLD_SECS};
use super::text::{FontFace, TextRenderer, TextStyle};
use super::theme::{mix, rgba, Rgb};
use kratos_core::presence::Issue;
use kratos_core::{AssistantMode, FeedKind, SafetyMode, ToastLevel};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

#[path = "connectors_view.rs"]
mod connectors_view;
#[path = "detail.rs"]
mod detail;
#[path = "instructions_view.rs"]
mod instructions_view;
#[path = "learned_view.rs"]
mod learned_view;
#[path = "memory_view.rs"]
mod memory_view;
#[path = "moments_view.rs"]
mod moments_view;
#[path = "routines_view.rs"]
mod routines_view;
#[path = "settings_view.rs"]
mod settings_view;
#[path = "voicelock_view.rs"]
mod voicelock_view;
#[path = "wake_view.rs"]
mod wake_view;
#[path = "wings.rs"]
mod wings;
pub use detail::{Density, DetailLayout};

const WHITE: Rgb = [1.0, 1.0, 1.0];

/// Reference composition size: everything scales from here with the window.
pub const REF_W: f32 = 1600.0;
pub const REF_H: f32 = 900.0;
/// Reference width of a wing (its content is designed for this many reference px).
pub const REF_WING_W: f32 = 340.0;
/// Wing texture pixels per screen pixel of the flat wing rect (content supersampling).
pub const WING_SUPERSAMPLE: f32 = 1.25;
/// Largest wing texture edge.
pub const MAX_WING_TEX: f32 = 2048.0;
/// Resting wing yaw / pitch (rad) and the extra swing the cursor adds.
pub const WING_YAW: f32 = 0.16;
pub const WING_PITCH: f32 = 0.05;
pub const PARALLAX_TILT: f32 = 0.04;
/// Extra yaw of a folded wing (boot / sealed vault).
pub const WING_FOLD: f32 = 1.12;
/// Parallax depths (HUD3): rings 0.5, callouts 0.7 (the core shader handles its own layers).
pub const DEPTH_CALLOUTS: f32 = 0.7;
pub const DEPTH_RINGS: f32 = 0.5;
/// Nominal width of an orbit callout's text block (reference px × text scale).
pub const CALLOUT_TEXT_W: f32 = 96.0;
/// Orbit callout slots: angles (rad, clockwise from 12 o'clock) are spread over these sectors.
const LEFT_SECTOR: (f32, f32) = (-2.44, -0.70);
const RIGHT_SECTOR: (f32, f32) = (1.05, 2.44);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    pub fn inset(&self, d: f32) -> Rect {
        Rect::new(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }

    #[cfg(test)]
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }

    pub fn centered(cx: f32, cy: f32, w: f32, h: f32) -> Rect {
        Rect::new(cx - w * 0.5, cy - h * 0.5, w, h)
    }

    pub fn array(&self) -> [f32; 4] {
        [self.x, self.y, self.w, self.h]
    }

    /// Bounding box of points.
    pub fn around(points: &[[f32; 2]]) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in points {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

/// Point on a circle; angles are clockwise from 12 o'clock (matches the shaders).
pub fn polar(cx: f32, cy: f32, r: f32, a: f32) -> [f32; 2] {
    [cx + r * a.sin(), cy - r * a.cos()]
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Deterministic hash in 0..1 (for glitch slices and embers — decoration, never data).
fn hash01(n: u32) -> f32 {
    let mut x = n.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    x = ((x >> ((x >> 28) + 4)) ^ x).wrapping_mul(277_803_737);
    ((x >> 22) ^ x) as f32 / u32::MAX as f32
}

/// One holographic wing: flat placement on the screen plane before projection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WingLayout {
    pub rect: Rect,
    pub hinge: Hinge,
    /// Wing texture size (px).
    pub tex: (u32, u32),
}

impl WingLayout {
    /// Wing texture px per screen px.
    pub fn ss(&self) -> f32 {
        self.tex.0 as f32 / self.rect.w.max(1.0)
    }

    /// Wing texture px per reference px of wing content (the wing is always
    /// [`REF_WING_W`] content units wide).
    pub fn content_scale(&self) -> f32 {
        self.tex.0 as f32 / REF_WING_W
    }
}

/// Where everything goes for a given window size (physical px).
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// Window DPI scale factor.
    pub dpi: f32,
    /// Composition scale: physical px per reference px.
    pub k: f32,
    /// Text scale: `k` with a legibility floor.
    pub text_k: f32,
    /// Smallest text size (physical px).
    pub min_text: f32,
    /// Core centre and outer telemetry radius.
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub camera: WingCamera,
    pub wings: [WingLayout; 2],
    /// Free x-range between the wings' projected inner edges.
    pub band: (f32, f32),
    pub capsule: Rect,
    pub mic: Rect,
    pub field: Rect,
    /// VOICE, BRIEF, STOP/RESUME glyph buttons (icon circle + label).
    pub chips: [Rect; 3],
    /// The gear glyph (SETTINGS), icon only, left of the chips.
    pub gear: Rect,
    /// Narrow capsule: icon-only chips.
    pub compact: bool,
    pub captions: Rect,
    pub mode_y: f32,
    pub status_y: f32,
    /// Toast stack: x, y of the first tag, width, height of one tag.
    pub toast: Rect,
    pub minimize: Rect,
    pub close: Rect,
    /// Micro-detail instruments (corners, margins, scope, integrity rings).
    pub detail: DetailLayout,
}

/// Whether a wing's top and bottom stay on screen at every cursor pose.
fn wing_fits_vertically(rect: Rect, cam: &WingCamera, h: f32, margin: f32) -> bool {
    [WING_PITCH - PARALLAX_TILT, WING_PITCH + PARALLAX_TILT].iter().all(|&pitch| {
        let c = frame::wing_corners(rect.array(), Hinge::Right, WING_YAW + PARALLAX_TILT, pitch, cam);
        c.iter().all(|p| p[1] >= margin && p[1] <= h - margin)
    })
}

/// Whether a wing placed at `rect` stays on screen at every pose the cursor can give it.
fn wing_fits(rect: Rect, hinge: Hinge, cam: &WingCamera, w: f32, h: f32, margin: f32) -> bool {
    for yaw in [WING_YAW - PARALLAX_TILT, WING_YAW + PARALLAX_TILT] {
        for pitch in [WING_PITCH - PARALLAX_TILT, WING_PITCH + PARALLAX_TILT] {
            let c = frame::wing_corners(rect.array(), hinge, yaw, pitch, cam);
            if c.iter().any(|p| p[0] < margin || p[0] > w - margin || p[1] < margin || p[1] > h - margin) {
                return false;
            }
        }
    }
    true
}

impl Layout {
    pub fn compute(width: f32, height: f32, dpi: f32) -> Self {
        let w = width.max(64.0);
        let h = height.max(64.0);
        let dpi = dpi.clamp(0.5, 4.0);
        let k = (w / REF_W).min(h / REF_H).max(0.2);
        let text_k = k.max(0.82 * dpi);
        let min_text = 9.0 * dpi;
        let cx = w * 0.5;
        let camera = WingCamera { view_center: [cx, h * 0.5], focal: 1.25 * h };

        // wings: as wide as the reference design allows, hinged as far out as every cursor
        // pose keeps the projected outer edge on screen (perspective magnifies the outer edge)
        let margin = (0.018 * w).max(10.0 * k);
        let ww = (0.215 * w).clamp(280.0 * k, REF_WING_W * k);
        let wcy = 0.49 * h;
        let mut wh = 0.68 * h;
        let probe_hinge = (cx - 140.0 * k).max(ww + margin);
        for _ in 0..40 {
            let probe = Rect::new(probe_hinge - ww, wcy - wh * 0.5, ww, wh);
            if wing_fits_vertically(probe, &camera, h, margin) {
                break;
            }
            wh *= 0.97;
        }
        let fits = |hinge: f32| wing_fits(Rect::new(hinge - ww, wcy - wh * 0.5, ww, wh), Hinge::Right, &camera, w, h, margin);
        let (mut lo, mut hi) = (ww + margin, (cx - 120.0 * k).max(ww + margin));
        let hinge = if fits(lo) {
            lo
        } else {
            for _ in 0..28 {
                let mid = (lo + hi) * 0.5;
                if fits(mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            hi
        };
        let left = Rect::new(hinge - ww, wcy - wh * 0.5, ww, wh);
        let right = Rect::new(w - hinge, left.y, ww, wh);
        let ss = WING_SUPERSAMPLE.min(MAX_WING_TEX / ww.max(1.0)).min(MAX_WING_TEX / wh.max(1.0));
        let tex = ((ww * ss).round().max(1.0) as u32, (wh * ss).round().max(1.0) as u32);
        let wings = [WingLayout { rect: left, hinge: Hinge::Right, tex }, WingLayout { rect: right, hinge: Hinge::Left, tex }];
        let lc = frame::wing_corners(left.array(), Hinge::Right, WING_YAW, WING_PITCH, &camera);
        let rc = frame::wing_corners(right.array(), Hinge::Left, WING_YAW, WING_PITCH, &camera);
        let band =
            (lc.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + 12.0 * k, rc.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - 12.0 * k);
        // window controls (top right glyphs)
        let ctl = (26.0 * k).max(22.0 * dpi);
        let close = Rect::new(w - 12.0 * k - ctl, 10.0 * k, ctl, ctl);
        let minimize = Rect::new(close.x - 8.0 * k - ctl, close.y, ctl, ctl);

        // command capsule
        let cap_h = (54.0 * k).max(40.0 * dpi);
        let cap_w = (720.0 * k).min(w * 0.52).max(cap_h * 6.0);
        let capsule = Rect::new(cx - cap_w * 0.5, h - 24.0 * k - cap_h, cap_w, cap_h);
        let pad = cap_h * 0.13;
        let mic = Rect::new(capsule.x + pad, capsule.y + pad, cap_h - 2.0 * pad, cap_h - 2.0 * pad);
        let icon = cap_h * 0.6;
        let label_w = 46.0 * text_k;
        let compact = capsule.w < 3.0 * (icon + label_w + 14.0 * k) + 260.0 * k;
        let chip_w = if compact { icon } else { icon + 6.0 * k + label_w };
        let gap = 10.0 * k;
        let mut chips = [Rect::default(); 3];
        let mut right_edge = capsule.right() - pad * 1.2;
        for chip in chips.iter_mut().rev() {
            *chip = Rect::new(right_edge - chip_w, capsule.cy() - icon * 0.5, chip_w, icon);
            right_edge = chip.x - gap;
        }
        let gear = Rect::new(chips[0].x - gap - icon, capsule.cy() - icon * 0.5, icon, icon);
        let field_x = mic.right() + 12.0 * k;
        let field = Rect::new(field_x, capsule.y + pad, (gear.x - 12.0 * k - field_x).max(24.0 * k), cap_h - 2.0 * pad);

        // captions, status and mode word stack up from the capsule
        let cap_block = (19.0 * 1.32 * 2.0 + 15.0 * 1.45 + 8.0) * text_k;
        let cw = (860.0 * k).min(band.1 - band.0 - 16.0 * k).max(200.0 * k);
        let captions = Rect::new(cx - cw * 0.5, capsule.y - 10.0 * k - cap_block, cw, cap_block);
        let status_y = captions.y - 6.0 * k - 14.0 * 1.45 * text_k;
        let mode_y = status_y - 2.0 * k - 24.0 * 1.3 * text_k;

        // the core fills what is left, with room for the clock arc above it and the
        // orbit callouts beside it (between the wings)
        let core_bottom = mode_y - 10.0 * k;
        let core_top = 10.0 * k + (17.0 * 1.3 + 10.0 * 1.4 + 18.0) * text_k;
        let grow = 1.06;
        let r_v = (core_bottom - core_top) / (2.0 * grow);
        let avail = cx - band.0 - 14.0 * k * DEPTH_CALLOUTS - (CALLOUT_TEXT_W + 12.0) * text_k - 4.0 * k;
        let r_h = ((avail - 28.0 * k) / grow).min(avail / (grow + 0.12));
        let r = (235.0 * k).min(r_v).min(r_h).max(36.0 * k);
        let cy = core_bottom - r * grow - (r_v - r).max(0.0) * grow * 0.5;

        // toast tags: upper right of the core, inside the band
        let tag_h = 30.0 * text_k;
        let tag_w = (250.0 * text_k).min(band.1 - (cx + r * 0.32)).max(120.0 * k);
        let toast = Rect::new(band.1 - tag_w, 18.0 * k, tag_w, tag_h);

        let mut layout = Layout {
            width: w,
            height: h,
            dpi,
            k,
            text_k,
            min_text,
            cx,
            cy,
            r,
            camera,
            wings,
            band,
            capsule,
            mic,
            field,
            chips,
            gear,
            compact,
            captions,
            mode_y,
            status_y,
            toast,
            minimize,
            close,
            detail: DetailLayout::default(),
        };
        layout.detail = DetailLayout::compute(&layout);
        layout
    }

    /// Radius of the particle heart drawn into the core.
    pub fn heart_radius(&self) -> f32 {
        self.r * 0.36
    }
}

/// One orbit callout slot: the dot on the ring, the elbow and the shelf end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalloutSlot {
    pub angle: f32,
    pub dot: [f32; 2],
    pub elbow: [f32; 2],
    /// Outer end of the horizontal shelf the text sits on.
    pub shelf_end: [f32; 2],
    /// -1 left of the core, +1 right of it.
    pub side: f32,
}

/// Most orbit callouts that fit without their text blocks touching (by the vertical span
/// of the side sectors at the current text scale).
pub fn max_callouts(l: &Layout) -> usize {
    let elbow_r = l.r + (28.0 * l.k).max(0.12 * l.r);
    let span = elbow_r * ((-LEFT_SECTOR.1).cos() - (-LEFT_SECTOR.0).cos()).abs();
    let per_side = (span / (40.0 * l.text_k)).floor() as usize + 1;
    (per_side * 2).clamp(2, 8)
}

/// Orbit callout geometry for `n` callouts (`drift` rad of slow orbit, `scale` = core scale,
/// `shift` = parallax offset of the callout layer). Left side takes the first half.
pub fn callout_slots(l: &Layout, n: usize, drift: f32, scale: f32, shift: [f32; 2], out: &mut [CalloutSlot; 8]) -> usize {
    let n = n.min(out.len());
    let left = n.div_ceil(2);
    let right = n - left;
    let r = l.r * scale;
    let dot_r = r * 1.035;
    let elbow_r = r + (28.0 * l.k).max(0.12 * l.r);
    let shelf = (CALLOUT_TEXT_W + 12.0) * l.text_k;
    for (i, slot) in out.iter_mut().take(n).enumerate() {
        let (side, j, count, sector) = if i < left { (-1.0, i, left, LEFT_SECTOR) } else { (1.0, i - left, right, RIGHT_SECTOR) };
        let t = if count <= 1 { 0.5 } else { j as f32 / (count - 1) as f32 };
        // left sector runs top → bottom (angles decrease), right sector top → bottom (increase)
        let base = if side < 0.0 { sector.1 + (sector.0 - sector.1) * t } else { sector.0 + (sector.1 - sector.0) * t };
        let angle = base + drift * (0.6 + 0.4 * hash01(i as u32 + 7)) * if i % 2 == 0 { 1.0 } else { -1.0 };
        let dot = polar(l.cx, l.cy, dot_r, angle);
        let e = polar(l.cx, l.cy, elbow_r, angle);
        let elbow = [e[0] + shift[0], e[1] + shift[1]];
        let shelf_end = [elbow[0] + side * shelf, elbow[1]];
        *slot = CalloutSlot { angle, dot, elbow, shelf_end, side };
    }
    n
}

/// Client-area origin of `window` relative to its monitor (physical px); `None` where the
/// platform does not report window positions (the pointer readout then shows window px).
pub fn screen_origin(window: &winit::window::Window) -> Option<[f32; 2]> {
    let inner = window.inner_position().ok()?;
    let monitor = window.current_monitor()?.position();
    Some([(inner.x - monitor.x) as f32, (inner.y - monitor.y) as f32])
}

/// Wall-clock strings (passed in so tests are deterministic; updated once a second).
#[derive(Clone, Debug, Default)]
pub struct ClockText {
    pub time: String,
    pub date: String,
}

impl ClockText {
    pub fn now() -> Self {
        let now = chrono::Local::now();
        Self { time: now.format("%H:%M:%S").to_string(), date: now.format("%a %d %b").to_string().to_uppercase() }
    }
}

/// How this frame is presented.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Per-pixel transparent window (DWM composes the HUD over the desktop).
    pub transparent: bool,
    /// The output target stores gamma-encoded values (non-sRGB format): shaders encode.
    pub encode_srgb: bool,
    /// Orb colour (straight sRGB) — the particle heart.
    pub orb_srgb: [f32; 3],
    pub frame_index: u64,
    /// Seconds since the previous frame.
    pub dt: f32,
}

/// Per-frame outputs besides the draw data (reused frame to frame).
#[derive(Debug, Default)]
pub struct BuildOutput {
    pub regions: Vec<Region>,
    /// Screen → wing mapping of both wings (hit tests).
    pub wings: [WingMap; 2],
    /// Caret rectangle for IME candidate windows.
    pub ime_area: Option<Rect>,
    /// Horizontal scroll that keeps the caret visible.
    pub field_scroll: f32,
}

/// Memoised ellipsis/wrap results (text layout is the costliest CPU work).
#[derive(Default)]
pub struct TextCache {
    fit: HashMap<u64, Rc<str>>,
    wrap: HashMap<u64, Rc<[String]>>,
    /// Formatted values keyed by their inputs: rebuilt only when the inputs change.
    memo: HashMap<u64, Rc<str>>,
    /// Scratch string handed to [`Ink`] each frame (its capacity survives between frames).
    scratch: String,
}

impl TextCache {
    fn key(kind: u8, text: &str, st: &TextStyle, width: f32) -> u64 {
        let mut h = DefaultHasher::new();
        kind.hash(&mut h);
        text.hash(&mut h);
        st.face.hash(&mut h);
        st.size_px.to_bits().hash(&mut h);
        st.tracking_em.to_bits().hash(&mut h);
        (width.round() as i64).hash(&mut h);
        h.finish()
    }

    fn trim(&mut self) {
        if self.fit.len() > 2048 {
            self.fit.clear();
        }
        if self.wrap.len() > 512 {
            self.wrap.clear();
        }
        if self.memo.len() > 1024 {
            self.memo.clear();
        }
    }
}

/// Memo key of a formatted value: a tag plus the numbers it is formatted from.
fn mkey(tag: u32, parts: &[u64]) -> u64 {
    let mut h = DefaultHasher::new();
    tag.hash(&mut h);
    parts.hash(&mut h);
    h.finish()
}

/// Memo key of a value formatted from a string (and numbers).
fn skey(tag: u32, text: &str, parts: &[u64]) -> u64 {
    let mut h = DefaultHasher::new();
    tag.hash(&mut h);
    text.hash(&mut h);
    parts.hash(&mut h);
    h.finish()
}

/// Memo key of the status line: every input it reads.
fn status_key(st: &HudState) -> u64 {
    let mut h = DefaultHasher::new();
    (st.mode as u8, st.halted(), st.confirm_pending(), st.sealed, st.autopilot, st.gate_mode as u8).hash(&mut h);
    st.halted_reason.hash(&mut h);
    st.prefs.hotkey.hash(&mut h);
    st.prefs.ptt.hash(&mut h);
    st.presence.issues.first().map(issue_line).hash(&mut h);
    st.presence.focus(st.now).and_then(|t| t.current().and_then(|i| t.steps.get(i))).map(|s| &s.label).hash(&mut h);
    h.finish()
}

/// Text helper for one layer: sizes in reference px, clipping, alignment, cached
/// ellipsis/wrapping and allocation-free formatted runs.
pub struct Ink<'a> {
    tr: &'a mut TextRenderer,
    cache: &'a mut TextCache,
    /// Physical px per reference px of text in this layer.
    tk: f32,
    min_px: f32,
    clip: Option<[f32; 4]>,
    buf: String,
}

impl Drop for Ink<'_> {
    fn drop(&mut self) {
        self.cache.scratch = std::mem::take(&mut self.buf);
    }
}

impl<'a> Ink<'a> {
    pub fn new(tr: &'a mut TextRenderer, cache: &'a mut TextCache, tk: f32, min_px: f32) -> Self {
        cache.trim();
        let buf = std::mem::take(&mut cache.scratch);
        Self { tr, cache, tk, min_px, clip: None, buf }
    }

    /// A style with the size given in reference px.
    pub fn st(&self, face: FontFace, size: f32, color: [f32; 4]) -> TextStyle {
        TextStyle::new(face, (size * self.tk).max(self.min_px), color)
    }

    pub fn set_clip(&mut self, r: Option<Rect>) {
        self.clip = r.map(|r| r.array());
    }

    pub fn measure(&mut self, text: &str, st: &TextStyle) -> [f32; 2] {
        self.tr.measure(text, st)
    }

    pub fn lh(&self, st: &TextStyle) -> f32 {
        self.tr.line_height(st)
    }

    pub fn mark(&self) -> usize {
        self.tr.mark()
    }

    pub fn rollback(&mut self, mark: usize) {
        self.tr.rollback(mark);
    }

    pub fn put(&mut self, text: &str, x: f32, y: f32, st: &TextStyle) -> [f32; 2] {
        if text.is_empty() || st.color[3] <= 0.003 {
            return [0.0, self.lh(st)];
        }
        let origin = [x, y.round()];
        match self.clip {
            Some(c) => self.tr.queue_clipped(text, origin, st, c),
            None => self.tr.queue(text, origin, st),
        }
    }

    pub fn put_right(&mut self, text: &str, right: f32, y: f32, st: &TextStyle) -> [f32; 2] {
        let w = self.measure(text, st)[0];
        self.put(text, right - w, y, st)
    }

    pub fn put_center(&mut self, text: &str, cx: f32, y: f32, st: &TextStyle) -> [f32; 2] {
        let w = self.measure(text, st)[0];
        self.put(text, cx - w * 0.5, y, st)
    }

    /// `align`: 0 left of `x`, 1 centred on `x`, 2 right edge at `x`.
    pub fn put_aligned(&mut self, text: &str, x: f32, y: f32, st: &TextStyle, align: u8) -> [f32; 2] {
        match align {
            1 => self.put_center(text, x, y, st),
            2 => self.put_right(text, x, y, st),
            _ => self.put(text, x, y, st),
        }
    }

    /// Formats `args` and draws it; `align`: 0 left of `x`, 1 centred on `x`, 2 right edge at `x`.
    pub fn put_fmt(&mut self, args: std::fmt::Arguments<'_>, x: f32, y: f32, st: &TextStyle, align: u8) -> [f32; 2] {
        let mut text = std::mem::take(&mut self.buf);
        text.clear();
        let _ = text.write_fmt(args);
        let size = self.put_aligned(&text, x, y, st, align);
        self.buf = text;
        size
    }

    /// A formatted value cached under `key` (see [`mkey`]); `make` runs only on a miss.
    pub fn memo(&mut self, key: u64, make: impl FnOnce() -> String) -> Rc<str> {
        if let Some(hit) = self.cache.memo.get(&key) {
            return hit.clone();
        }
        let value: Rc<str> = Rc::from(make());
        self.cache.memo.insert(key, value.clone());
        value
    }

    /// Ellipsize to `max_w` (cached).
    pub fn fit(&mut self, text: &str, st: &TextStyle, max_w: f32) -> Rc<str> {
        let key = TextCache::key(0, text, st, max_w);
        if let Some(hit) = self.cache.fit.get(&key) {
            return hit.clone();
        }
        let out: Rc<str> =
            if self.tr.measure(text, st)[0] <= max_w { Rc::from(text) } else { Rc::from(self.tr.ellipsize(text, st, max_w.max(1.0))) };
        self.cache.fit.insert(key, out.clone());
        out
    }

    /// Wrap to `max_w` (cached).
    pub fn wrap(&mut self, text: &str, st: &TextStyle, max_w: f32) -> Rc<[String]> {
        let key = TextCache::key(1, text, st, max_w);
        if let Some(hit) = self.cache.wrap.get(&key) {
            return hit.clone();
        }
        let lines: Rc<[String]> = self.tr.wrap(text, st, max_w.max(1.0)).into();
        self.cache.wrap.insert(key, lines.clone());
        lines
    }

    /// Upright glyphs riding a circular arc centred on `angle` (clockwise from 12 o'clock).
    /// `under` reads left → right along the bottom of the circle instead of the top.
    pub fn put_arc(&mut self, text: &str, cx: f32, cy: f32, radius: f32, angle: f32, st: &TextStyle, under: bool) {
        if text.is_empty() || st.color[3] <= 0.003 || radius <= 1.0 {
            return;
        }
        let px = st.effective_px();
        let tracking = st.tracking_em * px;
        let mut total = 0.0;
        let mut glyph = [0u8; 4];
        for (i, ch) in text.chars().enumerate() {
            let w = self.tr.measure(ch.encode_utf8(&mut glyph), st)[0].max(px * 0.3);
            total += w + if i > 0 { tracking } else { 0.0 };
        }
        let dir = if under { -1.0 } else { 1.0 };
        let lh = self.lh(st);
        let mut pos = 0.0;
        let start = angle - dir * total * 0.5 / radius;
        for ch in text.chars() {
            let s = ch.encode_utf8(&mut glyph);
            let w = self.tr.measure(s, st)[0].max(px * 0.3);
            let a = start + dir * (pos + w * 0.5) / radius;
            let [x, y] = polar(cx, cy, radius, a);
            let s = ch.encode_utf8(&mut glyph);
            if !ch.is_whitespace() {
                let origin = [x - w * 0.5, (y - lh * 0.5).round()];
                match self.clip {
                    Some(c) => self.tr.queue_clipped(s, origin, st, c),
                    None => self.tr.queue(s, origin, st),
                };
            }
            pos += w + tracking;
        }
    }
}

// UI primitive kinds (see ui.wgsl).
const K_RECT: f32 = 0.0;
const K_ARC: f32 = 1.0;
const K_LINE: f32 = 2.0;
const K_GLOW: f32 = 3.0;
const K_BRACKETS: f32 = 5.0;
const K_TICKS: f32 = 6.0;
const K_AREA: f32 = 7.0;
const K_MIC: f32 = 8.0;
const K_SPEAKER: f32 = 9.0;
const K_CHEVRON: f32 = 10.0;
const K_HEX: f32 = 11.0;
const K_ICON: f32 = 12.0;
const K_DIAMOND: f32 = 13.0;
const K_HAZARD: f32 = 14.0;
const ADDITIVE: f32 = 100.0;

/// Icons of the `K_ICON` primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icon {
    Check = 0,
    Cross = 1,
    Bolt = 2,
    Wave = 3,
    Shield = 4,
    Info = 5,
    Spark = 6,
    Minimize = 7,
    Lines = 8,
    Stop = 9,
    Play = 10,
    Command = 11,
    Gear = 12,
}

/// Collects UI primitives for one layer.
pub struct Painter<'a> {
    prims: &'a mut Vec<Prim>,
    clips: [[f32; 4]; MAX_CLIPS],
    n_clips: usize,
    clip: f32,
    /// Physical px per reference px of geometry in this layer.
    pub s: f32,
}

impl<'a> Painter<'a> {
    pub fn new(prims: &'a mut Vec<Prim>, s: f32, width: f32, height: f32) -> Self {
        prims.clear();
        let mut clips = [[0.0; 4]; MAX_CLIPS];
        clips[0] = [0.0, 0.0, width, height];
        Self { prims, clips, n_clips: 1, clip: 0.0, s }
    }

    pub fn clip(&mut self, r: Option<Rect>) {
        match r {
            None => self.clip = 0.0,
            Some(r) if self.n_clips < MAX_CLIPS => {
                self.clips[self.n_clips] = r.array();
                self.clip = self.n_clips as f32;
                self.n_clips += 1;
            }
            Some(_) => {}
        }
    }

    pub fn clips(&self) -> [[f32; 4]; MAX_CLIPS] {
        self.clips
    }

    pub fn mark(&self) -> usize {
        self.prims.len()
    }

    pub fn rollback(&mut self, mark: usize) {
        self.prims.truncate(mark);
    }

    fn push(&mut self, kind: f32, r: Rect, color: [f32; 4], color2: [f32; 4], p0: [f32; 4], p1: [f32; 4], expand: f32) {
        if color[3] <= 0.002 && color2[3] <= 0.002 {
            return;
        }
        self.prims.push(Prim { rect: r.array(), color, color2, p0, p1, info: [kind, self.clip, 1.0, expand] });
    }

    pub fn fill(&mut self, r: Rect, radius: f32, color: [f32; 4]) {
        self.push(K_RECT, r, color, [0.0; 4], [radius, 0.0, 0.0, 0.0], [0.0; 4], 0.0);
    }

    /// Rounded-rect outline (no fill).
    pub fn ring_rect(&mut self, r: Rect, radius: f32, width: f32, color: [f32; 4]) {
        if color[3] <= 0.002 || width <= 0.0 {
            return;
        }
        self.prims.push(Prim {
            rect: r.array(),
            color: [0.0; 4],
            color2: [0.0; 4],
            p0: [radius, 0.0, width, 0.0],
            p1: color,
            info: [K_RECT, self.clip, 1.0, 0.0],
        });
    }

    pub fn fill_vgrad(&mut self, r: Rect, radius: f32, top: [f32; 4], bottom: [f32; 4]) {
        self.push(K_RECT, r, top, bottom, [radius, 2.0, 0.0, 0.0], [0.0; 4], 0.0);
    }

    /// Square-cornered fill with a left → right colour gradient.
    pub fn fill_hgrad(&mut self, r: Rect, left: [f32; 4], right: [f32; 4]) {
        self.push(K_RECT, r, left, right, [0.0, 1.0, 0.0, 0.0], [0.0; 4], 0.0);
    }

    fn arc_prim(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        a0: f32,
        a1: f32,
        c1: [f32; 4],
        c2: [f32; 4],
        dashes: f32,
        duty: f32,
        round: bool,
        glow: f32,
        additive: bool,
    ) {
        let ext = radius + thickness + 2.0;
        let kind = if additive { K_ARC + ADDITIVE } else { K_ARC };
        self.push(
            kind,
            Rect::new(cx - ext, cy - ext, ext * 2.0, ext * 2.0),
            c1,
            c2,
            [radius, thickness * 0.5, a0, a1],
            [dashes, duty, if round { 1.0 } else { 0.0 }, glow],
            glow * 2.5,
        );
    }

    /// Arc with butt ends.
    pub fn arc(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, a0: f32, a1: f32, color: [f32; 4], glow: f32) {
        self.arc_prim(cx, cy, radius, thickness, a0, a1, color, [0.0; 4], 0.0, 0.0, false, glow, false);
    }

    /// Additive (light-emitting) arc.
    pub fn arc_light(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, a0: f32, a1: f32, color: [f32; 4], glow: f32) {
        self.arc_prim(cx, cy, radius, thickness, a0, a1, color, [0.0; 4], 0.0, 0.0, false, glow, true);
    }

    /// Arc with a colour sweep from `c1` to `c2` and round ends.
    pub fn arc_sweep(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, a0: f32, a1: f32, c1: [f32; 4], c2: [f32; 4], glow: f32) {
        self.arc_prim(cx, cy, radius, thickness, a0, a1, c1, c2, 0.0, 0.0, true, glow, false);
    }

    pub fn arc_dashed(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, a0: f32, a1: f32, dashes: f32, duty: f32, color: [f32; 4]) {
        self.arc_prim(cx, cy, radius, thickness, a0, a1, color, [0.0; 4], dashes, duty, false, 0.0, false);
    }

    pub fn ring(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, color: [f32; 4], glow: f32) {
        self.arc(cx, cy, radius, thickness, 0.0, TAU, color, glow);
    }

    fn line_prim(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        width: f32,
        c1: [f32; 4],
        c2: [f32; 4],
        glow: f32,
        fade: f32,
        additive: bool,
    ) {
        let pad = width + 1.0;
        let r = Rect::new(x0.min(x1) - pad, y0.min(y1) - pad, (x1 - x0).abs() + 2.0 * pad, (y1 - y0).abs() + 2.0 * pad);
        let kind = if additive { K_LINE + ADDITIVE } else { K_LINE };
        self.push(kind, r, c1, c2, [x0, y0, x1, y1], [width * 0.5, glow, fade, 0.0], glow * 2.5);
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [f32; 4]) {
        self.line_prim(x0, y0, x1, y1, width, color, [0.0; 4], 0.0, 0.0, false);
    }

    pub fn line_glow(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [f32; 4], glow: f32) {
        self.line_prim(x0, y0, x1, y1, width, color, [0.0; 4], glow, 0.0, false);
    }

    /// Luminous rule that fades out at both ends.
    pub fn rule(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [f32; 4], glow: f32) {
        self.line_prim(x0, y0, x1, y1, width, color, [0.0; 4], glow, 1.0, false);
    }

    /// Additive streak that fades toward its end.
    pub fn streak(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [f32; 4], glow: f32) {
        self.line_prim(x0, y0, x1, y1, width, color, [0.0; 4], glow, 2.0, true);
    }

    /// Additive radial glow.
    pub fn glow(&mut self, cx: f32, cy: f32, sigma: f32, color: [f32; 4]) {
        let ext = sigma * 2.6;
        self.push(
            K_GLOW + ADDITIVE,
            Rect::new(cx - ext, cy - ext, ext * 2.0, ext * 2.0),
            color,
            [0.0; 4],
            [sigma, 0.0, 0.0, 0.0],
            [0.0; 4],
            0.0,
        );
    }

    /// Soft elliptical shade (normal blending, e.g. a dark legibility pool behind text).
    pub fn shade(&mut self, cx: f32, cy: f32, sigma: f32, squash: f32, color: [f32; 4]) {
        let ext = sigma * 2.6;
        self.push(
            K_GLOW,
            Rect::new(cx - ext, cy - ext * squash, ext * 2.0, ext * 2.0 * squash),
            color,
            [0.0; 4],
            [sigma, squash.max(0.05), 0.0, 0.0],
            [0.0; 4],
            0.0,
        );
    }

    /// Additive elliptical glow (`squash` < 1 flattens it).
    pub fn glow_wide(&mut self, cx: f32, cy: f32, sigma: f32, squash: f32, color: [f32; 4]) {
        let ext = sigma * 2.6;
        self.push(
            K_GLOW + ADDITIVE,
            Rect::new(cx - ext, cy - ext * squash, ext * 2.0, ext * 2.0 * squash),
            color,
            [0.0; 4],
            [sigma, squash.max(0.05), 0.0, 0.0],
            [0.0; 4],
            0.0,
        );
    }

    pub fn brackets(&mut self, r: Rect, arm: f32, width: f32, color: [f32; 4], glow: f32) {
        self.push(K_BRACKETS, r, color, [0.0; 4], [arm, width * 0.5, glow, 0.0], [0.0; 4], glow * 2.5);
    }

    pub fn ticks(
        &mut self,
        cx: f32,
        cy: f32,
        r_in: f32,
        r_out: f32,
        a0: f32,
        a1: f32,
        count: f32,
        major: f32,
        extra: f32,
        width: f32,
        minor_c: [f32; 4],
        major_c: [f32; 4],
    ) {
        let ext = r_out + extra + width + 2.0;
        self.push(
            K_TICKS,
            Rect::new(cx - ext, cy - ext, ext * 2.0, ext * 2.0),
            minor_c,
            major_c,
            [r_in, r_out, a0, a1],
            [count, major, extra, width * 0.5],
            0.0,
        );
    }

    pub fn area(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, baseline: f32, top: [f32; 4], bottom: [f32; 4]) {
        let r = Rect::new(x0.min(x1), y0.min(y1).min(baseline), (x1 - x0).abs(), (baseline - y0.min(y1)).abs());
        self.push(K_AREA, r, top, bottom, [x0, y0, x1, y1], [baseline, 0.0, 0.0, 0.0], 0.0);
    }

    pub fn mic(&mut self, r: Rect, stroke: f32, filled: bool, color: [f32; 4]) {
        self.push(K_MIC, r, color, [0.0; 4], [stroke, if filled { 1.0 } else { 0.0 }, 0.0, 0.0], [0.0; 4], 0.0);
    }

    pub fn speaker(&mut self, r: Rect, stroke: f32, on: bool, color: [f32; 4]) {
        self.push(K_SPEAKER, r, color, [0.0; 4], [stroke, if on { 1.0 } else { 0.0 }, 0.0, 0.0], [0.0; 4], 0.0);
    }

    pub fn chevron(&mut self, r: Rect, width: f32, color: [f32; 4]) {
        self.push(K_CHEVRON, r, color, [0.0; 4], [width * 0.5, 0.0, 0.0, 0.0], [0.0; 4], 0.0);
    }

    pub fn hex(&mut self, r: Rect, stroke: f32, filled: bool, color: [f32; 4], glow: f32) {
        self.push(K_HEX, r, color, [0.0; 4], [stroke * 0.5, if filled { 1.0 } else { 0.0 }, glow, 0.0], [0.0; 4], glow * 2.5);
    }

    fn icon(&mut self, r: Rect, icon: Icon, stroke: f32, color: [f32; 4]) {
        self.push(K_ICON, r, color, [0.0; 4], [icon as i32 as f32, stroke, 0.0, 0.0], [0.0; 4], 0.0);
    }

    /// Diamond marker; `stroke` 0 fills it.
    pub fn diamond(&mut self, cx: f32, cy: f32, size: f32, stroke: f32, color: [f32; 4], glow: f32) {
        self.push(K_DIAMOND, Rect::centered(cx, cy, size, size), color, [0.0; 4], [stroke * 0.5, glow, 0.0, 0.0], [0.0; 4], glow * 2.5);
    }

    pub fn hazard(&mut self, r: Rect, stripe: f32, speed: f32, c1: [f32; 4], c2: [f32; 4]) {
        self.push(K_HAZARD, r, c1, c2, [stripe, speed, r.h * 0.5, 0.0], [0.0; 4], 0.0);
    }
}

/// Read-only values shared by the section painters.
struct Ctx<'s> {
    st: &'s HudState,
    l: &'s Layout,
    acc: Rgb,
    acc2: Rgb,
    text: Rgb,
    dim: Rgb,
    faint: Rgb,
    good: Rgb,
    warn: Rgb,
    alert: Rgb,
    boot: f32,
    /// Animation clock (0 in reduced motion).
    t: f32,
    seal: f32,
    /// Confirmation gate visibility.
    gate: f32,
    /// Halted weight.
    halt: f32,
    /// Both wings' projected corners this frame (screen px).
    quads: [[[f32; 2]; 4]; 2],
}

impl Ctx<'_> {
    fn hover(&self, hit: Hit) -> f32 {
        self.st.hover_springs[hit.slot()].value.clamp(0.0, 1.2)
    }

    /// Slow rotation of overlay instruments (rad).
    fn spin(&self) -> f32 {
        (self.st.spin % 10_000.0) as f32
    }
}

pub fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "1.84 MB/s", "96 KB/s"
pub fn rate(kbps: f64) -> String {
    let bytes_per_s = kbps * 1000.0 / 8.0;
    if bytes_per_s >= 1_000_000.0 {
        format!("{:.2} MB/s", bytes_per_s / 1_000_000.0)
    } else if bytes_per_s >= 1000.0 {
        format!("{:.0} KB/s", bytes_per_s / 1000.0)
    } else {
        format!("{bytes_per_s:.0} B/s")
    }
}

/// "3d 04h", "5h 12m", "42m"
pub fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60);
    if d > 0 {
        format!("{d}d {h:02}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

pub fn clock_hms(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

/// The status line under the mode word (always live state). While
/// Autopilot is on it leads with `AUTOPILOT ·` (a stop or a pending hold
/// speaks for itself).
pub fn status_line(state: &HudState) -> String {
    let line = status_text(state);
    if state.autopilot && !state.halted() && !state.confirm_pending() {
        return format!("Autopilot on · {line}");
    }
    line
}

fn status_text(state: &HudState) -> String {
    if state.halted() {
        return stopped_line(state.halted_reason.as_deref());
    }
    if state.confirm_pending() {
        return "Needs your OK. Hold to approve, Esc cancels.".into();
    }
    if state.sealed {
        return format!("Locked. Press {} or click the core.", hotkey_label(&state.prefs.hotkey));
    }
    if state.gate_mode == SafetyMode::PausedPhysical {
        return "You have control. Say continue.".into();
    }
    match state.mode {
        AssistantMode::Idle => match state.presence.issues.first() {
            Some(issue) => issue_line(issue),
            None if state.prefs.ptt.trim().is_empty() => "What can I do?".into(),
            None => format!("Hold {} and talk, or type.", state.prefs.ptt.trim()),
        },
        AssistantMode::Listening => "Go ahead.".into(),
        AssistantMode::Thinking => "Working it out".into(),
        AssistantMode::Executing => {
            let step = state.presence.focus(state.now).and_then(|t| t.current().and_then(|i| t.steps.get(i)));
            match step {
                Some(step) => format!("{}. Touch the mouse to take over.", step.label.trim_end_matches('.')),
                None => "Touch the mouse or keyboard to take over.".into(),
            }
        }
        AssistantMode::Speaking => "Say or type to interrupt.".into(),
        AssistantMode::Halted => stopped_line(None),
    }
}

/// Why everything stopped, in one sentence.
fn stopped_line(reason: Option<&str>) -> String {
    let reason = reason.unwrap_or_default().to_ascii_lowercase();
    if reason.contains("esc") {
        "You pressed Esc twice. Nothing is running.".into()
    } else if reason.contains("phone") {
        "Stopped from your phone. Nothing is running.".into()
    } else if reason.contains("stop pressed") {
        "You pressed Stop. Nothing is running.".into()
    } else {
        "Stopped. Nothing is running.".into()
    }
}

/// The one line that says what is wrong and what still works.
pub fn issue_line(issue: &Issue) -> String {
    match issue {
        Issue::Offline => "No internet. Apps, files and timers still work.".into(),
        Issue::MicBlocked => "No microphone access. Allow it in Windows privacy settings.".into(),
        Issue::NoKey => "Basic commands only. Add a key in Settings.".into(),
        Issue::BadKey => "Your key was refused. Check it in Settings.".into(),
        Issue::Quota { until_unix } => match until_unix.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) {
            Some(t) => format!("Cloud limit is used up until {}.", t.with_timezone(&chrono::Local).format("%H:%M")),
            None => "Cloud limit is used up for now.".into(),
        },
        Issue::LocalModel => "The local model isn't running.".into(),
        Issue::VoiceReconnecting => "Voice is reconnecting. Typing still works.".into(),
    }
}

fn hotkey_label(hotkey: &str) -> String {
    let h = hotkey.trim();
    if h.is_empty() {
        "Alt+Space".into()
    } else {
        h.to_string()
    }
}

fn kind_color(c: &Ctx, kind: FeedKind, ok: Option<bool>) -> Rgb {
    let th = &c.st.theme;
    match kind {
        FeedKind::Command => c.acc,
        FeedKind::Tool => mix(c.acc, c.acc2, 0.45),
        FeedKind::Result if ok == Some(false) => c.alert,
        FeedKind::Result => c.good,
        FeedKind::Error => c.alert,
        FeedKind::Safety => c.warn,
        FeedKind::Info => c.dim,
        FeedKind::Voice => th.modes[1].0,
        FeedKind::Proactive => mix(c.acc2, WHITE, 0.25),
    }
}

fn kind_icon(kind: FeedKind, ok: Option<bool>) -> Icon {
    match kind {
        FeedKind::Command => Icon::Command,
        FeedKind::Tool => Icon::Gear,
        FeedKind::Result if ok == Some(false) => Icon::Cross,
        FeedKind::Result => Icon::Check,
        FeedKind::Error => Icon::Cross,
        FeedKind::Safety => Icon::Shield,
        FeedKind::Info => Icon::Info,
        FeedKind::Voice => Icon::Wave,
        FeedKind::Proactive => Icon::Spark,
    }
}

fn toast_color(c: &Ctx, level: ToastLevel) -> Rgb {
    match level {
        ToastLevel::Info => c.acc,
        ToastLevel::Success => c.good,
        ToastLevel::Warning => c.warn,
        ToastLevel::Critical => c.alert,
    }
}

/// Specular light angle of the Liquid Glass rims: a fixed key light with a slow sway.
fn rim_angle(c: &Ctx) -> f32 {
    -2.2 + 0.25 * (c.t * 0.5).sin()
}

/// Collected glass shapes for the compositor.
struct GlassList {
    shapes: [GlassShape; MAX_GLASS],
    n: usize,
}

impl GlassList {
    fn push(&mut self, shape: GlassShape) {
        if self.n < MAX_GLASS && shape.tint[3] + shape.rim[1] > 0.004 && shape.rect[2] > 1.0 && shape.rect[3] > 1.0 {
            self.shapes[self.n] = shape;
            self.n += 1;
        }
    }
}

/// Wing pose (yaw, pitch) this frame: resting tilt, cursor parallax and the fold of boot/vault.
fn wing_pose(st: &HudState, wing: usize) -> (f32, f32) {
    let [px, py] = st.parallax_xy();
    // folded wings swing away into the screen (negative yaw) and open toward the viewer
    let fold = -(1.0 - st.boot.value).max(0.0) * WING_FOLD - st.seal() * 0.22;
    let sign = if wing == 0 { -1.0 } else { 1.0 };
    (WING_YAW + fold + sign * px * PARALLAX_TILT, WING_PITCH + py * PARALLAX_TILT)
}

/// Lens glass behind a wing-local circle, mapped to the screen through the wing projection.
fn wing_lens(corners: [[f32; 2]; 4], tex: (u32, u32), centre: [f32; 2], radius: f32) -> Option<([f32; 2], f32)> {
    let m = frame::square_to_quad(corners);
    let uv = |p: [f32; 2]| [p[0] / tex.0.max(1) as f32, p[1] / tex.1.max(1) as f32];
    let c = frame::apply_h(&m, uv(centre))?;
    let e = frame::apply_h(&m, uv([centre[0] + radius, centre[1]]))?;
    let v = frame::apply_h(&m, uv([centre[0], centre[1] + radius]))?;
    let rx = ((e[0] - c[0]).powi(2) + (e[1] - c[1]).powi(2)).sqrt();
    let ry = ((v[0] - c[0]).powi(2) + (v[1] - c[1]).powi(2)).sqrt();
    Some((c, (rx + ry) * 0.5))
}

/// Section bookkeeping for one wing (hit regions + the lens it asks for).
struct WingOut<'o> {
    wing: usize,
    regions: &'o mut Vec<Region>,
    lenses: [Option<([f32; 2], f32)>; 2],
}

/// Build one frame: fills `frame` (uniforms + primitives for every layer), queues text
/// into `tr` batches (call `tr.clear()` first) and reports hit regions in `out`.
pub fn build(
    state: &HudState,
    layout: &Layout,
    tr: &mut TextRenderer,
    cache: &mut TextCache,
    frame: &mut FrameData,
    clock: &ClockText,
    look: &Look,
    out: &mut BuildOutput,
) {
    out.regions.clear();
    out.ime_area = None;
    let (acc, acc2) = state.accent();
    let th = &state.theme;
    let seal = state.seal();
    let w = state.weight_values();
    let halt = w[4];
    // secondary inks lean slightly toward the live accent so labels belong to the mode
    let dim = mix(th.dim, mix(acc, WHITE, 0.45), 0.18);
    let faint = mix(mix(th.faint, th.dim, 0.3), acc, 0.16);
    let mut quads = [[[0.0f32; 2]; 4]; 2];
    for (i, wl) in layout.wings.iter().enumerate() {
        let (yaw, pitch) = wing_pose(state, i);
        quads[i] = frame::wing_corners(wl.rect.array(), wl.hinge, yaw, pitch, &layout.camera);
    }
    let c = Ctx {
        st: state,
        l: layout,
        acc,
        acc2,
        text: th.text,
        dim,
        faint,
        good: th.good,
        warn: th.warn,
        alert: th.alert(),
        boot: state.boot.value.clamp(0.0, 1.0),
        t: if state.motion { (state.now % 3600.0) as f32 } else { 0.0 },
        seal,
        gate: state.confirm_open.value.clamp(0.0, 1.0),
        halt,
        quads,
    };

    // wing projection (needed by the wings' lenses and hit tests)
    let mut corners = [[[0.0f32; 2]; 4]; 2];
    let mut wings_fx = [WingFx::default(); 2];
    for (i, wl) in layout.wings.iter().enumerate() {
        corners[i] = c.quads[i];
        let inv_h = frame::wing_fx_matrix(corners[i]);
        out.wings[i] = WingMap { inv_h, size: [wl.tex.0 as f32, wl.tex.1 as f32] };
        let glitch = state.wing_glitch(i).map(|p| (1.0 - p).powi(2)).unwrap_or(0.0);
        // locked hides the wings: nothing about the owner's work shows
        let opacity = c.boot * (1.0 - if state.density() == Density::Calm { seal } else { 0.75 * seal });
        wings_fx[i] = WingFx {
            inv_h,
            corners: frame::pack_corners(corners[i]),
            // wing text stays steady and crisp: only the opacity shapes the layer
            look: [0.95 * opacity.clamp(0.0, 1.0), 0.0, 0.0, 0.0],
            tint: rgba(mix(acc, [0.0; 3], 0.35), 0.09 + 0.04 * glitch),
        };
    }

    let mut glass = GlassList { shapes: [GlassShape::default(); MAX_GLASS], n: 0 };

    // wings
    let mut lenses = [[None, None], [None, None]];
    for (i, wl) in layout.wings.iter().enumerate() {
        let layer = LAYER_WING_L + i;
        let ss = wl.ss();
        let cs = wl.content_scale();
        let size = [wl.tex.0 as f32, wl.tex.1 as f32];
        tr.begin_batch(layer, true);
        tr.set_viewport(layer, size);
        let mut p = Painter::new(&mut frame.layers[layer].prims, cs, size[0], size[1]);
        // text keeps the HUD-wide legibility floor
        let text_scale = cs.max(layout.text_k * ss * 0.92);
        let mut ink = Ink::new(tr, cache, text_scale, layout.min_text * ss);
        let mut wo = WingOut { wing: i, regions: &mut out.regions, lenses: [None, None] };
        if state.density() == Density::Calm {
            wings::frame(&c, &mut p, size, i);
            if i == 0 {
                wings::now(&c, &mut p, &mut ink, size);
            } else {
                wings::activity(&c, &mut p, &mut ink, size, &mut wo);
            }
        } else {
            wing_frame(&c, &mut p, size, i);
            if i == 0 {
                left_wing(&c, &mut p, &mut ink, size, &mut wo);
            } else {
                right_wing(&c, &mut p, &mut ink, size, &mut wo);
            }
            wing_effects(&c, &mut p, size, i);
        }
        lenses[i] = wo.lenses;
        drop(ink);
        frame.layers[layer].ui =
            UiUniforms { res: [size[0], size[1], 1.0 / size[0], 1.0 / size[1]], misc: [c.t, 0.0, cs, 0.0], clips: p.clips() };
    }
    for (i, wl) in layout.wings.iter().enumerate() {
        for lens in lenses[i].iter().flatten() {
            if let Some((centre, radius)) = wing_lens(corners[i], wl.tex, lens.0, lens.1) {
                let d = radius * 2.0;
                glass.push(GlassShape {
                    rect: [centre[0] - radius, centre[1] - radius, d, d],
                    shape: [glass_kind::LENS, 0.0, 9.0 * layout.k, 0.55],
                    tint: rgba(mix(acc, [0.0; 3], 0.6), 0.16 * c.boot * (1.0 - 0.7 * seal)),
                    rim: [1.4 * layout.k, 0.9 * c.boot, rim_angle(&c) + i as f32 * 0.6, 1.8 * layout.k],
                });
            }
        }
    }

    // overlay
    {
        let size = [layout.width, layout.height];
        tr.begin_batch(LAYER_OVERLAY, !look.encode_srgb);
        tr.set_viewport(LAYER_OVERLAY, size);
        let mut p = Painter::new(&mut frame.layers[LAYER_OVERLAY].prims, layout.k, size[0], size[1]);
        let mut ink = Ink::new(tr, cache, layout.text_k, layout.min_text);
        overlay(&c, &mut p, &mut ink, clock, out, &mut glass);
        drop(ink);
        frame.layers[LAYER_OVERLAY].ui = UiUniforms {
            res: [size[0], size[1], 1.0 / size[0], 1.0 / size[1]],
            misc: [c.t, if look.encode_srgb { 1.0 } else { 0.0 }, layout.k, 0.0],
            clips: p.clips(),
        };
    }

    // contract uniforms
    frame.core = core_params(&c, look);
    frame.fx = fx_params(&c, look, wings_fx, &glass);
    // the orb shader paints the sealed vault's electric plasma itself (OrbInput::lock)
    frame.heart.center = [layout.cx, layout.cy];
    frame.heart.radius = layout.heart_radius() * state.core_scale.value;
    frame.heart.color = look.orb_srgb;
    frame.heart.input = orb_input(state, look);
    frame.tasks = state.presence.orbit(state.now);
}

/// The particle heart / overlay orb drive from the HUD state.
pub fn orb_input(state: &HudState, look: &Look) -> OrbInput {
    let alert = state.weights[4].value.clamp(0.0, 1.0);
    OrbInput {
        mode_weights: state.weight_values(),
        input_level: state.input_level,
        output_level: state.output_level,
        spectrum: state.spectrum,
        event_pulse: state.event_pulse.max(state.unlock_flash()),
        alert,
        confirm_progress: state.confirm.as_ref().map(|c| c.hold).unwrap_or(0.0),
        time: if state.motion { (state.now % 3600.0) as f32 } else { 0.0 },
        dt: look.dt,
        reduced_motion: !state.motion,
        // a step target: the orb plays its own unlock (seam flash, quadrant split, burst)
        lock: if state.sealed { 1.0 } else { 0.0 },
    }
}

fn core_params(c: &Ctx, look: &Look) -> CoreParams {
    let st = c.st;
    let l = c.l;
    let w = st.weight_values();
    let tel = &st.telemetry;
    let mut p = CoreParams {
        res: [l.width, l.height, 1.0 / l.width.max(1.0), 1.0 / l.height.max(1.0)],
        time: [c.t, look.dt, (look.frame_index % 1_000_000) as f32, if look.transparent { 1.0 } else { 0.0 }],
        center: [l.cx, l.cy, l.r * st.core_scale.value, l.dpi],
        parallax: [st.parallax_xy()[0], st.parallax_xy()[1], 14.0 * l.k, 1.05],
        mode_a: [w[0], w[1], w[2], w[3]],
        mode_b: [w[4], w[5], c.gate, st.confirm.as_ref().map(|k| k.hold).unwrap_or(0.0)],
        audio: [st.input_level, st.output_level, if st.voice_active { 1.0 } else { 0.0 }, st.cadence],
        telem: [
            tel.cpu.value.clamp(0.0, 1.0),
            tel.mem.value.clamp(0.0, 1.0),
            tel.disk.value.clamp(0.0, 1.0),
            tel.net.value.clamp(0.0, 1.0),
        ],
        color_a: rgba(c.acc, 1.0),
        color_b: rgba(c.acc2, 1.0),
        color_alert: rgba(c.alert, if st.halted() && st.motion { 0.5 + 0.5 * (c.t * 7.0).sin() } else { c.halt }),
        backdrop: rgba(mix(st.theme.bg_top, [0.0; 3], 0.15), if look.transparent { 0.5 } else { 1.0 }),
        misc: [tel.cores.len().min(frame::CORE_CPU_SLOTS) as f32, st.event_pulse, st.memory_pulse, if st.motion { 0.0 } else { 1.0 }],
        lock: [c.seal, st.unlock_flash(), st.shock().map(|p| 1.0 - p).unwrap_or(0.0), st.lock_age()],
        ..CoreParams::default()
    };
    CoreParams::pack(&mut p.spectrum, &st.spectrum);
    let mut cores = [0.0f32; frame::CORE_CPU_SLOTS];
    for (slot, core) in cores.iter_mut().zip(tel.cores.iter()) {
        *slot = core.value.clamp(0.0, 1.0);
    }
    CoreParams::pack(&mut p.cores, &cores);
    // history right-aligned: the newest sample is always the last slot
    if !tel.cpu_hist.is_empty() {
        let mut hist = [0.0f32; HISTORY_LEN];
        let n = tel.cpu_hist.len();
        for (i, slot) in hist.iter_mut().skip(HISTORY_LEN - n).enumerate() {
            *slot = tel.cpu_hist.get(i);
        }
        CoreParams::pack(&mut p.history, &hist);
    }
    p
}

fn fx_params(c: &Ctx, look: &Look, wings: [WingFx; 2], glass: &GlassList) -> FxParams {
    let l = c.l;
    let st = c.st;
    FxParams {
        res: [l.width, l.height, 1.0 / l.width.max(1.0), 1.0 / l.height.max(1.0)],
        time: [c.t, look.dt, (look.frame_index % 1_000_000) as f32, if look.transparent { 1.0 } else { 0.0 }],
        look: [1.0 + 0.35 * st.cadence + 0.6 * st.unlock_flash(), if look.transparent { 0.0 } else { 0.55 }, 0.3, 1.2 * l.k],
        accent: rgba(c.acc, 1.0),
        counts: [
            glass.n as f32,
            2.0,
            if st.motion { 0.0 } else { 1.0 },
            if st.halted() && st.motion { 0.5 + 0.5 * (c.t * 7.0).sin() } else { 0.0 },
        ],
        wings,
        glass: glass.shapes,
    }
}

// ---------------------------------------------------------------------------------------------
// Wings
// ---------------------------------------------------------------------------------------------

/// Light-only wing frame: corner brackets, the outer tick rail (lit by live data) and a
/// faint hinge rule. No outline box.
fn wing_frame(c: &Ctx, p: &mut Painter, size: [f32; 2], wing: usize) {
    let s = p.s;
    let [tw, th] = size;
    let a = 0.85;
    p.brackets(Rect::new(5.0 * s, 5.0 * s, tw - 10.0 * s, th - 10.0 * s), 24.0 * s, 1.3 * s, rgba(c.acc, a), 4.0 * s);
    // inner corner notches (angular Ultron cut)
    for (x, y, dx, dy) in [(14.0 * s, 14.0 * s, 1.0, 1.0), (tw - 14.0 * s, th - 14.0 * s, -1.0, -1.0)] {
        p.line(x, y + 10.0 * s * dy, x + 10.0 * s * dx, y, 1.0 * s, rgba(c.acc2, 0.55));
    }
    // outer tick rail
    let outer = wing == 0;
    let rx = if outer { 11.0 * s } else { tw - 11.0 * s };
    let (y0, y1) = (40.0 * s, th - 40.0 * s);
    p.rule(rx, y0, rx, y1, 0.8 * s, rgba(c.acc, 0.45), 0.0);
    let step = 12.0 * s;
    let n = ((y1 - y0) / step) as usize;
    // left rail: CPU load lights it from the bottom; right rail: the voice cadence
    let level = if wing == 0 {
        if c.st.telemetry.received {
            c.st.telemetry.cpu.value
        } else {
            0.0
        }
    } else {
        c.st.cadence.max(c.st.level)
    };
    let lit_from = y1 - (y1 - y0) * level.clamp(0.0, 1.0);
    let dir = if outer { 1.0 } else { -1.0 };
    for i in 0..=n {
        let y = y1 - i as f32 * step;
        let major = i % 5 == 0;
        let len = if major { 8.0 * s } else { 4.0 * s };
        let lit = y >= lit_from && level > 0.0;
        let col = if lit { rgba(mix(c.acc, c.acc2, 0.4), 0.95) } else { rgba(c.acc, if major { 0.45 } else { 0.22 }) };
        p.line(rx, y, rx + dir * len, y, if lit { 1.4 * s } else { 0.9 * s }, col);
    }
    // a scanning cursor tick travelling along the rail
    if c.st.motion {
        let ty = y0 + (y1 - y0) * (0.5 + 0.5 * (c.t * 0.45 + wing as f32 * 1.7).sin());
        p.line_glow(rx - dir * 2.0 * s, ty, rx + dir * 14.0 * s, ty, 1.6 * s, rgba(c.acc2, 0.9), 4.0 * s);
    }
    // hinge rule on the inner edge
    let hx = if outer { tw - 6.0 * s } else { 6.0 * s };
    p.rule(hx, 30.0 * s, hx, th - 30.0 * s, 0.7 * s, rgba(c.acc, 0.3), 3.0 * s);
}

/// Glitch + scan transition when an event lands on the wing, and the sealed overlay.
fn wing_effects(c: &Ctx, p: &mut Painter, size: [f32; 2], wing: usize) {
    let s = p.s;
    let [tw, th] = size;
    if wing == 0 {
        detail::telemetry_sweep(c, p, size);
    }
    if let Some(prog) = c.st.wing_glitch(wing) {
        // bright scan bar sweeping down with a fading trail
        let y = prog * th;
        let trail = 60.0 * s;
        p.fill_vgrad(
            Rect::new(8.0 * s, (y - trail).max(0.0), tw - 16.0 * s, trail.min(y)),
            0.0,
            rgba(c.acc, 0.0),
            rgba(c.acc, 0.16 * (1.0 - prog)),
        );
        p.streak(8.0 * s, y, tw - 8.0 * s, y, 1.6 * s, rgba(mix(c.acc2, WHITE, 0.5), 0.9 * (1.0 - prog)), 6.0 * s);
        p.streak(tw - 8.0 * s, y, 8.0 * s, y, 1.6 * s, rgba(mix(c.acc2, WHITE, 0.5), 0.9 * (1.0 - prog)), 6.0 * s);
        // glitch slices during the first third: displaced bars with a chromatic twin
        if prog < 0.4 {
            let seed = (c.st.wing_event_at[wing].unwrap_or(0.0) * 1000.0) as u32;
            let strength = 1.0 - prog / 0.4;
            for i in 0..5u32 {
                let sy = hash01(seed.wrapping_add(i * 31)) * th;
                let sh = (2.0 + 9.0 * hash01(seed.wrapping_add(i * 17 + 3))) * s;
                let off = (hash01(seed.wrapping_add(i * 7 + 11)) - 0.5) * 40.0 * s * strength;
                let x0 = 10.0 * s + off.max(0.0);
                let x1 = tw - 10.0 * s + off.min(0.0);
                p.fill(Rect::new(x0, sy, (x1 - x0).max(0.0), sh), 0.0, rgba(c.acc, 0.14 * strength));
                p.line(x0 + off, sy + sh, x1 + off, sy + sh, 0.8 * s, rgba(c.acc2, 0.5 * strength));
            }
        }
    }
    // sealed: a cold veil band with the vault mark across the wing
    if c.seal > 0.01 {
        let a = c.seal;
        let cy = th * 0.5;
        p.rule(10.0 * s, cy, tw - 10.0 * s, cy, 1.0 * s, rgba(c.acc, 0.6 * a), 5.0 * s);
        p.hex(Rect::centered(tw * 0.5, cy, 26.0 * s, 26.0 * s), 1.4 * s, false, rgba(c.acc, 0.9 * a), 4.0 * s);
        p.icon(Rect::centered(tw * 0.5, cy, 13.0 * s, 13.0 * s), Icon::Shield, 1.4 * s, rgba(mix(c.acc, WHITE, 0.4), a));
    }
}

/// Section header: index glyph, Display caps title with wide tracking, a tag on the right
/// and a luminous rule that fades out at both ends. Returns the content top.
fn header(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, index: &str, title: &str, tag: Option<(&str, Rgb)>) -> f32 {
    let s = p.s;
    let title_st = ink.st(FontFace::Display, 11.0, rgba(mix(c.acc, WHITE, 0.3), 0.97)).tracking(0.42).glow(0.35);
    let idx_st = ink.st(FontFace::Mono, 8.5, rgba(c.acc, 0.8));
    let h = ink.lh(&title_st);
    p.diamond(x + 3.5 * s, y + h * 0.5, 7.0 * s, 0.0, rgba(c.acc, 0.95), 3.0 * s);
    let iw = ink.put(index, x + 12.0 * s, y + (h - ink.lh(&idx_st)) * 0.5, &idx_st)[0];
    let title_end = x + 12.0 * s + iw + 8.0 * s + ink.put(title, x + 12.0 * s + iw + 8.0 * s, y, &title_st)[0];
    if let Some((tag, color)) = tag {
        let tag_st = ink.st(FontFace::Display, 8.0, rgba(color, 0.95)).tracking(0.3);
        let room = x + w - title_end - 18.0 * s;
        let tag = ink.fit(tag, &tag_st, room.max(0.0));
        let tag = tag.as_ref();
        let tw = if room > 8.0 * s { ink.measure(tag, &tag_st)[0] } else { 0.0 };
        if tw > 0.0 {
            let ty = y + (h - ink.lh(&tag_st)) * 0.5;
            ink.put(tag, x + w - tw, ty, &tag_st);
            p.line(x + w - tw - 9.0 * s, y + h * 0.5, x + w - tw - 4.0 * s, y + h * 0.5, 1.0 * s, rgba(color, 0.8));
        }
    }
    let ly = y + h + 4.0 * s;
    p.rule(x, ly, x + w, ly, 0.8 * s, rgba(c.acc, 0.7), 3.0 * s);
    // registration ticks under the rule's start
    for i in 0..3 {
        let tx = x + i as f32 * 5.0 * s;
        p.line(tx, ly + 3.0 * s, tx, ly + 6.0 * s, 0.8 * s, rgba(c.acc, 0.5));
    }
    ly + 11.0 * s
}

/// Small caps label + value pair; returns the advance.
fn micro(c: &Ctx, ink: &mut Ink, x: f32, y: f32, label: &str, value: &str, value_color: Rgb) -> f32 {
    let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
    let vst = ink.st(FontFace::Mono, 9.5, rgba(value_color, 1.0));
    let lw = ink.put(label, x, y + (ink.lh(&vst) - ink.lh(&lst)) * 0.5, &lst)[0];
    let vw = ink.put(value, x + lw + 6.0 * ink.tk, y, &vst)[0];
    lw + vw + 6.0 * ink.tk
}

fn left_wing(c: &Ctx, p: &mut Painter, ink: &mut Ink, size: [f32; 2], wo: &mut WingOut) {
    let s = p.s;
    let [tw, th] = size;
    let x = 30.0 * s;
    let w = tw - x - 20.0 * s;
    let limit = th - 22.0 * s;
    let mut y = 22.0 * s;

    // diegetic identity header: KRATOS · version · brain · voice · caps · fps
    let st = c.st;
    let mark_st = ink.st(FontFace::Display, 19.0, rgba(c.text, 1.0)).tracking(0.5).glow(0.55 + 0.3 * st.cadence);
    let mh = ink.lh(&mark_st);
    ink.put("KRATOS", x, y, &mark_st);
    let ver_st = ink.st(FontFace::Mono, 9.0, rgba(c.faint, 1.0));
    let version = if st.info.version.is_empty() { env!("CARGO_PKG_VERSION") } else { st.info.version.as_str() };
    ink.put_fmt(format_args!("v{version}"), x + w, y + (mh - ink.lh(&ver_st)) * 0.5, &ver_st, 2);
    y += mh + 2.0 * s;
    let row = ink.lh(&ink.st(FontFace::Mono, 9.5, [1.0; 4])) + 1.0 * s;
    let brain = st.brain.split('→').next().unwrap_or("").trim();
    let brain_st = ink.st(FontFace::Mono, 9.5, [1.0; 4]);
    let brain = ink.fit(if brain.is_empty() { "—" } else { brain }, &brain_st, w - 48.0 * ink.tk);
    micro(c, ink, x, y, "BRAIN", &brain, c.dim);
    y += row;
    let voice = ink.fit(if st.voice_route.is_empty() { "—" } else { st.voice_route.as_str() }, &brain_st, w - 48.0 * ink.tk);
    micro(c, ink, x, y, "VOICE", &voice, if st.voice_active { c.good } else { c.dim });
    y += row;
    let caps = st.info.capabilities;
    let caps = ink.memo(mkey(1, &[caps as u64]), || caps.to_string());
    let adv = micro(c, ink, x, y, "CAPS", &caps, c.text);
    if st.prefs.show_fps {
        let fps = st.fps.round();
        let fps = ink.memo(mkey(2, &[fps as u64]), || if fps > 0.0 { format!("{fps:.0}") } else { "—".to_string() });
        micro(c, ink, x + adv + 14.0 * s, y, "FPS", &fps, c.text);
    }
    y += row + 12.0 * s;

    // 01 SYSTEM
    let mark = (p.mark(), ink.mark(), wo.regions.len());
    let ny = system_section(c, p, ink, x, y, w, wo);
    if ny > limit {
        p.rollback(mark.0);
        ink.rollback(mark.1);
        wo.regions.truncate(mark.2);
        wo.lenses[0] = None;
        return;
    }
    y = ny + 14.0 * s;
    // 02 CEREBRO
    let mark = (p.mark(), ink.mark());
    let ny = cerebro_section(c, p, ink, x, y, w);
    if ny > limit {
        p.rollback(mark.0);
        ink.rollback(mark.1);
        return;
    }
    y = ny + 14.0 * s;
    // 03 CHRONOS
    let mark = (p.mark(), ink.mark());
    let ny = chronos_section(c, p, ink, x, y, w);
    if ny > limit {
        p.rollback(mark.0);
        ink.rollback(mark.1);
    }
}

fn system_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, wo: &mut WingOut) -> f32 {
    let s = p.s;
    let tel = &c.st.telemetry;
    let tag = if tel.received {
        ("LIVE", c.good)
    } else {
        let dots = if c.st.motion {
            ["ACQUIRING", "ACQUIRING ·", "ACQUIRING · ·", "ACQUIRING · · ·"][(c.t * 3.0) as usize % 4]
        } else {
            "ACQUIRING"
        };
        (dots, c.faint)
    };
    let mut y = header(c, p, ink, x, y, w, "01", "SYSTEM", Some(tag));
    // radial CPU gauge with per-core segments
    let r = 44.0 * s;
    let (gx, gy) = (x + r + 10.0 * s, y + r + 10.0 * s);
    cpu_gauge(c, p, ink, gx, gy, r);
    wo.lenses[0] = Some(([gx, gy], r + 16.0 * s));
    // MEM + DISK mini gauges
    let mx = x + 2.0 * r + 40.0 * s;
    let mr = 14.0 * s;
    let gb = |mb: u64| mb as f64 / 1024.0;
    let rows: [(&str, f32, bool); 2] =
        [("MEM", tel.mem.value, tel.received), ("DISK", tel.disk.value, tel.received && tel.snap.disk_total_gb > 0.0)];
    for (i, (label, frac, live)) in rows.into_iter().enumerate() {
        let cy = y + 14.0 * s + mr + i as f32 * (2.0 * mr + 24.0 * s);
        let cxm = mx + mr;
        p.ring(cxm, cy, mr, 1.2 * s, rgba(c.acc, 0.16), 0.0);
        p.ticks(cxm, cy, mr + 4.0 * s, mr + 6.0 * s, 0.0, TAU, 24.0, 6.0, 2.0 * s, 0.5 * s, rgba(c.acc, 0.25), rgba(c.acc, 0.6));
        if live {
            let a1 = TAU * frac.clamp(0.004, 1.0);
            let hot = mix(c.acc, c.warn, smoothstep(0.75, 0.95, frac));
            p.arc_sweep(cxm, cy, mr, 2.4 * s, 0.0, a1, rgba(hot, 0.65), rgba(mix(hot, WHITE, 0.35), 1.0), 4.0 * s);
            let pst = ink.st(FontFace::Mono, 8.0, rgba(c.text, 0.95));
            ink.put_fmt(format_args!("{:.0}", frac * 100.0), cxm, cy - ink.lh(&pst) * 0.5, &pst, 1);
        } else {
            let pst = ink.st(FontFace::Mono, 8.0, rgba(c.faint, 1.0));
            ink.put_center("—", cxm, cy - ink.lh(&pst) * 0.5, &pst);
        }
        let lx = cxm + mr + 10.0 * s;
        let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
        let vst = ink.st(FontFace::Mono, 10.0, rgba(c.text, 1.0));
        ink.put(label, lx, cy - ink.lh(&vst) * 0.5 - ink.lh(&lst) * 0.55, &lst);
        let vy = cy - ink.lh(&vst) * 0.15;
        match (i, live) {
            (0, true) => {
                ink.put_fmt(format_args!("{:.1} / {:.1} GB", gb(tel.snap.memory_used_mb), gb(tel.snap.memory_total_mb)), lx, vy, &vst, 0)
            }
            (1, true) => ink.put_fmt(format_args!("{:.0} / {:.0} GB", tel.snap.disk_used_gb, tel.snap.disk_total_gb), lx, vy, &vst, 0),
            _ => ink.put("—", lx, vy, &vst),
        };
    }
    y += 2.0 * r + 24.0 * s;

    // CPU history spline
    let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
    let vst = ink.st(FontFace::Mono, 9.0, rgba(c.dim, 1.0));
    ink.put("LOAD", x, y, &lst);
    ink.put_fmt(format_args!("{} SAMPLES", tel.cpu_hist.len()), x + w, y - 1.0 * s, &vst, 2);
    y += ink.lh(&vst) + 3.0 * s;
    let spark = Rect::new(x, y, w, 30.0 * s);
    spline(c, p, spark, |i| tel.cpu_hist.get(i), tel.cpu_hist.len(), 1.0, c.acc, true);
    y += spark.h + 10.0 * s;

    // network spline: down (accent) + up (secondary)
    ink.put("NET", x, y, &lst);
    let up_c = mix(c.acc2, c.dim, 0.25);
    if tel.received {
        let ust = ink.st(FontFace::Mono, 9.0, rgba(up_c, 1.0));
        let dst = ink.st(FontFace::Mono, 9.0, rgba(c.acc, 1.0));
        let (up_k, down_k) = (tel.snap.upload_kbps, tel.snap.download_kbps);
        let up = ink.memo(mkey(3, &[up_k.to_bits()]), || format!("↑ {}", rate(up_k)));
        let uw = ink.put_right(&up, x + w, y - 1.0 * s, &ust)[0];
        let down = ink.memo(mkey(4, &[down_k.to_bits()]), || format!("↓ {}", rate(down_k)));
        ink.put_right(&down, x + w - uw - 10.0 * s, y - 1.0 * s, &dst);
    } else {
        ink.put_right("—", x + w, y - 1.0 * s, &vst);
    }
    y += ink.lh(&vst) + 3.0 * s;
    let spark = Rect::new(x, y, w, 26.0 * s);
    let peak = tel.net_peak();
    spline(c, p, spark, |i| tel.down_hist.get(i), tel.down_hist.len(), peak, c.acc, true);
    spline(c, p, spark, |i| tel.up_hist.get(i), tel.up_hist.len(), peak, up_c, false);
    y += spark.h + 11.0 * s;

    // PROC · UPTIME · BATTERY
    let mut rx = x;
    let (received, procs, up_secs) = (tel.received, tel.snap.process_count, tel.snap.uptime_secs);
    let proc_v = ink.memo(mkey(5, &[received as u64, procs as u64]), || if received { procs.to_string() } else { "—".into() });
    rx += micro(c, ink, rx, y, "PROC", &proc_v, c.text) + 14.0 * s;
    let up_v = ink.memo(mkey(6, &[received as u64, up_secs / 60]), || if received { uptime(up_secs) } else { "—".into() });
    rx += micro(c, ink, rx, y, "UP", &up_v, c.text) + 14.0 * s;
    if let Some(b) = c.st.battery {
        let v = ink
            .memo(mkey(7, &[b.percent as u64, b.charging as u64]), || format!("{:.0}%{}", b.percent, if b.charging { " ⚡" } else { "" }));
        let col = if b.percent < 15.0 && !b.charging { c.alert } else { c.text };
        micro(c, ink, rx, y, "BAT", &v, col);
    }
    y + ink.lh(&vst)
}

fn cpu_gauge(c: &Ctx, p: &mut Painter, ink: &mut Ink, gx: f32, gy: f32, r: f32) {
    let s = p.s;
    let tel = &c.st.telemetry;
    let a0 = 1.25 * PI;
    let sweep = 1.5 * PI;
    // per-core segments
    let n = tel.cores.len();
    if n > 0 {
        let seg = sweep / n as f32;
        let gap = (seg * 0.2).min(0.05);
        for (i, core) in tel.cores.iter().enumerate() {
            let v = core.value.clamp(0.0, 1.0);
            let col = mix(c.acc, c.warn, smoothstep(0.6, 0.92, v));
            let s0 = a0 + i as f32 * seg + gap * 0.5;
            p.arc(gx, gy, r + 8.0 * s, 3.0 * s, s0, s0 + seg - gap, rgba(col, 0.16 + 0.84 * v), if v > 0.7 { 3.0 * s } else { 0.0 });
        }
    } else {
        p.arc_dashed(gx, gy, r + 8.0 * s, 3.0 * s, a0, a0 + sweep, 24.0, 0.6, rgba(c.acc, 0.1));
    }
    // track + tick rail
    p.arc(gx, gy, r, 1.4 * s, a0, a0 + sweep, rgba(c.acc, 0.16), 0.0);
    p.ticks(gx, gy, r - 9.0 * s, r - 5.5 * s, a0, a0 + sweep, 28.0, 3.0, 2.5 * s, 0.6 * s, rgba(c.acc, 0.3), rgba(c.acc2, 0.75));
    if tel.received {
        let v = tel.cpu.value.clamp(0.0, 1.0);
        let a1 = a0 + sweep * v.max(0.004);
        p.arc_sweep(gx, gy, r, 3.0 * s, a0, a1, rgba(c.acc, 0.7), rgba(mix(c.acc2, WHITE, 0.3), 1.0), 6.0 * s);
        let [hx, hy] = polar(gx, gy, r, a1);
        p.glow(hx, hy, 7.0 * s, rgba(c.acc2, 0.9));
        p.diamond(hx, hy, 6.0 * s, 0.0, rgba(mix(c.acc2, WHITE, 0.6), 1.0), 0.0);
    }
    // inner ring with a rotating scan wedge
    p.ring(gx, gy, r * 0.64, 0.8 * s, rgba(c.acc, 0.14), 0.0);
    let sp = c.spin() * 2.0;
    p.arc_light(gx, gy, r * 0.64, 1.6 * s, sp, sp + 0.7, rgba(c.acc, 0.55), 3.0 * s);
    // centre readout
    let val_st = ink.st(FontFace::Mono, 22.0, rgba(c.text, 1.0)).glow(0.35);
    let vh = ink.lh(&val_st);
    let lst = ink.st(FontFace::Display, 7.0, rgba(c.faint, 1.0)).tracking(0.3);
    if tel.received {
        ink.put_fmt(format_args!("{:.0}", tel.cpu.value * 100.0), gx, gy - vh * 0.62, &val_st, 1);
    } else {
        ink.put_center("—", gx, gy - vh * 0.62, &val_st);
    }
    ink.put_center("CPU %", gx, gy + vh * 0.3, &lst);
    if n > 0 {
        let cst = ink.st(FontFace::Mono, 7.0, rgba(c.faint, 1.0));
        ink.put_fmt(format_args!("{n} CORES"), gx, gy + vh * 0.3 + ink.lh(&lst), &cst, 1);
    }
}

/// Catmull-Rom spline through `n` samples (newest at the right), optional gradient area fill.
fn spline(c: &Ctx, p: &mut Painter, r: Rect, sample: impl Fn(usize) -> f32, n: usize, max: f32, color: Rgb, fill: bool) {
    let s = p.s;
    p.rule(r.x, r.bottom(), r.right(), r.bottom(), 0.6 * s, rgba(color, 0.28), 0.0);
    for i in 0..=8 {
        let tx = r.x + r.w * i as f32 / 8.0;
        p.line(tx, r.bottom(), tx, r.bottom() + 3.0 * s, 0.6 * s, rgba(color, 0.3));
    }
    if n == 0 {
        return;
    }
    let max = max.max(1e-6);
    let step = r.w / (HISTORY_LEN - 1) as f32;
    let x_of = |i: usize| r.right() - (n - 1 - i) as f32 * step;
    let y_of = |v: f32| r.bottom() - (v / max).clamp(0.0, 1.0) * r.h;
    let pt = |i: isize| {
        let i = i.clamp(0, n as isize - 1) as usize;
        [x_of(i), y_of(sample(i))]
    };
    if n >= 2 {
        const SUB: usize = 3;
        for i in 0..n - 1 {
            let (p0, p1, p2, p3) = (pt(i as isize - 1), pt(i as isize), pt(i as isize + 1), pt(i as isize + 2));
            let mut prev = p1;
            for k in 1..=SUB {
                let t = k as f32 / SUB as f32;
                let (t2, t3) = (t * t, t * t * t);
                let cr = |a: f32, b: f32, cc: f32, d: f32| {
                    0.5 * ((2.0 * b) + (-a + cc) * t + (2.0 * a - 5.0 * b + 4.0 * cc - d) * t2 + (-a + 3.0 * b - 3.0 * cc + d) * t3)
                };
                let q = [cr(p0[0], p1[0], p2[0], p3[0]), cr(p0[1], p1[1], p2[1], p3[1]).clamp(r.y, r.bottom())];
                if fill {
                    p.area(prev[0], prev[1], q[0], q[1], r.bottom(), rgba(color, 0.22), rgba(color, 0.0));
                }
                p.line(prev[0], prev[1], q[0], q[1], 1.3 * s, rgba(color, 0.95));
                prev = q;
            }
        }
    }
    let head = pt(n as isize - 1);
    p.glow(head[0], head[1], 5.0 * s, rgba(color, 0.9));
    p.diamond(head[0], head[1], 5.0 * s, 0.0, rgba(mix(color, WHITE, 0.6), 1.0), 0.0);
    let _ = c;
}

fn cerebro_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32) -> f32 {
    let s = p.s;
    let st = c.st;
    let turns = st.stats.map(|x| x.turns).map(|n| ink.memo(mkey(8, &[n]), || format!("{n} TURNS")));
    let tag = turns.as_deref().map(|t| (t, c.dim));
    let y = header(c, p, ink, x, y, w, "02", "CEREBRO", tag);
    let big = ink.st(FontFace::Mono, 23.0, rgba(c.text, 1.0)).glow(0.3 + 0.5 * st.memory_pulse);
    let bh = ink.lh(&big);
    let memories = st.memories();
    let mem = ink.memo(mkey(9, &[memories]), || group_thousands(memories));
    if st.memory_pulse > 0.0 {
        let pw = ink.measure(&mem, &big)[0];
        p.glow(x + pw * 0.5, y + bh * 0.5, (20.0 + 30.0 * (1.0 - st.memory_pulse)) * s, rgba(c.acc2, 0.5 * st.memory_pulse));
        p.ring(x + pw * 0.5, y + bh * 0.5, (12.0 + 50.0 * (1.0 - st.memory_pulse)) * s, 1.0 * s, rgba(c.acc2, st.memory_pulse), 3.0 * s);
    }
    let mw = ink.put(&mem, x, y, &big)[0];
    let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
    ink.put("MEMORIES", x, y + bh, &lst);
    // plugins · reminders-free cluster: hex cells
    let cx = x + mw.max(90.0 * s) + 26.0 * s;
    let vst = ink.st(FontFace::Mono, 14.0, rgba(c.text, 1.0));
    let plugin_count = st.plugins();
    let plugins = ink.memo(mkey(10, &[plugin_count]), || plugin_count.to_string());
    p.hex(Rect::centered(cx + 11.0 * s, y + bh * 0.5, 24.0 * s, 24.0 * s), 1.1 * s, false, rgba(c.acc, 0.7), 0.0);
    p.icon(Rect::centered(cx + 11.0 * s, y + bh * 0.5, 11.0 * s, 11.0 * s), Icon::Bolt, 1.2 * s, rgba(c.acc, 0.95));
    ink.put(&plugins, cx + 28.0 * s, y + (bh - ink.lh(&vst)) * 0.5, &vst);
    ink.put("PLUGINS", cx + 28.0 * s, y + bh, &lst);
    y + bh + ink.lh(&lst)
}

fn chronos_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32) -> f32 {
    let s = p.s;
    let st = c.st;
    let category = st.context.as_ref().map(|(ctx, _)| {
        let cat = ctx.category.as_str();
        ink.memo(skey(11, cat, &[]), || if cat.is_empty() { "OTHER".to_string() } else { format!("[ {} ]", cat.to_uppercase()) })
    });
    let tag = category.as_deref().map(|t| (t, c.acc));
    let mut y = header(c, p, ink, x, y, w, "03", "CHRONOS", tag);
    match &st.context {
        Some((ctx, _)) => {
            let block_top = y;
            let app_st = ink.st(FontFace::Body, 14.0, rgba(c.text, 1.0));
            let app = ink.fit(if ctx.app.is_empty() { "—" } else { ctx.app.as_str() }, &app_st, w);
            ink.put(&app, x, y, &app_st);
            y += ink.lh(&app_st);
            let tst = ink.st(FontFace::Body, 10.5, rgba(c.dim, 1.0));
            let lines = ink.wrap(&ctx.title, &tst, w);
            for (i, line) in lines.iter().take(2).enumerate() {
                if i == 1 && lines.len() > 2 {
                    let more = ink.memo(skey(24, line, &[]), || format!("{line}…"));
                    let text = ink.fit(&more, &tst, w);
                    ink.put(&text, x, y, &tst);
                } else {
                    ink.put(line, x, y, &tst);
                }
                y += ink.lh(&tst);
            }
            y += 7.0 * s;
            let secs = st.focus_secs();
            let rr = 13.0 * s;
            let (rcx, rcy) = (x + rr + 2.0 * s, y + rr + 2.0 * s);
            p.ring(rcx, rcy, rr, 2.0 * s, rgba(c.acc, 0.15), 0.0);
            let prog = (secs % 3000) as f32 / 3000.0;
            p.arc_sweep(rcx, rcy, rr, 2.4 * s, 0.0, TAU * prog.max(0.01), rgba(c.acc, 0.6), rgba(mix(c.acc2, WHITE, 0.3), 1.0), 3.0 * s);
            p.ticks(rcx, rcy, rr + 4.0 * s, rr + 6.0 * s, 0.0, TAU, 12.0, 3.0, 2.0 * s, 0.5 * s, rgba(c.acc, 0.3), rgba(c.acc, 0.7));
            let mst = ink.st(FontFace::Mono, 13.0, rgba(c.text, 1.0)).glow(0.2);
            let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
            let tx = x + 2.0 * rr + 14.0 * s;
            let hms = ink.memo(mkey(12, &[secs]), || clock_hms(secs));
            ink.put(&hms, tx, y, &mst);
            ink.put("FOCUS STREAK", tx, y + ink.lh(&mst), &lst);
            if ctx.overdrive {
                let ost = ink.st(FontFace::Display, 8.0, rgba(c.warn, 1.0)).tracking(0.3);
                ink.put_right("OVERDRIVE", x + w, y + 2.0 * s, &ost);
            }
            let block = Rect::new(x - 6.0 * s, block_top - 3.0 * s, w + 12.0 * s, y + 2.0 * rr + 6.0 * s - block_top);
            detail::target_lock(c, p, ink, block, &ctx.app);
            y + 2.0 * rr + 6.0 * s
        }
        None => {
            let vst = ink.st(FontFace::Body, 14.0, rgba(c.faint, 1.0));
            ink.put("—", x, y, &vst);
            let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
            ink.put("AWAITING CHRONOS", x + 20.0 * s, y + 3.0 * s, &lst);
            y + ink.lh(&vst)
        }
    }
}

fn right_wing(c: &Ctx, p: &mut Painter, ink: &mut Ink, size: [f32; 2], wo: &mut WingOut) {
    let s = p.s;
    let [tw, th] = size;
    let x = 20.0 * s;
    let w = tw - x - 30.0 * s;
    let st = c.st;
    let mut y = 22.0 * s;
    // host micro-row with the live link dot
    let host_st = ink.st(FontFace::Mono, 8.5, rgba(c.faint, 1.0));
    let host = ink.fit(if st.info.host.is_empty() { "—" } else { st.info.host.as_str() }, &host_st, w - 60.0 * s);
    ink.put(&host, x, y, &host_st);
    let link_st = ink.st(FontFace::Display, 7.5, rgba(c.dim, 1.0)).tracking(0.3);
    let lw = ink.put_right("LINK", x + w, y, &link_st)[0];
    let dot = if st.voice_active { c.good } else { c.acc };
    let pulse = if st.motion { 0.6 + 0.4 * (c.t * 3.0).sin() } else { 1.0 };
    p.glow(x + w - lw - 8.0 * s, y + ink.lh(&host_st) * 0.5, 4.0 * s, rgba(dot, 0.6 * pulse));
    p.diamond(x + w - lw - 8.0 * s, y + ink.lh(&host_st) * 0.5, 5.0 * s, 0.0, rgba(dot, 1.0), 0.0);
    y += ink.lh(&host_st) + 12.0 * s;

    // fixed sections from the bottom up, the feed takes the rest
    let hdr = header_height(ink, s);
    let mono = ink.lh(&ink.st(FontFace::Mono, 9.5, [1.0; 4]));
    let link_h = hdr + 3.0 * (mono + 2.0 * s) + mono * 2.0 + 6.0 * s;
    let safety_h = hdr + ink.lh(&ink.st(FontFace::Display, 12.0, [1.0; 4])) + 6.0 * s + 4.0 * (mono + 3.0 * s);
    let timers_h = hdr + 56.0 * s;
    let bottom = th - 20.0 * s;
    let gap = 13.0 * s;
    let mut fixed_top = bottom;
    let show_link = bottom - link_h > y + hdr + 3.0 * 38.0 * s;
    if show_link {
        fixed_top -= link_h + gap;
    }
    let show_safety = fixed_top - safety_h > y + hdr + 2.0 * 38.0 * s;
    if show_safety {
        fixed_top -= safety_h + gap;
    }
    let show_timers = fixed_top - timers_h > y + hdr + 2.0 * 38.0 * s;
    if show_timers {
        fixed_top -= timers_h + gap;
    }
    feed_section(c, p, ink, x, y, w, fixed_top - y, wo);
    let mut fy = fixed_top + gap;
    if show_timers {
        fy = timers_section(c, p, ink, x, fy, w, wo) + gap;
    }
    if show_safety {
        fy = safety_section(c, p, ink, x, fy, w) + gap;
    }
    if show_link {
        link_section(c, p, ink, x, fy, w);
    }
}

fn header_height(ink: &Ink, s: f32) -> f32 {
    ink.lh(&ink.st(FontFace::Display, 11.0, [1.0; 4])) + 15.0 * s
}

fn feed_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, h: f32, wo: &mut WingOut) {
    let s = p.s;
    let st = c.st;
    let n = st.feed.len();
    let count = ink.memo(mkey(13, &[n as u64]), || if n == 0 { "IDLE".to_string() } else { format!("{n} EVENTS") });
    let top = header(c, p, ink, x, y, w, "04", "EXECUTION FEED", Some((&count, if st.feed.is_empty() { c.faint } else { c.acc })));
    let area = Rect::new(x - 8.0 * s, top - 2.0 * s, w + 16.0 * s, (y + h - top).max(0.0));
    wo.regions.push(Region::wing(wo.wing, Hit::Feed, area));
    p.clip(Some(area));
    ink.set_clip(Some(area));
    if st.feed.is_empty() {
        let hint = ink.st(FontFace::Body, 11.0, rgba(c.faint, 1.0));
        let lines = ink.wrap("Directives, tool runs and results stream here live.", &hint, w);
        let mut ly = top + 4.0 * s;
        for line in lines.iter().take(3) {
            ink.put(line, x, ly, &hint);
            ly += ink.lh(&hint);
        }
    } else {
        let row_h = 38.0 * s;
        let bottom = area.bottom();
        let first = st.feed_scroll.max(0.0).floor() as usize;
        let mut ry = top + 2.0 * s;
        for (i, item) in st.feed.iter().skip(first).enumerate() {
            if ry > bottom {
                break;
            }
            let a = item.appear.value.clamp(0.0, 1.0);
            let fade = 1.0 - smoothstep(bottom - row_h * 1.5, bottom + row_h * 0.2, ry + row_h) * 0.9;
            feed_row(c, p, ink, x + (1.0 - a) * 24.0 * s, ry, w, item, a * fade, i == 0 && first == 0);
            ry += row_h;
        }
    }
    p.clip(None);
    ink.set_clip(None);
}

fn feed_row(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, item: &FeedItem, alpha: f32, newest: bool) {
    let s = p.s;
    if alpha <= 0.01 {
        return;
    }
    let e = &item.entry;
    let kc = kind_color(c, e.kind, e.ok);
    let fresh = (1.0 - ((c.st.now - item.born) / 2.5) as f32).clamp(0.0, 1.0);
    // kind glyph in a ring
    let (gx, gy) = (x + 9.0 * s, y + 10.0 * s);
    p.ring(gx, gy, 9.0 * s, 1.0 * s, rgba(kc, 0.6 * alpha), if fresh > 0.0 { 3.0 * s * fresh } else { 0.0 });
    p.icon(Rect::centered(gx, gy, 12.0 * s, 12.0 * s), kind_icon(e.kind, e.ok), 1.3 * s, rgba(mix(kc, WHITE, 0.2), alpha));
    if fresh > 0.0 {
        p.glow(gx, gy, 12.0 * s, rgba(kc, 0.45 * fresh * alpha));
        p.streak(x - 6.0 * s, y + 30.0 * s, x + w * 0.6, y + 30.0 * s, 1.0 * s, rgba(kc, 0.6 * fresh * alpha), 3.0 * s);
    }
    let tx = x + 26.0 * s;
    let tw = w - 26.0 * s;
    let meta_st = ink.st(
        FontFace::Mono,
        9.0,
        rgba(
            match e.ok {
                Some(true) => c.good,
                Some(false) => c.alert,
                None => c.dim,
            },
            alpha,
        ),
    );
    let meta_w = match &item.elapsed_label {
        Some(m) => ink.put_right(m, x + w, y + 2.0 * s, &meta_st)[0] + 8.0 * s,
        None => 0.0,
    };
    let title_st = ink.st(FontFace::Body, 12.5, rgba(c.text, alpha)).glow(if newest { 0.25 * fresh } else { 0.0 });
    let title = ink.fit(&e.title, &title_st, tw - meta_w);
    ink.put(&title, tx, y, &title_st);
    let ty = y + ink.lh(&title_st) - 1.0 * s;
    let time_st = ink.st(FontFace::Mono, 8.0, rgba(c.faint, alpha));
    let time = &item.time_label;
    let time_w = if time.is_empty() { 0.0 } else { ink.put_right(time, x + w, ty + 1.0 * s, &time_st)[0] + 8.0 * s };
    let detail_st = ink.st(FontFace::Body, 10.5, rgba(c.dim, alpha));
    let detail = ink.fit(&e.detail, &detail_st, tw - time_w);
    ink.put(&detail, tx, ty, &detail_st);
    let sep = y + 34.0 * s;
    p.rule(tx, sep, x + w, sep, 0.5 * s, rgba(c.acc, 0.16 * alpha), 0.0);
}

fn timers_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32, wo: &mut WingOut) -> f32 {
    let s = p.s;
    let st = c.st;
    let y = header(c, p, ink, x, y, w, "05", "TIMERS", None);
    let r = 17.0 * s;
    let stats = st.stats;
    let items: [(&str, Option<u64>); 2] = [("REMINDERS", stats.map(|x| x.reminders)), ("TIMERS", stats.map(|x| x.timers))];
    for (i, (label, value)) in items.into_iter().enumerate() {
        let cx = x + w * (0.25 + 0.5 * i as f32);
        let cy = y + r + 2.0 * s;
        p.ring(cx, cy, r, 1.2 * s, rgba(c.acc, 0.22), 0.0);
        let lit = value.unwrap_or(0).min(24) as f32;
        p.ticks(cx, cy, r + 3.5 * s, r + 6.0 * s, 0.0, TAU, 24.0, 6.0, 2.0 * s, 0.55 * s, rgba(c.acc, 0.22), rgba(c.acc, 0.55));
        if lit > 0.0 {
            p.arc_sweep(cx, cy, r, 2.4 * s, 0.0, TAU * lit / 24.0, rgba(c.acc, 0.7), rgba(mix(c.acc2, WHITE, 0.3), 1.0), 4.0 * s);
        }
        let vst = ink.st(FontFace::Mono, 14.0, rgba(if value.is_some() { c.text } else { c.faint }, 1.0)).glow(0.2);
        let vh = ink.lh(&vst);
        match value {
            Some(v) => ink.put_fmt(format_args!("{v}"), cx, cy - vh * 0.5, &vst, 1),
            None => ink.put_center("—", cx, cy - vh * 0.5, &vst),
        };
        let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
        ink.put_center(label, cx, cy + r + 7.0 * s, &lst);
        wo.lenses[i] = Some(([cx, cy], r + 9.0 * s));
    }
    y + 2.0 * r + 22.0 * s
}

fn safety_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32) -> f32 {
    let s = p.s;
    let st = c.st;
    let (word, color) = if st.halted() {
        ("HARD STOP", c.alert)
    } else {
        match st.gate_mode {
            SafetyMode::Idle => ("ARMED", c.good),
            SafetyMode::Running => ("RUNNING", c.acc),
            SafetyMode::PausedPhysical => ("PAUSED · YOU", c.warn),
            SafetyMode::AwaitingConfirmation => ("AWAITING AUTH", c.warn),
            SafetyMode::Stopped => ("HARD STOP", c.alert),
        }
    };
    let mut y = header(c, p, ink, x, y, w, "06", "SAFETY", None);
    let wst = ink.st(FontFace::Display, 12.0, rgba(color, 1.0)).tracking(0.35).glow(0.45);
    let wh = ink.lh(&wst);
    let pulse = if st.halted() && st.motion { 0.55 + 0.45 * (c.t * 8.0).sin() } else { 1.0 };
    p.icon(Rect::centered(x + 8.0 * s, y + wh * 0.5, 16.0 * s, 16.0 * s), Icon::Shield, 1.5 * s, rgba(color, pulse));
    p.glow(x + 8.0 * s, y + wh * 0.5, 10.0 * s, rgba(color, 0.35 * pulse));
    ink.put(word, x + 24.0 * s, y, &wst);
    y += wh + 6.0 * s;
    let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, 1.0)).tracking(0.3);
    let vst = ink.st(FontFace::Mono, 9.5, rgba(c.dim, 1.0));
    let row = ink.lh(&vst) + 3.0 * s;
    let col = x + 72.0 * ink.tk;
    let (esc_ms, deadband) = (st.prefs.double_esc_ms, st.prefs.deadband_px);
    let rows: [(&str, Rc<str>); 4] = [
        ("KILL", ink.memo(mkey(14, &[esc_ms]), || format!("ESC ESC · {esc_ms} MS"))),
        (
            "TAKEOVER",
            ink.memo(mkey(15, &[u64::from(deadband.to_bits())]), || {
                if deadband.is_finite() {
                    format!("MOUSE > {deadband:.0} PX")
                } else {
                    "OFF".into()
                }
            }),
        ),
        ("WAKE", ink.memo(skey(16, &st.prefs.hotkey, &[]), || hotkey_label(&st.prefs.hotkey).to_uppercase())),
        ("AUTH", ink.memo(mkey(17, &[]), || format!("HOLD {HOLD_SECS:.0} S · PHYSICAL INPUT"))),
    ];
    for (label, value) in rows.iter() {
        ink.put(label, x, y + (ink.lh(&vst) - ink.lh(&lst)) * 0.5, &lst);
        let v = ink.fit(value, &vst, x + w - col);
        ink.put(&v, col, y, &vst);
        y += row;
    }
    y
}

fn link_section(c: &Ctx, p: &mut Painter, ink: &mut Ink, x: f32, y: f32, w: f32) -> f32 {
    let s = p.s;
    let st = c.st;
    let mut y = header(c, p, ink, x, y, w, "07", "LINK", None);
    let bst = ink.st(FontFace::Mono, 9.5, rgba(c.text, 1.0));
    let row = ink.lh(&bst) + 2.0 * s;
    let nodes = st.brain.split('→').map(str::trim).filter(|n| !n.is_empty());
    let mut drawn = 0;
    for (i, node) in nodes.take(3).enumerate() {
        let ny = y + row * 0.5;
        let col = if i == 0 { c.acc } else { c.faint };
        p.diamond(x + 5.0 * s, ny, 8.0 * s, if i == 0 { 0.0 } else { 1.0 * s }, rgba(col, 1.0), if i == 0 { 3.0 * s } else { 0.0 });
        if i > 0 {
            p.line(x + 5.0 * s, ny - row + 4.0 * s, x + 5.0 * s, ny - 4.0 * s, 0.8 * s, rgba(c.acc, 0.4));
        }
        let st_node = ink.st(FontFace::Mono, 9.5, rgba(if i == 0 { c.text } else { c.dim }, 1.0));
        let t = ink.fit(node, &st_node, w - 18.0 * s);
        ink.put(&t, x + 16.0 * s, y, &st_node);
        y += row;
        drawn += 1;
    }
    if drawn == 0 {
        ink.put("—", x + 16.0 * s, y, &bst);
        y += row;
    }
    y += 4.0 * s;
    let voice_c = if st.voice_active { c.good } else { c.dim };
    p.icon(Rect::centered(x + 6.0 * s, y + row * 0.5, 13.0 * s, 13.0 * s), Icon::Wave, 1.2 * s, rgba(voice_c, 1.0));
    let vst = ink.st(FontFace::Mono, 9.5, rgba(c.text, 1.0));
    let route = ink.fit(if st.voice_route.is_empty() { "—" } else { st.voice_route.as_str() }, &vst, w - 18.0 * s);
    ink.put(&route, x + 16.0 * s, y, &vst);
    y += row;
    if !st.voice_detail.trim().is_empty() {
        let dst = ink.st(FontFace::Body, 9.5, rgba(c.dim, 1.0));
        let d = ink.fit(&st.voice_detail, &dst, w - 18.0 * s);
        ink.put(&d, x + 16.0 * s, y, &dst);
        y += row;
    }
    y
}

// ---------------------------------------------------------------------------------------------
// Overlay (screen space)
// ---------------------------------------------------------------------------------------------

/// How far any Settings sheet is open (0 closed .. 1 fully shown).
fn sheet_alpha(st: &HudState) -> f32 {
    sheet_alphas(st).into_iter().fold(0.0_f32, f32::max).clamp(0.0, 1.0)
}

/// Every sheet's open amount, in paint order (later sheets stack above earlier ones).
fn sheet_alphas(st: &HudState) -> [f32; 8] {
    let s = &st.settings;
    [
        s.appear.value,
        s.wake.appear.value,
        s.routines.appear.value,
        s.enroll.appear.value,
        st.connectors.appear.value,
        s.memory.appear.value,
        s.instructions.appear.value,
        s.learned.appear.value,
    ]
}

/// A sheet's text and controls paint only while no sheet above it is open, so a sub-sheet
/// (instructions, memory, wake...) never shows the main Settings ink through its glass.
fn sheet_on_top(st: &HudState, index: usize) -> bool {
    sheet_alphas(st).iter().skip(index + 1).all(|a| *a < 0.01)
}

fn overlay(c: &Ctx, p: &mut Painter, ink: &mut Ink, clock: &ClockText, out: &mut BuildOutput, glass: &mut GlassList) {
    let l = c.l;
    let st = c.st;
    // the capsule glass first (it sits under everything drawn later)
    let focus = if st.line.focused { 1.0 } else { 0.0 };
    let drop = if st.drop_hover { 1.0 } else { 0.0 };
    glass.push(GlassShape {
        rect: l.capsule.array(),
        shape: [glass_kind::CAPSULE, l.capsule.h * 0.5, 14.0 * l.k, 0.82],
        tint: rgba(mix(c.acc, [0.0; 3], 0.72), 0.34 * c.boot),
        rim: [1.4 * l.k, (0.75 + 0.15 * focus + 0.3 * drop + 0.3 * st.cadence).min(1.2) * c.boot, rim_angle(c), 1.8 * l.k],
    });
    settings_view::glass(c, glass);
    wake_view::glass(c, glass);
    routines_view::glass(c, glass);
    voicelock_view::glass(c, glass);
    connectors_view::glass(c, glass);
    memory_view::glass(c, glass);
    instructions_view::glass(c, glass);
    learned_view::glass(c, glass);
    // an open sheet is solid frosted glass: HUD ink that would paint over it stays hidden
    let clear = sheet_alpha(st) < 0.01;
    if clear {
        detail::overlay_details(c, p, ink);
    }
    window_controls(c, p, out, glass);
    if clear {
        clock_arc(c, p, ink, clock);
        callouts(c, p, ink);
        lock_title(c, p, ink);
        mode_and_status(c, p, ink, glass);
    }
    if c.gate > 0.01 {
        safety_gate(c, p, ink, out, glass);
    }
    if c.gate < 0.99 && clear {
        captions(c, p, ink, 1.0 - c.gate);
    }
    if clear {
        kinetic_words(c, p, ink);
    }
    capsule(c, p, ink, out);
    if sheet_on_top(st, 0) {
        settings_view::draw(c, p, ink, out);
    }
    if sheet_on_top(st, 1) {
        wake_view::draw(c, p, ink, out);
    }
    if sheet_on_top(st, 2) {
        routines_view::draw(c, p, ink, out);
    }
    voicelock_view::denied(c, p, ink);
    if sheet_on_top(st, 3) {
        voicelock_view::draw(c, p, ink, out);
    }
    if sheet_on_top(st, 4) {
        connectors_view::draw(c, p, ink, out);
    }
    if sheet_on_top(st, 5) {
        memory_view::draw(c, p, ink, out);
    }
    if sheet_on_top(st, 6) {
        instructions_view::draw(c, p, ink, out);
    }
    learned_view::draw(c, p, ink, out);
    toasts(c, p, ink, out);
    if clear {
        shockwave(c, p);
        embers(c, p);
    }
    detail::pointer(c, p, ink);
    // the core is clickable: unlock while sealed (the gate registers its own hold region)
    if st.sealed && !st.confirm_pending() {
        let r = l.r * st.core_scale.value;
        out.regions.push(Region::round(Hit::Core, Rect::centered(l.cx, l.cy, 2.0 * r, 2.0 * r)));
    }
}

fn window_controls(c: &Ctx, p: &mut Painter, out: &mut BuildOutput, glass: &mut GlassList) {
    let l = c.l;
    for (hit, rect) in [(Hit::Minimize, l.minimize), (Hit::Close, l.close)] {
        let hv = c.hover(hit);
        let col = if hit == Hit::Close { mix(c.dim, c.alert, hv.min(1.0)) } else { mix(c.dim, c.acc, hv.min(1.0)) };
        let r = rect.w * 0.5;
        if hv > 0.05 {
            glass.push(GlassShape {
                rect: rect.array(),
                shape: [glass_kind::LENS, 0.0, 6.0 * l.k, 0.6],
                tint: rgba(mix(col, [0.0; 3], 0.6), 0.25 * hv.min(1.0)),
                rim: [1.2 * l.k, 0.9 * hv.min(1.0), rim_angle(c), 1.4 * l.k],
            });
            p.glow(rect.cx(), rect.cy(), r * 1.1, rgba(col, 0.3 * hv.min(1.0)));
        }
        p.ring(rect.cx(), rect.cy(), r - 1.5 * l.k, 1.0 * l.k, rgba(col, 0.55 + 0.4 * hv.min(1.0)), 0.0);
        let icon = if hit == Hit::Close { Icon::Cross } else { Icon::Minimize };
        p.icon(Rect::centered(rect.cx(), rect.cy(), r * 1.05, r * 1.05), icon, 1.4 * l.k, rgba(mix(col, WHITE, 0.2), 0.95));
        out.regions.push(Region::round(hit, rect));
    }
}

/// Live clock and date as upright glyphs riding the core's top arc, with tick brackets.
fn clock_arc(c: &Ctx, p: &mut Painter, ink: &mut Ink, clock: &ClockText) {
    let l = c.l;
    let st = c.st;
    let a = c.boot * (1.0 - c.gate);
    if a <= 0.01 {
        return;
    }
    let r = l.r * st.core_scale.value;
    let rt = r + 22.0 * l.k;
    let tst = ink.st(FontFace::Mono, 17.0, rgba(mix(c.text, c.acc, 0.15), a)).tracking(0.08).glow(0.4 + 0.3 * st.cadence);
    ink.put_arc(&clock.time, l.cx, l.cy, rt, 0.0, &tst, false);
    let rd = rt + 19.0 * l.text_k;
    let dst = ink.st(FontFace::Display, 9.5, rgba(c.dim, a)).tracking(0.45);
    ink.put_arc(&clock.date, l.cx, l.cy, rd, 0.0, &dst, false);
    // tick brackets either side of the time
    let span = 0.42 * (235.0 * l.k / r.max(1.0)).clamp(0.6, 1.4);
    let tr = rt - 13.0 * l.k;
    p.arc(l.cx, l.cy, tr, 1.0 * l.k, TAU - span, TAU - 0.06, rgba(c.acc, 0.45 * a), 0.0);
    p.arc(l.cx, l.cy, tr, 1.0 * l.k, 0.06, span, rgba(c.acc, 0.45 * a), 0.0);
    p.ticks(
        l.cx,
        l.cy,
        tr + 2.0 * l.k,
        tr + 5.0 * l.k,
        TAU - span,
        TAU + span,
        25.0,
        6.0,
        3.0 * l.k,
        0.5 * l.k,
        rgba(c.acc, 0.35 * a),
        rgba(c.acc2, 0.7 * a),
    );
    for side in [-1.0f32, 1.0] {
        let [x, y] = polar(l.cx, l.cy, tr, side * span);
        p.diamond(x, y, 5.0 * l.k, 0.0, rgba(c.acc2, 0.9 * a), 2.0 * l.k);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CalloutKind {
    Cpu,
    Mem,
    Net,
    Proc,
    Uptime,
    Cerebro,
    Battery,
}

fn callouts(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let l = c.l;
    let st = c.st;
    let tel = &st.telemetry;
    let base_a = c.boot * (1.0 - c.gate) * (1.0 - c.seal);
    if base_a <= 0.01 {
        return;
    }
    let mut kinds = [CalloutKind::Cpu; 7];
    let mut n = 0;
    for kind in [
        CalloutKind::Cpu,
        CalloutKind::Net,
        CalloutKind::Proc,
        CalloutKind::Mem,
        CalloutKind::Cerebro,
        CalloutKind::Uptime,
        CalloutKind::Battery,
    ] {
        if kind == CalloutKind::Battery && st.battery.is_none() {
            continue;
        }
        kinds[n] = kind;
        n += 1;
    }
    let [px, py] = st.parallax_xy();
    let depth = 14.0 * l.k;
    let shift = [px * depth * DEPTH_CALLOUTS, py * depth * DEPTH_CALLOUTS];
    let ring_shift = [px * depth * DEPTH_RINGS, py * depth * DEPTH_RINGS];
    let drift = if st.motion { 0.045 * (c.spin() * 0.8).sin() + 0.02 * (c.t * 0.21).sin() } else { 0.0 };
    let mut slots = [CalloutSlot { angle: 0.0, dot: [0.0; 2], elbow: [0.0; 2], shelf_end: [0.0; 2], side: 0.0 }; 8];
    let count = callout_slots(l, n.min(max_callouts(l)), drift, st.core_scale.value, shift, &mut slots);
    let vst_base = ink.st(FontFace::Mono, 14.0, rgba(c.text, 1.0)).glow(0.35 + 0.25 * st.cadence);
    let lst_base = ink.st(FontFace::Display, 8.0, rgba(c.dim, 1.0)).tracking(0.34);
    for (i, slot) in slots.iter().take(count).enumerate() {
        let reveal = if tel.received { st.callout_reveal(i) } else { 0.0 };
        let live = reveal > 0.0;
        let a = base_a * if live { ease_out(reveal) } else { 0.35 };
        if a <= 0.01 {
            continue;
        }
        let dot = [slot.dot[0] + ring_shift[0], slot.dot[1] + ring_shift[1]];
        // leader draws from the ring out to the elbow as it reveals
        let grow = if live { ease_out((reveal * 1.6).min(1.0)) } else { 1.0 };
        let elbow = [dot[0] + (slot.elbow[0] - dot[0]) * grow, dot[1] + (slot.elbow[1] - dot[1]) * grow];
        p.glow(dot[0], dot[1], 5.0 * l.k, rgba(c.acc, 0.7 * a));
        p.diamond(dot[0], dot[1], 6.0 * l.k, 0.0, rgba(mix(c.acc2, WHITE, 0.5), a), 0.0);
        p.line(dot[0], dot[1], elbow[0], elbow[1], 1.0 * l.k, rgba(c.acc, 0.75 * a));
        let shelf_p = if live { ease_out(((reveal - 0.25) / 0.75).clamp(0.0, 1.0)) } else { 1.0 };
        let end_x = elbow[0] + (slot.shelf_end[0] - slot.elbow[0]) * shelf_p;
        p.line(elbow[0], elbow[1], end_x, elbow[1], 1.0 * l.k, rgba(c.acc, 0.6 * a));
        p.line(end_x, elbow[1] - 3.0 * l.k, end_x, elbow[1] + 3.0 * l.k, 1.0 * l.k, rgba(c.acc2, 0.8 * a));
        // value above the shelf, label below; aligned to the outer end, sliding outward
        let vst = TextStyle { color: rgba(if live { c.text } else { c.faint }, a), ..vst_base };
        let lst = TextStyle { color: rgba(c.dim, a * 0.95), ..lst_base };
        let vh = ink.lh(&vst);
        let tx = if slot.side < 0.0 { end_x + 2.0 * l.k } else { end_x - 2.0 * l.k };
        let align = if slot.side < 0.0 { 0 } else { 2 };
        let vy = elbow[1] - vh - 1.0 * l.k;
        let ly = elbow[1] + 3.0 * l.k;
        if !live {
            ink.put_fmt(format_args!("—"), tx, vy, &vst, align);
            continue;
        }
        let gb = |mb: u64| mb as f64 / 1024.0;
        match slots_kind(&kinds, i) {
            CalloutKind::Cpu => {
                ink.put_fmt(format_args!("{:.0}%", tel.cpu.value * 100.0), tx, vy, &vst, align);
                ink.put_fmt(format_args!("CPU · {}C", tel.cores.len()), tx, ly, &lst, align);
            }
            CalloutKind::Mem => {
                ink.put_fmt(format_args!("{:.1} GB", gb(tel.snap.memory_used_mb)), tx, vy, &vst, align);
                ink.put_fmt(format_args!("MEMORY · {:.0}%", tel.mem.value * 100.0), tx, ly, &lst, align);
            }
            CalloutKind::Net => {
                let (down_k, up_k) = (tel.snap.download_kbps, tel.snap.upload_kbps);
                let down = ink.memo(mkey(4, &[down_k.to_bits()]), || format!("↓ {}", rate(down_k)));
                let up = ink.memo(mkey(18, &[up_k.to_bits()]), || format!("NET · ↑ {}", rate(up_k)));
                ink.put_aligned(&down, tx, vy, &vst, align);
                ink.put_aligned(&up, tx, ly, &lst, align);
            }
            CalloutKind::Proc => {
                ink.put_fmt(format_args!("{}", tel.snap.process_count), tx, vy, &vst, align);
                ink.put_aligned("PROCESSES", tx, ly, &lst, align);
            }
            CalloutKind::Uptime => {
                let up_secs = tel.snap.uptime_secs;
                let up = ink.memo(mkey(19, &[up_secs / 60]), || uptime(up_secs));
                ink.put_aligned(&up, tx, vy, &vst, align);
                ink.put_aligned("UPTIME", tx, ly, &lst, align);
            }
            CalloutKind::Cerebro => {
                let memories = st.memories();
                let m = ink.memo(mkey(9, &[memories]), || group_thousands(memories));
                ink.put_aligned(&m, tx, vy, &vst, align);
                ink.put_aligned("CEREBRO", tx, ly, &lst, align);
            }
            CalloutKind::Battery => {
                if let Some(b) = st.battery {
                    ink.put_fmt(format_args!("{:.0}%", b.percent), tx, vy, &vst, align);
                    ink.put_fmt(format_args!("BATTERY{}", if b.charging { " · CHARGING" } else { "" }), tx, ly, &lst, align);
                }
            }
        }
    }
}

fn slots_kind(kinds: &[CalloutKind; 7], i: usize) -> CalloutKind {
    kinds.get(i).copied().unwrap_or(CalloutKind::Cpu)
}

/// "SYSTEM LOCKED" kinetic title across the sealed core, and "UNLOCKED." on wake.
fn lock_title(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let l = c.l;
    let st = c.st;
    let r = l.r * st.core_scale.value;
    let since_change = st.lock_age();
    // the sealed title leaves within a quarter second of waking (the core keeps its own
    // vault → molten transition); while sealed it follows the seal amount
    let lock_a = if st.sealed { c.seal.powf(0.7) } else { c.seal * (1.0 - smoothstep(0.0, 0.25, since_change)) } * c.boot.max(0.3);
    let wake = if !st.sealed && st.lock_changed_at.is_some() && st.motion { since_change } else { -1.0 };
    let word_k = ((wake - 0.18) / 0.22).clamp(0.0, 1.0);
    let word_a = if wake >= 0.18 { ease_out(word_k) * (1.0 - smoothstep(1.5, 2.2, wake)) } else { 0.0 };
    let band_a = lock_a.max(word_a);
    if band_a <= 0.01 {
        return;
    }
    let tst = ink.st(FontFace::Display, 28.0, [1.0; 4]);
    let th = ink.lh(&tst);
    // dark bar across the core behind the titles (fades out at both ends)
    let dark = mix(st.theme.bg_bottom, [0.0; 3], 0.5);
    p.rule(l.cx - r * 1.08, l.cy + th * 0.12, l.cx + r * 1.08, l.cy + th * 0.12, th * 2.1, rgba(dark, 0.82 * band_a), 0.0);
    if lock_a > 0.01 {
        let flick = if st.motion && ((c.t * 9.0) as u32).is_multiple_of(17) { 0.55 } else { 1.0 };
        let spread = 0.2 + 0.04 * (c.t * 1.3).sin() * if st.motion { 1.0 } else { 0.0 };
        let tst = TextStyle { color: rgba(mix(c.acc, WHITE, 0.6), lock_a * flick), ..tst }.tracking(spread).glow(0.75);
        let tw = ink.measure("SYSTEM LOCKED", &tst)[0];
        let y = l.cy - th * 0.55;
        let bar = (tw * 0.5 + 30.0 * l.k).min(r * 1.25);
        p.rule(l.cx - bar - 40.0 * l.k, l.cy, l.cx - tw * 0.5 - 14.0 * l.k, l.cy, 1.2 * l.k, rgba(c.acc, 0.8 * lock_a), 4.0 * l.k);
        p.rule(l.cx + tw * 0.5 + 14.0 * l.k, l.cy, l.cx + bar + 40.0 * l.k, l.cy, 1.2 * l.k, rgba(c.acc, 0.8 * lock_a), 4.0 * l.k);
        p.glow_wide(l.cx, l.cy, tw * 0.45, 0.22, rgba(c.acc, 0.22 * lock_a));
        ink.put_center("SYSTEM LOCKED", l.cx, y, &tst);
        let sst = ink.st(FontFace::Display, 9.0, rgba(mix(c.acc, WHITE, 0.55), 0.95 * lock_a)).tracking(0.42).glow(0.3);
        let hint =
            ink.memo(skey(20, &st.prefs.hotkey, &[]), || format!("{} · CLICK THE CORE", hotkey_label(&st.prefs.hotkey).to_uppercase()));
        ink.put_center(&hint, l.cx, y + th + 3.0 * l.k, &sst);
    }
    if word_a > 0.01 {
        let scale = 1.25 - 0.25 * ease_out(word_k);
        let ust = ink.st(FontFace::Display, 44.0 * scale, rgba(mix(c.acc2, WHITE, 0.7), word_a)).tracking(0.18).glow(0.9 - 0.6 * word_k);
        let uh = ink.lh(&ust);
        ink.put_center("UNLOCKED.", l.cx, l.cy - uh * 0.5 - (1.0 - word_k) * 10.0 * l.k, &ust);
    }
}

fn mode_and_status(c: &Ctx, p: &mut Painter, ink: &mut Ink, glass: &mut GlassList) {
    let l = c.l;
    let st = c.st;
    let a = c.boot;
    let label = if st.confirm_pending() {
        "AUTHORIZE"
    } else if st.halted() {
        AssistantMode::Halted.label()
    } else if st.sealed {
        "SEALED"
    } else {
        st.mode.label()
    };
    let color = if st.confirm_pending() {
        c.warn
    } else if st.halted() {
        c.alert
    } else {
        mix(c.acc, WHITE, 0.3)
    };
    let mst = ink.st(FontFace::Display, 24.0, rgba(color, a)).tracking(0.62).glow(0.45 + 0.4 * st.cadence);
    let mw = ink.measure(label, &mst)[0];
    let mh = ink.lh(&mst);
    ink.put_center(label, l.cx, l.mode_y, &mst);
    // chevron brackets around the word
    let half = mw * 0.5 + 18.0 * l.k;
    let cy = l.mode_y + mh * 0.5;
    p.chevron(Rect::centered(l.cx + half, cy, 8.0 * l.k, 14.0 * l.k), 1.4 * l.k, rgba(color, 0.7 * a));
    p.chevron(Rect::centered(l.cx - half, cy, -8.0 * l.k, 14.0 * l.k), 1.4 * l.k, rgba(color, 0.7 * a));
    if st.halted() {
        // alert badge: hexagon glass + hazard rule
        let bx = l.cx - half - 30.0 * l.k;
        let size = 34.0 * l.k;
        glass.push(GlassShape {
            rect: Rect::centered(bx, cy, size, size).array(),
            shape: [glass_kind::HEXAGON, 0.0, 8.0 * l.k, 0.6],
            tint: rgba(mix(c.alert, [0.0; 3], 0.5), 0.35),
            rim: [1.4 * l.k, 0.9, rim_angle(c), 1.8 * l.k],
        });
        let pulse = if st.motion { 0.6 + 0.4 * (c.t * 8.0).sin() } else { 1.0 };
        p.hex(Rect::centered(bx, cy, size * 0.8, size * 0.8), 1.4 * l.k, false, rgba(c.alert, pulse), 5.0 * l.k);
        p.icon(Rect::centered(bx, cy, size * 0.4, size * 0.4), Icon::Bolt, 1.6 * l.k, rgba(c.alert, pulse));
        let band = Rect::new(l.cx - half, l.status_y + 16.0 * l.text_k + 6.0 * l.k, half * 2.0, 3.0 * l.k);
        p.hazard(band, 7.0 * l.k, if st.motion { 26.0 * l.k } else { 0.0 }, rgba(c.alert, 0.9), rgba(c.alert, 0.12));
    }
    let sst = ink.st(FontFace::Body, 13.5, rgba(c.dim, a));
    let line = ink.memo(status_key(st), || status_line(st));
    let status = ink.fit(&line, &sst, (l.band.1 - l.band.0) - 20.0 * l.k);
    // soft dark band under the status and captions: legible over the ground rings
    let dark = mix(st.theme.bg_bottom, [0.0; 3], 0.6);
    let top = l.status_y + ink.lh(&sst) * 0.5;
    let bottom = l.captions.bottom() - 4.0 * l.k;
    let half = (l.captions.w * 0.5).min((l.band.1 - l.band.0) * 0.5);
    p.shade(l.cx, (top + bottom) * 0.5, half * 0.62, ((bottom - top) * 0.5 + 12.0 * l.k) / (half * 0.62), rgba(dark, 0.55 * a));
    ink.put_center(&status, l.cx, l.status_y, &sst);
}

fn caption_alpha(now: f64, cap: &Caption) -> f32 {
    1.0 - smoothstep(30.0, 60.0, (now - cap.updated) as f32) * 0.45
}

/// Floating captions: the user's last line (dim) and KRATOS's reply (bright typewriter
/// with flicker-in and voice-cadence glow). No box.
fn captions(c: &Ctx, p: &mut Painter, ink: &mut Ink, alpha: f32) {
    let l = c.l;
    let st = c.st;
    let area = l.captions;
    let a = alpha * c.boot;
    if a <= 0.01 {
        return;
    }
    let user = &st.captions.user;
    let kr = &st.captions.kratos;
    let mut y = area.y;
    if user.text.is_empty() && kr.text.is_empty() {
        let hint = ink.st(FontFace::Body, 14.0, rgba(c.faint, a));
        let sealed = st.sealed;
        let text = ink.memo(skey(25, &st.prefs.hotkey, &[sealed as u64]), || {
            if sealed {
                format!("Say “unlock” or press {}", hotkey_label(&st.prefs.hotkey))
            } else {
                format!("Say “Kratos”, press {} — or just start typing.", hotkey_label(&st.prefs.hotkey))
            }
        });
        let fitted = ink.fit(&text, &hint, area.w);
        ink.put_center(&fitted, area.cx(), y + 6.0 * l.k, &hint);
        return;
    }
    // the user line appears once the kinetic words have collapsed into it
    let kin = &st.kinetic;
    let user_a = match kin.collapse(st.now) {
        _ if !st.motion || kin.words.is_empty() => 1.0,
        Some(cp) => cp,
        None => 0.0,
    };
    if !user.text.is_empty() && user_a > 0.0 {
        let ust = ink.st(FontFace::Body, 14.5, rgba(c.dim, a * user_a * caption_alpha(st.now, user)));
        let lines = ink.wrap(user.visible(), &ust, area.w - 30.0 * l.k);
        if let Some(last) = lines.last() {
            let text = if lines.len() > 1 {
                let tail = ink.memo(skey(26, last, &[]), || format!("…{last}"));
                ink.fit(&tail, &ust, area.w - 30.0 * l.k)
            } else {
                ink.memo(skey(27, last, &[]), || last.clone())
            };
            let w = ink.measure(&text, &ust)[0];
            let lst = ink.st(FontFace::Display, 7.5, rgba(c.faint, a * user_a)).tracking(0.35);
            let tag_w = ink.measure("YOU", &lst)[0] + 8.0 * l.k;
            let x = area.cx() - (w + tag_w) * 0.5;
            ink.put("YOU", x, y + 4.0 * l.k, &lst);
            ink.put(&text, x + tag_w, y, &ust);
        }
    }
    y += ink.lh(&ink.st(FontFace::Body, 14.5, [1.0; 4])) + 4.0 * l.k;
    if kr.text.is_empty() {
        return;
    }
    let flicker = st.caption_flicker().map(|f| if ((f * 14.0) as u32) % 3 == 1 { 0.25 } else { 0.6 + 0.4 * f }).unwrap_or(1.0);
    let base = ink.st(FontFace::Body, 19.0, rgba(c.text, a * caption_alpha(st.now, kr) * flicker)).glow(0.2 + 0.45 * st.cadence);
    let lh = ink.lh(&base);
    let max_lines = (((area.bottom() - y) / lh).floor() as usize).clamp(1, 3);
    let lines = ink.wrap(&kr.text, &base, area.w);
    // map the reveal position onto the wrapped lines (one dropped space per break)
    let mut remaining = kr.shown.floor() as usize;
    let mut frontier = 0;
    let mut visible = [0usize; 64];
    for (i, line) in lines.iter().enumerate().take(64) {
        let n = line.chars().count();
        let take = remaining.min(n);
        visible[i] = take;
        if take > 0 || i == 0 {
            frontier = i;
        }
        remaining = remaining.saturating_sub(n + 1);
    }
    let total = lines.len().min(64);
    let end = (frontier + 1).max(max_lines.min(total)).min(total);
    let start = end.saturating_sub(max_lines);
    let revealing = !kr.complete() || kr.partial;
    let who = if st.captions.kratos_is_system { "SYSTEM" } else { "KRATOS" };
    let wst = ink.st(FontFace::Display, 7.5, rgba(c.acc, a)).tracking(0.35).glow(0.3);
    for (i, line) in lines.iter().enumerate().take(end).skip(start) {
        let full_w = ink.measure(line, &base)[0];
        let x = area.cx() - full_w * 0.5;
        if i == start {
            let ww = ink.measure(who, &wst)[0];
            ink.put(who, x - ww - 10.0 * l.k, y + lh * 0.3, &wst);
        }
        let cut = line.char_indices().nth(visible[i]).map(|(b, _)| b).unwrap_or(line.len());
        let shown = &line[..cut];
        // the first kept line of a long reply starts with an ellipsis glyph of its own
        let mut x = x;
        if i == start && start > 0 {
            x += ink.put("…", x, y, &base)[0];
        }
        // chromatic twin while flickering in
        if flicker < 1.0 {
            let twin = TextStyle { color: rgba(c.acc2, 0.35 * a), ..base };
            ink.put(shown, x + 2.0 * l.k, y, &twin);
        }
        let w = ink.put(shown, x, y, &base)[0];
        if revealing && i == frontier {
            let blink = if st.motion { 0.55 + 0.45 * (st.now as f32 * 6.0).sin() } else { 1.0 };
            p.fill(Rect::new(x + w + 2.0 * l.k, y + lh * 0.18, 2.0 * l.k, lh * 0.64), 1.0 * l.k, rgba(c.acc, blink * a));
            p.glow(x + w + 3.0 * l.k, y + lh * 0.5, 7.0 * l.k, rgba(c.acc, 0.4 * blink * a));
        }
        y += lh;
    }
}

/// The user's words popping in big and bold over the lower core, word by word.
fn kinetic_words(c: &Ctx, p: &mut Painter, ink: &mut Ink) {
    let l = c.l;
    let st = c.st;
    let kin: &Kinetic = &st.kinetic;
    if !st.motion || !kin.active(st.now) || c.gate > 0.5 {
        return;
    }
    let collapse = kin.collapse(st.now).unwrap_or(0.0);
    let fade = 1.0 - ease_in_out(collapse);
    let base = ink.st(FontFace::Display, 40.0, rgba(WHITE, 1.0)).tracking(0.04);
    let space = ink.measure(" ", &base)[0].max(base.size_px * 0.28);
    let max_w = (l.band.1 - l.band.0 - 40.0 * l.k).min(l.r * 2.6);
    let lh = ink.lh(&base);
    // greedy line breaks over the words that have popped in so far
    let mut widths = [0.0f32; 48];
    let mut count = 0;
    for (word, at) in kin.words.iter().take(48) {
        if (st.now - at) < 0.0 {
            break;
        }
        widths[count] = ink.measure(word, &base)[0];
        count += 1;
    }
    if count == 0 {
        return;
    }
    let mut line_of = [0usize; 48];
    let mut line_w = [0.0f32; 48];
    let mut line = 0;
    for i in 0..count {
        let add = if line_w[line] > 0.0 { space + widths[i] } else { widths[i] };
        if line_w[line] > 0.0 && line_w[line] + add > max_w {
            line += 1;
        }
        line_w[line] += if line_w[line] > 0.0 { space + widths[i] } else { widths[i] };
        line_of[i] = line;
    }
    let lines = line + 1;
    let first_line = lines.saturating_sub(2);
    let shown_lines = (lines - first_line) as f32;
    let top = l.cy + l.r * 0.66 - shown_lines * lh * 0.5 + collapse * (l.captions.y - l.cy) * 0.4;
    let mut x_cursor = [0.0f32; 48];
    let mut widest = 0.0f32;
    for ln in first_line..lines {
        x_cursor[ln] = l.cx - line_w[ln] * 0.5;
        widest = widest.max(line_w[ln]);
    }
    // a dark pool behind the words keeps them legible over the core and particles
    let mid = top + lh * shown_lines * 0.5;
    let sigma = widest * 0.5 + 40.0 * l.k;
    p.shade(l.cx, mid, sigma, (lh * shown_lines * 0.5 + 24.0 * l.k) / sigma, rgba(mix(c.st.theme.bg_bottom, [0.0; 3], 0.6), 0.6 * fade));
    p.glow_wide(l.cx, mid, max_w * 0.4, 0.25, rgba(c.acc, 0.12 * fade));
    for (i, (word, at)) in kin.words.iter().take(count).enumerate() {
        let ln = line_of[i];
        let x = x_cursor[ln];
        x_cursor[ln] += widths[i] + space;
        if ln < first_line {
            continue;
        }
        let k = (((st.now - at) as f32) / super::state::KINETIC_POP_SECS).clamp(0.0, 1.0);
        let e = ease_out(k);
        let scale = 1.25 - 0.25 * e;
        let size = (base.size_px * scale * 2.0).round() * 0.5;
        let col = mix(mix(c.acc2, WHITE, 0.4), WHITE, e);
        let wst = TextStyle { size_px: size, color: rgba(col, e.max(0.15) * fade), glow: 0.95 - 0.7 * e, ..base };
        let ww = widths[i] * scale;
        let y = top + (ln - first_line) as f32 * lh + (1.0 - e) * 12.0 * l.k - (scale - 1.0) * lh * 0.5;
        ink.put(word, x + (widths[i] - ww) * 0.5, y, &wst);
    }
}

/// The Liquid Glass command capsule's content: mic, field (caret, IME, history), chips.
fn capsule(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let l = c.l;
    let st = c.st;
    let k = l.k;
    let b = l.capsule;
    if st.drop_hover {
        p.rule(b.x + b.h * 0.5, b.y - 3.0 * k, b.right() - b.h * 0.5, b.y - 3.0 * k, 1.5 * k, rgba(c.acc2, 0.9), 6.0 * k);
    }
    // mic glyph button with a live spectrum crown
    let m = l.mic;
    let listening = st.voice_active || st.mode == AssistantMode::Listening;
    let hv = c.hover(Hit::Mic);
    let (mx, my, mr) = (m.cx(), m.cy(), m.w * 0.5);
    if listening {
        p.glow(mx, my, mr * 1.6, rgba(c.acc, 0.25 + 0.5 * st.level));
        for i in 0..24 {
            let band = st.spectrum[i * 2].max(st.spectrum[i * 2 + 1]);
            let a = i as f32 / 24.0 * TAU;
            let r0 = mr + 3.0 * k;
            let r1 = r0 + (2.0 + 12.0 * band) * k;
            let [x0, y0] = polar(mx, my, r0, a);
            let [x1, y1] = polar(mx, my, r1, a);
            p.line(x0, y0, x1, y1, 1.6 * k, rgba(mix(c.acc, c.acc2, band), 0.5 + 0.5 * band));
        }
    }
    p.ring(mx, my, mr - 1.0 * k, (1.2 + 0.6 * hv) * k, rgba(c.acc, 0.6 + 0.35 * hv), if listening { 4.0 * k } else { 0.0 });
    if hv > 0.0 || listening {
        p.glow(mx, my, mr * 0.9, rgba(c.acc, 0.12 + 0.2 * hv));
    }
    p.mic(m.inset(m.w * 0.24), 1.7 * k, listening, rgba(if listening { mix(c.acc, WHITE, 0.75) } else { c.text }, 1.0));
    out.regions.push(Region::round(Hit::Mic, m));

    // command field
    let f = l.field;
    p.chevron(Rect::new(f.x, f.cy() - 7.0 * k, 10.0 * k, 14.0 * k), 1.6 * k, rgba(c.acc, 0.9));
    let tx = f.x + 20.0 * k;
    let tw = (f.right() - tx).max(10.0);
    let fst = ink.st(FontFace::Body, 16.5, rgba(c.text, 1.0));
    let lh = ink.lh(&fst);
    let ty = f.cy() - lh * 0.5;
    let clip = Rect::new(tx - 2.0 * k, f.y, tw + 4.0 * k, f.h);
    let line = &st.line;
    if line.text.is_empty() && line.preedit.is_empty() {
        let ph = ink.st(FontFace::Body, 14.5, rgba(c.faint, 1.0));
        let (drop, sealed) = (st.drop_hover, st.sealed);
        let text = ink.memo(skey(21, &st.prefs.hotkey, &[drop as u64, sealed as u64]), || {
            if drop {
                "Drop to insert the path".to_string()
            } else if sealed {
                format!("Say “unlock” or press {}", hotkey_label(&st.prefs.hotkey))
            } else {
                "Type a directive · Enter to send".to_string()
            }
        });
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
            let pst = ink.st(FontFace::Body, 16.5, rgba(c.acc, 1.0));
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
    if line.focused {
        p.rule(tx, f.bottom() - 2.0 * k, f.right(), f.bottom() - 2.0 * k, 0.7 * k, rgba(c.acc, 0.7), 2.0 * k);
    }
    out.regions.push(Region::screen(Hit::Field, f));

    // glyph chips
    let halted = st.halted();
    chip(
        c,
        p,
        ink,
        out,
        l.chips[0],
        Hit::Speak,
        if st.speak_replies { ChipIcon::SpeakerOn } else { ChipIcon::SpeakerOff },
        "VOICE",
        st.speak_replies,
        c.acc,
    );
    chip(c, p, ink, out, l.chips[1], Hit::Brief, ChipIcon::Glyph(Icon::Lines), "BRIEF", false, c.acc);
    chip(c, p, ink, out, l.gear, Hit::Gear, ChipIcon::Glyph(Icon::Gear), "", st.settings.open, c.acc);
    if halted {
        chip(c, p, ink, out, l.chips[2], Hit::Resume, ChipIcon::Glyph(Icon::Play), "RESUME", true, c.good);
    } else {
        chip(
            c,
            p,
            ink,
            out,
            l.chips[2],
            Hit::Stop,
            ChipIcon::Glyph(Icon::Stop),
            "STOP",
            false,
            if st.theme.is_orb() || st.theme.name == "crimson" { c.alert } else { st.theme.bad },
        );
    }
}

fn caret(c: &Ctx, p: &mut Painter, x: f32, y: f32, lh: f32) {
    let k = c.l.k;
    let st = c.st;
    let since = (st.now - st.line.last_edit).max(0.0) as f32;
    let on = if !st.motion || since < 0.6 { 1.0 } else { 0.5 + 0.5 * ((since - 0.6) * PI * 1.6).cos() };
    p.fill(Rect::new(x, y + lh * 0.14, 2.0 * k, lh * 0.72), 1.0 * k, rgba(c.acc, on));
    p.glow(x + 1.0 * k, y + lh * 0.5, 5.0 * k, rgba(c.acc, 0.35 * on));
}

#[derive(Clone, Copy)]
enum ChipIcon {
    SpeakerOn,
    SpeakerOff,
    Glyph(Icon),
}

fn chip(
    c: &Ctx,
    p: &mut Painter,
    ink: &mut Ink,
    out: &mut BuildOutput,
    r: Rect,
    hit: Hit,
    icon: ChipIcon,
    label: &str,
    active: bool,
    color: Rgb,
) {
    let k = c.l.k;
    let hv = c.hover(hit);
    let d = r.h;
    let (cx, cy) = (r.x + d * 0.5, r.cy());
    let ring_a = if active { 0.95 } else { 0.5 } + 0.4 * hv;
    if active || hv > 0.02 {
        p.glow(cx, cy, d * 0.75, rgba(color, (if active { 0.25 } else { 0.0 }) + 0.2 * hv));
    }
    let pulse = if active && c.st.motion && hit == Hit::Resume { 0.6 + 0.4 * (c.t * 4.0).sin() } else { 1.0 };
    p.ring(cx, cy, d * 0.5 - 1.0 * k, (1.1 + 0.5 * hv) * k, rgba(color, ring_a * pulse), if active { 3.0 * k } else { 0.0 });
    p.ticks(
        cx,
        cy,
        d * 0.5 + 1.5 * k,
        d * 0.5 + 3.0 * k,
        0.0,
        TAU,
        12.0,
        3.0,
        1.5 * k,
        0.45 * k,
        rgba(color, 0.18 + 0.2 * hv),
        rgba(color, 0.4 + 0.3 * hv),
    );
    let ink_c = if active { mix(color, WHITE, 0.55) } else { mix(color, c.text, 0.45) };
    let ic = Rect::centered(cx, cy, d * 0.52, d * 0.52);
    match icon {
        ChipIcon::SpeakerOn => p.speaker(ic, 1.5 * k, true, rgba(ink_c, 1.0)),
        ChipIcon::SpeakerOff => p.speaker(ic, 1.5 * k, false, rgba(ink_c, 1.0)),
        ChipIcon::Glyph(g) => p.icon(ic, g, 1.6 * k, rgba(if matches!(g, Icon::Stop | Icon::Play) { color } else { ink_c }, 1.0)),
    }
    if !c.l.compact && !label.is_empty() {
        let st = ink.st(FontFace::Display, 9.0, rgba(if active { mix(color, WHITE, 0.6) } else { c.text }, 0.95)).tracking(0.22);
        ink.put(label, r.x + d + 6.0 * k, cy - ink.lh(&st) * 0.5, &st);
    }
    out.regions.push(Region::screen(hit, r));
}

/// Toasts as holographic tags sliding in near the top right of the core.
fn toasts(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput) {
    let l = c.l;
    let st = c.st;
    let k = l.k;
    let mut y = l.toast.y;
    for (i, toast) in st.toasts.iter().enumerate() {
        let a = toast.appear.value.clamp(0.0, 1.0);
        if a < 0.01 {
            continue;
        }
        let h = l.toast.h;
        let x = l.toast.x + (1.0 - a) * 40.0 * k;
        let color = toast_color(c, toast.level);
        let tst = ink.st(FontFace::Body, 12.5, rgba(c.text, a));
        let text = ink.fit(&toast.text, &tst, l.toast.w - 30.0 * k);
        let w = ink.measure(&text, &tst)[0] + 30.0 * k;
        let r = Rect::new(l.toast.right() - w + (1.0 - a) * 40.0 * k, y, w, h);
        let _ = x;
        // tag: hex glyph, text, life rule underneath, leader tick toward the core
        p.hex(
            Rect::centered(r.x + 9.0 * k, r.cy(), 12.0 * k, 12.0 * k),
            1.2 * k,
            toast.level == ToastLevel::Critical,
            rgba(color, a),
            3.0 * k,
        );
        ink.put(&text, r.x + 22.0 * k, r.cy() - ink.lh(&tst) * 0.5, &tst);
        let rem = toast.remaining(st.now);
        p.line(
            r.x + 22.0 * k,
            r.bottom() - 3.0 * k,
            r.x + 22.0 * k + (r.w - 24.0 * k) * rem,
            r.bottom() - 3.0 * k,
            0.9 * k,
            rgba(color, 0.7 * a),
        );
        p.rule(r.x - 26.0 * k, r.cy(), r.x - 4.0 * k, r.cy(), 0.8 * k, rgba(color, 0.6 * a), 0.0);
        out.regions.push(Region::screen(Hit::Toast(i), r));
        y += (h + 6.0 * k) * a;
    }
}

/// The radial safety gate: the core becomes the authorize control.
fn safety_gate(c: &Ctx, p: &mut Painter, ink: &mut Ink, out: &mut BuildOutput, glass: &mut GlassList) {
    let l = c.l;
    let st = c.st;
    let k = l.k;
    let Some(card) = st.confirm.as_ref() else { return };
    let a = c.gate * card.appear.value.clamp(0.0, 1.0);
    let r = l.r * st.core_scale.value;
    let ring_r = r * 1.1;
    let color = if card.sent {
        c.good
    } else if card.expired {
        c.dim
    } else {
        c.warn
    };
    glass.push(GlassShape {
        rect: Rect::centered(l.cx, l.cy, ring_r * 2.0 + 18.0 * k, ring_r * 2.0 + 18.0 * k).array(),
        shape: [glass_kind::RING, 18.0 * k, 10.0 * k, 0.5],
        tint: rgba(mix(color, [0.0; 3], 0.55), 0.3 * a),
        rim: [1.4 * k, 0.9 * a, rim_angle(c) + c.t * 0.6, 1.8 * k],
    });
    // hold ring: track, ticks lighting up with the hold, progress arc
    p.ring(l.cx, l.cy, ring_r, 1.2 * k, rgba(color, 0.3 * a), 0.0);
    let hold = card.hold.clamp(0.0, 1.0);
    p.ticks(
        l.cx,
        l.cy,
        ring_r + 5.0 * k,
        ring_r + 9.0 * k,
        0.0,
        TAU,
        60.0,
        5.0,
        3.0 * k,
        0.6 * k,
        rgba(color, 0.25 * a),
        rgba(color, 0.55 * a),
    );
    if hold > 0.0 {
        p.ticks(
            l.cx,
            l.cy,
            ring_r + 5.0 * k,
            ring_r + 9.0 * k,
            0.0,
            TAU * hold,
            (60.0 * hold).max(1.0),
            5.0,
            3.0 * k,
            0.8 * k,
            rgba(mix(color, WHITE, 0.4), a),
            rgba(WHITE, a),
        );
        p.arc_sweep(l.cx, l.cy, ring_r, 4.0 * k, 0.0, TAU * hold.max(0.01), rgba(color, 0.8 * a), rgba(mix(color, WHITE, 0.5), a), 8.0 * k);
    }
    // countdown arc (TTL)
    let remaining = card.remaining(st.now);
    let frac = if card.ttl > 0.0 { (remaining / card.ttl) as f32 } else { 0.0 };
    p.arc(l.cx, l.cy, ring_r - 8.0 * k, 1.0 * k, TAU * (1.0 - frac.clamp(0.0, 1.0)), TAU, rgba(color, 0.5 * a), 0.0);
    // radial header on the top arc, reason on the bottom arc
    let (sent, expired, holding, secs) = (card.sent, card.expired, card.holding(), remaining.ceil() as u64);
    let head = ink.memo(mkey(22, &[sent as u64, expired as u64, holding as u64, secs]), || {
        if sent {
            "AUTHORIZED".to_string()
        } else if expired {
            "EXPIRED".to_string()
        } else if holding {
            "AUTHORIZING".to_string()
        } else {
            format!("AUTHORIZATION REQUIRED · {secs} S")
        }
    });
    let hst = ink.st(FontFace::Display, 10.5, rgba(mix(color, WHITE, 0.25), a)).tracking(0.4).glow(0.4);
    ink.put_arc(&head, l.cx, l.cy, ring_r + 22.0 * k, 0.0, &hst, false);
    let reason_st = ink.st(FontFace::Display, 10.0, rgba(mix(color, WHITE, 0.55), a)).tracking(0.28).glow(0.45);
    let reason_upper = ink.memo(skey(23, &card.view.reason, &[]), || card.view.reason.to_uppercase());
    let reason = ink.fit(&reason_upper, &reason_st, ring_r * 2.4);
    ink.put_arc(&reason, l.cx, l.cy, ring_r + 20.0 * k, PI, &reason_st, true);
    // the full summary, wrapped, in the caption area (it is never truncated: security G1/C4)
    let area = l.captions;
    let mut sst = ink.st(FontFace::Body, 15.5, rgba(c.text, a));
    let mut lines = ink.wrap(&card.view.summary, &sst, area.w);
    let available = (l.capsule.y - 8.0 * k - area.y).max(ink.lh(&sst));
    if lines.len() as f32 * ink.lh(&sst) > available {
        sst = ink.st(FontFace::Body, 12.0, rgba(c.text, a));
        lines = ink.wrap(&card.view.summary, &sst, area.w);
    }
    let lh = ink.lh(&sst);
    let mut y = area.y;
    for line in lines.iter() {
        ink.put_center(line, area.cx(), y, &sst);
        y += lh;
    }
    let ist = ink.st(FontFace::Display, 8.5, rgba(color, a)).tracking(0.32);
    if card.actionable() {
        ink.put_center("HOLD THE CORE OR CTRL+ENTER · ESC ABORTS", area.cx(), y + 3.0 * k, &ist);
    }
    // ABORT glyph at the ring's lower right
    let [ax, ay] = polar(l.cx, l.cy, ring_r + 44.0 * k, 2.3);
    let ar = 15.0 * k;
    let hv = c.hover(Hit::ConfirmCancel);
    p.ring(ax, ay, ar, (1.2 + 0.6 * hv) * k, rgba(c.alert, (0.6 + 0.4 * hv) * a), 3.0 * k * hv);
    p.icon(Rect::centered(ax, ay, ar * 1.1, ar * 1.1), Icon::Cross, 1.6 * k, rgba(mix(c.alert, WHITE, 0.2), a));
    let lst = ink.st(FontFace::Display, 7.5, rgba(c.alert, a)).tracking(0.35);
    ink.put_center("ABORT", ax, ay + ar + 4.0 * k, &lst);
    if card.actionable() {
        out.regions.push(Region::round(Hit::ConfirmHold, Rect::centered(l.cx, l.cy, ring_r * 2.0, ring_r * 2.0)));
        out.regions.push(Region::round(Hit::ConfirmCancel, Rect::centered(ax, ay, ar * 2.4, ar * 2.4)));
    }
}

/// Expanding rings from the capsule and the core when a directive is sent.
fn shockwave(c: &Ctx, p: &mut Painter) {
    let Some(prog) = c.st.shock() else { return };
    let l = c.l;
    let k = l.k;
    let e = ease_out(prog);
    let fade = (1.0 - prog).powi(2);
    let b = l.capsule;
    // capsule: a horizontal light burst plus a widening ellipse-ish ring
    p.streak(b.cx(), b.cy(), b.cx() - b.w * (0.4 + 0.9 * e), b.cy(), 2.0 * k, rgba(mix(c.acc2, WHITE, 0.5), 0.9 * fade), 8.0 * k);
    p.streak(b.cx(), b.cy(), b.cx() + b.w * (0.4 + 0.9 * e), b.cy(), 2.0 * k, rgba(mix(c.acc2, WHITE, 0.5), 0.9 * fade), 8.0 * k);
    p.arc_light(b.cx(), b.cy(), b.h * 0.5 + 220.0 * k * e, 2.0 * k * (1.0 - e) + 0.6 * k, 0.0, TAU, rgba(c.acc, 0.55 * fade), 6.0 * k);
    // core: two rings racing outward
    let r = l.r * c.st.core_scale.value;
    for (i, lag) in [0.0f32, 0.18].iter().enumerate() {
        let q = ((prog - lag) / (1.0 - lag)).clamp(0.0, 1.0);
        if q <= 0.0 {
            continue;
        }
        let eq = ease_out(q);
        let fq = (1.0 - q).powi(2);
        p.arc_light(
            l.cx,
            l.cy,
            r * (1.0 + 0.75 * eq),
            (3.0 - i as f32) * k * (1.0 - eq) + 0.8 * k,
            0.0,
            TAU,
            rgba(mix(c.acc, WHITE, 0.3), 0.8 * fq),
            10.0 * k,
        );
    }
}

/// Ember burst flying out of the core at the moment of unlocking.
fn embers(c: &Ctx, p: &mut Painter) {
    let flash = c.st.unlock_flash();
    if flash <= 0.0 {
        return;
    }
    let l = c.l;
    let k = l.k;
    let t = 1.0 - flash.sqrt();
    let r = l.r;
    let hot = mix(c.st.theme.modes[3].0, WHITE, 0.3);
    for i in 0..56u32 {
        let a = hash01(i * 3 + 1) * TAU;
        let speed = 0.6 + 1.4 * hash01(i * 5 + 2);
        let dist = r * (0.35 + speed * 1.1 * ease_out(t));
        let [x, y] = polar(l.cx, l.cy, dist, a);
        let y = y + 40.0 * k * t * t * hash01(i * 7 + 3);
        let size = (1.2 + 2.4 * hash01(i * 11 + 4)) * k;
        let col = mix(c.acc, hot, hash01(i * 13 + 5));
        p.glow(x, y, size * 2.6, rgba(col, 0.9 * flash));
        let [tx, ty] = polar(l.cx, l.cy, dist - 14.0 * k * speed * flash, a);
        p.streak(x, y, tx, ty, size * 0.6, rgba(col, 0.7 * flash), 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn layouts() -> Vec<Layout> {
        [
            (960.0, 600.0, 1.0),
            (1280.0, 720.0, 1.0),
            (1600.0, 900.0, 1.0),
            (1920.0, 1080.0, 1.25),
            (2000.0, 1125.0, 1.25),
            (2560.0, 1440.0, 1.5),
            (3840.0, 2160.0, 2.0),
            (2560.0, 1080.0, 1.0),
            (1280.0, 1024.0, 1.0),
            (1920.0, 1200.0, 2.0),
            (1536.0, 864.0, 1.0),
        ]
        .iter()
        .map(|&(w, h, s)| Layout::compute(w, h, s))
        .collect()
    }

    fn inside(r: &Rect, l: &Layout) -> bool {
        r.x >= -0.01 && r.y >= -0.01 && r.right() <= l.width + 0.01 && r.bottom() <= l.height + 0.01
    }

    #[test]
    fn everything_stays_on_screen_at_every_size() {
        for l in layouts() {
            for r in [l.capsule, l.mic, l.field, l.chips[0], l.chips[1], l.chips[2], l.captions, l.toast, l.minimize, l.close] {
                assert!(inside(&r, &l) && r.w > 0.0 && r.h > 0.0, "{r:?} outside {}×{}", l.width, l.height);
            }
            assert!(l.cy - l.r * 1.06 > 0.0 && l.cy + l.r * 1.06 < l.mode_y, "core fits between the top and the mode word: {l:?}");
            for wing in &l.wings {
                for yaw in [WING_YAW - PARALLAX_TILT, WING_YAW + PARALLAX_TILT, WING_YAW - WING_FOLD - 0.22] {
                    for pitch in [WING_PITCH - PARALLAX_TILT, WING_PITCH + PARALLAX_TILT] {
                        let c = frame::wing_corners(wing.rect.array(), wing.hinge, yaw, pitch, &l.camera);
                        assert!(
                            c.iter().all(|p| p[0] >= 0.0 && p[0] <= l.width && p[1] >= 0.0 && p[1] <= l.height),
                            "wing off screen at yaw {yaw}: {c:?}"
                        );
                    }
                }
                assert!(wing.tex.0 as f32 <= MAX_WING_TEX && wing.tex.1 as f32 <= MAX_WING_TEX);
            }
        }
    }

    #[test]
    fn wings_capsule_core_and_callouts_never_overlap() {
        for l in layouts() {
            let quads: Vec<Rect> = l
                .wings
                .iter()
                .map(|w| {
                    Rect::around(&frame::wing_corners(
                        w.rect.array(),
                        w.hinge,
                        WING_YAW + PARALLAX_TILT,
                        WING_PITCH + PARALLAX_TILT,
                        &l.camera,
                    ))
                })
                .collect();
            assert!(!quads[0].intersects(&quads[1]), "the wings overlap each other");
            for q in &quads {
                assert!(!q.intersects(&l.capsule), "a wing covers the capsule at {}×{}", l.width, l.height);
                assert!(!q.intersects(&l.toast), "a wing covers the toasts");
            }
            let core = Rect::centered(l.cx, l.cy, l.r * 2.12, l.r * 2.12);
            for q in &quads {
                assert!(!q.intersects(&core), "a wing covers the core at {}×{}", l.width, l.height);
            }
            assert!(core.bottom() <= l.mode_y + 0.5 && l.captions.bottom() <= l.capsule.y);
            // callouts at the extremes of their drift and parallax stay between the wings
            let text_w = CALLOUT_TEXT_W * l.text_k;
            for n in (5..=7).map(|n: usize| n.min(max_callouts(&l))) {
                for drift in [-0.065f32, 0.065] {
                    for shift in [
                        [-14.0 * l.k * DEPTH_CALLOUTS, -14.0 * l.k * DEPTH_CALLOUTS],
                        [14.0 * l.k * DEPTH_CALLOUTS, 14.0 * l.k * DEPTH_CALLOUTS],
                    ] {
                        let mut slots = [CalloutSlot { angle: 0.0, dot: [0.0; 2], elbow: [0.0; 2], shelf_end: [0.0; 2], side: 0.0 }; 8];
                        let count = callout_slots(&l, n, drift, 1.06, shift, &mut slots);
                        assert_eq!(count, n);
                        assert!(n >= 4, "at least four callouts fit at {}×{}", l.width, l.height);
                        let mut boxes = Vec::new();
                        for s in slots.iter().take(count) {
                            let x0 = s.shelf_end[0].min(s.elbow[0]);
                            let x1 = s.shelf_end[0].max(s.elbow[0]);
                            let text = Rect::new(x0, s.elbow[1] - 22.0 * l.text_k, (x1 - x0).max(text_w), 36.0 * l.text_k);
                            assert!(
                                text.x >= l.band.0 - 0.5 && text.right() <= l.band.1 + 0.5,
                                "callout leaves the band: {text:?} vs {:?}",
                                l.band
                            );
                            assert!(inside(&text, &l), "{text:?}");
                            assert!(!text.intersects(&l.toast), "callout under the toasts: {text:?} {:?}", l.toast);
                            assert!(text.bottom() < l.mode_y, "callout reaches the mode word");
                            boxes.push(text);
                        }
                        for (i, a) in boxes.iter().enumerate() {
                            for b in boxes.iter().skip(i + 1) {
                                assert!(!a.intersects(b), "callouts collide: {a:?} {b:?} ({}×{})", l.width, l.height);
                            }
                        }
                    }
                }
            }
            // capsule controls never overlap each other
            let controls = [l.mic, l.field, l.chips[0], l.chips[1], l.chips[2]];
            for (i, a) in controls.iter().enumerate() {
                assert!(l.capsule.contains(a.cx(), a.cy()));
                for b in controls.iter().skip(i + 1) {
                    assert!(!a.intersects(b), "{a:?} overlaps {b:?}");
                }
            }
            assert!(!l.minimize.intersects(&l.close) && !l.toast.intersects(&l.close) && !l.toast.intersects(&l.minimize));
        }
    }

    #[test]
    fn layout_scales_with_window_and_dpi() {
        let a = Layout::compute(1600.0, 900.0, 1.0);
        let b = Layout::compute(3200.0, 1800.0, 2.0);
        assert!((b.r - a.r * 2.0).abs() < 0.5, "{} vs {}", a.r, b.r);
        assert!((b.capsule.w - a.capsule.w * 2.0).abs() < 0.5);
        assert_eq!(a.k, 1.0);
        // a small window keeps text legible (floor) while geometry shrinks
        let small = Layout::compute(960.0, 600.0, 1.0);
        assert!(small.k < 0.7 && small.text_k >= 0.82);
        assert!(small.field.w > 100.0, "{:?}", small.field);
    }

    #[test]
    fn wing_lens_maps_through_the_projection() {
        let l = Layout::compute(1600.0, 900.0, 1.0);
        let wing = l.wings[0];
        let c = frame::wing_corners(wing.rect.array(), wing.hinge, WING_YAW, WING_PITCH, &l.camera);
        let centre = [wing.tex.0 as f32 * 0.5, wing.tex.1 as f32 * 0.5];
        let (p, r) = wing_lens(c, wing.tex, centre, 40.0).expect("visible");
        let bb = Rect::around(&c);
        assert!(bb.contains(p[0], p[1]), "{p:?} in {bb:?}");
        assert!(r > 20.0 && r < 40.0, "projected lens radius {r}");
    }

    #[test]
    fn callout_slots_sit_on_both_sides() {
        let l = Layout::compute(1600.0, 900.0, 1.0);
        let mut slots = [CalloutSlot { angle: 0.0, dot: [0.0; 2], elbow: [0.0; 2], shelf_end: [0.0; 2], side: 0.0 }; 8];
        let n = callout_slots(&l, 7, 0.0, 1.0, [0.0; 2], &mut slots);
        assert_eq!(n, 7);
        assert_eq!(slots.iter().take(n).filter(|s| s.side < 0.0).count(), 4);
        for s in slots.iter().take(n) {
            assert!((s.dot[0] - l.cx).signum() == s.side, "dot on its side");
            let d = ((s.dot[0] - l.cx).powi(2) + (s.dot[1] - l.cy).powi(2)).sqrt();
            assert!((d - l.r * 1.035).abs() < 0.5, "the leader starts on the ring");
        }
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(1284), "1,284");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
        assert_eq!(rate(1840.0), "230 KB/s");
        assert_eq!(rate(16_000.0), "2.00 MB/s");
        assert_eq!(rate(4.0), "500 B/s");
        assert_eq!(uptime(3 * 86_400 + 4 * 3600), "3d 04h");
        assert_eq!(uptime(5 * 3600 + 12 * 60), "5h 12m");
        assert_eq!(uptime(42 * 60), "42m");
        assert_eq!(clock_hms(2533), "00:42:13");
        assert_eq!(crate::hud::state::elapsed_label(184.0), "184 ms");
        assert_eq!(crate::hud::state::elapsed_label(2500.0), "2.5 s");
        assert_eq!(crate::hud::state::local_time_label(0), "");
        assert_eq!(hotkey_label(""), "Alt+Space");
    }

    #[test]
    fn status_line_reports_live_state_only() {
        use crate::hud::state::Prefs;
        use crate::hud::theme::Theme;
        use crate::link::HudInfo;
        use kratos_core::KratosEvent;
        let mut s = HudState::new(HudInfo::default(), Theme::ion(), true, AssistantMode::Idle);
        s.configure(Prefs { lock_on_start: false, ..Prefs::default() });
        assert_eq!(status_line(&s), "Hold Ctrl+Space and talk, or type.");
        let key = status_key(&s);
        s.apply(KratosEvent::Health { issues: vec![Issue::Offline] });
        assert_eq!(status_line(&s), "No internet. Apps, files and timers still work.");
        assert_ne!(status_key(&s), key, "the memo sees a health change");
        s.apply(KratosEvent::Health { issues: Vec::new() });
        let key = status_key(&s);
        s.autopilot = true;
        assert_eq!(status_line(&s), "Autopilot on · Hold Ctrl+Space and talk, or type.");
        assert_ne!(status_key(&s), key, "the memo sees Autopilot change");
        s.autopilot = false;
        s.lock();
        assert_eq!(status_line(&s), "Locked. Press Alt+Space or click the core.");
        s.apply(KratosEvent::Halted { reason: "Double Esc".into() });
        s.autopilot = true;
        assert_eq!(status_line(&s), "You pressed Esc twice. Nothing is running.", "a stop is not dressed as Autopilot");
    }

    #[test]
    fn rect_math() {
        let r = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert!(r.contains(10.0, 20.0) && r.contains(110.0, 70.0) && !r.contains(111.0, 70.0));
        assert_eq!(r.inset(5.0), Rect::new(15.0, 25.0, 90.0, 40.0));
        assert_eq!(r.inset(100.0).w, 0.0);
        assert!(r.intersects(&Rect::new(100.0, 60.0, 50.0, 50.0)));
        assert!(!r.intersects(&Rect::new(110.0, 20.0, 5.0, 5.0)));
        assert_eq!(Rect::centered(0.0, 0.0, 10.0, 4.0), Rect::new(-5.0, -2.0, 10.0, 4.0));
        assert_eq!(Rect::around(&[[1.0, 5.0], [3.0, 2.0]]), Rect::new(1.0, 2.0, 2.0, 3.0));
        let p = polar(0.0, 0.0, 10.0, 0.0);
        assert!((p[0]).abs() < 1e-5 && (p[1] + 10.0).abs() < 1e-5, "0 rad is 12 o'clock");
    }
}
