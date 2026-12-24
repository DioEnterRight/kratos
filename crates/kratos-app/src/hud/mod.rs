//! Native HUD (Mark II): a frameless, per-pixel transparent `winit` window
//! rendered entirely with `wgpu` + WGSL — a spatial Stark-holographic HUD with
//! Liquid Glass optics floating over the desktop, plus the particle orb overlay
//! that takes over while you work in other apps. No web view.
//!
//! * [`state`]  — the HUD model: modes, springs, cadence, lock, captions, feed, telemetry
//! * [`ui`]     — spatial layout + per-frame build of wings, overlay and contract uniforms
//! * [`gpu`]    — core → heart → wings → compositor → overlay render graph
//! * [`frame`]  — the uniform contract shared with the core/compositor shaders
//! * [`core`], [`fx`] — arc/neural core and Liquid Glass compositor
//! * [`orb`], [`cursor`] — particle orb (heart + overlay window) and the KRATOS cursors
//! * [`text`]   — fontdue glyph atlas renderer with per-target batches
//! * [`input`]  — keyboard / pointer handling that turns gestures into commands
//! * [`theme`]  — palettes (`orb` derives everything from the orb colour)
//!
//! The HUD never calls the brain directly: it renders [`KratosEvent`]s from the
//! runtime and sends [`HudCommand`]s back.

pub(crate) mod access;
mod core;
pub mod cursor;
mod frame;
mod fx;
mod ghost;
mod gpu;
mod input;
mod moments;
pub mod orb;
mod presence;
#[cfg(test)]
mod render_tests;
mod settings;
mod state;
pub mod text;
mod theme;
mod ui;
mod voicelock;
mod wakefx;
mod words;

use crate::link::{HudCommand, HudLink};
use anyhow::{anyhow, Context};
use cursor::{cursor_image, CursorKind};
use gpu::{FrameData, Renderer};
use kratos_core::{AssistantMode, EventBus, KratosConfig, KratosEvent, SafetyGate, ToastLevel};
use orb::{OrbAction, OrbOverlay, OrbSettings};
use state::{AudioFrame, Battery, Effect, Hit, HudState, Prefs};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use text::TextRenderer;
use theme::Theme;
use ui::{BuildOutput, ClockText, Layout, Look, TextCache};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, CustomCursor, Fullscreen, ResizeDirection, Window, WindowAttributes, WindowId, WindowLevel};

/// Smallest usable window (logical px).
pub const MIN_WIDTH: f64 = 960.0;
pub const MIN_HEIGHT: f64 = 600.0;
/// Event-drain / safety-sync cadence while nothing is visible.
const BACKGROUND_TICK: Duration = Duration::from_millis(250);
/// Width of the invisible resize border of the frameless window (logical px).
const RESIZE_BORDER: f64 = 6.0;
/// How often the battery state is read.
const BATTERY_POLL: Duration = Duration::from_secs(30);
/// How often the elements a screen reader reads are brought up to date.
const ACCESS_TICK: Duration = Duration::from_millis(150);
/// Two clicks on empty space within this window toggle maximize.
const DOUBLE_CLICK: Duration = Duration::from_millis(380);

/// Wake-up sent by the runtime's event bus.
#[derive(Debug, Clone, Copy)]
enum UserEvent {
    Wake,
    /// Another process (the installer) asked KRATOS to quit.
    Quit,
    /// Another launch of KRATOS asked this one to show itself.
    Show,
}

/// Frame interval for the given pacing inputs (pure, unit-tested): full rate
/// while anything moves or the HUD has focus (the core always breathes), the
/// idle rate when unfocused and settled, 1 fps (the clock) in reduced motion.
pub fn frame_interval(animating: bool, focused: bool, motion: bool, max_fps: u32, idle_fps: u32) -> Duration {
    let fps = if animating || (focused && motion) {
        max_fps
    } else if motion {
        idle_fps
    } else {
        1
    };
    Duration::from_secs_f64(1.0 / f64::from(fps.clamp(1, 240)))
}

/// Resize edge under a window-space point of a frameless window, if any.
pub fn resize_direction(x: f64, y: f64, width: f64, height: f64, border: f64) -> Option<ResizeDirection> {
    let (l, r, t, b) = (x < border, x > width - border, y < border, y > height - border);
    match (l, r, t, b) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, ..) => Some(ResizeDirection::West),
        (_, true, ..) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (.., true) => Some(ResizeDirection::South),
        _ => None,
    }
}

/// Smallest logical window size on a monitor with this much free room: at high
/// display scaling the room can be smaller than the usual minimum.
pub fn min_size(room_logical: Option<(f64, f64)>) -> (f64, f64) {
    room_logical.map_or((MIN_WIDTH, MIN_HEIGHT), |(w, h)| (MIN_WIDTH.min(w), MIN_HEIGHT.min(h)))
}

/// Initial logical window size: the configured size, clamped to 94 % of the room
/// on the monitor (its work area: never under the taskbar).
pub fn initial_size(width: u32, height: u32, room_logical: Option<(f64, f64)>) -> (f64, f64) {
    let (min_w, min_h) = min_size(room_logical);
    let mut w = f64::from(width).max(min_w);
    let mut h = f64::from(height).max(min_h);
    if let Some((rw, rh)) = room_logical {
        w = w.min((rw * 0.94).max(min_w));
        h = h.min((rh * 0.94).max(min_h));
    }
    (w, h)
}

/// A window of `size` (physical px) in the middle of `work` (`[l, t, r, b]`).
pub fn centred(size: [i32; 2], work: [i32; 4]) -> [i32; 2] {
    [work[0] + ((work[2] - work[0] - size[0]) / 2).max(0), work[1] + ((work[3] - work[1] - size[1]) / 2).max(0)]
}

/// `rect` (`[x, y, w, h]`, physical px) made to lie fully inside `work`, moved
/// and shrunk no more than needed.
pub fn fit_into(rect: [i32; 4], work: [i32; 4]) -> [i32; 4] {
    let (w, h) = (rect[2].min(work[2] - work[0]), rect[3].min(work[3] - work[1]));
    [rect[0].clamp(work[0], work[2] - w), rect[1].clamp(work[1], work[3] - h), w, h]
}

/// Pixel scale for an offscreen snapshot of the given size.
pub fn snapshot_scale(width: u32, height: u32) -> f32 {
    (width as f32 / 1600.0).min(height as f32 / 900.0).clamp(0.75, 3.0)
}

/// GPU objects that live as long as the window.
struct Gfx {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    text: TextRenderer,
    encode_srgb: bool,
    /// The swapchain composes per-pixel alpha (DirectComposition on DX12).
    transparent: bool,
}

impl Gfx {
    /// `want_transparent`: ask for a DirectComposition swapchain with premultiplied alpha.
    fn new(window: Arc<Window>, want_transparent: bool, particles: u32) -> anyhow::Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        if want_transparent && cfg!(target_os = "windows") {
            // A DXGI swapchain made from a DirectComposition visual is what lets DWM
            // compose the HUD's alpha over the desktop.
            desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
            if std::env::var_os("WGPU_BACKEND").is_none() {
                desc.backends = wgpu::Backends::DX12;
            }
        }
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window.clone()).context("cannot create a GPU surface for the HUD window")?;
        let preference = wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance);
        let mut adapter = None;
        let mut last_error = String::new();
        for fallback in [false, true] {
            let options = wgpu::RequestAdapterOptions {
                power_preference: preference,
                force_fallback_adapter: fallback,
                compatible_surface: Some(&surface),
                apply_limit_buckets: false,
            };
            match pollster::block_on(instance.request_adapter(&options)) {
                Ok(found) => {
                    adapter = Some(found);
                    break;
                }
                Err(err) => last_error = err.to_string(),
            }
        }
        let adapter = adapter.ok_or_else(|| anyhow!("no GPU adapter can draw the HUD ({last_error}); update the graphics driver"))?;
        tracing::info!(adapter = %gpu::adapter_label(&adapter), "HUD adapter");
        let (device, queue) = gpu::request_device(&adapter)?;
        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb))
            .or_else(|| caps.formats.iter().copied().find(|f| f.is_srgb()))
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| anyhow!("the GPU cannot present to this window"))?;
        let alpha = [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied]
            .into_iter()
            .find(|m| want_transparent && caps.alpha_modes.contains(m));
        let transparent = alpha.is_some();
        if want_transparent && !transparent {
            tracing::warn!(modes = ?caps.alpha_modes, "the GPU surface cannot compose alpha; using the opaque deep-space HUD");
        }
        let alpha_mode = alpha.unwrap_or(if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto)
        });
        let present_mode =
            if caps.present_modes.contains(&wgpu::PresentMode::Fifo) { wgpu::PresentMode::Fifo } else { wgpu::PresentMode::AutoVsync };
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
        surface.configure(&device, &config);
        let renderer = Renderer::new(&device, format, config.width, config.height, particles);
        let text = TextRenderer::new(&device, &queue, format, 1);
        Ok(Self { window, surface, instance, adapter, device, queue, config, renderer, text, encode_srgb: !format.is_srgb(), transparent })
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.device, &self.config);
        self.renderer.resize(&self.device, size.width, size.height);
    }
}

/// The custom KRATOS cursor set for the HUD window.
struct Cursors {
    arrow: CustomCursor,
    hand: CustomCursor,
    text: CustomCursor,
    busy: CustomCursor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorChoice {
    Custom(CursorKind),
    Resize(ResizeDirection),
}

/// The window shell around [`HudState`].
struct App {
    events: Receiver<KratosEvent>,
    bus: EventBus,
    gate: Arc<SafetyGate>,
    commands: Sender<HudCommand>,
    config: Arc<KratosConfig>,
    start_minimized: bool,
    state: HudState,
    /// The caption choices as last written to disk.
    kept_appearance: kratos_core::appearance::Appearance,
    gfx: Option<Gfx>,
    orb: Option<OrbOverlay>,
    /// Rebuilds the renderers after a lost GPU device.
    recovery: gpu::Recovery,
    /// What screen readers find in the HUD window and in the orb.
    hud_access: Option<crate::platform::AccessSurface>,
    orb_access: Option<crate::platform::AccessSurface>,
    last_access: Option<Instant>,
    /// Frames the HUD surface refused in a row.
    surface_faults: gpu::SurfaceFaults,
    /// Windows' own "Animation effects" switch, read again when a setting changes.
    windows_animations: Option<bool>,
    /// The ghost cursor that leads KRATOS's injected input (`[hud] agent_cursor`).
    ghost: Option<ghost::GhostOverlay>,
    /// The ghost cursor window could not be created here (never retried).
    ghost_refused: bool,
    /// Show-then-do marks (`KratosEvent::Overlay`), opened on the first marks.
    marks: Option<ghost::MarksOverlay>,
    marks_refused: bool,
    /// Orb colour (straight sRGB): the heart, the `orb` theme and the cursors.
    orb_color: [f32; 3],
    orb_hidden_by_user: bool,
    layout: Layout,
    cache: TextCache,
    frame: FrameData,
    out: BuildOutput,
    cursor: Option<(f32, f32)>,
    cursors: Option<Cursors>,
    cursors_dirty: bool,
    cursor_choice: Option<CursorChoice>,
    mods: ModifiersState,
    started: Instant,
    last_frame: Option<Instant>,
    last_orb_frame: Option<Instant>,
    last_battery: Option<Instant>,
    last_empty_click: Option<Instant>,
    clock: ClockText,
    clock_second: u64,
    frame_index: u64,
    hud_visible: bool,
    minimized: bool,
    occluded: bool,
    fps_window: (u32, Instant),
    quit_sent: bool,
    failure: Option<anyhow::Error>,
    /// The full-screen wake sequence while it plays.
    wakefx: Option<wakefx::WakeOverlay>,
    /// A wake event arrived; the sequence starts on the next loop turn.
    wake_pending: bool,
    last_wake: Option<Instant>,
    /// Moment effects (listening glow, done burst, error flash, …): no windows until one plays.
    moments: moments::MomentsOverlay,
}

/// Where the caption and density choices are kept (tests keep nothing).
fn appearance_store(_config: &KratosConfig) -> anyhow::Result<std::path::PathBuf> {
    anyhow::ensure!(!cfg!(test), "no store in tests");
    let dir = kratos_core::config::user_data_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("appearance.json"))
}

