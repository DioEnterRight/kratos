//! [`OrbOverlay`]: the orb's own window — frameless, fully transparent, always
//! on top, out of the taskbar and Alt+Tab, never stealing focus while it is
//! just an orb, with a round hit region so clicks beside it fall through.
//!
//! Interaction: drag to move (magnetic corner snap, kept on screen, saved to
//! orb.json). Click or right-click → the window grows around the orb (the orb
//! stays put on screen) and the Liquid Glass panel squeezes out of it; click
//! the orb again, click outside, press Esc or switch away and the panel melts
//! back into the orb and the window shrinks. Double-click or middle-click →
//! [`OrbAction::Listen`]. Hover makes the particles lean toward the cursor, a
//! press squeezes the orb and flashes its rim, dragging leaves an ember trail.

use super::confirm::{ConfirmConfig, ConfirmVerdict, OrbConfirm};
use super::gesture::{Gesture, GestureConfig, GestureEvent};
use super::paint::{Painter, PanelContent};
use super::panel::{self, CaptionGeom, MenuShape, PanelAnim, PanelItem, PanelLayout, WindowShape, PETALS};
use super::pill::PillInfo;
use super::pill_view;
use super::render::OrbExtras;
use super::stage::{OrbStage, OutputMode, PanelView, StageFrame, ORB_FRACTION};
use super::store::{self, Corner, OrbStore};
use super::{OrbAction, OrbInput, OrbPanelInfo, OrbSettings};
use crate::hud::cursor::{cursor_image, working_cursor_image, CursorKind};
use crate::platform::logic::zorder::TopmostGuard;
use anyhow::{anyhow, Context};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};
use winit::window::{CustomCursor, Window, WindowId, WindowLevel};

/// Window class of the overlay (distinct from the HUD's, so single-instance
/// activation never finds the orb).
#[cfg(target_os = "windows")]
pub const ORB_WINDOW_CLASS: &str = "KratosOrb";
/// Entrance animation length.
const APPEAR_SECS: f32 = 0.9;
/// Corner snap animation length.
const SNAP_SECS: f32 = 0.24;
/// Debounce before a moved position is written to orb.json.
const SAVE_DELAY: Duration = Duration::from_millis(350);
/// Focus losses right after opening are the activation hand-over, not "away".
const FOCUS_GRACE: Duration = Duration::from_millis(250);

/// The GPU the orb draws with: the HUD's device, or — when the HUD's surfaces
/// cannot compose alpha (the default opaque HUD on DX12/Vulkan) — a private
/// DX12 device presenting through DirectComposition, so the orb and its glass
/// float over the desktop instead of sitting on a dark box.
pub(crate) struct OrbGpu {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    /// Keeps a private instance alive for the surface's lifetime.
    pub(crate) _instance: Option<wgpu::Instance>,
}

struct Snap {
    from: [i32; 2],
    to: [i32; 2],
    t: f32,
}

/// Pre-built in-window cursors for one colour.
struct CursorSet {
    color: [f32; 3],
    hand: CustomCursor,
    arrow: CustomCursor,
    working: CustomCursor,
}

/// Which in-window cursor the orb shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorRole {
    /// Clickable orb, pill or swatch.
    Hand,
    /// Plain glass.
    Arrow,
    /// KRATOS is thinking / executing.
    Working,
}

pub struct OrbOverlay {
    // field order = drop order: the surface goes before its window and device
    surface: wgpu::Surface<'static>,
    window: Arc<Window>,
    gpu: OrbGpu,
    /// What presents into the window (the only presenter on it).
    presenter: Presenter,
    /// `KRATOS_ORB_DEBUG=1`: one diagnostic line per second.
    debug: bool,
    last_debug: Option<Instant>,
    /// The process's single orb slot (released on drop).
    _guard: InstanceGuard,
    /// The last frame's drive (geometry changes re-render with it at once).
    last_input: OrbInput,
    /// What the live pill says and the tasks in orbit (both set by the HUD).
    pill: PillInfo,
    tasks: crate::hud::frame::OrbitTasks,
    orbit: crate::hud::core::Orbit,
    /// The pill on screen (kept while it fades out), what it was measured
    /// from, whether it should show and its 0..1 presence.
    pill_set: Option<pill_view::Set>,
    pill_from: Option<(pill_view::Capsule, f32)>,
    pill_want: bool,
    pill_p: f32,
    /// Screen origin of the window as last placed (physical px).
    origin: [i32; 2],
    /// The window has keyboard focus.
    focused: bool,
    /// The window that was active before the panel took focus (given back on close).
    prev_foreground: Option<isize>,
    /// The region last handed to Windows.
    applied_shape: Option<WindowShape>,
    config: wgpu::SurfaceConfiguration,
    stage: OrbStage,
    settings: OrbSettings,
    store: OrbStore,
    corner: Corner,
    color: [f32; 3],
    swatches: Vec<[f32; 3]>,
    visible: bool,
    occluded: bool,
    scale: f64,
    /// Collapsed window side (physical px).
    side: u32,
    gesture: Gesture,
    cursor: Option<[f32; 2]>,
    hover_target: f32,
    hover: f32,
    lean: [f32; 2],
    press: f32,
    appear: f32,
    drag_grab: Option<[i32; 2]>,
    trail: [f32; 2],
    last_move: Option<([i32; 2], Instant)>,
    snap: Option<Snap>,
    queued: VecDeque<OrbAction>,
    save_due: Option<Instant>,
    started: Instant,
    last_frame: Option<Instant>,
    cursors: Vec<CursorSet>,
    cursor_shown: Option<(usize, CursorRole)>,
    busy: bool,
    theme_applied: bool,
    // the glass panel
    layout: Option<PanelLayout>,
    anim: PanelAnim,
    hover_item: Option<PanelItem>,
    pressed_item: Option<PanelItem>,
    painter: Painter,
    painted: Option<(PanelContent, [f32; 3])>,
    info: OrbPanelInfo,
    opened_at: Option<Instant>,
    /// The colour arc is wanted out, and its 0..1 progress.
    colour_open: bool,
    colour_p: f32,
    /// Hover lift per petal (0..1, eased).
    hover_amt: [f32; PETALS],
    /// Quit is being held since; the Quit action was already sent for this hold.
    quit_hold: Option<Instant>,
    quit_fired: bool,
    /// Caption under the orb: its text and when it last changed.
    caption: Option<(String, Instant)>,
    /// The last caption text produced (so an expired one does not come back).
    caption_seen: String,
    /// Seconds the current caption stays.
    caption_secs: f32,
    /// The pointer rests on the orb while a notice shows: read once it leaves.
    notice_hovered: bool,
    /// Window geometry while the caption shows.
    cap_geom: Option<CaptionGeom>,
    /// A size change reported by the window system, applied on the next frame.
    resized: bool,
    /// Hold-to-confirm for the pending safety-gate confirmation.
    confirm: OrbConfirm,
    /// The caption currently shows the pending action's "Hold: …" label (pinned, no fade-out).
    confirm_caption: bool,
    /// Paces the topmost re-check of the orb (and its glass panel).
    topmost: TopmostGuard,
}

/// Win32 handle of a winit window (`None` elsewhere).
pub(crate) fn native_handle(window: &Window) -> Option<isize> {
    #[cfg(target_os = "windows")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        None
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Monitor rectangles `[l, t, r, b]` in physical px.
fn monitor_rects(event_loop: &ActiveEventLoop) -> Vec<[i32; 4]> {
    event_loop
        .available_monitors()
        .map(|m| {
            let p = m.position();
            let s = m.size();
            [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32]
        })
        .collect()
}

fn side_for(size: u32, scale: f64) -> u32 {
    ((f64::from(size) * scale).round() as u32).max(32)
}

fn sane_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Small (title bar, Alt+Tab) and big (taskbar, Task Manager) window icons
/// from the executable's icon group 1 at the monitor `scale`, so Windows picks
/// the matching hand-tuned frame instead of shrinking the 256 px one. Each
/// failure is logged; a missing icon never stops a window from opening.
#[cfg(target_os = "windows")]
pub fn window_icons(scale: f64) -> (Option<winit::window::Icon>, Option<winit::window::Icon>) {
    use winit::platform::windows::IconExtWindows;
    let scale = sane_scale(scale).clamp(1.0, 4.0);
    let load = |logical: f64, what: &str| {
        let px = (logical * scale).round() as u32;
        match winit::window::Icon::from_resource(1, Some(PhysicalSize::new(px, px))) {
            Ok(icon) => Some(icon),
            Err(err) => {
                tracing::warn!("embedded {what} icon ({px} px) unavailable: {err}");
                None
            }
        }
    };
    (load(16.0, "small window"), load(32.0, "taskbar"))
}

/// How the orb window's pixels reach the screen. Exactly one presenter ever
/// owns an orb HWND: the window is created for it (styles included) and only
/// its surface is made on it.
///
/// v0.2.3 made a probe surface with the HUD's instance on the orb window and
/// then a DirectComposition swapchain on the same window, which still had a
/// GDI redirection surface. wgpu creates its composition target with
/// `topmost = FALSE`, so that never-painted redirection surface sat *above*
/// the orb's visual and DWM blended it in (white / stale pixels fighting the
/// orb). Composition presenters now get `WS_EX_NOREDIRECTIONBITMAP` from the
/// start, and the opaque fallback is a plain opaque window with no
/// blur-behind trick (which made DWM honour an opaque swapchain's alpha).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presenter {
    /// The HUD's own device and instance. On Windows only used when the HUD
    /// composes alpha itself (its instance presents through DirectComposition).
    Shared,
    /// A private DX12 device presenting through a DirectComposition visual.
    Composition,
    /// The HUD's device on a plain opaque window, clipped round by its region.
    Opaque,
}

