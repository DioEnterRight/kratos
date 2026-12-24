//! HUD Mark II frame contract: the data that flows from the layout/state side
//! (`ui.rs`, `state.rs`) to the GPU side (`core.rs` arc core, `fx.rs` Liquid
//! Glass + hologram compositor, `gpu.rs` orchestration).
//!
//! Every uniform struct is `#[repr(C)]`, made of `vec4<f32>`-sized fields, and
//! mirrored field-for-field by a WGSL struct. Sizes are pinned by tests so a
//! WGSL/Rust mismatch fails CI instead of rendering garbage.
//!
//! Coordinates: physical pixels, origin top-left, +y down. Angles: radians.
//! Colours: linear RGB, alpha in `.w`; every texture in the pipeline stores
//! premultiplied alpha so the final frame can be composed by DWM over the
//! desktop when the window is transparent.

use bytemuck::{Pod, Zeroable};

/// A shader's source: embedded in the product. A test build run with
/// `KRATOS_LIVE_SHADERS` set re-reads the files, so a gallery shows a WGSL edit
/// without a rebuild (run the test binary directly).
pub fn wgsl(files: &[&str], embedded: &'static str) -> std::borrow::Cow<'static, str> {
    #[cfg(test)]
    if std::env::var_os("KRATOS_LIVE_SHADERS").is_some() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/hud/shaders");
        let read = |f: &&str| std::fs::read_to_string(dir.join(f)).expect("shader file");
        return files.iter().map(read).collect::<String>().into();
    }
    #[cfg(not(test))]
    let _ = files;
    embedded.into()
}

/// Most tasks the core can show in orbit at once; extra ones are not drawn.
#[allow(dead_code)] // contract: the wings layer fills these in
pub const MAX_TASKS: usize = 8;

/// Where a task stands. It drives the satellite's motion and colour.
#[allow(dead_code)] // contract: the wings layer fills these in
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskPhase {
    /// Working: orbits, its arc fills with progress.
    #[default]
    Running,
    /// Waiting for the owner (approval, question): drifts out and turns amber.
    NeedsYou,
    /// Finished: glides back into the core and fades.
    Done,
    /// Stopped with an error: drifts out and turns red.
    Failed,
}

/// One running task, drawn as a satellite around the core and the desktop orb.
/// Only real tasks go here: an empty list draws nothing.
#[allow(dead_code)] // contract: the wings layer fills these in
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrbitTask {
    /// Stable for the life of the task (it keeps its orbit between frames).
    pub id: u64,
    /// 0..1, or `None` when the task cannot say how far it is.
    pub progress: Option<f32>,
    /// 0..1 recent activity (tool calls, streamed output): brightness and pulse.
    pub activity: f32,
    pub phase: TaskPhase,
}

/// The tasks in orbit, oldest first. `Copy`, so a frame allocates nothing.
#[allow(dead_code)] // contract: the wings layer fills these in
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrbitTasks {
    items: [OrbitTask; MAX_TASKS],
    len: usize,
}

#[allow(dead_code)] // contract: the wings layer fills these in
impl OrbitTasks {
    /// No tasks.
    #[allow(dead_code)]
    pub const EMPTY: OrbitTasks =
        OrbitTasks { items: [OrbitTask { id: 0, progress: None, activity: 0.0, phase: TaskPhase::Running }; MAX_TASKS], len: 0 };

    /// Adds a task; returns `false` (and drops it) when all orbits are taken.
    pub fn push(&mut self, task: OrbitTask) -> bool {
        let free = self.len < MAX_TASKS;
        if free {
            self.items[self.len] = task;
            self.len += 1;
        }
        free
    }