impl App {
    fn new(link: HudLink) -> Self {
        let HudLink { events, bus, gate, commands, config, info, initial_mode, minimized, speak_replies } = link;
        let orb_color = kratos_core::config::parse_hex_color(&config.orb.color).unwrap_or(theme::DEFAULT_ORB_SRGB);
        let (theme, known) = Theme::resolve(&config.general.theme, orb_color);
        if !known {
            tracing::warn!(theme = %config.general.theme, expected = %theme::THEMES.join(", "), "unknown [general].theme; using orb");
        }
        let mut state = HudState::new(info, theme, config.general.animations, initial_mode);
        state.configure(Prefs::from_config(&config));
        state.speak_replies = speak_replies;
        state.line.focused = true;
        if let Some(kept) = appearance_store(&config).ok().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok())
        {
            state.presence.appearance = kept;
        }
        let kept_appearance = state.presence.appearance;
        let windows_animations = crate::platform::system_animations();
        state.motion = motion_allowed(&config, &state, windows_animations);
        let now = Instant::now();
        Self {
            events,
            bus,
            gate,
            commands,
            config,
            start_minimized: minimized,
            state,
            kept_appearance,
            gfx: None,
            recovery: gpu::Recovery::default(),
            surface_faults: gpu::SurfaceFaults::default(),
            hud_access: None,
            orb_access: None,
            last_access: None,
            windows_animations,
            orb: None,
            ghost: None,
            ghost_refused: false,
            marks: None,
            marks_refused: false,
            orb_color,
            orb_hidden_by_user: false,
            layout: Layout::compute(1600.0, 900.0, 1.0),
            cache: TextCache::default(),
            frame: FrameData::new(),
            out: BuildOutput::default(),
            cursor: None,
            cursors: None,
            cursors_dirty: true,
            cursor_choice: None,
            mods: ModifiersState::empty(),
            started: now,
            last_frame: None,
            last_orb_frame: None,
            last_battery: None,
            last_empty_click: None,
            clock: ClockText::now(),
            clock_second: 0,
            frame_index: 0,
            hud_visible: true,
            minimized,
            occluded: false,
            fps_window: (0, now),
            quit_sent: false,
            failure: None,
            wakefx: None,
            wake_pending: false,
            last_wake: None,
            moments: moments::MomentsOverlay::new(),
        }
    }

    fn window_attributes(&self, event_loop: &ActiveEventLoop, transparent: bool) -> WindowAttributes {
        let hud = &self.config.hud;
        let monitor = event_loop.primary_monitor();
        // the room beside the taskbar, never the whole screen: the command bar sits at the
        // bottom edge of the window and would be the first thing covered
        let room = monitor.as_ref().map(|m| {
            let (p, s) = (m.position(), m.size());
            let full = [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32];
            (crate::platform::work_area_at((full[0] + full[2]) / 2, (full[1] + full[3]) / 2).unwrap_or(full), m.scale_factor())
        });
        let logical = room.map(|(r, s)| (f64::from(r[2] - r[0]) / s, f64::from(r[3] - r[1]) / s));
        let (width, height) = initial_size(hud.width, hud.height, logical);
        let (min_w, min_h) = min_size(logical);
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("KRATOS")
            .with_inner_size(LogicalSize::new(width, height))
            .with_min_inner_size(LogicalSize::new(min_w, min_h))
            .with_decorations(false)
            .with_transparent(transparent)
            .with_visible(false)
            .with_window_level(if hud.always_on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal })
            .with_active(!self.start_minimized);
        if let Some((work, s)) = room {
            let at = centred([(width * s).round() as i32, (height * s).round() as i32], work);
            attrs = attrs.with_position(PhysicalPosition::new(at[0], at[1]));
        }
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs
                .with_class_name(crate::platform::HUD_WINDOW_CLASS)
                .with_no_redirection_bitmap(transparent)
                .with_undecorated_shadow(false);
            // title-bar/Alt+Tab and taskbar icons from icon group 1, sized for the monitor DPI
            let (small, big) = orb::window_icons(monitor.as_ref().map_or(1.0, |m| m.scale_factor()));
            attrs = attrs.with_window_icon(small).with_taskbar_icon(big);
        }
        attrs
    }

    /// Rebuilds the renderers after a lost GPU device on the window that is
    /// already open, so it is never shown, moved or focused again.
    fn recover_gpu(&mut self, event_loop: &ActiveEventLoop) {
        if !self.recovery.due(gpu::lost_devices(), Instant::now()) {
            return;
        }
        let open = self.gfx.take().map(|gfx| (gfx.window.clone(), gfx.transparent));
        // everything on the lost device is gone before a new surface is made
        self.orb_access = None;
        self.orb = None;
        self.wakefx = None;
        let rebuilt = match self.recovery.window(open) {
            Some((window, transparent)) => match Gfx::new(window, transparent, self.config.orb.particles) {
                // an adapter that lost alpha still draws: an opaque HUD beats a dead one
                Ok(gfx) => {
                    self.attach(event_loop, gfx);
                    true
                }
                Err(err) => {
                    tracing::warn!("the GPU is not back yet: {err:#}");
                    false
                }
            },
            None => true,
        };
        self.recovery.done(rebuilt, Instant::now());
    }

    fn open_window(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<()> {
        let particles = self.config.orb.particles;
        let want = self.config.hud.transparent;
        let create = |app: &App, transparent: bool| -> anyhow::Result<Gfx> {
            let window =
                Arc::new(event_loop.create_window(app.window_attributes(event_loop, transparent)).context("cannot open the HUD window")?);
            Gfx::new(window, transparent, particles)
        };
        let gfx = if want {
            match create(self, true) {
                Ok(g) if g.transparent => g,
                Ok(g) => {
                    // no alpha composition on this GPU/backend: rebuild a plain opaque window
                    drop(g);
                    create(self, false)?
                }
                Err(err) => {
                    tracing::warn!("transparent HUD unavailable ({err:#}); opening the opaque HUD");
                    create(self, false)?
                }
            }
        } else {
            create(self, false)?
        };
        let window = gfx.window.clone();
        apply_backdrop(&window, &self.config.hud.backdrop, gfx.transparent);
        if self.config.safety.excluded_from_capture {
            exclude_from_capture(&window);
        }
        window.set_ime_allowed(true);
        #[cfg(target_os = "windows")]
        if let Some(hwnd) = window_handle(&window) {
            crate::platform::accept_requests(hwnd);
        }
        // before the window shows: a screen reader asks the moment it appears
        self.hud_access =
            window_handle(&window).and_then(|h| crate::platform::AccessSurface::attach(h, access::hud_tree(&self.state, &[])));
        let size = window.inner_size();
        self.layout = Layout::compute(size.width.max(1) as f32, size.height.max(1) as f32, window.scale_factor() as f32);
        window.set_visible(true);
        if self.start_minimized {
            window.set_minimized(true);
        } else {
            window.focus_window();
        }
        self.attach(event_loop, gfx);
        Ok(())
    }

    /// Builds what draws beside the HUD window (orb, cursors) and adopts `gfx`.
    fn attach(&mut self, event_loop: &ActiveEventLoop, gfx: Gfx) {
        let window = gfx.window.clone();
        // the particle orb overlay shares the HUD's GPU device
        if self.config.orb.enabled && self.config.orb.show != "never" {
            let settings = OrbSettings::from_config(&self.config);
            match OrbOverlay::new(event_loop, &gfx.instance, &gfx.adapter, &gfx.device, &gfx.queue, gfx.transparent, settings) {
                Ok(orb) => {
                    self.orb_color = orb.color();
                    if self.state.theme.is_orb() {
                        self.state.theme = Theme::from_orb(self.orb_color);
                    }
                    self.orb_access = orb.handle().and_then(|h| crate::platform::AccessSurface::attach(h, self.orb_tree(orb.side())));
                    self.orb = Some(orb);
                }
                Err(err) => tracing::warn!("the orb overlay could not start: {err:#}"),
            }
        }
        self.sync_ghost(event_loop);
        self.gfx = Some(gfx);
        self.cursors_dirty = true;
        self.refresh_cursors(event_loop);
        window.request_redraw();
    }

    /// Opens or closes the ghost cursor to match the saved `[hud] agent_cursor`
    /// (the SETTINGS snapshot follows every save).
    fn sync_ghost(&mut self, event_loop: &ActiveEventLoop) {
        let want = self.state.settings.snapshot.agent_cursor;
        if want == self.ghost.is_some() || (want && self.ghost_refused) {
            return;
        }
        if want {
            self.ghost = ghost::GhostOverlay::new(self.orb_color);
            self.ghost_refused = self.ghost.is_none();
            if let Some(g) = self.ghost.as_mut() {
                g.set_monitors(ghost_monitors(event_loop));
            }
        } else {
            self.ghost = None;
        }
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn drain_events(&mut self) -> bool {
        let mut any = false;
        while let Ok(event) = self.events.try_recv() {
            self.moments.observe(&event);
            if let KratosEvent::AgentPointer { seq, x, y, kind, label } = event {
                self.state.presence.target = Some(([x, y], self.state.now));
                match self.ghost.as_mut() {
                    Some(g) => g.push(&ghost::PointerEvent { seq, at: [x, y], kind, label }),
                    // nobody draws it: never hold the input back
                    None => kratos_core::agent_pointer::ArrivalBoard::global().mark_arrived(seq),
                }
                continue;
            }
            if let KratosEvent::Overlay { shapes } = event {
                if self.marks.is_none() && !self.marks_refused && !shapes.is_empty() {
                    self.marks = ghost::MarksOverlay::new(self.orb_color);
                    self.marks_refused = self.marks.is_none();
                }
                if let Some(m) = self.marks.as_mut() {
                    m.set(shapes);
                }
                continue;
            }
            if matches!(event, KratosEvent::Halted { .. }) {
                // a hard stop takes every mark down
                if let Some(m) = self.marks.as_mut() {
                    m.set(Vec::new());
                }
            }
            if let KratosEvent::Draw { shapes, auto, hold_secs } = event {
                let draws = shapes.iter().any(|s| !matches!(s, kratos_core::OverlayShape::Clear));
                if self.marks.is_none() && !self.marks_refused && draws {
                    self.marks = ghost::MarksOverlay::new(self.orb_color);
                    self.marks_refused = self.marks.is_none();
                }
                if let Some(m) = self.marks.as_mut() {
                    m.draw(shapes, auto, hold_secs);
                }
                continue;
            }
            match &event {
                KratosEvent::Wake { .. } => self.wake_pending = true,
                // summoned while hidden: the energy flies in too
                KratosEvent::Summon if !(self.hud_visible && !self.minimized && self.state.focused) => self.wake_pending = true,
                _ => {}
            }
            self.state.apply(event);
            any = true;
        }
        any
    }

    fn send(&mut self, command: HudCommand) {
        if command == HudCommand::Quit {
            if self.quit_sent {
                return;
            }
            self.quit_sent = true;
        }
        if self.commands.send(command).is_err() {
            tracing::debug!("runtime command channel closed");
        }
    }

    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        self.send(HudCommand::Quit);
        event_loop.exit();
    }

    /// The owner asked for the HUD: show it where they work and give it the keyboard.
    fn summon(&mut self) {
        let was_away = !self.hud_visible || self.minimized;
        let their_work = was_away.then(crate::platform::foreground_work_area).flatten();
        if let Some(gfx) = &self.gfx {
            gfx.window.set_minimized(false);
            if was_away {
                self.fit_window(their_work);
            }
            gfx.window.set_visible(true);
            gfx.window.focus_window();
            gfx.window.request_redraw();
        }
        self.hud_visible = true;
        self.minimized = false;
        self.state.focused = true;
    }

    /// Keep the whole HUD window inside the free room of its monitor, or bring it to
    /// the monitor whose work area is `target`.
    fn fit_window(&self, target: Option<[i32; 4]>) {
        let Some(gfx) = &self.gfx else { return };
        let window = &gfx.window;
        if window.is_maximized() || window.fullscreen().is_some() || window.is_minimized() == Some(true) {
            return;
        }
        let Ok(at) = window.outer_position() else { return };
        let size = window.inner_size();
        let rect = [at.x, at.y, size.width as i32, size.height as i32];
        let Some(home) = crate::platform::work_area_at(rect[0] + rect[2] / 2, rect[1] + rect[3] / 2) else { return };
        let fitted = match target.filter(|t| *t != home) {
            Some(other) => {
                let on_it = fit_into(rect, other);
                let at = centred([on_it[2], on_it[3]], other);
                [at[0], at[1], on_it[2], on_it[3]]
            }
            None => fit_into(rect, home),
        };
        if [fitted[2], fitted[3]] != [rect[2], rect[3]] {
            let scale = window.scale_factor();
            let work = target.unwrap_or(home);
            let (w, h) = min_size(Some((f64::from(work[2] - work[0]) / scale, f64::from(work[3] - work[1]) / scale)));
            window.set_min_inner_size(Some(LogicalSize::new(w, h)));
            let _ = window.request_inner_size(PhysicalSize::new(fitted[2] as u32, fitted[3] as u32));
        }
        if [fitted[0], fitted[1]] != [rect[0], rect[1]] {
            window.set_outer_position(PhysicalPosition::new(fitted[0], fitted[1]));
        }
    }

    /// KRATOS has something to say that nobody asked for just now (a reminder came due).
    /// It never takes the keyboard: whoever is typing keeps typing where they are.
    fn call_attention(&mut self) {
        if let Some(orb) = self.orb.as_mut() {
            orb.flash();
        }
        if let Some(gfx) = self.gfx.as_ref().filter(|_| self.hud_visible && !self.state.focused) {
            gfx.window.request_user_attention(Some(winit::window::UserAttentionType::Informational));
        }
        self.request_redraw();
    }

    /// What Windows told us since the last turn: monitors, settings, waking up.
    fn follow_system(&mut self, event_loop: &ActiveEventLoop) {
        let changes = crate::platform::take_system_changes();
        if changes.settings || changes.resumed {
            self.windows_animations = crate::platform::system_animations();
        }
        if changes.display || changes.resumed {
            self.fit_window(None);
            if let Some(orb) = self.orb.as_mut() {
                orb.keep_on_a_monitor(event_loop);
            }
        }
        self.state.motion = motion_allowed(&self.config, &self.state, self.windows_animations);
    }

    /// A second launch shows our hidden window from its own process
    /// (`platform::activate_existing_hud`). Without this the HUD stood there frozen, the orb
    /// stayed on top of it, and closing did nothing: winit still took the window for hidden.
    fn adopt_outside_show(&mut self) {
        if self.hud_visible {
            return;
        }
        if let Some(gfx) = self.gfx.as_ref().filter(|gfx| gfx.window.is_visible() == Some(true)) {
            gfx.window.set_visible(true);
            self.hud_visible = true;
        }
    }

    fn apply_effects(&mut self, event_loop: &ActiveEventLoop) {
        for effect in self.state.take_effects() {
            match effect {
                Effect::Command(command) => {
                    if command == HudCommand::HardStop {
                        // the kill switch latches locally first; the runtime is told second
                        self.gate.hard_stop();
                        self.state.sync_gate(self.gate.mode());
                        self.state.autopilot = self.gate.autopilot();
                    }
                    if command == HudCommand::OpenSettings {
                        // from the gear chip, typed "settings" or the orb menu: show at once,
                        // the runtime answers with fresh key states
                        self.state.open_settings();
                        self.summon();
                    }
                    self.send(command);
                }
                Effect::Summon => self.summon(),
                Effect::Attention => self.call_attention(),
                Effect::Quit => self.quit(event_loop),
                Effect::ToggleFullscreen => {
                    if let Some(gfx) = &self.gfx {
                        let fullscreen = gfx.window.fullscreen().is_some();
                        gfx.window.set_fullscreen(if fullscreen { None } else { Some(Fullscreen::Borderless(None)) });
                        self.state.fullscreen = !fullscreen;
                    }
                }
                Effect::Minimize => {
                    if let Some(gfx) = &self.gfx {
                        gfx.window.set_minimized(true);
                    }
                }
                Effect::Close => {
                    if self.orb.is_some() {
                        // KRATOS keeps running as the orb; Ctrl+Q or the orb's Quit exits
                        if let Some(gfx) = &self.gfx {
                            gfx.window.set_visible(false);
                        }
                        self.hud_visible = false;
                        self.orb_hidden_by_user = false;
                        self.state.release_input();
                    } else {
                        self.quit(event_loop);
                    }
                }
                Effect::Paste => {
                    if let Some(text) = clipboard_get() {
                        input::insert_text(&mut self.state, &text);
                    }
                }
                Effect::OrbColor(hex) => {
                    if let Some(color) = kratos_core::config::parse_hex_color(&hex) {
                        self.apply_orb_color(color, event_loop);
                    }
                }
                Effect::Copy(text) => {
                    if !clipboard_set(&text) {
                        self.state.push_toast(ToastLevel::Warning, "Couldn't reach the clipboard.");
                    }
                }
            }
        }
    }

    fn handle_orb_action(&mut self, action: OrbAction, event_loop: &ActiveEventLoop) {
        match action {
            OrbAction::OpenHud => {
                self.state.unlock();
                self.summon();
            }
            OrbAction::Listen => {
                self.state.unlock();
                let listening = self.state.voice_active || self.state.mode == AssistantMode::Listening;
                if !listening {
                    self.send(HudCommand::VoiceToggle);
                }
            }
            // the orb menu's Settings petal (maps to the HUD's open-settings command once it exists)
            OrbAction::OpenSettings => {
                self.state.unlock();
                self.summon();
                self.send(HudCommand::OpenSettings);
            }
            OrbAction::Hide => {
                self.orb_hidden_by_user = true;
                if let Some(orb) = self.orb.as_mut() {
                    orb.set_visible(false);
                }
            }
            OrbAction::Quit => self.quit(event_loop),
            OrbAction::ColorChanged(color) => self.apply_orb_color(color, event_loop),
            // a full physical hold on the orb: the same local approval as the card's hold
            OrbAction::ApproveConfirm(id) => {
                if self.state.authorize_confirm(&id) {
                    self.apply_effects(event_loop);
                    self.request_redraw();
                }
            }
            OrbAction::DenyConfirm(id) => {
                if self.state.deny_confirm(&id) {
                    self.apply_effects(event_loop);
                    self.request_redraw();
                }
            }
            OrbAction::ConfirmRefused => self.reject_injected_confirm(),
        }
    }

    /// New orb colour: HUD theme (orb palette), the overlay orb and the cursors.
    fn apply_orb_color(&mut self, color: [f32; 3], event_loop: &ActiveEventLoop) {
        self.orb_color = color;
        if self.state.theme.is_orb() {
            self.state.theme = Theme::from_orb(color);
        }
        if let Some(orb) = self.orb.as_mut() {
            if orb.color() != color {
                orb.set_color(color);
            }
        }
        self.cursors_dirty = true;
        self.refresh_cursors(event_loop);
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    /// Orb visibility per `[orb].show` (auto: while the HUD is hidden, minimized or unfocused).
    fn sync_orb_visibility(&mut self) {
        let hud_front = self.hud_visible && !self.minimized && self.state.focused;
        let show = match self.config.orb.show.as_str() {
            "never" => false,
            "always" => !self.orb_hidden_by_user,
            _ => !self.orb_hidden_by_user && !hud_front,
        };
        if let Some(orb) = self.orb.as_mut() {
            // Never yank the orb away while its glass panel is out (the panel takes focus).
            let show = show || (orb.is_visible() && orb.panel_open());
            if orb.is_visible() != show {
                orb.set_visible(show);
            }
        }
    }

    fn refresh_cursors(&mut self, event_loop: &ActiveEventLoop) {
        if !self.cursors_dirty {
            return;
        }
        let Some(gfx) = &self.gfx else { return };
        let scale = gfx.window.scale_factor() as f32;
        let make = |kind: CursorKind| -> Option<CustomCursor> {
            let img = cursor_image(kind, self.orb_color, scale);
            match CustomCursor::from_rgba(img.rgba, img.width, img.height, img.hotspot.0, img.hotspot.1) {
                Ok(source) => Some(event_loop.create_custom_cursor(source)),
                Err(err) => {
                    tracing::warn!("custom cursor rejected: {err}");
                    None
                }
            }
        };
        self.cursors = match (make(CursorKind::Arrow), make(CursorKind::Hand), make(CursorKind::Text), make(CursorKind::Busy)) {
            (Some(arrow), Some(hand), Some(text), Some(busy)) => Some(Cursors { arrow, hand, text, busy }),
            _ => None,
        };
        self.cursors_dirty = false;
        self.cursor_choice = None;
        self.update_cursor_icon();
    }

    fn edge_at(&self, x: f32, y: f32) -> Option<ResizeDirection> {
        let gfx = self.gfx.as_ref()?;
        if gfx.window.is_maximized() || gfx.window.fullscreen().is_some() {
            return None;
        }
        let size = gfx.window.inner_size();
        let border = RESIZE_BORDER * gfx.window.scale_factor();
        resize_direction(f64::from(x), f64::from(y), f64::from(size.width), f64::from(size.height), border)
    }

    fn update_cursor_icon(&mut self) {
        let choice = match self.cursor {
            None => None,
            Some((x, y)) => match (self.state.hover, self.edge_at(x, y)) {
                (Some(Hit::Field), _) => Some(CursorChoice::Custom(CursorKind::Text)),
                (Some(Hit::Settings(h)), _) if self.state.settings.is_text(h) => Some(CursorChoice::Custom(CursorKind::Text)),
                (Some(Hit::Feed), _) => Some(CursorChoice::Custom(CursorKind::Arrow)),
                (Some(_), _) => Some(CursorChoice::Custom(CursorKind::Hand)),
                (None, Some(dir)) => Some(CursorChoice::Resize(dir)),
                (None, None) if matches!(self.state.mode, AssistantMode::Thinking | AssistantMode::Executing) => {
                    Some(CursorChoice::Custom(CursorKind::Busy))
                }
                (None, None) => Some(CursorChoice::Custom(CursorKind::Arrow)),
            },
        };
        if choice == self.cursor_choice {
            return;
        }
        self.cursor_choice = choice;
        let Some(gfx) = &self.gfx else { return };
        match (choice, &self.cursors) {
            (Some(CursorChoice::Resize(dir)), _) => gfx.window.set_cursor(CursorIcon::from(dir)),
            (Some(CursorChoice::Custom(kind)), Some(c)) => {
                let cursor = match kind {
                    CursorKind::Arrow => &c.arrow,
                    CursorKind::Hand => &c.hand,
                    CursorKind::Text => &c.text,
                    CursorKind::Busy => &c.busy,
                };
                gfx.window.set_cursor(cursor.clone());
            }
            (Some(CursorChoice::Custom(kind)), None) => gfx.window.set_cursor(match kind {
                CursorKind::Arrow => CursorIcon::Default,
                CursorKind::Hand => CursorIcon::Pointer,
                CursorKind::Text => CursorIcon::Text,
                CursorKind::Busy => CursorIcon::Progress,
            }),
            (None, _) => {}
        }
    }

    fn update_hover(&mut self) {
        self.state.hover = self.cursor.and_then(|(x, y)| input::hit_at(&self.out.regions, &self.out.wings, x, y));
        self.update_cursor_icon();
    }

    fn hit_under_cursor(&self) -> Option<Hit> {
        self.cursor.and_then(|(x, y)| input::hit_at(&self.out.regions, &self.out.wings, x, y))
    }

    fn poll_battery(&mut self) {
        let due = self.last_battery.is_none_or(|t| t.elapsed() >= BATTERY_POLL);
        if due {
            self.last_battery = Some(Instant::now());
            self.state.battery = crate::platform::battery_status().map(|(percent, charging)| Battery { percent, charging });
        }
    }

    fn look(&self, dt: f32) -> Look {
        Look {
            transparent: self.gfx.as_ref().is_some_and(|g| g.transparent),
            encode_srgb: self.gfx.as_ref().is_some_and(|g| g.encode_srgb),
            orb_srgb: self.orb_color,
            frame_index: self.frame_index,
            dt,
        }
    }

    fn render(&mut self) {
        // whatever becomes of this frame, the next one waits for its turn
        self.last_frame = Some(Instant::now());
        if self.recovery.broken(gpu::lost_devices()) {
            return;
        }
        let now = self.now();
        let dt = (now - self.state.now).clamp(0.0, 0.25) as f32;
        self.guard_hold();
        self.state.sync_gate(self.gate.mode());
        self.state.autopilot = self.gate.autopilot();
        self.state.tick(now, &AudioFrame::read(&self.bus.levels));

        let wall = Instant::now();
        self.fps_window.0 += 1;
        let span = wall.duration_since(self.fps_window.1).as_secs_f32();
        if span >= 0.5 {
            self.state.fps = self.fps_window.0 as f32 / span;
            self.fps_window = (0, wall);
        }
        let second = now as u64;
        if second != self.clock_second {
            self.clock_second = second;
            self.clock = ClockText::now();
        }
        self.frame_index += 1;
        let look = self.look(dt);
        self.keep_appearance();
        let Some(gfx) = self.gfx.as_mut() else { return };
        let surface_texture = match gfx.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture) | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
            refused => {
                let next = self.surface_faults.refused();
                if next.log && matches!(refused, wgpu::CurrentSurfaceTexture::Validation) {
                    tracing::error!("HUD surface validation error; reconfiguring");
                }
                gfx.surface.configure(&gfx.device, &gfx.config);
                if next.retry_now {
                    gfx.window.request_redraw();
                }
                return;
            }
        };
        self.surface_faults.drawn();
        let view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());
        gfx.renderer.set_wing_size(&gfx.device, self.layout.wings[0].tex);
        gfx.text.clear();
        self.layout.detail.density = self.state.density();
        ui::build(&self.state, &self.layout, &mut gfx.text, &mut self.cache, &mut self.frame, &self.clock, &look, &mut self.out);
        gfx.renderer.render(&gfx.device, &gfx.queue, &view, &self.frame, &mut gfx.text);
        gfx.window.pre_present_notify();
        gfx.queue.present(surface_texture);
        if let Some(area) = self.out.ime_area {
            gfx.window.set_ime_cursor_area(
                PhysicalPosition::new(area.x as f64, area.y as f64),
                PhysicalSize::new(area.w.max(1.0) as f64, area.h.max(1.0) as f64),
            );
        }
        self.state.line.scroll = self.out.field_scroll;
        self.update_hover();
        self.last_frame = Some(wall);
    }

    /// One orb overlay frame (ticks the state too when the HUD itself is not drawing).
    fn render_orb(&mut self, hud_drawing: bool) {
        if self.recovery.broken(gpu::lost_devices()) {
            return;
        }
        if !hud_drawing {
            let now = self.now();
            self.guard_hold();
            self.state.sync_gate(self.gate.mode());
            self.state.autopilot = self.gate.autopilot();
            self.state.tick(now, &AudioFrame::read(&self.bus.levels));
        }
        let dt = self.last_orb_frame.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0).min(0.25);
        let input = ui::orb_input(&self.state, &self.look(dt));
        let info = self.orb_info();
        let (Some(orb), Some(gfx)) = (self.orb.as_mut(), self.gfx.as_ref()) else { return };
        orb.set_panel_info(info);
        orb.set_pill(presence::pill(&self.state));
        orb.set_tasks(self.state.presence.orbit(self.state.now));
        let read = orb.take_notice_read();
        if let Err(err) = orb.frame(&gfx.device, &gfx.queue, &input) {
            tracing::warn!("orb frame failed: {err:#}");
        }
        self.last_orb_frame = Some(Instant::now());
        if read && !self.state.notices.is_empty() {
            self.state.notices.remove(0);
        }
    }

    /// What the orb says: state, last words, the approval waiting for the owner.
    fn orb_info(&self) -> orb::OrbPanelInfo {
        let caption = self.state.captions.kratos.text.trim();
        let status = ui::status_line(&self.state);
        let user = self.state.captions.user.text.trim();
        orb::OrbPanelInfo {
            caption: (!caption.is_empty()).then(|| caption.to_string()),
            status: (!status.trim().is_empty()).then_some(status),
            user: (!user.is_empty()).then(|| user.to_string()),
            notice: self.state.notices.first().cloned(),
            pending: self.state.confirm.as_ref().filter(|c| c.actionable()).map(|c| orb::OrbPending {
                id: c.view.id.clone(),
                summary: c.view.summary.clone(),
                armed: c.armed(self.state.now),
            }),
        }
    }

    fn orb_tree(&self, side: u32) -> access::Tree {
        access::orb_tree(&self.orb_info(), &self.state.prefs.hotkey, side as f32, self.state.speak_replies)
    }

    /// Serves assistive programs: does what they asked for and, while one listens, keeps
    /// the elements up to date. Costs two empty queues when nobody does.
    fn sync_access(&mut self, event_loop: &ActiveEventLoop, now: Instant) {
        if let Some((tree, asked)) = self.hud_access.as_ref().map(|s| (s.tree(), s.take_requests())).filter(|(_, r)| !r.is_empty()) {
            for request in asked {
                access::perform(&mut self.state, &tree, request);
            }
            self.apply_effects(event_loop);
            self.request_redraw();
        }
        if let Some((tree, asked)) = self.orb_access.as_ref().map(|s| (s.tree(), s.take_requests())).filter(|(_, r)| !r.is_empty()) {
            for request in asked {
                let access::Request::Press(id) = request else { continue };
                match tree.get(id).and_then(|n| n.act.clone()) {
                    Some(access::Act::OpenHud) => self.handle_orb_action(OrbAction::OpenHud, event_loop),
                    Some(access::Act::Refuse(id)) => self.handle_orb_action(OrbAction::DenyConfirm(id), event_loop),
                    _ => {}
                }
            }
        }
        if self.last_access.is_some_and(|t| now.duration_since(t) < ACCESS_TICK) {
            return;
        }
        self.last_access = Some(now);
        if let Some(surface) = self.hud_access.as_ref().filter(|s| s.wanted()) {
            surface.update(access::hud_tree(&self.state, &self.out.regions));
        }
        if let (Some(surface), Some(orb)) = (self.orb_access.as_ref().filter(|s| s.wanted()), self.orb.as_ref()) {
            surface.update(self.orb_tree(orb.side()));
        }
    }

    /// Start a pending wake sequence and draw its frames. Returns when the next frame is due.
    fn drive_wake(&mut self, event_loop: &ActiveEventLoop, max_fps: u32) -> Option<Instant> {
        if self.wake_pending {
            self.wake_pending = false;
            self.start_wake(event_loop);
        }
        let fx = self.wakefx.as_mut()?;
        match fx.frame() {
            wakefx::FxStatus::Running => {}
            wakefx::FxStatus::Arrived => {
                if let Some(orb) = self.orb.as_mut() {
                    orb.flash();
                }
            }
            wakefx::FxStatus::Done => {
                // dropping the overlay destroys its windows and surfaces
                self.wakefx = None;
                return None;
            }
        }
        Some(Instant::now() + frame_interval(true, true, true, max_fps.max(60), max_fps.max(60)))
    }

    fn start_wake(&mut self, event_loop: &ActiveEventLoop) {
        let prefs = &self.state.settings.snapshot.wake;
        let recent = self.last_wake.is_some_and(|t| t.elapsed().as_secs_f32() < wakefx::MIN_GAP_SECS);
        if !prefs.wake_animation || self.wakefx.is_some() || recent {
            if let Some(orb) = self.orb.as_mut() {
                orb.flash();
            }
            return;
        }
        let Some(gfx) = self.gfx.as_ref() else { return };
        let reduced = !self.state.motion;
        let primary = event_loop.primary_monitor().map(|m| (m.position(), m.size()));
        let mut monitors: Vec<[i32; 4]> = event_loop
            .available_monitors()
            .map(|m| {
                let (p, s) = (m.position(), m.size());
                [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32]
            })
            .collect();
        if let Some((p, _)) = primary {
            // primary first: it is the fallback home of the sequence
            monitors.sort_by_key(|r| !(r[0] == p.x && r[1] == p.y));
        }
        // the orb must be there to receive the energy
        if let Some(orb) = self.orb.as_mut() {
            if self.config.orb.show != "never" && !orb.is_visible() && !(self.hud_visible && !self.minimized && self.state.focused) {
                orb.set_visible(true);
            }
        }
        let target = self.orb.as_ref().filter(|o| o.is_visible()).map(|o| o.screen_target());
        let hud = wakefx::HudGpu {
            instance: &gfx.instance,
            adapter: &gfx.adapter,
            device: &gfx.device,
            queue: &gfx.queue,
            alpha: gfx.transparent,
        };
        match wakefx::WakeOverlay::start(event_loop, &hud, &monitors, target, self.orb_color, reduced) {
            Ok(fx) => {
                self.wakefx = Some(fx);
                self.last_wake = Some(Instant::now());
            }
            Err(err) => {
                tracing::info!("wake sequence skipped: {err:#}");
                if let Some(orb) = self.orb.as_mut() {
                    orb.flash();
                }
            }
        }
    }

    /// Moment effects: mirror the HUD state, paint what changed.
    fn tick_moments(&mut self, event_loop: &ActiveEventLoop, now: Instant) -> Option<Instant> {
        if self.moments.wants_monitors() {
            self.moments.set_monitors(ghost_monitors(event_loop));
        }
        self.moments.set_autopilot_indicator(self.state.autopilot && !self.state.halted());
        let snap = &self.state.settings.snapshot;
        let mode = self.state.mode;
        let inputs = moments::Inputs {
            live: moments::Live {
                mode,
                listening: self.state.voice_active || mode == AssistantMode::Listening,
                halted: self.state.halted(),
            },
            level: self.bus.levels.input(),
            orb: self.orb.as_ref().filter(|o| o.is_visible()).map(|o| o.screen_target()),
            toggles: snap.effects,
            reduce_motion: !self.state.motion,
            accent: self.orb_color,
        };
        self.moments.tick(now, &inputs)
    }

    fn request_redraw(&self) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    fn release_holds(&mut self) {
        self.state.release_input();
    }

    /// Refuse a confirm gesture that did not come from the physical device (C3/G1).
    fn reject_injected_confirm(&mut self) {
        self.release_holds();
        if let Some(orb) = self.orb.as_mut() {
            orb.abort_confirm_hold();
        }
        self.state.push_toast(ToastLevel::Warning, "Approve with your own mouse or keyboard.");
        self.request_redraw();
    }

    /// Write the owner's caption and density choices when they change.
    fn keep_appearance(&mut self) {
        let now = self.state.presence.appearance;
        if now != self.kept_appearance {
            self.kept_appearance = now;
            let kept = appearance_store(&self.config)
                .and_then(|path| kratos_core::configstore::write_atomic(&path, &serde_json::to_vec(&now)?).map_err(anyhow::Error::msg));
            if let Err(err) = kept {
                tracing::warn!("could not keep the caption choices: {err:#}");
            }
        }
    }

    /// An injected press while a hold is in progress aborts the hold.
    fn guard_hold(&mut self) {
        let holding = self.state.confirm.as_ref().is_some_and(|c| c.holding())
            || self.state.settings.holding()
            || self.orb.as_ref().is_some_and(OrbOverlay::confirm_holding);
        if holding && crate::platform::last_press_injected() {
            self.reject_injected_confirm();
        }
    }

    fn hud_window_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                // Alt+F4 / taskbar close behave like the close glyph
                self.state.push_effect(Effect::Close);
                self.apply_effects(event_loop);
            }
            WindowEvent::Resized(size) => {
                self.minimized = size.width == 0 || size.height == 0;
                self.state.screen_origin = None;
                // a rebuild after a lost device reads the size again
                let broken = self.recovery.broken(gpu::lost_devices());
                if let Some(gfx) = self.gfx.as_mut() {
                    if !broken {
                        gfx.resize(size);
                    }
                    if !self.minimized {
                        self.layout = Layout::compute(size.width as f32, size.height as f32, gfx.window.scale_factor() as f32);
                        gfx.window.request_redraw();
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(gfx) = &self.gfx {
                    let size = gfx.window.inner_size();
                    self.layout = Layout::compute(size.width.max(1) as f32, size.height.max(1) as f32, scale_factor as f32);
                    gfx.window.request_redraw();
                }
                self.cursors_dirty = true;
                self.refresh_cursors(event_loop);
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                if !occluded {
                    self.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => {
                self.state.focused = focused;
                if focused {
                    // the HUD shows them all
                    self.state.notices.clear();
                }
                self.adopt_outside_show();
                if !focused {
                    self.release_holds();
                    self.mods = ModifiersState::empty();
                }
                self.request_redraw();
            }
            WindowEvent::ModifiersChanged(mods) => self.mods = mods.state(),
            WindowEvent::Moved(_) => self.state.screen_origin = None,
            WindowEvent::CursorMoved { position, .. } => {
                if self.state.screen_origin.is_none() {
                    self.state.screen_origin = self.gfx.as_ref().and_then(|gfx| ui::screen_origin(&gfx.window));
                }
                self.cursor = Some((position.x as f32, position.y as f32));
                let size = [self.layout.width, self.layout.height];
                self.state.set_pointer(Some([position.x as f32, position.y as f32]), size);
                let before = self.state.hover;
                self.update_hover();
                // dragging the Settings column, or sliding along a slider
                if matches!(self.state.pressed, Some(Hit::Settings(_))) || self.state.settings.dragging() {
                    let over = match self.state.hover {
                        Some(Hit::Settings(h)) => Some(h),
                        _ => None,
                    };
                    self.state.settings.drag_to(position.y as f32, over, self.state.now);
                    self.request_redraw();
                }
                if before != self.state.hover || self.state.parallax_enabled() {
                    self.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.state.hover = None;
                self.state.set_pointer(None, [self.layout.width, self.layout.height]);
                self.cursor_choice = None;
                self.request_redraw();
            }
            WindowEvent::MouseInput { state: button_state, button: MouseButton::Left, .. } => {
                let hit = self.hit_under_cursor();
                match button_state {
                    ElementState::Pressed => {
                        // anything that must be held refuses injected presses
                        let held = matches!(hit, Some(Hit::Settings(h)) if self.state.settings.is_hold(h));
                        if (hit == Some(Hit::ConfirmHold) || held) && press_injected() {
                            self.reject_injected_confirm();
                            return;
                        }
                        let edge = self.cursor.and_then(|(x, y)| self.edge_at(x, y));
                        input::pointer_down(&mut self.state, hit);
                        if let Some(Hit::Settings(h)) = hit {
                            let (y, now) = (self.cursor.map_or(0.0, |c| c.1), self.state.now);
                            self.state.settings.press(h, y, now);
                        }
                        if hit.is_none() {
                            if let Some(gfx) = &self.gfx {
                                match edge {
                                    Some(dir) => {
                                        let _ = gfx.window.drag_resize_window(dir);
                                    }
                                    None => {
                                        let double = self.last_empty_click.is_some_and(|t| t.elapsed() <= DOUBLE_CLICK);
                                        if double {
                                            self.last_empty_click = None;
                                            gfx.window.set_maximized(!gfx.window.is_maximized());
                                        } else {
                                            self.last_empty_click = Some(Instant::now());
                                            // drag the HUD by any empty area
                                            let _ = gfx.window.drag_window();
                                        }
                                    }
                                }
                            }
                        }
                    }
                    ElementState::Released => input::pointer_up(&mut self.state, hit),
                }
                self.apply_effects(event_loop);
                self.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let scale = self.layout.k.max(0.5);
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32) / (36.0 * scale),
                };
                let hit = self.hit_under_cursor();
                input::wheel(&mut self.state, hit, lines);
                self.request_redraw();
            }
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                if is_synthetic {
                    return;
                }
                let pressed = event.state == ElementState::Pressed;
                let confirm_key =
                    matches!(event.logical_key, Key::Named(NamedKey::Enter)) && self.mods.control_key() && self.state.confirm_pending();
                if pressed
                    && matches!(event.logical_key, Key::Named(NamedKey::Enter | NamedKey::Space))
                    && self.state.settings.focus_is_hold()
                    && press_injected()
                {
                    self.reject_injected_confirm();
                    return;
                }
                if confirm_key && pressed && press_injected() {
                    self.reject_injected_confirm();
                    return;
                }
                input::key(&mut self.state, &event.logical_key, event.text.as_deref(), pressed, event.repeat, self.mods);
                self.apply_effects(event_loop);
                self.request_redraw();
            }
            WindowEvent::Ime(ime) => {
                match ime {
                    Ime::Commit(text) => {
                        self.state.line.preedit.clear();
                        input::insert_text(&mut self.state, &text);
                        self.apply_effects(event_loop);
                    }
                    Ime::Preedit(text, _) => {
                        let on_the_line = !input::sheet_takes_text(&self.state);
                        self.state.line.preedit = if on_the_line { text } else { String::new() };
                    }
                    Ime::Enabled | Ime::Disabled => {}
                }
                self.request_redraw();
            }
            WindowEvent::HoveredFile(_) => {
                self.state.drop_hover = true;
                self.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                self.state.drop_hover = false;
                self.request_redraw();
            }
            WindowEvent::DroppedFile(path) => {
                self.state.drop_hover = false;
                let now = self.state.now;
                let quoted = format!("\"{}\" ", path.display());
                self.state.line.focused = true;
                self.state.line.insert(&quoted, now);
                self.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                // shown, but Windows refused it the focus: the first paint tells
                self.adopt_outside_show();
                if self.minimized || self.occluded || !self.hud_visible {
                    return;
                }
                self.drain_events();
                self.render();
                self.apply_effects(event_loop);
            }
            _ => {}
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        if let Err(err) = self.open_window(event_loop) {
            self.failure = Some(err);
            event_loop.exit();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            // the same way out as the orb's Quit, so the cursor comes back
            UserEvent::Quit => self.quit(event_loop),
            UserEvent::Show => self.summon(),
            UserEvent::Wake => {
                if self.drain_events() {
                    self.request_redraw();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        if self.wakefx.as_ref().is_some_and(|fx| fx.owns(window_id)) {
            // click-through and never focused: the sequence draws on its own clock
            return;
        }
        if let Some(orb) = self.orb.as_mut() {
            if orb.window_id() == window_id {
                if let Some(action) = orb.window_event(&event) {
                    self.handle_orb_action(action, event_loop);
                }
                if matches!(event, WindowEvent::RedrawRequested) {
                    let hud_drawing = self.hud_visible && !self.minimized && !self.occluded;
                    self.render_orb(hud_drawing);
                }
                return;
            }
        }
        self.hud_window_event(event_loop, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let received = self.drain_events();
        self.recover_gpu(event_loop);
        self.follow_system(event_loop);
        self.state.sync_gate(self.gate.mode());
        self.state.autopilot = self.gate.autopilot();
        self.apply_effects(event_loop);
        self.poll_battery();
        self.sync_orb_visibility();
        self.sync_access(event_loop, Instant::now());
        if self.cursors_dirty {
            self.refresh_cursors(event_loop);
        }
        let now = Instant::now();
        let mut next = now + BACKGROUND_TICK;
        let max_fps = self.config.general.max_fps;
        let hud_drawing = self.gfx.is_some() && self.hud_visible && !self.minimized && !self.occluded;
        if hud_drawing {
            let full = self.state.needs_full_rate();
            let interval = frame_interval(full, self.state.focused, self.state.motion, max_fps, self.config.hud.idle_fps);
            let due = self.last_frame.map(|t| t + interval).unwrap_or(now);
            if received || due <= now {
                self.request_redraw();
                next = next.min(now + interval);
            } else {
                next = next.min(due);
            }
        }
        if self.orb.as_ref().is_some_and(OrbOverlay::is_visible) {
            // full rate while the orb or KRATOS is doing something; idle breathing at idle_fps
            let full =
                self.state.needs_full_rate() || self.state.voice_active || self.orb.as_ref().is_some_and(OrbOverlay::wants_full_rate);
            let interval = frame_interval(full, false, self.state.motion, max_fps, self.config.hud.idle_fps);
            let due = self.last_orb_frame.map(|t| t + interval).unwrap_or(now);
            if due <= now {
                self.render_orb(hud_drawing);
                self.apply_effects(event_loop);
                next = next.min(now + interval);
            } else {
                next = next.min(due);
            }
        }
        if let Some(due) = self.drive_wake(event_loop, max_fps) {
            next = next.min(due);
        }
        self.sync_ghost(event_loop);
        if let Some(g) = self.ghost.as_mut() {
            if g.wants_monitors() {
                g.set_monitors(ghost_monitors(event_loop));
            }
            g.set_accent(self.orb_color);
            if let Some(due) = g.tick(now) {
                next = next.min(due);
            }
        }
        if let Some(m) = self.marks.as_mut() {
            if m.wants_monitors() {
                m.set_monitors(ghost_monitors(event_loop));
            }
            m.set_accent(self.orb_color);
            if let Some(due) = m.tick(now) {
                next = next.min(due);
            }
        }
        if let Some(due) = self.tick_moments(event_loop, now) {
            next = next.min(due);
        }
        if !hud_drawing && !self.orb.as_ref().is_some_and(OrbOverlay::is_visible) {
            // nothing visible: keep draining events and mirroring the gate cheaply
            self.state.tick(self.now(), &AudioFrame::SILENT);
            self.apply_effects(event_loop);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // unregisters the ghost presenter (no engine thread waits on it any more)
        self.ghost = None;
        self.marks = None;
        self.wakefx = None;
        self.moments.hide_all();
        self.send(HudCommand::Quit);
        self.bus.set_waker(Arc::new(|| {}));
    }
}

/// Monitors for the ghost cursor (physical rects + DPI scale).
fn ghost_monitors(event_loop: &ActiveEventLoop) -> Vec<ghost::Monitor> {
    event_loop
        .available_monitors()
        .map(|m| {
            let p = m.position();
            let s = m.size();
            ghost::Monitor { rect: [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32], scale: m.scale_factor() as f32 }
        })
        .collect()
}

/// Whether anything may move: `[general].animations`, the owner's "Reduce motion"
/// switch and Windows' "Animation effects" all have a veto.
fn motion_allowed(config: &KratosConfig, state: &HudState, windows_animations: Option<bool>) -> bool {
    !wakefx::reduced_motion(state.settings.snapshot.wake.reduce_motion, windows_animations, config.general.animations)
}

/// Listen for the registered messages other processes post to our window (class
/// "KratosHud"): the installer closes KRATOS gracefully with `KRATOS.Quit`, a second
/// launch brings it back with `KRATOS.Show`.
#[cfg(target_os = "windows")]
fn listen_for_requests(
    builder: &mut winit::event_loop::EventLoopBuilder<UserEvent>,
    proxy: Arc<std::sync::OnceLock<winit::event_loop::EventLoopProxy<UserEvent>>>,
) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, MSG};
    use winit::platform::windows::EventLoopBuilderExtWindows as _;
    let register = |name: &str| {
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
        unsafe { RegisterWindowMessageW(name.as_ptr()) }
    };
    let (quit, show) = (register(crate::platform::QUIT_MESSAGE), register(crate::platform::SHOW_MESSAGE));
    builder.with_msg_hook(move |msg| {
        // SAFETY: winit passes a pointer to the MSG it has just retrieved.
        let message = unsafe { (*msg.cast::<MSG>()).message };
        let request = match message {
            0 => None,
            m if m == quit => Some(UserEvent::Quit),
            m if m == show => Some(UserEvent::Show),
            _ => None,
        };
        let asked = request.is_some();
        if let (Some(request), Some(proxy)) = (request, proxy.get()) {
            let _ = proxy.send_event(request);
        }
        asked
    });
}

/// Open the HUD window and block until it closes. Sends [`HudCommand::Quit`] on exit.
pub fn run(link: HudLink) -> anyhow::Result<()> {
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    let quit_proxy = Arc::new(std::sync::OnceLock::new());
    #[cfg(target_os = "windows")]
    listen_for_requests(&mut builder, quit_proxy.clone());
    let event_loop = builder.build().context("cannot start the window event loop")?;
    let _ = quit_proxy.set(event_loop.create_proxy());
    // raw device events are not used here; the safety hooks read them to notice when Windows
    // has dropped them, and a process can only listen in one place
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);
    crate::platform::watch_safety_hooks();
    let proxy = Mutex::new(event_loop.create_proxy());
    link.bus.set_waker(Arc::new(move || {
        if let Ok(proxy) = proxy.lock() {
            let _ = proxy.send_event(UserEvent::Wake);
        }
    }));
    let mut app = App::new(link);
    let result = event_loop.run_app(&mut app);
    app.send(HudCommand::Quit);
    if let Some(err) = app.failure.take() {
        return Err(err);
    }
    result.context("the HUD event loop failed")
}

/// How an offscreen snapshot is presented.
#[derive(Clone, Debug, Default)]
pub struct SnapshotStyle {
    /// Render with a transparent window and composite over a neutral procedural wallpaper.
    pub transparent_preview: bool,
    /// Render the sealed "SYSTEM LOCKED" vault instead of the awake HUD.
    pub locked: bool,
    /// Override `[general].theme`.
    pub theme: Option<String>,
    /// Boot sealed, then wake and capture this many seconds into the unlock sequence.
    pub unlock_after: Option<f32>,
    /// Capture with the SETTINGS panel open.
    pub settings: bool,
    /// Open Settings on one section: general, voice, brain, accounts, connectors,
    /// memory, routines, phone, privacy, appearance or about.
    pub sheet: Option<String>,
}

/// Render one frame offscreen (software adapters work) to a PNG with an explicit config
/// and presentation (`kratos snapshot`). Every value drawn comes from
/// live sources (`live::LiveSnapshot`: telemetry, Cerebro, config, clock); animations are
/// settled by simulated time.
pub fn snapshot_with(
    out: &Path,
    width: u32,
    height: u32,
    mode: AssistantMode,
    cfg: &KratosConfig,
    config_path: &Path,
    style: &SnapshotStyle,
) -> anyhow::Result<()> {
    let width = width.clamp(320, 7680);
    let height = height.clamp(240, 4320);
    let (device, queue, adapter) = gpu::headless_device()?;
    tracing::info!(%adapter, "snapshot adapter");
    let live = crate::live::collect(cfg, config_path);
    let orb_srgb = kratos_core::config::parse_hex_color(&cfg.orb.color).unwrap_or(theme::DEFAULT_ORB_SRGB);
    let (theme, _) = Theme::resolve(style.theme.as_deref().unwrap_or(&cfg.general.theme), orb_srgb);
    let mut state = HudState::new(live.info(), theme, cfg.general.animations, AssistantMode::Idle);
    state.configure(Prefs { lock_on_start: style.locked || style.unlock_after.is_some(), ..Prefs::from_config(cfg) });
    state.line.focused = true;
    let mut t = 0.0f64;
    let step = |state: &mut HudState, t: &mut f64, seconds: f64| {
        let n = (seconds * 60.0).round() as usize;
        for _ in 0..n {
            *t += 1.0 / 60.0;
            state.tick(*t, &AudioFrame::SILENT);
        }
    };
    step(&mut state, &mut t, 1.6);
    for event in live.events() {
        state.apply(event);
    }
    if mode != AssistantMode::Idle {
        state.apply(KratosEvent::Mode { mode });
    }
    step(&mut state, &mut t, 2.6);
    if let Some(after) = style.unlock_after {
        // the same wake the runtime sends on Alt+Space / a directive
        state.apply(KratosEvent::Lock { locked: false });
        step(&mut state, &mut t, f64::from(after.clamp(0.0, 5.0)));
    }
    if style.settings {
        state.open_settings();
        step(&mut state, &mut t, 1.2);
    }
    if let Some(name) = style.sheet.as_deref() {
        let Some(section) = settings::Section::from_id(name) else {
            let names: Vec<&str> = settings::Section::ALL.iter().map(|s| s.id()).collect();
            anyhow::bail!("unknown sheet `{name}`; one of {}", names.join(", "));
        };
        state.open_settings();
        state.settings.go(section);
        step(&mut state, &mut t, 1.2);
    }

    render_png(out, width, height, &mut state, cfg.orb.particles, orb_srgb, style.transparent_preview, (device, queue))
}

/// Render `state` offscreen into a PNG (two build passes: the first warms the text caches).
#[allow(clippy::too_many_arguments)]
fn render_png(
    out: &Path,
    width: u32,
    height: u32,
    state: &mut HudState,
    particles: u32,
    orb_srgb: [f32; 3],
    transparent_preview: bool,
    (device, queue): (wgpu::Device, wgpu::Queue),
) -> anyhow::Result<()> {
    let scale = snapshot_scale(width, height);
    render_scaled(out, width, height, state, particles, orb_srgb, transparent_preview, (device, queue, scale))
}

/// [`render_png`] at an explicit display scale (1.5 = 150 %).
#[allow(clippy::too_many_arguments)]
fn render_scaled(
    out: &Path,
    width: u32,
    height: u32,
    state: &mut HudState,
    particles: u32,
    orb_srgb: [f32; 3],
    transparent_preview: bool,
    (device, queue, scale): (wgpu::Device, wgpu::Queue, f32),
) -> anyhow::Result<()> {
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kratos-hud-snapshot"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut renderer = Renderer::new(&device, format, width, height, particles);
    let mut text = TextRenderer::new(&device, &queue, format, 1);
    let mut layout = Layout::compute(width as f32, height as f32, scale);
    layout.detail.density = state.density();
    renderer.set_wing_size(&device, layout.wings[0].tex);
    let clock = ClockText::now();
    let mut cache = TextCache::default();
    let mut frame = FrameData::new();
    let mut build_out = BuildOutput::default();
    let look = Look { transparent: transparent_preview, encode_srgb: false, orb_srgb, frame_index: 1, dt: 1.0 / 60.0 };
    // Two passes: the first lays out text and warms the caches; the second is the frame we keep.
    let mut passes = 2;
    let fonts_by = Instant::now() + Duration::from_secs(5);
    while passes > 0 {
        text.clear();
        ui::build(state, &layout, &mut text, &mut cache, &mut frame, &clock, &look, &mut build_out);
        state.take_effects();
        passes -= 1;
        // a picture has no next frame: wait for the font of a script like Devanagari
        if text.fonts_loading() && Instant::now() < fonts_by {
            std::thread::sleep(Duration::from_millis(20));
            cache = TextCache::default();
            passes = 2;
        }
    }
    renderer.render(&device, &queue, &view, &frame, &mut text);
    let mut pixels = gpu::read_rgba(&device, &queue, &texture, width, height)?;
    if transparent_preview {
        compose_over_wallpaper(&mut pixels, width, height);
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    image::save_buffer(out, &pixels, width, height, image::ColorType::Rgba8).with_context(|| format!("writing {}", out.display()))?;
    Ok(())
}

/// Composite a premultiplied RGBA frame over a neutral procedural desktop wallpaper
/// (soft gradient with blurred light shapes), as DWM would over a real desktop.
pub fn compose_over_wallpaper(pixels: &mut [u8], width: u32, height: u32) {
    let (w, h) = (width as f32, height as f32);
    for y in 0..height {
        for x in 0..width {
            let (u, v) = (x as f32 / w, y as f32 / h);
            let blob = |cx: f32, cy: f32, r: f32| (-((u - cx).powi(2) + (v - cy).powi(2) * 0.6) / (r * r)).exp();
            let base = [0.20 + 0.10 * v, 0.24 + 0.08 * u, 0.30 + 0.06 * (1.0 - v)];
            let b1 = blob(0.22, 0.30, 0.25);
            let b2 = blob(0.78, 0.72, 0.30);
            let wall = [
                (base[0] + 0.35 * b1 + 0.10 * b2).min(1.0),
                (base[1] + 0.25 * b1 + 0.22 * b2).min(1.0),
                (base[2] + 0.18 * b1 + 0.38 * b2).min(1.0),
            ];
            let i = ((y * width + x) * 4) as usize;
            let a = f32::from(pixels[i + 3]) / 255.0;
            for c in 0..3 {
                let hud = f32::from(pixels[i + c]) / 255.0;
                pixels[i + c] = ((hud + wall[c] * (1.0 - a)).min(1.0) * 255.0).round() as u8;
            }
            pixels[i + 3] = 255;
        }
    }
}

/// The native handle of a window (`None` off Windows).
fn window_handle(window: &Window) -> Option<isize> {
    #[cfg(target_os = "windows")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
            _ => None,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        None
    }
}

/// Apply the DWM composition of the frameless HUD (backdrop, dark mode, corners).
fn apply_backdrop(window: &Window, backdrop: &str, transparent: bool) {
    #[cfg(target_os = "windows")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                let (kind, known) = crate::platform::Backdrop::parse(backdrop);
                if !known {
                    tracing::warn!(%backdrop, "unknown [hud].backdrop (acrylic, mica, tabbed, none); using acrylic");
                }
                let report = crate::platform::apply_window_backdrop(win32.hwnd.get(), kind, transparent);
                tracing::info!(?report, transparent, "HUD window composition");
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, backdrop, transparent);
    }
}