/// Native window flags a [`Presenter`] needs on the orb window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowStyle {
    /// winit `with_transparent` (on Windows without the no-redirection flag:
    /// DWM blur-behind with an empty region).
    pub transparent: bool,
    /// `WS_EX_NOREDIRECTIONBITMAP`: no GDI surface at all, only the composition visual.
    pub no_redirection_bitmap: bool,
}

impl Presenter {
    /// Presenters to try, best first. `windows`: a Win32 host; `hud_alpha`:
    /// the HUD's swapchain composes per-pixel alpha; `force_opaque`:
    /// `KRATOS_ORB_OPAQUE` is set.
    pub fn plan(windows: bool, hud_alpha: bool, force_opaque: bool) -> &'static [Presenter] {
        match (windows, hud_alpha, force_opaque) {
            (false, _, _) => &[Presenter::Shared],
            (true, _, true) => &[Presenter::Opaque],
            (true, true, false) => &[Presenter::Shared, Presenter::Opaque],
            (true, false, false) => &[Presenter::Composition, Presenter::Opaque],
        }
    }

    /// The window flags this presenter needs.
    pub fn window_style(self, windows: bool) -> WindowStyle {
        match self {
            // elsewhere the compositor takes the surface's alpha as is
            Presenter::Shared if !windows => WindowStyle { transparent: true, no_redirection_bitmap: false },
            Presenter::Shared | Presenter::Composition => WindowStyle { transparent: true, no_redirection_bitmap: true },
            Presenter::Opaque => WindowStyle { transparent: false, no_redirection_bitmap: false },
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Presenter::Shared => "shared",
            Presenter::Composition => "dcomp",
            Presenter::Opaque => "opaque",
        }
    }
}

/// Only one orb overlay may exist per process (a second one would be a second
/// topmost window competing with the first).
static LIVE_ORBS: AtomicUsize = AtomicUsize::new(0);

/// Holds the process's single orb slot while an [`OrbOverlay`] lives.
struct InstanceGuard;

impl InstanceGuard {
    fn acquire() -> Option<Self> {
        LIVE_ORBS.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).ok().map(|_| InstanceGuard)
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        LIVE_ORBS.store(0, Ordering::SeqCst);
    }
}

/// Orb overlays alive right now (0 or 1).
pub fn live_orbs() -> usize {
    LIVE_ORBS.load(Ordering::SeqCst)
}

/// Readable names of the extended window styles that matter for the orb.
pub fn describe_ex_style(ex: u32) -> String {
    const FLAGS: [(u32, &str); 8] = [
        (0x0000_0008, "TOPMOST"),
        (0x0000_0020, "TRANSPARENT"),
        (0x0000_0080, "TOOLWINDOW"),
        (0x0004_0000, "APPWINDOW"),
        (0x0008_0000, "LAYERED"),
        (0x0020_0000, "NOREDIRECTIONBITMAP"),
        (0x0800_0000, "NOACTIVATE"),
        (0x0200_0000, "COMPOSITED"),
    ];
    let names: Vec<&str> = FLAGS.iter().filter(|(bit, _)| ex & bit != 0).map(|(_, n)| *n).collect();
    format!("{ex:#010x}[{}]", names.join("|"))
}

/// Rank of a DX12 adapter for the orb's private device (higher is better):
/// never the software rasterizer when a GPU exists; the integrated GPU first
/// in low-power mode, the discrete one otherwise.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn adapter_rank(kind: wgpu::DeviceType, low_power: bool) -> u8 {
    use wgpu::DeviceType as D;
    match (kind, low_power) {
        (D::IntegratedGpu, true) | (D::DiscreteGpu, false) => 4,
        (D::DiscreteGpu, true) | (D::IntegratedGpu, false) => 3,
        (D::VirtualGpu, _) | (D::Other, _) => 2,
        (D::Cpu, _) => 1,
    }
}

/// The private DX12 device of the [`Presenter::Composition`] path, opened
/// before any window exists (so a failure never leaves a surface behind).
#[cfg(target_os = "windows")]
pub(crate) fn composition_device() -> anyhow::Result<(wgpu::Instance, wgpu::Adapter, OrbGpu)> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = wgpu::Backends::DX12;
    desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    let instance = wgpu::Instance::new(desc);
    // the orb is small: the integrated GPU (which drives the screen on hybrid laptops) is plenty
    let low_power = wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower) != wgpu::PowerPreference::HighPerformance;
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12))
        .into_iter()
        .max_by_key(|a| adapter_rank(a.get_info().device_type, low_power))
        .ok_or_else(|| anyhow!("no DX12 adapter"))?;
    let (device, queue) = crate::hud::gpu::request_device(&adapter)?;
    Ok((instance.clone(), adapter, OrbGpu { device, queue, _instance: Some(instance) }))
}

/// Everything one presenter opened: the window made for it, its only surface,
/// the adapter and device that draw into it and the alpha handling.
struct Opened {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    adapter: wgpu::Adapter,
    gpu: OrbGpu,
    alpha_mode: wgpu::CompositeAlphaMode,
    mode: OutputMode,
}

/// HUD GPU handles the shared and opaque presenters draw with.
struct HudGpu<'a> {
    instance: &'a wgpu::Instance,
    adapter: &'a wgpu::Adapter,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
}

/// Opens the window for `presenter` and its single surface. On error the
/// window is destroyed again (the next presenter makes its own).
fn open_presenter(
    event_loop: &ActiveEventLoop,
    presenter: Presenter,
    attrs: winit::window::WindowAttributes,
    hud: &HudGpu<'_>,
) -> anyhow::Result<Opened> {
    let windows = cfg!(target_os = "windows");
    let style = presenter.window_style(windows);
    #[allow(unused_mut)]
    let mut attrs = attrs.with_transparent(style.transparent);
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs = attrs.with_no_redirection_bitmap(style.no_redirection_bitmap);
    }
    match presenter {
        Presenter::Composition => {
            #[cfg(target_os = "windows")]
            {
                let (instance, adapter, gpu) = composition_device()?;
                let window = Arc::new(event_loop.create_window(attrs).context("cannot open the orb window")?);
                let surface = instance.create_surface(window.clone()).context("no DirectComposition surface")?;
                if !adapter.is_surface_supported(&surface) {
                    return Err(anyhow!("the DX12 adapter cannot present to a composition visual"));
                }
                let (alpha_mode, mode) = OutputMode::choose(&surface.get_capabilities(&adapter).alpha_modes);
                if mode == OutputMode::Opaque {
                    return Err(anyhow!("DirectComposition offers no alpha here"));
                }
                Ok(Opened { window, surface, adapter, gpu, alpha_mode, mode })
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (event_loop, attrs, hud);
                Err(anyhow!("DirectComposition exists only on Windows"))
            }
        }
        Presenter::Shared | Presenter::Opaque => {
            let window = Arc::new(event_loop.create_window(attrs).context("cannot open the orb window")?);
            let surface = hud.instance.create_surface(window.clone()).context("cannot create a GPU surface for the orb")?;
            if !hud.adapter.is_surface_supported(&surface) {
                return Err(anyhow!("the HUD's GPU adapter cannot present to the orb window"));
            }
            let caps = surface.get_capabilities(hud.adapter);
            let (alpha_mode, mode) = if presenter == Presenter::Opaque {
                let opaque = wgpu::CompositeAlphaMode::Opaque;
                (
                    if caps.alpha_modes.contains(&opaque) { opaque } else { caps.alpha_modes.first().copied().unwrap_or(opaque) },
                    OutputMode::Opaque,
                )
            } else {
                OutputMode::choose(&caps.alpha_modes)
            };
            let gpu = OrbGpu { device: hud.device.clone(), queue: hud.queue.clone(), _instance: None };
            Ok(Opened { window, surface, adapter: hud.adapter.clone(), gpu, alpha_mode, mode })
        }
    }
}