    pub fn as_slice(&self) -> &[OrbitTask] {
        &self.items[..self.len]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Format of the offscreen scene the arc core renders into (premultiplied, HDR headroom for bloom).
pub const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Format of the two holographic wing render targets (premultiplied).
pub const WING_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Bands in [`CoreParams::spectrum`] (matches `kratos_core::SPECTRUM_BINS`).
pub const CORE_SPECTRUM_BINS: usize = 48;
/// Per-core CPU loads carried in [`CoreParams::cores`].
pub const CORE_CPU_SLOTS: usize = 32;
/// CPU history samples carried in [`CoreParams::history`] (oldest first).
pub const CORE_HISTORY: usize = 64;
/// Liquid Glass shapes the compositor can draw in one frame.
pub const MAX_GLASS: usize = 12;

/// Uniforms of the arc/neural core pass (`core.wgsl`). The core is drawn into a
/// transparent [`SCENE_FORMAT`] target; everything outside the core stays
/// alpha 0 except an optional readability veil (`backdrop.w`) in transparent mode
/// and the full deep-space backdrop in opaque mode.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CoreParams {
    /// Target width, height, 1/width, 1/height (physical px).
    pub res: [f32; 4],
    /// Seconds since start (wraps every hour), frame dt (s), frame index, transparent window (0 or 1).
    pub time: [f32; 4],
    /// Core centre x, y (px), outer telemetry radius (px), DPI scale factor.
    pub center: [f32; 4],
    /// Spring-smoothed cursor offset from the window centre in -1..1 (x, y),
    /// parallax strength (px at depth 1), camera tilt of the ground rings (rad, ~1.05).
    pub parallax: [f32; 4],
    /// Spring-blended mode weights: idle, listening, thinking, executing (0..1).
    pub mode_a: [f32; 4],
    /// halted (safety gate latched), speaking, confirmation card open (0..1),
    /// confirm hold progress (0..1; 1 = authorised).
    pub mode_b: [f32; 4],
    /// Microphone level, speech-output level, voice session open (0/1),
    /// cadence envelope (fast attack/slow release of the active level, 0..1).
    pub audio: [f32; 4],
    /// Live CPU, memory, disk and network activity, each 0..1.
    pub telem: [f32; 4],
    /// Primary accent rgb + intensity.
    pub color_a: [f32; 4],
    /// Secondary accent rgb + intensity.
    pub color_b: [f32; 4],
    /// Alert rgb (safety gate / failures) + alarm pulse 0..1.
    pub color_alert: [f32; 4],
    /// Opaque-mode backdrop base rgb; `.w` = veil alpha behind the HUD in transparent mode.
    pub backdrop: [f32; 4],
    /// Active audio spectrum, [`CORE_SPECTRUM_BINS`] log bands 0..1 (input while
    /// listening, output while speaking, cross-faded), packed 4 per vec4.
    pub spectrum: [[f32; 4]; CORE_SPECTRUM_BINS / 4],
    /// Per-core CPU load 0..1, [`CORE_CPU_SLOTS`] slots packed 4 per vec4; unused slots 0.
    pub cores: [[f32; 4]; CORE_CPU_SLOTS / 4],
    /// Overall CPU load history 0..1, [`CORE_HISTORY`] samples oldest→newest, packed 4 per vec4.
    pub history: [[f32; 4]; CORE_HISTORY / 4],
    /// Logical core count, feed-event pulse (1 on a new action, decays to 0),
    /// memory pulse (1 when Cerebro grows, decays), reduced motion (0/1).
    pub misc: [f32; 4],
    /// Presentation lock: sealed amount (1 = "SYSTEM LOCKED" vault, animates to 0 on unlock),
    /// unlock flash (1 at the moment of unlocking, decays), directive shockwave (1 when the user
    /// sends a directive, decays), seconds since the last lock-state change.
    pub lock: [f32; 4],
}

impl CoreParams {
    /// Writes `values` into a packed vec4 array (extra values ignored, missing ones 0).
    pub fn pack<const N: usize>(dst: &mut [[f32; 4]; N], values: &[f32]) {
        for (i, slot) in dst.iter_mut().flatten().enumerate() {
            *slot = values.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        }
    }
}

/// Glass shape kinds understood by `fx.wgsl` (`GlassShape::shape.x`).
pub mod glass_kind {
    /// Capsule / rounded rectangle; `shape.y` = corner radius (px).
    pub const CAPSULE: f32 = 0.0;
    /// Circular lens filling `rect`'s inscribed circle.
    pub const LENS: f32 = 1.0;
    /// Ring: inscribed circle with thickness `shape.y` (px).
    #[cfg(test)]
    pub const RING: f32 = 2.0;
    /// Flat-topped hexagon inscribed in `rect`.
    #[cfg(test)]
    pub const HEXAGON: f32 = 3.0;
}

/// One Liquid Glass element in screen space. The compositor refracts what lies
/// beneath it (scene + wings), frosts it, tints it and lights a specular rim.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GlassShape {
    /// x, y, width, height (px).
    pub rect: [f32; 4],
    /// kind ([`glass_kind`]), corner radius or ring thickness (px), refraction strength (px), frost 0..1.
    pub shape: [f32; 4],
    /// Tint rgb + body alpha.
    pub tint: [f32; 4],
    /// Rim width (px), rim intensity, specular light angle (rad), chromatic dispersion (px).
    pub rim: [f32; 4],
}