/// Keep the HUD out of screenshots and recordings (`WDA_EXCLUDEFROMCAPTURE`).
fn exclude_from_capture(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                if !crate::platform::exclude_window_from_capture(win32.hwnd.get()) {
                    tracing::warn!("could not exclude the HUD from screen capture");
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}

/// Whether the press being handled came from `SendInput` rather than a physical device:
/// the platform's low-level hooks record the latest press, and on Windows the message
/// source of the event being dispatched is checked as well.
fn press_injected() -> bool {
    crate::platform::last_press_injected() || message_injected()
}

/// Whether the input message being dispatched was synthesized (`SendInput`).
/// Must be called while handling the event.
fn message_injected() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Input::{GetCurrentInputMessageSource, IMO_INJECTED, INPUT_MESSAGE_SOURCE};
        let mut source = INPUT_MESSAGE_SOURCE { deviceType: 0, originId: 0 };
        // SAFETY: a plain out-parameter call on the UI thread; `source` outlives the call.
        let ok = unsafe { GetCurrentInputMessageSource(&mut source) };
        ok != 0 && source.originId == IMO_INJECTED
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

fn clipboard_get() -> Option<String> {
    use kratos_actions::PlatformHooks;
    let hooks = crate::platform::NativeHooks::new();
    hooks
        .system_control("clipboard", &serde_json::json!({ "op": "get" }))
        .ok()
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_string))
        .filter(|t| !t.is_empty())
}