impl OrbOverlay {
    /// Opens the orb. `hud_alpha`: the HUD's own swapchain composes per-pixel
    /// alpha (then the orb shares its device and instance). Fails when an orb
    /// overlay already exists in this process.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        event_loop: &ActiveEventLoop,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        hud_alpha: bool,
        settings: OrbSettings,
    ) -> anyhow::Result<Self> {
        let guard = InstanceGuard::acquire().ok_or_else(|| anyhow!("an orb overlay is already open in this process"))?;
        let store = OrbStore::load(&settings.data_dir);
        let corner = Corner::parse(&settings.corner);
        let color = store.resolve_color(settings.color);
        let primary = event_loop.primary_monitor();
        let mut scale = primary.as_ref().map(|m| m.scale_factor()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
        let mut side = side_for(settings.size, scale);
        let work = crate::platform::primary_work_area()
            .or_else(|| {
                primary.as_ref().map(|m| {
                    let p = m.position();
                    let s = m.size();
                    [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32]
                })
            })
            .unwrap_or([0, 0, 1920, 1080]);
        let margin = (store::CORNER_MARGIN * scale).round() as i32;
        let monitors = monitor_rects(event_loop);
        let position = store
            .resolve_position(corner)
            .filter(|p| store::position_visible(*p, (side, side), &monitors))
            .unwrap_or_else(|| store::corner_position(work, (side, side), corner, margin));

        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("KRATOS")
            .with_decorations(false)
            .with_resizable(false)
            .with_visible(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_inner_size(PhysicalSize::new(side, side))
            .with_position(PhysicalPosition::new(position[0], position[1]));
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs =
                attrs.with_skip_taskbar(true).with_class_name(ORB_WINDOW_CLASS).with_drag_and_drop(false).with_undecorated_shadow(false);
            // out of the taskbar and Alt+Tab, but Task Manager and window lists still show the emblem
            let (small, big) = window_icons(scale);
            attrs = attrs.with_window_icon(small).with_taskbar_icon(big);
        }
        let force_opaque = std::env::var_os("KRATOS_ORB_OPAQUE").is_some();
        if force_opaque {
            tracing::info!("orb: KRATOS_ORB_OPAQUE is set; using the opaque orb");
        }
        let hud = HudGpu { instance, adapter, device, queue };
        let mut opened = None;
        let mut failures = Vec::new();
        for &presenter in Presenter::plan(cfg!(target_os = "windows"), hud_alpha, force_opaque) {
            match open_presenter(event_loop, presenter, attrs.clone(), &hud) {
                Ok(o) => {
                    opened = Some((presenter, o));
                    break;
                }
                Err(err) => {
                    tracing::info!("orb: the {} presenter is unavailable ({err:#})", presenter.label());
                    failures.push(format!("{}: {err:#}", presenter.label()));
                }
            }
        }
        let (presenter, Opened { window, surface, adapter, gpu, alpha_mode, mode }) =
            opened.ok_or_else(|| anyhow!("no way to draw the orb ({})", failures.join("; ")))?;
        tracing::info!(adapter = %crate::hud::gpu::adapter_label(&adapter), presenter = presenter.label(), ?mode, "orb presenter");
        // the orb may start on a monitor whose DPI differs from the primary's
        let actual = sane_scale(window.scale_factor());
        if (actual - scale).abs() > 1e-3 {
            scale = actual;
            side = side_for(settings.size, scale);
            let _ = window.request_inner_size(PhysicalSize::new(side, side));
        }
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb))
            .or_else(|| {
                caps.formats.iter().copied().find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            })
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| anyhow!("the GPU cannot present to the orb window"))?;
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::AutoVsync
        };
        let size = PhysicalSize::new(side, side);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&gpu.device, &config);
        let stage = OrbStage::new(&gpu.device, format, mode, settings.particles, (config.width, config.height));
        let origin = window.outer_position().map(|p| [p.x, p.y]).unwrap_or(position);

        let swatches = panel::swatches_for(settings.color);
        let cursors = swatches
            .iter()
            .chain(std::iter::once(&color))
            .filter_map(|c| {
                let make = |img: crate::hud::cursor::CursorImage| {
                    CustomCursor::from_rgba(img.rgba, img.width, img.height, img.hotspot.0, img.hotspot.1)
                        .ok()
                        .map(|s| event_loop.create_custom_cursor(s))
                };
                let s = scale as f32;
                Some(CursorSet {
                    color: *c,
                    hand: make(cursor_image(CursorKind::Hand, *c, s))?,
                    arrow: make(cursor_image(CursorKind::Arrow, *c, s))?,
                    working: make(working_cursor_image(*c, s))?,
                })
            })
            .collect();

        let mut overlay = Self {
            surface,
            window,
            gpu,
            presenter,
            debug: std::env::var("KRATOS_ORB_DEBUG").is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0"),
            last_debug: None,
            _guard: guard,
            last_input: OrbInput::default(),
            pill: PillInfo::default(),
            tasks: Default::default(),
            origin,
            focused: false,
            prev_foreground: None,
            applied_shape: None,
            config,
            stage,
            gesture: Gesture::new(GestureConfig::for_scale(scale as f32, crate::platform::double_click_ms())),
            settings,
            store,
            corner,
            color,
            swatches,
            visible: false,
            occluded: false,
            scale,
            side,
            cursor: None,
            hover_target: 0.0,
            hover: 0.0,
            lean: [0.0; 2],
            press: 0.0,
            appear: 0.0,
            drag_grab: None,
            trail: [0.0; 2],
            last_move: None,
            snap: None,
            queued: VecDeque::new(),
            save_due: None,
            started: Instant::now(),
            last_frame: None,
            cursors,
            cursor_shown: None,
            busy: false,
            theme_applied: false,
            layout: None,
            anim: PanelAnim::default(),
            hover_item: None,
            pressed_item: None,
            painter: Painter::new(),
            painted: None,
            info: OrbPanelInfo::default(),
            opened_at: None,
            colour_open: false,
            colour_p: 0.0,
            hover_amt: [0.0; PETALS],
            quit_hold: None,
            quit_fired: false,
            orbit: crate::hud::core::Orbit::default(),
            pill_set: None,
            pill_from: None,
            pill_want: false,
            pill_p: 0.0,
            caption: None,
            caption_seen: String::new(),
            caption_secs: panel::CAPTION_SECS,
            notice_hovered: false,
            cap_geom: None,
            resized: false,
            confirm: OrbConfirm::new(ConfirmConfig::for_scale(scale as f32)),
            confirm_caption: false,
            topmost: TopmostGuard::new(),
        };
        overlay.apply_native_style();
        if overlay.settings.system_cursor {
            overlay.theme_applied = crate::platform::apply_system_cursor_theme(overlay.color, scale as f32);
        }
        // Prime the swapchain on Windows so the first show never flashes
        // undefined content (DXGI accepts presents to a hidden window).
        #[cfg(target_os = "windows")]
        overlay.draw();
        if overlay.settings.show == "always" {
            overlay.set_visible(true);
        }
        Ok(overlay)
    }

    pub fn window_id(&self) -> WindowId {
        self.window.id()
    }

    /// The native window (`None` where there is none).
    pub fn handle(&self) -> Option<isize> {
        native_handle(&self.window)
    }

    /// Size of the collapsed orb window, physical px.
    pub fn side(&self) -> u32 {
        self.side
    }

    /// After a monitor came or went: never stay on a screen that is gone. The owner's own
    /// place is kept in the store, so the orb returns there with the monitor.
    pub fn keep_on_a_monitor(&mut self, event_loop: &ActiveEventLoop) {
        if self.drag_grab.is_some() || self.layout.is_some() {
            return;
        }
        let Some(work) = crate::platform::primary_work_area() else { return };
        let size = (self.side, self.side);
        let margin = (store::CORNER_MARGIN * self.scale).round() as i32;
        let corner = store::corner_position(work, size, self.corner, margin);
        let from = self.collapsed_origin();
        let to = store::place_after_change(from, self.store.resolve_position(self.corner), corner, size, &monitor_rects(event_loop));
        if to != from {
            self.cap_geom = None;
            self.snap = None;
            let side = self.side as i32;
            self.set_window_rect([to[0], to[1], to[0] + side, to[1] + side]);
            self.topmost.nudge();
            self.window.request_redraw();
        }
    }

    /// Shows or hides the orb (`orb.show = "never"` keeps it hidden).
    pub fn set_visible(&mut self, visible: bool) {
        let visible = visible && self.settings.show != "never";
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        if !visible {
            // fold the panel away at once: a hidden orb always comes back collapsed
            self.collapse_now();
            self.gesture.cancel();
            self.drag_grab = None;
            self.snap = None;
            self.hover_target = 0.0;
            self.cursor = None;
            self.confirm.abort_hold();
        }
        let before = crate::platform::foreground_window();
        self.window.set_visible(visible);
        if visible {
            // showing must never take the focus from the user's app
            let ours = native_handle(&self.window);
            if ours.is_some() && crate::platform::foreground_window() == ours && before != ours {
                if let Some(prev) = before {
                    if !crate::platform::bring_to_front(prev) {
                        tracing::debug!("orb: could not hand the focus back after showing");
                    }
                }
            }
            self.topmost.nudge();
            self.appear = 0.0;
            self.last_frame = None;
            self.apply_native_style();
            self.window.request_redraw();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Current orb colour (sRGB 0..1).
    pub fn color(&self) -> [f32; 3] {
        self.color
    }

    /// Re-tints the orb (and its cursors) without persisting, e.g. when the
    /// HUD theme drives the colour.
    pub fn set_color(&mut self, color: [f32; 3]) {
        self.color = color;
        self.cursor_shown = None;
        if self.settings.system_cursor {
            self.theme_applied = crate::platform::apply_system_cursor_theme(color, self.scale as f32) || self.theme_applied;
        }
    }

    /// The live pill's content (state, current step, the control to stay away
    /// from). Cheap to call every frame.
    #[allow(dead_code)] // contract: called by the wings layer
    pub fn set_pill(&mut self, pill: PillInfo) {
        if self.pill != pill {
            self.pill = pill;
        }
    }

    /// The tasks drawn in orbit around the desktop orb.
    #[allow(dead_code)] // contract: called by the wings layer
    pub fn set_tasks(&mut self, tasks: crate::hud::frame::OrbitTasks) {
        self.tasks = tasks;
    }

    /// Live caption / status for the glass panel (repainted only on change).
    pub fn set_panel_info(&mut self, info: OrbPanelInfo) {
        let listening = super::render::mode_weights(&self.last_input)[OrbInput::LISTENING] > 0.5;
        let next = panel::caption_for(&info, listening);
        if info.notice.is_none() && self.caption_secs.is_infinite() {
            // read: it goes, and the reply it came with does not repeat it
            self.caption = None;
            self.caption_secs = panel::CAPTION_SECS;
            if let Some((text, _)) = &next {
                self.caption_seen = text.clone();
            }
        }
        self.confirm.sync(info.pending.clone());
        // an approval says as much of the action as the pill holds, not its first six words
        let label = self.confirm.label().map(|short| match &info.pending {
            Some(p) if p.summary.trim().chars().count() > panel::CAPTION_CHARS => format!("{}{}", pill_view::HOLD, p.summary.trim()),
            _ => short,
        });
        if let Some((text, secs)) = next {
            // an unread notice comes back after an approval or a transcript took its place
            let unread = secs.is_infinite() && self.caption.is_none();
            if text != self.caption_seen || unread {
                self.caption_seen = text.clone();
                if label.is_none() {
                    self.caption = Some((text, Instant::now()));
                    self.caption_secs = secs;
                }
            }
        }
        match label {
            Some(label) => {
                if !self.confirm_caption {
                    // a confirmation just arrived: the orb is about it now, fold the menu away
                    self.close_panel();
                    self.gesture.cancel();
                }
                if !self.confirm_caption || self.caption.as_ref().is_none_or(|(t, _)| *t != label) {
                    self.caption = Some((label, Instant::now()));
                }
                self.confirm_caption = true;
            }
            None if self.confirm_caption => {
                // approved, denied, expired or withdrawn: the pinned label goes
                self.confirm_caption = false;
                self.caption = None;
            }
            None => {}
        }
        self.info = info;
    }

    /// The owner has just read the notice under the orb: the pointer was on it and left.
    pub fn take_notice_read(&mut self) -> bool {
        let on = self.hover_target > 0.0 && self.info.notice.is_some() && !self.confirm_caption;
        let read = self.notice_hovered && self.hover_target <= 0.0;
        self.notice_hovered = on;
        read
    }

    /// A physical hold on the orb is filling (the host aborts it on injected input).
    pub fn confirm_holding(&self) -> bool {
        self.confirm.holding()
    }

    /// Drop the orb's hold in progress without a verdict.
    pub fn abort_confirm_hold(&mut self) {
        self.confirm.abort_hold();
    }

    /// The glass panel is out (opening, open or closing).
    pub fn panel_open(&self) -> bool {
        self.layout.is_some()
    }

    fn secs(&self, now: Instant) -> f64 {
        now.duration_since(self.started).as_secs_f64()
    }

    /// Orb centre and radius in virtual-desktop px (where the wake sequence lands).
    pub fn screen_target(&self) -> ([i32; 2], f32) {
        let c = self.center();
        ([self.origin[0] + c[0].round() as i32, self.origin[1] + c[1].round() as i32], self.orb_radius())
    }

    /// The wake sequence arrived: a squeeze and rim flash, as if the energy landed in the orb.
    pub fn flash(&mut self) {
        self.press = 1.0;
    }

    /// Something on the orb moves faster than its idle breathing: the pointer
    /// over it, a press or drag, the petal menu, a pending approval, a caption,
    /// queued frames or springs still settling. Otherwise the HUD paces the orb
    /// at `[hud].idle_fps` instead of the full refresh rate (GPU and power).
    pub fn wants_full_rate(&self) -> bool {
        const EPS: f32 = 0.01;
        self.busy
            || self.hover_target > 0.0
            || self.hover > EPS
            || self.press > EPS
            || self.appear < 1.0 - EPS
            || self.drag_grab.is_some()
            || self.layout.is_some()
            || self.confirm.showing()
            // a caption that just stays costs nothing
            || self.caption.as_ref().is_some_and(|(_, at)| at.elapsed().as_secs_f32() <= panel::CAPTION_SECS)
            || (self.pill_p - f32::from(u8::from(self.pill_want))).abs() > EPS
            || self.orbit.settling
            || !self.queued.is_empty()
            || self.lean.iter().chain(self.trail.iter()).any(|v| v.abs() > EPS)
            || self.hover_amt.iter().any(|v| *v > EPS)
    }

    /// Orb centre in window px.
    fn center(&self) -> [f32; 2] {
        match (&self.layout, &self.cap_geom) {
            (Some(l), _) => l.orb,
            (None, Some(g)) => g.orb,
            (None, None) => [self.config.width as f32 * 0.5, self.config.height as f32 * 0.5],
        }
    }

    /// The menu as drawn this frame.
    fn menu_shape(&self) -> MenuShape {
        let mut shape = MenuShape::at(self.anim.progress, self.colour_p);
        shape.hover = self.hover_amt;
        shape
    }

    fn glow_radius(&self) -> f32 {
        self.side as f32 * 0.5
    }

    fn orb_radius(&self) -> f32 {
        self.side as f32 * ORB_FRACTION
    }

    /// The window region for the current geometry and, on an opaque surface,
    /// the current frame of the liquid timeline.
    fn shape(&self) -> WindowShape {
        match (&self.layout, &self.cap_geom) {
            (Some(l), _) if self.stage.mode() == OutputMode::Opaque => l.opaque_region(&self.menu_shape()),
            (Some(l), _) => l.region(),
            (None, Some(g)) => {
                // the pill's shadow is part of the window, except on an opaque surface
                let opaque = self.stage.mode() == OutputMode::Opaque;
                let margin = if opaque { 0.0 } else { pill_view::SHADOW * self.scale as f32 };
                g.region(self.side, margin.round() as i32)
            }
            (None, None) => WindowShape::orb(self.config.width, self.config.height),
        }
    }

    /// Hands the region to Windows when it changed (`force`: always).
    fn apply_region(&mut self, force: bool) {
        let shape = self.shape();
        if !force && self.applied_shape.as_ref() == Some(&shape) {
            return;
        }
        if let Some(hwnd) = native_handle(&self.window) {
            if crate::platform::set_window_region(hwnd, &shape.ellipses, &shape.round_rects, &shape.polygons) {
                self.applied_shape = Some(shape);
            } else {
                self.applied_shape = None;
                tracing::debug!("orb: SetWindowRgn refused {shape:?}");
            }
        }
    }

    fn apply_native_style(&mut self) {
        if let Some(hwnd) = native_handle(&self.window) {
            crate::platform::make_overlay_window_passive(hwnd);
        }
        self.apply_region(true);
    }

    /// Rebuilds the swapchain and the stage targets for `config`'s size.
    fn reconfigure(&mut self) {
        self.resized = false;
        self.surface.configure(&self.gpu.device, &self.config);
        self.stage.resize(&self.gpu.device, self.config.width, self.config.height);
    }

    /// Moves and resizes the window in one step (screen px). The swapchain is
    /// rebuilt and a frame rendered at the new size *before* the move and
    /// presented right after it, with the matching region, so Windows never
    /// composes the previous frame stretched over the new rectangle (the
    /// flash of a giant smeared orb when the panel opened). Pointer and
    /// gesture positions follow the window origin.
    fn set_window_rect(&mut self, rect: [i32; 4]) {
        let (w, h) = ((rect[2] - rect[0]).max(1) as u32, (rect[3] - rect[1]).max(1) as u32);
        let to = [rect[0], rect[1]];
        let d = panel::window_shift(self.origin, to);
        if d != [0.0, 0.0] {
            if let Some(c) = self.cursor.as_mut() {
                *c = [c[0] + d[0], c[1] + d[1]];
            }
            self.gesture.translate(d);
        }
        let sized = (w, h) != (self.config.width, self.config.height);
        self.config.width = w;
        self.config.height = h;
        let mut pending = None;
        if sized {
            self.reconfigure();
            if self.visible && !self.occluded {
                pending = self.render_frame();
            }
        }
        self.apply_region(false);
        let done = native_handle(&self.window).is_some_and(|hwnd| crate::platform::set_window_rect(hwnd, rect));
        if !done {
            self.window.set_outer_position(PhysicalPosition::new(rect[0], rect[1]));
            let _ = self.window.request_inner_size(PhysicalSize::new(w, h));
        }
        self.origin = to;
        if let Some(texture) = pending {
            self.window.pre_present_notify();
            self.gpu.queue.present(texture);
        }
    }

    /// Moves the window without resizing it (drag, snap).
    fn move_window(&mut self, pos: [i32; 2]) {
        if pos == self.origin {
            return;
        }
        let (w, h) = (self.config.width as i32, self.config.height as i32);
        let done = native_handle(&self.window)
            .is_some_and(|hwnd| crate::platform::set_window_rect(hwnd, [pos[0], pos[1], pos[0] + w, pos[1] + h]));
        if !done {
            self.window.set_outer_position(PhysicalPosition::new(pos[0], pos[1]));
        }
        self.origin = pos;
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        if (size.width, size.height) != (self.config.width, self.config.height) {
            self.config.width = size.width;
            self.config.height = size.height;
            self.resized = true;
            self.apply_region(false);
        }
    }

    /// Screen origin of the collapsed orb window.
    fn collapsed_origin(&self) -> [i32; 2] {
        match (&self.layout, &self.cap_geom) {
            (Some(l), _) => l.collapsed_origin,
            (None, Some(g)) => g.square,
            (None, None) => self.origin,
        }
    }

    fn work_area_at_window(&self) -> [i32; 4] {
        let pos = self.collapsed_origin();
        let half = self.side as i32 / 2;
        crate::platform::work_area_at(pos[0] + half, pos[1] + half)
            .or_else(|| {
                self.window.current_monitor().map(|m| {
                    let p = m.position();
                    let s = m.size();
                    [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32]
                })
            })
            .unwrap_or([pos[0] - 4096, pos[1] - 4096, pos[0] + 4096, pos[1] + 4096])
    }

    fn queue_action(&mut self, action: OrbAction) {
        self.queued.push_back(action);
    }

    fn apply_pick(&mut self, color: [f32; 3]) {
        self.set_color(color);
        self.store.remember_color(color, self.settings.color);
        if let Err(err) = self.store.save(&self.settings.data_dir) {
            tracing::warn!("could not save orb.json: {err}");
        }
        self.queue_action(OrbAction::ColorChanged(color));
    }

    fn selected_swatch(&self) -> Option<usize> {
        self.swatches.iter().position(|s| s.iter().zip(self.color).all(|(a, b)| (a - b).abs() < 0.01))
    }

    // ----- the glass panel -------------------------------------------------

    fn open_panel(&mut self) {
        if self.drag_grab.is_some() || self.snap.is_some() {
            return;
        }
        if self.layout.is_none() {
            let origin = self.collapsed_origin();
            let work = self.work_area_at_window();
            let layout = PanelLayout::compute(work, origin, self.side, self.scale as f32, self.swatches.len());
            let rect = layout.window;
            self.layout = Some(layout);
            self.cap_geom = None;
            self.anim.open = true;
            self.colour_open = false;
            self.colour_p = 0.0;
            self.hover_amt = [0.0; PETALS];
            self.quit_hold = None;
            self.quit_fired = false;
            self.set_window_rect(rect);
        }
        self.anim.open = true;
        self.topmost.nudge();
        // the orb contracts as the menu blooms out of it
        self.press = 1.0;
        self.opened_at = Some(Instant::now());
        // take keyboard focus so Esc and "click elsewhere" fold the panel back
        match native_handle(&self.window) {
            Some(hwnd) => {
                let active = crate::platform::foreground_window();
                if active != Some(hwnd) && self.prev_foreground.is_none() {
                    self.prev_foreground = active;
                }
                crate::platform::set_overlay_focusable(hwnd, true);
                // a plain SetForegroundWindow: the click just made us the input owner
                if !crate::platform::bring_to_front(hwnd) {
                    tracing::debug!("orb: Windows kept the focus elsewhere; outside clicks are polled instead");
                }
            }
            None => self.window.focus_window(),
        }
    }

    fn close_panel(&mut self) {
        if self.layout.is_some() {
            self.anim.open = false;
            self.pressed_item = None;
            self.quit_hold = None;
        }
    }

    fn toggle_panel(&mut self) {
        if self.layout.is_some() && self.anim.open {
            self.close_panel();
        } else {
            self.open_panel();
        }
    }

    /// Restores the collapsed orb window (after the close animation, or at once).
    fn collapse_now(&mut self) {
        let Some(layout) = self.layout.take() else { return };
        self.anim = PanelAnim::default();
        self.hover_item = None;
        self.pressed_item = None;
        self.opened_at = None;
        self.topmost.nudge();
        let o = layout.collapsed_origin;
        let side = self.side as i32;
        self.set_window_rect([o[0], o[1], o[0] + side, o[1] + side]);
        let previous = self.prev_foreground.take();
        if let Some(hwnd) = native_handle(&self.window) {
            crate::platform::set_overlay_focusable(hwnd, false);
            crate::platform::make_overlay_window_passive(hwnd);
            // still holding the focus (closed by Esc, the orb or a pill): give it
            // back to the app the user was in instead of keeping a passive orb active
            if crate::platform::foreground_window() == Some(hwnd) {
                if let Some(prev) = previous {
                    if !crate::platform::bring_to_front(prev) {
                        tracing::debug!("orb: the previous window could not take the focus back");
                    }
                }
            }
        }
    }

    fn activate(&mut self, item: PanelItem) {
        match item {
            PanelItem::Listen => {
                self.close_panel();
                self.queue_action(OrbAction::Listen);
            }
            PanelItem::OpenHud => {
                self.close_panel();
                self.queue_action(OrbAction::OpenHud);
            }
            PanelItem::Hide => {
                self.close_panel();
                self.queue_action(OrbAction::Hide);
            }
            PanelItem::Settings => {
                self.close_panel();
                self.queue_action(OrbAction::OpenSettings);
            }
            PanelItem::Colour => self.colour_open = !self.colour_open,
            // Quit fires from the hold timer in frame(), never on a plain click
            PanelItem::Quit => {}
            PanelItem::Swatch(i) => {
                if let Some(color) = self.swatches.get(i).copied() {
                    self.apply_pick(color);
                }
            }
        }
    }

    // ----- gestures ---------------------------------------------------------

    fn handle_gesture(&mut self, event: GestureEvent) {
        match event {
            GestureEvent::Click => self.toggle_panel(),
            GestureEvent::DoubleClick => {
                self.close_panel();
                self.queue_action(OrbAction::Listen);
            }
            GestureEvent::DragStart { grab } => {
                if self.layout.is_some() {
                    // the orb is anchored while its panel is out
                    self.gesture.cancel();
                    return;
                }
                self.snap = None;
                let mut grab = grab;
                if let Some(g) = self.cap_geom.take() {
                    // drop the caption: the drag moves the bare orb square
                    let d = panel::window_shift(self.origin, g.square);
                    grab = [grab[0] + d[0], grab[1] + d[1]];
                    let side = self.side as i32;
                    self.set_window_rect([g.square[0], g.square[1], g.square[0] + side, g.square[1] + side]);
                }
                if crate::platform::cursor_screen_position().is_some() {
                    self.drag_grab = Some([grab[0].round() as i32, grab[1].round() as i32]);
                } else if let Err(err) = self.window.drag_window() {
                    tracing::debug!("orb drag unavailable: {err}");
                }
            }
            GestureEvent::DragEnd => {
                self.topmost.nudge();
                self.drag_grab = None;
                self.settle();
            }
        }
    }

    /// After a drag: snap into a nearby corner, or at least back on screen.
    fn settle(&mut self) {
        let from = self.origin;
        let side = self.side;
        let work = self.work_area_at_window();
        let margin = (store::CORNER_MARGIN * self.scale).round() as i32;
        let reach = (store::SNAP_DISTANCE * self.scale).round() as i32;
        let to = store::snap_target(work, from, (side, side), margin, reach).unwrap_or_else(|| store::clamp_into(work, from, (side, side)));
        if to != from {
            self.snap = Some(Snap { from, to, t: 0.0 });
        } else {
            self.remember_position(from);
        }
    }

    fn remember_position(&mut self, pos: [i32; 2]) {
        self.store.remember_position(pos, self.corner);
        self.save_due = Some(Instant::now() + SAVE_DELAY);
    }

    /// Feeds one event of the orb window; returns what the user asked for.
    pub fn window_event(&mut self, event: &WindowEvent) -> Option<OrbAction> {
        let now = Instant::now();
        let t = self.secs(now);
        match event {
            WindowEvent::Resized(size) => self.resize(*size),
            WindowEvent::ScaleFactorChanged { scale_factor, inner_size_writer } => {
                self.collapse_now();
                self.cap_geom = None;
                let old = self.scale;
                self.scale = sane_scale(*scale_factor);
                let ratio = (self.scale / old) as f32;
                self.side = side_for(self.settings.size, self.scale);
                // answer through the writer: winit applies its suggestion after this
                // event, which would undo a plain request_inner_size
                let mut writer = inner_size_writer.clone();
                if let Err(err) = writer.request_inner_size(PhysicalSize::new(self.side, self.side)) {
                    tracing::debug!("orb: DPI resize refused: {err}");
                }
                if let Some(g) = self.drag_grab.as_mut() {
                    *g = g.map(|v| (v as f32 * ratio).round() as i32);
                }
                if let Some(c) = self.cursor.as_mut() {
                    *c = c.map(|v| v * ratio);
                }
                self.gesture.rescale(ratio);
                self.gesture.config = GestureConfig::for_scale(self.scale as f32, crate::platform::double_click_ms());
                self.confirm.config = ConfirmConfig::for_scale(self.scale as f32);
                self.confirm.abort_hold();
                self.painted = None;
            }
            WindowEvent::Moved(pos) => {
                let p = [pos.x, pos.y];
                self.origin = p;
                if self.layout.is_none() && self.cap_geom.is_none() {
                    if let Some((last, at)) = self.last_move {
                        let dt = now.duration_since(at).as_secs_f32();
                        if dt > 1e-3 {
                            let r = self.orb_radius().max(1.0);
                            let v = [(p[0] - last[0]) as f32 / dt / r, (p[1] - last[1]) as f32 / dt / r];
                            self.trail = [self.trail[0] * 0.6 + v[0] * 0.4, self.trail[1] * 0.6 + v[1] * 0.4];
                        }
                    }
                    self.last_move = Some((p, now));
                    // our own drag and snap moves are saved once they settle; window-manager
                    // drags (non-Windows) never report their end, so save as they go
                    // (on Windows any other move is Windows clearing a removed monitor, not a choice)
                    if cfg!(not(target_os = "windows")) && self.drag_grab.is_none() && self.snap.is_none() {
                        self.remember_position(p);
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let pos = [position.x as f32, position.y as f32];
                self.cursor = Some(pos);
                self.hover_target = 1.0;
                let colour = self.colour_open && self.colour_p > 0.5;
                self.hover_item = self.layout.as_ref().filter(|_| self.anim.open).and_then(|l| l.hit(pos, colour));
                if self.quit_hold.is_some() && self.hover_item != Some(PanelItem::Quit) {
                    // slid off Quit: the hold is cancelled
                    self.quit_hold = None;
                }
                if self.confirm.tracking() {
                    self.confirm.moved(pos);
                } else if let Some(grab) = self.drag_grab {
                    if let Some(screen) = crate::platform::cursor_screen_position() {
                        self.move_window([screen[0] - grab[0], screen[1] - grab[1]]);
                    }
                } else if let Some(ev) = self.gesture.moved(pos) {
                    self.handle_gesture(ev);
                }
            }
            WindowEvent::CursorEntered { .. } => self.hover_target = 1.0,
            WindowEvent::CursorLeft { .. } => {
                self.hover_target = 0.0;
                self.cursor = None;
                self.hover_item = None;
            }
            WindowEvent::MouseInput { state, button, .. } => self.mouse_input(*state, *button, t),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed && event.logical_key == Key::Named(NamedKey::Escape) {
                    if self.layout.is_none() && self.confirm.active() {
                        let verdict = self.confirm.deny();
                        self.confirm_verdict(verdict);
                    } else {
                        self.close_panel();
                    }
                }
            }
            WindowEvent::Focused(true) => self.focused = true,
            WindowEvent::Focused(false) => {
                self.focused = false;
                if self.drag_grab.is_some() {
                    self.drag_grab = None;
                    self.gesture.cancel();
                    self.settle();
                }
                let settled = self.opened_at.is_none_or(|at| now.duration_since(at) > FOCUS_GRACE);
                if self.layout.is_some() && settled {
                    self.close_panel();
                }
            }
            WindowEvent::CloseRequested => self.queue_action(OrbAction::Hide),
            WindowEvent::Occluded(occluded) => self.occluded = *occluded,
            _ => {}
        }
        // Animation is driven by the host calling `frame()`; a redraw is only
        // requested to hand over further queued actions (never a busy loop).
        let action = self.queued.pop_front();
        if !self.queued.is_empty() {
            self.window.request_redraw();
        }
        action
    }

    fn mouse_input(&mut self, state: ElementState, button: MouseButton, t: f64) {
        // every click is a moment another window may have slid above: re-check next frame
        self.topmost.nudge();
        let pos = self.cursor.unwrap_or_else(|| self.center());
        let on_orb = match &self.layout {
            Some(l) => l.on_orb(pos),
            None => true,
        };
        if on_orb && self.confirm.active() {
            // a pending confirmation owns the orb: hold approves, right-click / flick denies
            match (button, state) {
                (MouseButton::Right, ElementState::Pressed) => {
                    let verdict = self.confirm.deny();
                    self.confirm_verdict(verdict);
                    return;
                }
                (MouseButton::Left, ElementState::Pressed) if self.pressed_item.is_none() => {
                    let injected = crate::hud::press_injected();
                    let verdict = self.confirm.press(pos, t, injected);
                    if verdict.is_none() {
                        self.press = 1.0;
                    }
                    self.confirm_verdict(verdict);
                    return;
                }
                _ => {}
            }
        }
        if self.confirm.tracking() && (button, state) == (MouseButton::Left, ElementState::Released) {
            let verdict = self.confirm.release(pos, t);
            self.confirm_verdict(verdict);
            return;
        }
        match (button, state) {
            (MouseButton::Right, ElementState::Pressed) => {
                self.gesture.cancel();
                self.drag_grab = None;
                if on_orb || !self.layout.as_ref().is_some_and(|l| l.in_menu(pos)) {
                    self.toggle_panel();
                }
            }
            (MouseButton::Left, ElementState::Pressed) => {
                let colour = self.colour_open && self.colour_p > 0.5;
                let hit = self.layout.as_ref().filter(|_| self.anim.open).and_then(|l| l.hit(pos, colour));
                if let Some(item) = hit {
                    self.pressed_item = Some(item);
                    if item == PanelItem::Quit {
                        self.quit_hold = Some(Instant::now());
                        self.quit_fired = false;
                    }
                } else if on_orb {
                    self.press = 1.0;
                    self.gesture.press(pos, t);
                } else if !self.layout.as_ref().is_some_and(|l| l.in_menu(pos)) {
                    // anything outside the fan counts as "outside"
                    self.close_panel();
                }
            }
            (MouseButton::Left, ElementState::Released) => {
                if let Some(pressed) = self.pressed_item.take() {
                    self.quit_hold = None;
                    let hit = self.layout.as_ref().and_then(|l| l.hit(pos, self.colour_open));
                    if hit == Some(pressed) {
                        self.activate(pressed);
                    }
                } else if let Some(ev) = self.gesture.release(t) {
                    self.handle_gesture(ev);
                }
            }
            (MouseButton::Middle, ElementState::Pressed) => {
                self.close_panel();
                self.queue_action(OrbAction::Listen);
            }
            _ => {}
        }
    }

    /// Lifts the orb (and its open glass panel, the same window) back above
    /// foreign windows that slid over it, without activating it.
    fn keep_on_top(&mut self, now: Instant) {
        let Some(hwnd) = native_handle(&self.window) else { return };
        let t = self.secs(now);
        if self.topmost.due(t, crate::platform::foreground_window()) && crate::platform::keep_overlay_topmost(hwnd) {
            self.topmost.raised(t);
            tracing::debug!("orb: lifted back above a covering window");
        }
    }

    /// Hands a hold-to-confirm verdict to the host.
    fn confirm_verdict(&mut self, verdict: Option<ConfirmVerdict>) {
        let action = match verdict {
            Some(ConfirmVerdict::Approve(id)) => OrbAction::ApproveConfirm(id),
            Some(ConfirmVerdict::Deny(id)) => OrbAction::DenyConfirm(id),
            Some(ConfirmVerdict::Refused) => OrbAction::ConfirmRefused,
            None => return,
        };
        self.queue_action(action);
        self.window.request_redraw();
    }

    /// Animates and draws one frame (no-op while hidden).
    ///
    /// The orb draws with its own [`OrbGpu`] handles (the HUD's device, or its
    /// private DirectComposition one); `device` / `queue` are the HUD's and
    /// are not needed here.
    pub fn frame(&mut self, _device: &wgpu::Device, _queue: &wgpu::Queue, input: &OrbInput) -> anyhow::Result<()> {
        if !self.visible {
            return Ok(());
        }
        self.last_input = *input;
        let now = Instant::now();
        if self.debug && self.last_debug.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
            self.last_debug = Some(now);
            tracing::info!("{}", self.debug_line());
        }
        let dt = self.last_frame.map(|l| now.duration_since(l).as_secs_f32()).unwrap_or(1.0 / 60.0).clamp(0.0, 0.1);
        self.last_frame = Some(now);
        let verdict = self.confirm.tick(self.secs(now), dt);
        self.confirm_verdict(verdict);
        if !self.queued.is_empty() {
            // handed over by window_event(RedrawRequested)
            self.window.request_redraw();
        }
        let w = super::render::mode_weights(input);
        self.busy = w[OrbInput::THINKING] + w[OrbInput::EXECUTING] > 0.5;
        self.animate(dt, now);
        if self.layout.is_some() {
            self.anim.advance(if input.reduced_motion { dt * 4.0 } else { dt });
            if self.anim.is_closed() {
                self.collapse_now();
            } else {
                self.animate_menu(dt, now);
                // the opaque fallback's region follows the petals
                self.apply_region(false);
                self.poll_outside_click(now);
            }
        }
        self.update_caption(now);
        if self.save_due.is_some_and(|due| now >= due) {
            self.save_due = None;
            if let Err(err) = self.store.save(&self.settings.data_dir) {
                tracing::warn!("could not save orb.json: {err}");
            }
        }
        if self.resized || self.config.width != self.stage.size().0 || self.config.height != self.stage.size().1 {
            self.reconfigure();
        }
        self.update_cursor_icon();
        self.keep_on_top(now);
        if self.occluded {
            return Ok(());
        }
        self.draw();
        Ok(())
    }

    /// `KRATOS_ORB_DEBUG` diagnostics: presenter, native styles, region, instances.
    fn debug_line(&self) -> String {
        let ex =
            native_handle(&self.window).and_then(crate::platform::window_ex_style).map(describe_ex_style).unwrap_or_else(|| "n/a".into());
        let region = match &self.applied_shape {
            Some(s) => format!("{}e/{}r/{}p", s.ellipses.len(), s.round_rects.len(), s.polygons.len()),
            None => "none".into(),
        };
        format!(
            "orb: presenter={} mode={:?} ex={ex} region={region} size={}x{} origin={:?} visible={} occluded={} panel={} caption={} instances={}",
            self.presenter.label(),
            self.stage.mode(),
            self.config.width,
            self.config.height,
            self.origin,
            self.visible,
            self.occluded,
            self.layout.is_some(),
            self.cap_geom.is_some(),
            live_orbs(),
        )
    }

    /// Fallback for "click elsewhere" when Windows refused to give the panel
    /// the focus (so no focus-loss event will come): any button pressed
    /// outside the orb and the glass folds the panel back.
    fn poll_outside_click(&mut self, now: Instant) {
        let settled = self.opened_at.is_some_and(|at| now.duration_since(at) > FOCUS_GRACE);
        if self.focused || !self.anim.open || !settled || !crate::platform::mouse_button_down() {
            return;
        }
        let (Some(layout), Some(screen)) = (&self.layout, crate::platform::cursor_screen_position()) else { return };
        let local = [(screen[0] - self.origin[0]) as f32, (screen[1] - self.origin[1]) as f32];
        if !layout.on_orb(local) && !layout.in_menu(local) {
            self.close_panel();
        }
    }

    /// Colour arc, hover lifts and the Quit hold.
    fn animate_menu(&mut self, dt: f32, now: Instant) {
        let rate = dt / panel::SWATCH_SECS;
        self.colour_p = if self.colour_open { self.colour_p + rate } else { self.colour_p - rate }.clamp(0.0, 1.0);
        let k = 1.0 - (-dt * 14.0).exp();
        for (i, h) in self.hover_amt.iter_mut().enumerate() {
            let target = if self.hover_item == Some(PanelItem::PETALS[i]) { 1.0 } else { 0.0 };
            *h += (target - *h) * k;
        }
        if self.quit_hold.is_some_and(|at| now.duration_since(at).as_secs_f32() >= panel::QUIT_HOLD_SECS) && !self.quit_fired {
            self.quit_fired = true;
            self.queue_action(OrbAction::Quit);
            self.window.request_redraw();
        }
    }

    fn quit_hold_progress(&self) -> f32 {
        self.quit_hold.map(|at| (at.elapsed().as_secs_f32() / panel::QUIT_HOLD_SECS).min(1.0)).unwrap_or(0.0)
    }

    /// Composes the live pill, grows the collapsed window around it and
    /// shrinks it back once the pill has faded out.
    fn update_caption(&mut self, now: Instant) {
        if !self.confirm_caption && self.caption.as_ref().is_some_and(|(_, at)| now.duration_since(*at).as_secs_f32() > self.caption_secs) {
            self.caption = None;
        }
        let free = self.layout.is_none() && self.drag_grab.is_none() && self.snap.is_none();
        let caption = self.caption.as_ref().map(|(text, _)| text.as_str());
        let capsule = free.then(|| pill_view::Capsule::compose(&self.pill, caption, self.hover_target > 0.0)).flatten();
        self.pill_want = capsule.is_some();
        if let Some(capsule) = capsule {
            let scale = self.scale as f32;
            if self.pill_from.as_ref().is_none_or(|(c, s)| *c != capsule || *s != scale) {
                self.pill_set = Some(pill_view::set(&self.painter, &capsule, scale));
                self.pill_from = Some((capsule, scale));
            }
        } else if !free || self.pill_p < 0.01 {
            self.pill_set = None;
            self.pill_from = None;
        }
        if let Some(size) = self.pill_set.as_ref().map(|set| set.size) {
            let square = self.collapsed_origin();
            let half = self.side as i32 / 2;
            let work = crate::platform::work_area_at(square[0] + half, square[1] + half).unwrap_or_else(|| self.work_area_at_window());
            let geom = CaptionGeom::place(work, square, self.side, self.scale as f32, size, self.pill.avoid);
            if self.cap_geom != Some(geom) {
                self.cap_geom = Some(geom);
                self.set_window_rect(geom.window);
            }
        } else if let Some(g) = self.cap_geom.take() {
            if self.layout.is_none() {
                let side = self.side as i32;
                self.set_window_rect([g.square[0], g.square[1], g.square[0] + side, g.square[1] + side]);
            }
        }
    }

    fn repaint_content(&mut self) {
        if self.layout.is_none() && self.cap_geom.is_none() {
            return;
        }
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        let caption = match (&self.cap_geom, &self.pill_set) {
            (Some(g), Some(set)) if self.layout.is_none() => Some((set.clone(), g.pill)),
            _ => None,
        };
        let content = PanelContent {
            mode: self.layout.as_ref().map(|_| panel::mode_word(&self.last_input)),
            clock: if self.layout.is_some() { chrono::Local::now().format("%H:%M").to_string() } else { String::new() },
            layout: self.layout.clone(),
            caption,
            scale: self.scale as f32,
            size: (self.config.width, self.config.height),
        };
        if self.painted.as_ref().is_some_and(|(c, col)| *c == content && *col == self.color) {
            return;
        }
        let canvas = self.painter.paint(&content, self.color);
        self.stage.set_content(device, queue, &canvas);
        self.painted = Some((content, self.color));
    }

    fn animate(&mut self, dt: f32, now: Instant) {
        let approach = |v: &mut f32, target: f32, rate: f32| *v += (target - *v) * (1.0 - (-dt * rate).exp());
        approach(&mut self.hover, self.hover_target, 7.0);
        let lean_target = match self.cursor {
            Some(c) => {
                let ctr = self.center();
                let rho = self.glow_radius().max(1.0);
                let v = [(c[0] - ctr[0]) / rho, (c[1] - ctr[1]) / rho];
                let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
                if l > 1.0 {
                    [v[0] / l, v[1] / l]
                } else {
                    v
                }
            }
            None => [0.0, 0.0],
        };
        approach(&mut self.lean[0], lean_target[0], 9.0);
        approach(&mut self.lean[1], lean_target[1], 9.0);
        self.press *= (-dt * 5.5).exp();
        self.orbit.step(&self.tasks, dt, self.last_input.reduced_motion);
        // the pill arrives a touch faster than it leaves
        self.pill_p = if self.pill_want { (self.pill_p + dt / 0.16).min(1.0) } else { (self.pill_p - dt / 0.22).max(0.0) };
        self.appear = (self.appear + dt / APPEAR_SECS).min(1.0);
        if self.last_move.is_none_or(|(_, at)| now.duration_since(at) > Duration::from_millis(60)) {
            self.trail = self.trail.map(|v| v * (-dt * 7.0).exp());
        }
        if let Some(snap) = self.snap.as_mut() {
            snap.t = (snap.t + dt / SNAP_SECS).min(1.0);
            let k = ease_out_cubic(snap.t);
            let x = snap.from[0] as f32 + (snap.to[0] - snap.from[0]) as f32 * k;
            let y = snap.from[1] as f32 + (snap.to[1] - snap.from[1]) as f32 * k;
            let (pos, done, to) = ([x.round() as i32, y.round() as i32], snap.t >= 1.0, snap.to);
            self.move_window(pos);
            if done {
                self.snap = None;
                self.remember_position(to);
            }
        }
    }

    fn update_cursor_icon(&mut self) {
        let index = self
            .cursors
            .iter()
            .enumerate()
            .min_by(|a, b| {
                let da: f32 = a.1.color.iter().zip(self.color).map(|(x, y)| (x - y).abs()).sum();
                let db: f32 = b.1.color.iter().zip(self.color).map(|(x, y)| (x - y).abs()).sum();
                da.total_cmp(&db)
            })
            .map(|(i, _)| i);
        let Some(index) = index else { return };
        let on_orb = match (&self.layout, self.cursor) {
            (Some(l), Some(c)) => l.on_orb(c),
            _ => true,
        };
        let role = if self.hover_item.is_some() {
            CursorRole::Hand
        } else if !on_orb {
            CursorRole::Arrow
        } else if self.busy {
            CursorRole::Working
        } else {
            CursorRole::Hand
        };
        if self.cursor_shown == Some((index, role)) {
            return;
        }
        let set = &self.cursors[index];
        self.window.set_cursor(match role {
            CursorRole::Hand => set.hand.clone(),
            CursorRole::Arrow => set.arrow.clone(),
            CursorRole::Working => set.working.clone(),
        });
        self.cursor_shown = Some((index, role));
    }

    /// Renders and presents one frame.
    fn draw(&mut self) {
        if let Some(texture) = self.render_frame() {
            self.window.pre_present_notify();
            self.gpu.queue.present(texture);
        }
    }

    /// Renders one frame into the next swapchain image without presenting it.
    fn render_frame(&mut self) -> Option<wgpu::SurfaceTexture> {
        self.repaint_content();
        let texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture) | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => {
                self.surface.configure(&self.gpu.device, &self.config);
                self.window.request_redraw();
                return None;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return None,
        };
        let view = texture.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let rho = self.glow_radius();
        let orb_r = self.orb_radius();
        let mut extras = overlay_extras(self.lean, self.hover, self.press, self.trail, self.appear, rho / orb_r.max(1.0));
        // a pending confirmation shows the hold ring (warning tint) around the orb
        extras.ornaments = self.confirm.weight();
        self.stage.renderer.set_extras(extras);
        let selected = self.selected_swatch();
        let shape = self.menu_shape();
        let hold = self.quit_hold_progress();
        let panel = self.layout.as_ref().map(|layout| PanelView {
            layout,
            shape,
            progress: self.anim.progress,
            colour: self.colour_p,
            hover: self.hover_item,
            pressed: self.pressed_item,
            swatches: &self.swatches,
            selected,
            hold,
        });
        let caption = match (&self.cap_geom, &self.pill_set) {
            (Some(g), Some(_)) if self.layout.is_none() => Some((g.pill, ease_out_cubic(self.pill_p))),
            _ => None,
        };
        let mut input = self.last_input;
        if self.confirm.showing() {
            let w = self.confirm.weight();
            input.alert = input.alert.max(w);
            input.confirm_progress = self.confirm.progress(self.secs(Instant::now()));
        }
        let frame = StageFrame {
            center: self.center(),
            orb_radius: orb_r,
            window_radius: rho,
            color: self.color,
            input: &input,
            panel,
            caption,
            press: self.press,
            satellites: super::stage::satellite_marks(&self.orbit, self.center(), orb_r, rho, self.scale as f32),
        };
        self.stage.render(&self.gpu.device, &self.gpu.queue, &view, &frame);
        Some(texture)
    }
}