/// One perspective-projected holographic wing.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct WingFx {
    /// Rows of the 3x3 homography mapping screen px (x, y, 1) to wing uv (u, v, w);
    /// uv = xy / w. Built with [`wing_fx_matrix`]. `.w` of each row is padding.
    pub inv_h: [[f32; 4]; 3],
    /// Projected corners TL.x, TL.y, TR.x, TR.y and BR.x, BR.y, BL.x, BL.y (px).
    pub corners: [[f32; 4]; 2],
    /// Opacity 0..1, flicker 0..1, scanline density (lines per 100 px), chromatic split (px).
    /// The compositor keeps wing text steady and crisp: only the opacity shapes it
    /// (glitch, scanlines and split are being removed there; send 0).
    pub look: [f32; 4],
    /// Hologram tint rgb + alpha of the faint glass slab behind the wing content.
    pub tint: [f32; 4],
}

/// Uniforms of the compositor (`fx.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct FxParams {
    /// Output width, height, 1/width, 1/height.
    pub res: [f32; 4],
    /// Seconds (wrapping hourly), dt, frame index, transparent window (0/1).
    pub time: [f32; 4],
    /// Bloom strength, vignette, film grain, global chromatic aberration (px).
    pub look: [f32; 4],
    /// Accent rgb + intensity (rim light colour).
    pub accent: [f32; 4],
    /// Active glass shapes, active wings (0..2), reduced motion (0/1), alert pulse 0..1.
    pub counts: [f32; 4],
    pub wings: [WingFx; 2],
    pub glass: [GlassShape; MAX_GLASS],
}

/// Which edge of a wing stays on the screen plane (the edge nearest the core).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hinge {
    /// Left wing: the right edge is the hinge; the outer (left) edge swings toward the viewer.
    Right,
    /// Right wing: the left edge is the hinge.
    Left,
}

/// Perspective camera for wing projection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WingCamera {
    /// Vanishing point (normally the window centre), px.
    pub view_center: [f32; 2],
    /// Focal length in px (≈ 1.2 × window height looks natural).
    pub focal: f32,
}

/// Projects a point on/near the screen plane (z = 0 is the screen, negative z is
/// toward the viewer) with a pinhole camera.
pub fn project_point(p: [f32; 3], cam: &WingCamera) -> [f32; 2] {
    let depth = (cam.focal + p[2]).max(cam.focal * 0.05);
    let s = cam.focal / depth;
    [cam.view_center[0] + (p[0] - cam.view_center[0]) * s, cam.view_center[1] + (p[1] - cam.view_center[1]) * s]
}

/// Screen corners (TL, TR, BR, BL) of a wing whose flat placement is `rect`
/// (x, y, w, h), swung by `yaw` about its hinge edge (positive = outer edge
/// toward the viewer) and tilted by `pitch` about its horizontal centre line
/// (positive = bottom edge away from the viewer).
pub fn wing_corners(rect: [f32; 4], hinge: Hinge, yaw: f32, pitch: f32, cam: &WingCamera) -> [[f32; 2]; 4] {
    let [x, y, w, h] = rect;
    let hinge_x = match hinge {
        Hinge::Right => x + w,
        Hinge::Left => x,
    };
    let cy = y + h * 0.5;
    let flat = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    flat.map(|[px, py]| {
        let dx = px - hinge_x;
        let rx = hinge_x + dx * yaw.cos();
        let rz = -dx.abs() * yaw.sin();
        let dy = py - cy;
        let ry = cy + dy * pitch.cos();
        let rz = rz + dy * pitch.sin();
        project_point([rx, ry, rz], cam)
    })
}