fn clipboard_set(text: &str) -> bool {
    use kratos_actions::PlatformHooks;
    let hooks = crate::platform::NativeHooks::new();
    hooks.system_control("clipboard", &serde_json::json!({ "op": "set", "text": text })).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_uses_max_fps_while_visible_and_idle_fps_when_settled_in_the_background() {
        assert_eq!(frame_interval(true, false, true, 120, 30), Duration::from_secs_f64(1.0 / 120.0));
        assert_eq!(frame_interval(false, true, true, 144, 30), Duration::from_secs_f64(1.0 / 144.0), "focused: the core keeps breathing");
        assert_eq!(frame_interval(false, false, true, 144, 30), Duration::from_secs_f64(1.0 / 30.0));
        assert_eq!(frame_interval(false, true, false, 144, 30), Duration::from_secs(1), "reduced motion: only the clock ticks");
        assert_eq!(frame_interval(true, true, true, 0, 30), Duration::from_secs(1), "fps clamps to at least 1");
        assert_eq!(frame_interval(true, true, true, 1000, 30), Duration::from_secs_f64(1.0 / 240.0));
    }

    #[test]
    fn frameless_resize_edges() {
        let (w, h, b) = (1600.0, 900.0, 6.0);
        assert_eq!(resize_direction(2.0, 2.0, w, h, b), Some(ResizeDirection::NorthWest));
        assert_eq!(resize_direction(1598.0, 898.0, w, h, b), Some(ResizeDirection::SouthEast));
        assert_eq!(resize_direction(800.0, 2.0, w, h, b), Some(ResizeDirection::North));
        assert_eq!(resize_direction(1597.0, 450.0, w, h, b), Some(ResizeDirection::East));
        assert_eq!(resize_direction(800.0, 450.0, w, h, b), None, "the middle drags the window instead");
    }

    #[test]
    fn initial_size_fits_the_monitor() {
        assert_eq!(initial_size(1600, 900, None), (1600.0, 900.0));
        let (w, h) = initial_size(1600, 900, Some((1536.0, 864.0)));
        assert!(w <= 1536.0 * 0.94 + 0.01 && h <= 864.0 * 0.94 + 0.01, "{w}×{h}");
        assert_eq!(initial_size(100, 100, Some((4000.0, 3000.0))), (MIN_WIDTH, MIN_HEIGHT));
    }

    /// Every common screen at every Windows scaling step: the window and its whole
    /// command bar lie beside the taskbar.
    #[test]
    fn the_command_bar_is_on_screen_at_every_scaling() {
        for (w, h) in [(1366, 768), (1920, 1080), (2560, 1440), (3840, 2160)] {
            for percent in [100, 125, 150, 175, 200, 250, 300] {
                let s = f64::from(percent) / 100.0;
                let work = [0, 0, w, h - (48.0 * s) as i32];
                let room = (f64::from(work[2]) / s, f64::from(work[3]) / s);
                let (lw, lh) = initial_size(1600, 900, Some(room));
                let size = [(lw * s).round() as i32, (lh * s).round() as i32];
                let at = centred(size, work);
                let case = format!("{w}x{h} at {percent} %");
                assert!(at[0] >= 0 && at[1] >= 0 && at[0] + size[0] <= work[2] && at[1] + size[1] <= work[3], "{case}: {at:?} {size:?}");
                let (min_w, min_h) = min_size(Some(room));
                assert!(min_w <= lw && min_h <= lh, "{case}: the minimum must not push the window out again");
                let bar = Layout::compute(size[0] as f32, size[1] as f32, s as f32).capsule;
                assert!(bar.y >= 0.0 && at[1] as f32 + bar.y + bar.h <= work[3] as f32, "{case}: bar {bar:?}");
                assert!(bar.x >= 0.0 && bar.x + bar.w <= size[0] as f32, "{case}: bar {bar:?}");
            }
        }
    }

    #[test]
    fn a_window_from_a_removed_or_rescaled_monitor_comes_back_whole() {
        let work = [0, 0, 1920, 1032];
        assert_eq!(fit_into([100, 80, 1200, 800], work), [100, 80, 1200, 800], "already fine: untouched");
        assert_eq!(fit_into([2500, 300, 1200, 800], work), [720, 232, 1200, 800]);
        assert_eq!(fit_into([-3000, -50, 2400, 1300], work), [0, 0, 1920, 1032], "too large: shrunk to the room");
        assert_eq!(centred([1000, 600], [1920, 0, 3840, 1040]), [2380, 220]);
    }

    #[test]
    fn any_of_the_three_switches_stops_the_motion() {
        let mut cfg = KratosConfig::default();
        let mut state = HudState::new(Default::default(), Theme::ion(), true, AssistantMode::Idle);
        assert!(motion_allowed(&cfg, &state, Some(true)) && motion_allowed(&cfg, &state, None));
        assert!(!motion_allowed(&cfg, &state, Some(false)), "Windows' animation effects are off");
        state.settings.snapshot.wake.reduce_motion = true;
        assert!(!motion_allowed(&cfg, &state, Some(true)), "the switch in the settings");
        state.settings.snapshot.wake.reduce_motion = false;
        cfg.general.animations = false;
        assert!(!motion_allowed(&cfg, &state, Some(true)));
        // and the switch reaches the frame clock
        state.motion = false;
        for i in 1..60 {
            state.tick(f64::from(i) / 60.0, &AudioFrame::SILENT);
        }
        assert_eq!(frame_interval(state.needs_full_rate(), true, state.motion, 144, 30), Duration::from_secs(1));
    }

    #[test]
    fn snapshot_scale_tracks_resolution() {
        assert_eq!(snapshot_scale(1600, 900), 1.0);
        assert_eq!(snapshot_scale(3200, 1800), 2.0);
        assert_eq!(snapshot_scale(320, 240), 0.75);
    }

    #[test]
    fn hud_window_minimum_matches_contract() {
        assert_eq!((MIN_WIDTH, MIN_HEIGHT), (960.0, 600.0));
    }

    #[test]
    fn wallpaper_composite_is_opaque_and_keeps_the_hud() {
        let mut px = vec![0u8; 4 * 4 * 4];
        px[0..4].copy_from_slice(&[255, 64, 32, 255]);
        compose_over_wallpaper(&mut px, 4, 4);
        assert_eq!(&px[0..4], &[255, 64, 32, 255], "opaque HUD pixels are untouched");
        assert!(px.chunks(4).all(|p| p[3] == 255));
        assert!(px[4..8].iter().take(3).any(|&c| c > 30), "transparent pixels show the wallpaper");
    }

    /// Visual QA of the radial safety gate (a clearly labelled fixture confirmation, test only):
    /// `cargo test -p kratos-app hud::tests::render_safety_gate_check -- --ignored`.
    #[test]
    #[ignore = "needs a GPU or software adapter (lavapipe/WARP)"]
    fn render_safety_gate_check() {
        let cfg = KratosConfig::default();
        let (device, queue, _) = gpu::headless_device().expect("adapter");
        let orb = kratos_core::config::parse_hex_color(&cfg.orb.color).unwrap_or(theme::DEFAULT_ORB_SRGB);
        let info = crate::link::HudInfo { version: env!("CARGO_PKG_VERSION").into(), ..Default::default() };
        let mut state = HudState::new(info, Theme::from_orb(orb), true, AssistantMode::Executing);
        state.configure(Prefs { lock_on_start: false, ..Prefs::from_config(&cfg) });
        let mut t = 0.0;
        for _ in 0..90 {
            t += 1.0 / 60.0;
            state.tick(t, &AudioFrame::SILENT);
        }
        state.apply(KratosEvent::Confirm {
            pending: Some(kratos_core::ConfirmView {
                id: "qa-render-check".into(),
                summary: "QA render check · hold-to-authorize gate layout (test fixture, no action attached)".into(),
                reason: "Render check fixture".into(),
            }),
        });
        for _ in 0..60 {
            t += 1.0 / 60.0;
            state.tick(t, &AudioFrame::SILENT);
        }
        if let Some(card) = state.confirm.as_mut() {
            card.hold = 0.45;
        }
        let path = snap_dir().join("hud-gate-check.png");
        render_png(&path, 1600, 900, &mut state, cfg.orb.particles, orb, false, (device, queue)).expect("render");
        assert!(std::fs::metadata(&path).map(|m| m.len() > 10_000).unwrap_or(false));
    }

    /// Visual QA of the kinetic user caption mid-animation (labelled fixture words, test only).
    #[test]
    #[ignore = "needs a GPU or software adapter (lavapipe/WARP)"]
    fn render_kinetic_caption_check() {
        let cfg = KratosConfig::default();
        let (device, queue, _) = gpu::headless_device().expect("adapter");
        let orb = kratos_core::config::parse_hex_color(&cfg.orb.color).unwrap_or(theme::DEFAULT_ORB_SRGB);
        let info = crate::link::HudInfo { version: env!("CARGO_PKG_VERSION").into(), ..Default::default() };
        let mut state = HudState::new(info, Theme::from_orb(orb), true, AssistantMode::Listening);
        state.configure(Prefs { lock_on_start: false, ..Prefs::from_config(&cfg) });
        let mut t = 0.0;
        let mut run = |state: &mut HudState, secs: f64| {
            for _ in 0..(secs * 60.0) as usize {
                t += 1.0 / 60.0;
                state.tick(t, &AudioFrame::SILENT);
            }
        };
        run(&mut state, 1.5);
        state.apply(KratosEvent::Caption { who: kratos_core::Speaker::User, text: "kinetic caption render check".into(), partial: true });
        run(&mut state, 0.24);
        let path = snap_dir().join("hud-kinetic-check.png");
        render_png(&path, 1600, 900, &mut state, cfg.orb.particles, orb, false, (device, queue)).expect("render");
        assert!(std::fs::metadata(&path).map(|m| m.len() > 10_000).unwrap_or(false));
    }

    fn snap_dir() -> std::path::PathBuf {
        std::env::var_os("KRATOS_HUD_SNAPSHOT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("kratos-hud"))
    }

    /// Renders every mode, the sealed vault, a fixed preset and a transparent preview on
    /// whatever adapter exists: `cargo test -p kratos-app hud::tests::render_snapshots -- --ignored`.
    #[test]
    #[ignore = "needs a GPU or software adapter (lavapipe/WARP)"]
    fn render_snapshots() {
        let dir = snap_dir();
        let cfg = KratosConfig::default();
        let config_path = dir.join("kratos.toml");
        let plain = SnapshotStyle::default();
        let cases: Vec<(&str, AssistantMode, SnapshotStyle)> = vec![
            ("locked", AssistantMode::Idle, SnapshotStyle { locked: true, ..Default::default() }),
            ("unlock", AssistantMode::Idle, SnapshotStyle { unlock_after: Some(0.42), ..Default::default() }),
            ("idle", AssistantMode::Idle, plain.clone()),
            ("listening", AssistantMode::Listening, plain.clone()),
            ("thinking", AssistantMode::Thinking, plain.clone()),
            ("executing", AssistantMode::Executing, plain.clone()),
            ("speaking", AssistantMode::Speaking, plain.clone()),
            ("halted", AssistantMode::Halted, plain.clone()),
            ("ion-idle", AssistantMode::Idle, SnapshotStyle { theme: Some("ion".into()), ..Default::default() }),
            ("transparent-idle", AssistantMode::Idle, SnapshotStyle { transparent_preview: true, ..Default::default() }),
            ("settings", AssistantMode::Idle, SnapshotStyle { settings: true, ..Default::default() }),
        ];
        for (name, mode, style) in cases {
            let path = dir.join(format!("hud-{name}.png"));
            snapshot_with(&path, 1600, 900, mode, &cfg, &config_path, &style).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(std::fs::metadata(&path).map(|m| m.len() > 10_000).unwrap_or(false), "{name} snapshot is empty");
        }
    }

    /// Settings with fixture data, for review: `KRATOS_HUD_SNAPSHOT_DIR=... cargo
    /// test -p kratos-app render_settings -- --ignored`.
    #[test]
    #[ignore = "needs a GPU or software adapter (lavapipe/WARP)"]
    fn render_settings() {
        use kratos_core::voicelock::{EnrollPhase, VoiceLockView};
        use settings::rows::{id, Target};
        use settings::{tests as fx, Section, SettingsHit, SettingsPanel};
        type Then = fn(&mut HudState);
        let dir = snap_dir();
        let violet = "#A66BFF";
        let orb = kratos_core::config::parse_hex_color(violet).unwrap_or(theme::DEFAULT_ORB_SRGB);
        let particles = KratosConfig::default().orb.particles;
        let settle = |state: &mut HudState, from: u32| {
            for i in from..from + 90 {
                state.tick(f64::from(i) / 60.0, &AudioFrame::SILENT);
            }
        };
        let shot = |name: &str, size: (u32, u32, f32), mut panel: SettingsPanel, section: Section, more: bool, then: Then| {
            let (device, queue, _) = gpu::headless_device().expect("adapter");
            let (theme, _) = Theme::resolve("", orb);
            let mut state = HudState::new(crate::link::HudInfo::default(), theme, true, AssistantMode::Idle);
            panel.more = [more; 11];
            panel.open = false;
            panel.snapshot.values.insert("orb.color".into(), kratos_core::settings::SettingValue::text(violet));
            state.settings = panel;
            settle(&mut state, 0);
            state.open_settings();
            state.settings.go(section);
            settle(&mut state, 90);
            // one frame to learn the geometry, then the scenario
            let path = dir.join(format!("{name}.png"));
            then(&mut state);
            render_scaled(&path, size.0, size.1, &mut state, particles, orb, false, (device, queue, size.2))
                .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        };
        let none: Then = |_| {};
        let normal = (1600, 900, 1.0);
        let small = (1280, 720, 1.0);
        let big = (2560, 1440, 1.0);
        for section in Section::ALL {
            shot(&format!("settings-{}", section.id()), normal, fx::typical(), section, false, none);
        }
        for section in [Section::Brain, Section::Accounts, Section::Connectors, Section::Memory, Section::Routines, Section::Phone] {
            shot(&format!("empty-{}", section.id()), normal, fx::empty(), section, false, none);
        }
        for section in [Section::General, Section::Voice, Section::Connectors] {
            shot(&format!("720-{}", section.id()), small, fx::typical(), section, false, none);
            shot(&format!("stress-{}", section.id()), small, fx::stressed(), section, true, none);
        }
        for section in [Section::Voice, Section::Privacy, Section::Appearance] {
            shot(&format!("1440-{}", section.id()), big, fx::typical(), section, true, none);
        }
        shot("150-voice", (1920, 1080, 1.5), fx::typical(), Section::Voice, false, none);
        shot("200-general", (2560, 1440, 2.0), fx::typical(), Section::General, false, none);
        shot("search", normal, fx::typical(), Section::General, false, |s| s.settings.insert("key"));
        shot("search-none", normal, fx::typical(), Section::General, false, |s| s.settings.insert("zzzz"));
        let mut mute = fx::typical();
        mute.snapshot.input_devices.clear();
        shot("no-microphone", normal, mute, Section::Voice, false, none);
        shot("error", normal, fx::typical(), Section::Brain, true, |s| {
            s.settings.snapshot.values.insert("brain.local_model".into(), kratos_core::settings::SettingValue::Bool(true));
            s.settings.start_edit(id("brain.ollama_url"), Target::Key("brain.ollama_url"));
            if let Some(edit) = s.settings.edit.as_mut() {
                edit.text = "localhost".into();
            }
            s.settings.commit();
            s.settings.jump(Section::Brain, id("brain.ollama_url"));
        });
        shot("focus-ring", normal, fx::typical(), Section::General, false, |s| {
            s.settings.focus = Some((id("general.startup_briefing"), 0));
        });
        shot("key-capture", normal, fx::typical(), Section::General, false, |s| {
            s.settings.start_edit(id("general.hotkey"), Target::Hotkey("general.hotkey"));
        });
        shot("hold", normal, fx::typical(), Section::Phone, false, |s| {
            let now = s.now;
            s.settings.press(SettingsHit::Row(id("phone.a"), 0), 0.0, now);
            s.now = now + 0.6;
        });
        shot("instructions", normal, fx::typical(), Section::Brain, false, |s| {
            let row = id(kratos_core::settings::INSTRUCTIONS_KEY);
            s.settings.start_edit(row, Target::Instructions);
            for n in 1..=14 {
                s.settings.insert(&format!("Rule {n}: keep answers short.\n"));
            }
        });
        let mut hindi = fx::typical();
        if let Some(m) = hindi.memory.as_mut() {
            m.items[0].content = "\u{938}\u{941}\u{92c}\u{939} \u{91b}\u{94b}\u{91f}\u{947} \u{91c}\u{935}\u{93e}\u{92c} \u{92a}\u{938}\u{902}\u{926} \u{939}\u{948}\u{902}".into();
        }
        let mut pairing = fx::empty();
        if let Some(view) = pairing.phone.as_mut() {
            view.pairing = Some(fx::code(290));
        }
        shot("pairing", normal, pairing, Section::Phone, false, none);
        for (name, phase) in
            [("enroll-ready", EnrollPhase::Ready), ("enroll-recording", EnrollPhase::Recording), ("enroll-done", EnrollPhase::Done)]
        {
            let mut enrolling = fx::typical();
            enrolling.enroll.begin();
            enrolling.apply_voice_lock(VoiceLockView::at(phase, 2, "", true));
            shot(name, normal, enrolling, Section::Voice, false, none);
        }
        shot("devanagari", normal, hindi, Section::Memory, false, none);
        // the far end of the long sections, where the More rows are
        for section in [Section::General, Section::Voice, Section::Routines, Section::Appearance, Section::Accounts] {
            shot(&format!("end-{}", section.id()), normal, fx::typical(), section, true, |s| {
                s.settings.scroll.set(f32::MAX);
                s.settings.scroll_to.set(f32::MAX);
            });
        }
    }
}