/// The overlay's orb look: no dark backing, no rings around it, a whisper of flare.
pub fn overlay_extras(lean: [f32; 2], hover: f32, press: f32, trail: [f32; 2], appear: f32, extent: f32) -> OrbExtras {
    OrbExtras { lean, hover, press, trail, appear, backing: 0.0, extent: extent.max(1.05), ornaments: 0.0, flare: 0.3 }
}

impl Drop for OrbOverlay {
    fn drop(&mut self) {
        if self.save_due.take().is_some() {
            if let Err(err) = self.store.save(&self.settings.data_dir) {
                tracing::warn!("could not save orb.json: {err}");
            }
        }
        if self.theme_applied {
            crate::platform::restore_system_cursors();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_orb_has_no_backing_and_no_ornaments() {
        let e = overlay_extras([0.1, 0.0], 0.5, 0.0, [0.0; 2], 1.0, 60.0 / 36.0);
        assert_eq!(e.backing, 0.0, "fully transparent background");
        assert_eq!(e.ornaments, 0.0, "nothing drawn around the orb");
        assert!(e.flare < 0.5);
        assert!((e.extent - 60.0 / 36.0).abs() < 1e-6);
        assert_eq!(overlay_extras([0.0; 2], 0.0, 0.0, [0.0; 2], 1.0, 0.2).extent, 1.05);
    }

    #[test]
    fn exactly_one_presenter_owns_the_window_with_matching_styles() {
        // the default opaque HUD on Windows: DirectComposition first, opaque fallback
        assert_eq!(Presenter::plan(true, false, false), &[Presenter::Composition, Presenter::Opaque]);
        assert_eq!(Presenter::plan(true, true, false), &[Presenter::Shared, Presenter::Opaque]);
        assert_eq!(Presenter::plan(true, true, true), &[Presenter::Opaque]);
        assert_eq!(Presenter::plan(false, false, false), &[Presenter::Shared]);
        // every composition presenter on Windows has no GDI redirection surface
        // (wgpu's visual is not topmost: a redirection surface would cover it)
        for p in [Presenter::Composition, Presenter::Shared] {
            let s = p.window_style(true);
            assert!(s.transparent && s.no_redirection_bitmap, "{p:?}");
        }
        // the opaque fallback is a plain window: no blur-behind, so DWM ignores swapchain alpha
        assert_eq!(Presenter::Opaque.window_style(true), WindowStyle { transparent: false, no_redirection_bitmap: false });
        assert_eq!(Presenter::Shared.window_style(false), WindowStyle { transparent: true, no_redirection_bitmap: false });
        let labels: std::collections::HashSet<_> =
            [Presenter::Shared, Presenter::Composition, Presenter::Opaque].map(Presenter::label).into();
        assert_eq!(labels.len(), 3);
    }

    #[test]
    fn only_one_orb_instance_at_a_time() {
        let first = InstanceGuard::acquire().expect("the slot is free");
        assert_eq!(live_orbs(), 1);
        assert!(InstanceGuard::acquire().is_none(), "a second orb is refused");
        drop(first);
        assert_eq!(live_orbs(), 0);
        let again = InstanceGuard::acquire();
        assert!(again.is_some(), "free again after the first one closed");
    }

    #[test]
    fn ex_styles_read_out_and_adapters_rank() {
        let s = describe_ex_style(0x0020_0000 | 0x0800_0000 | 0x80 | 0x8);
        assert!(s.contains("NOREDIRECTIONBITMAP") && s.contains("NOACTIVATE") && s.contains("TOOLWINDOW") && s.contains("TOPMOST"), "{s}");
        assert!(!s.contains("LAYERED"));
        use wgpu::DeviceType as D;
        assert!(adapter_rank(D::IntegratedGpu, true) > adapter_rank(D::DiscreteGpu, true));
        assert!(adapter_rank(D::DiscreteGpu, false) > adapter_rank(D::IntegratedGpu, false));
        assert!(adapter_rank(D::Other, true) > adapter_rank(D::Cpu, true), "WARP only as a last resort");
    }

    #[test]
    fn the_default_window_is_desktop_pet_sized() {
        assert_eq!(side_for(super::super::DEFAULT_SIZE, 1.0), 120);
        assert_eq!(side_for(120, 1.25), 150);
        // the sphere plus its sparks fill ≈ 88 px of the 120 px window
        let visual = 120.0 * ORB_FRACTION * 2.0 * 1.22;
        assert!((80.0..96.0).contains(&visual), "{visual}");
        assert_eq!(side_for(4, 1.0), 32);
    }
}