/// Homography mapping the unit square (u, v) — (0,0)=TL, (1,0)=TR, (1,1)=BR,
/// (0,1)=BL — onto `quad` (same corner order). Row-major: (x, y, w) = M · (u, v, 1).
pub fn square_to_quad(quad: [[f32; 2]; 4]) -> [[f32; 3]; 3] {
    let [[x0, y0], [x1, y1], [x2, y2], [x3, y3]] = quad.map(|p| p.map(f64::from));
    let (dx1, dx2, dx3) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, dy3) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let (g, h) = if dx3.abs() < 1e-9 && dy3.abs() < 1e-9 {
        (0.0, 0.0)
    } else {
        let den = dx1 * dy2 - dx2 * dy1;
        if den.abs() < 1e-12 {
            (0.0, 0.0)
        } else {
            ((dx3 * dy2 - dx2 * dy3) / den, (dx1 * dy3 - dx3 * dy1) / den)
        }
    };
    let m = [[x1 - x0 + g * x1, x3 - x0 + h * x3, x0], [y1 - y0 + g * y1, y3 - y0 + h * y3, y0], [g, h, 1.0]];
    m.map(|row| row.map(|v| v as f32))
}

/// Inverse of a 3x3 matrix, `None` when it is singular.
pub fn invert3(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let m = m.map(|r| r.map(f64::from));
    let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
    let c01 = m[1][2] * m[2][0] - m[1][0] * m[2][2];
    let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
    let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let inv = [
        [c00, m[0][2] * m[2][1] - m[0][1] * m[2][2], m[0][1] * m[1][2] - m[0][2] * m[1][1]],
        [c01, m[0][0] * m[2][2] - m[0][2] * m[2][0], m[0][2] * m[1][0] - m[0][0] * m[1][2]],
        [c02, m[0][1] * m[2][0] - m[0][0] * m[2][1], m[0][0] * m[1][1] - m[0][1] * m[1][0]],
    ];
    Some(inv.map(|row| row.map(|v| (v / det) as f32)))
}

/// Applies a homography to a point (returns `None` behind the camera / at infinity).
pub fn apply_h(m: &[[f32; 3]; 3], p: [f32; 2]) -> Option<[f32; 2]> {
    let x = m[0][0] * p[0] + m[0][1] * p[1] + m[0][2];
    let y = m[1][0] * p[0] + m[1][1] * p[1] + m[1][2];
    let w = m[2][0] * p[0] + m[2][1] * p[1] + m[2][2];
    (w.abs() > 1e-9).then(|| [x / w, y / w])
}

/// Builds the [`WingFx::inv_h`] rows (screen px → wing uv) for projected `corners`.
/// Degenerate quads yield an all-zero matrix, which the shader treats as "hidden".
pub fn wing_fx_matrix(corners: [[f32; 2]; 4]) -> [[f32; 4]; 3] {
    match invert3(square_to_quad(corners)) {
        Some(inv) => inv.map(|r| [r[0], r[1], r[2], 0.0]),
        None => [[0.0; 4]; 3],
    }
}

/// Maps a screen point into wing uv (0..1 when inside the wing), for hit tests.
pub fn screen_to_wing_uv(inv_h: &[[f32; 4]; 3], p: [f32; 2]) -> Option<[f32; 2]> {
    let m = inv_h.map(|r| [r[0], r[1], r[2]]);
    if m == [[0.0; 3]; 3] {
        return None;
    }
    apply_h(&m, p)
}

/// Packs projected corners for [`WingFx::corners`].
pub fn pack_corners(c: [[f32; 2]; 4]) -> [[f32; 4]; 2] {
    [[c[0][0], c[0][1], c[1][0], c[1][1]], [c[2][0], c[2][1], c[3][0], c[3][1]]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 2], b: [f32; 2], eps: f32) -> bool {
        (a[0] - b[0]).abs() < eps && (a[1] - b[1]).abs() < eps
    }

    #[test]
    fn uniform_sizes_are_pinned_for_wgsl() {
        assert_eq!(std::mem::size_of::<CoreParams>(), 16 * (12 + 12 + 8 + 16 + 2));
        assert_eq!(std::mem::size_of::<GlassShape>(), 64);
        assert_eq!(std::mem::size_of::<WingFx>(), 16 * 7);
        assert_eq!(std::mem::size_of::<FxParams>(), 16 * 5 + 2 * 16 * 7 + MAX_GLASS * 64);
        assert_eq!(std::mem::size_of::<CoreParams>() % 16, 0);
        assert_eq!(std::mem::size_of::<FxParams>() % 16, 0);
    }

    #[test]
    fn pack_fills_and_sanitises() {
        let mut p = CoreParams::default();
        let mut bins = vec![0.25; CORE_SPECTRUM_BINS + 3];
        bins[5] = f32::NAN;
        CoreParams::pack(&mut p.spectrum, &bins);
        assert_eq!(p.spectrum[0], [0.25; 4]);
        assert_eq!(p.spectrum[1][1], 0.0);
        CoreParams::pack(&mut p.cores, &[0.5, 0.75]);
        assert_eq!(p.cores[0], [0.5, 0.75, 0.0, 0.0]);
    }

    #[test]
    fn square_maps_to_quad_and_back() {
        let quad = [[100.0, 80.0], [420.0, 120.0], [400.0, 700.0], [90.0, 760.0]];
        let m = square_to_quad(quad);
        for (uv, corner) in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].iter().zip(quad) {
            assert!(close(apply_h(&m, *uv).unwrap(), corner, 1e-2), "{uv:?}");
        }
        let inv = wing_fx_matrix(quad);
        for (uv, corner) in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].iter().zip(quad) {
            assert!(close(screen_to_wing_uv(&inv, corner).unwrap(), *uv, 1e-4), "{corner:?}");
        }
        let mid = apply_h(&m, [0.5, 0.5]).unwrap();
        assert!(close(screen_to_wing_uv(&inv, mid).unwrap(), [0.5, 0.5], 1e-4));
    }

    #[test]
    fn flat_wing_projects_to_its_rect() {
        let cam = WingCamera { view_center: [800.0, 450.0], focal: 1080.0 };
        let c = wing_corners([40.0, 100.0, 400.0, 700.0], Hinge::Right, 0.0, 0.0, &cam);
        assert!(close(c[0], [40.0, 100.0], 1e-3) && close(c[2], [440.0, 800.0], 1e-3));
    }

    #[test]
    fn swung_wing_grows_at_the_outer_edge_and_keeps_its_hinge() {
        let cam = WingCamera { view_center: [800.0, 450.0], focal: 1080.0 };
        let rect = [40.0, 100.0, 400.0, 700.0];
        let c = wing_corners(rect, Hinge::Right, 0.35, 0.0, &cam);
        // The hinge (right edge) stays on the screen plane.
        assert!(close(c[1], [440.0, 100.0], 1e-3) && close(c[2], [440.0, 800.0], 1e-3));
        // The outer edge comes toward the viewer, so it is taller than the hinge edge.
        let outer = c[3][1] - c[0][1];
        assert!(outer > 700.0 + 1.0, "outer edge height {outer}");
        let right = wing_corners([1160.0, 100.0, 400.0, 700.0], Hinge::Left, 0.35, 0.0, &cam);
        assert!(close(right[0], [1160.0, 100.0], 1e-3));
        assert!(right[2][1] - right[1][1] > 701.0);
        // The projection stays invertible.
        assert_ne!(wing_fx_matrix(c), [[0.0; 4]; 3]);
    }

    #[test]
    fn degenerate_quad_hides_the_wing() {
        let m = wing_fx_matrix([[10.0, 10.0]; 4]);
        assert_eq!(m, [[0.0; 4]; 3]);
        assert!(screen_to_wing_uv(&m, [10.0, 10.0]).is_none());
    }
}
