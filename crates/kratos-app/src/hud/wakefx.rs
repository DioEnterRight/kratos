//! The wake sequence: ~1.6 s of full-screen energy when KRATOS wakes up
//! (wake word, Start-with-Windows launch, summon from hidden).
//!
//! Timeline ([`Timeline`]): energy filaments and particle streams sweep in
//! from every screen edge (0–0.62 s), a scanning ring and grid pulse ride
//! outward (0.22–0.82 s), a chromatic shock ring breaks (0.62–1.02 s), the
//! energy collapses into one bright orb at the centre (0.82–1.12 s), and the
//! orb flies on a spring arc with a motion trail ([`Flight`]) to the orb
//! overlay's corner (1.12–1.6 s), where the overlay flashes as it lands.
//! "Reduce motion" (or Windows' animation effects off) plays a 0.6 s glow
//! that fades straight into the orb instead.
//!
//! Windows ([`WakeOverlay`]): one transparent, topmost, click-through,
//! never-activated, capture-excluded window per monitor, each with exactly one
//! presenter — the HUD's own device when it composes alpha, else a private
//! DX12 device presenting through DirectComposition (`WS_EX_NOREDIRECTIONBITMAP`
//! from creation, the same rule as the orb). Without an alpha-capable presenter
//! the sequence is skipped and only the orb flashes: an opaque full-screen
//! window would black out the desktop. Particle streams scale with the GPU
//! ([`particle_budget`]).
//!
//! Everything above the GPU code is pure and unit-tested on every OS; the
//! shader (`shaders/wake.wgsl`) is validated with naga.

use super::orb::{native_handle, OrbGpu, Presenter};
use anyhow::{anyhow, Context};
use std::sync::Arc;
use std::time::Instant;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId, WindowLevel};

pub const WAKE_WGSL: &str = include_str!("shaders/wake.wgsl");
/// Full sequence length (s).
pub const DURATION: f32 = 1.6;
/// Reduced-motion length (s).
pub const REDUCED_DURATION: f32 = 0.6;
/// The landing flash outlives the flight by this much (s).
const LANDING_TAIL: f32 = 0.15;
/// Window class of the overlay windows.
#[cfg(target_os = "windows")]
const WINDOW_CLASS: &str = "KratosWakeFx";
/// Summons closer together than this replay nothing.
pub const MIN_GAP_SECS: f32 = 6.0;

// ---------------------------------------------------------------------------
// Easing
// ---------------------------------------------------------------------------

pub fn clamp01(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// 0..1 progress of `t` through `[a, b]`.
pub fn window(t: f32, a: f32, b: f32) -> f32 {
    if b <= a {
        return if t >= b { 1.0 } else { 0.0 };
    }
    clamp01((t - a) / (b - a))
}

pub fn ease_out_cubic(x: f32) -> f32 {
    let u = 1.0 - clamp01(x);
    1.0 - u * u * u
}

pub fn ease_in_out_cubic(x: f32) -> f32 {
    let x = clamp01(x);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        let u = -2.0 * x + 2.0;
        1.0 - u * u * u / 2.0
    }
}

pub fn ease_in_quad(x: f32) -> f32 {
    let x = clamp01(x);
    x * x
}

/// An underdamped spring from 0 to exactly 1 at `x = 1` (small overshoot, settles).
pub fn spring(x: f32) -> f32 {
    let x = clamp01(x);
    if x >= 1.0 {
        return 1.0;
    }
    let raw = |x: f32| 1.0 - (-6.0 * x).exp() * (9.5 * x).cos();
    // normalise so the curve ends at 1 exactly (raw(1) is ~1.0024)
    raw(x) / raw(1.0)
}

// ---------------------------------------------------------------------------
// Timeline
// ---------------------------------------------------------------------------

/// Phase levels at one instant (each 0..1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FxState {
    pub sweep: f32,
    pub scan: f32,
    pub shock: f32,
    pub collapse: f32,
    /// Flight progress along the arc (spring-eased).
    pub flight: f32,
    /// Raw flight time 0..1 (for the trail).
    pub flight_t: f32,
    /// Energy gathered in the orb.
    pub energy: f32,
    /// Overall opacity.
    pub alpha: f32,
    /// The orb landing flash.
    pub flash: f32,
    /// The orb reached its corner (hand-off to the orb overlay).
    pub arrived: bool,
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timeline {
    pub reduced: bool,
}

impl Timeline {
    pub fn duration(self) -> f32 {
        if self.reduced {
            REDUCED_DURATION
        } else {
            DURATION
        }
    }

    pub fn sample(self, t: f32) -> FxState {
        let t = if t.is_finite() { t.max(0.0) } else { 0.0 };
        if self.reduced {
            // a soft glow at the centre that fades as the orb takes over
            let flight_t = window(t, 0.2, REDUCED_DURATION);
            return FxState {
                collapse: ease_out_cubic(window(t, 0.0, 0.2)),
                energy: 1.0,
                flight: ease_in_out_cubic(flight_t),
                flight_t,
                alpha: 1.0 - ease_in_quad(window(t, 0.35, REDUCED_DURATION)),
                flash: 1.0 - window(t, REDUCED_DURATION - 0.05, REDUCED_DURATION + 0.25),
                arrived: t >= REDUCED_DURATION - 0.05,
                done: t >= REDUCED_DURATION,
                ..FxState::default()
            };
        }
        let flight_t = window(t, 1.12, 1.6);
        let land = window(t, 1.52, 1.75);
        FxState {
            sweep: ease_out_cubic(window(t, 0.0, 0.62)),
            scan: window(t, 0.22, 0.82),
            shock: ease_out_cubic(window(t, 0.62, 1.02)),
            collapse: ease_in_out_cubic(window(t, 0.82, 1.12)),
            flight: spring(flight_t),
            flight_t,
            energy: ease_out_cubic(window(t, 0.45, 1.12)),
            alpha: ease_out_cubic(window(t, 0.0, 0.12)) * (1.0 - window(t, 1.6, 1.75)),
            flash: if land > 0.0 { 1.0 - land } else { 0.0 },
            arrived: t >= 1.56,
            done: t >= 1.75,
        }
    }

    /// Wall time the windows stay up (the landing flash fades after the flight).
    pub fn end(self) -> f32 {
        self.duration() + if self.reduced { 0.0 } else { LANDING_TAIL }
    }
}

// ---------------------------------------------------------------------------
// Flight path
// ---------------------------------------------------------------------------

/// The orb's arc from the collapse centre to its corner: a quadratic Bézier
/// bowed upward (a third of the distance), travelled with a spring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flight {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub control: [f32; 2],
}

impl Flight {
    pub fn new(from: [f32; 2], to: [f32; 2]) -> Self {
        let mid = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5];
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        // perpendicular, pointing up the screen (negative y)
        let (mut nx, mut ny) = (-dy / len, dx / len);
        if ny > 0.0 {
            nx = -nx;
            ny = -ny;
        }
        let bow = len / 3.0;
        Self { from, to, control: [mid[0] + nx * bow, mid[1] + ny * bow] }
    }

    /// Position at eased progress `s` (may overshoot 1 slightly with the spring).
    pub fn at(&self, s: f32) -> [f32; 2] {
        let s = if s.is_finite() { s.clamp(-0.2, 1.2) } else { 0.0 };
        let u = 1.0 - s;
        [
            u * u * self.from[0] + 2.0 * u * s * self.control[0] + s * s * self.to[0],
            u * u * self.from[1] + 2.0 * u * s * self.control[1] + s * s * self.to[1],
        ]
    }

    /// `n` trail points behind raw flight time `t` (newest first), spaced 22 ms.
    pub fn trail(&self, t: f32, n: usize) -> Vec<[f32; 2]> {
        let step = 0.022 / (DURATION - 1.12);
        (1..=n).map(|i| self.at(spring((t - step * i as f32).max(0.0)))).collect()
    }
}

// ---------------------------------------------------------------------------
// Monitors
// ---------------------------------------------------------------------------

/// Where the sequence plays.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// One window per monitor `[l, t, r, b]` (virtual px).
    pub windows: Vec<[i32; 4]>,
    /// Collapse centre: the middle of the monitor holding the orb (virtual px).
    pub center: [f32; 2],
    /// Where the orb lands (virtual px).
    pub target: [f32; 2],
    /// Reach of the sweep: the distance from the centre to that monitor's far corner.
    pub reach: f32,
}

fn contains(r: [i32; 4], p: [i32; 2]) -> bool {
    p[0] >= r[0] && p[0] < r[2] && p[1] >= r[1] && p[1] < r[3]
}

/// Plan the windows. `monitors` in virtual px (first = primary when known);
/// `orb` = the orb's centre, `None` = no orb (lands at the primary's top-right).
pub fn placement(monitors: &[[i32; 4]], orb: Option<[i32; 2]>) -> Option<Placement> {
    let windows: Vec<[i32; 4]> = monitors.iter().copied().filter(|r| r[2] > r[0] && r[3] > r[1]).collect();
    let primary = *windows.first()?;
    let home = orb.and_then(|p| windows.iter().copied().find(|r| contains(*r, p))).unwrap_or(primary);
    let center = [(home[0] + home[2]) as f32 * 0.5, (home[1] + home[3]) as f32 * 0.5];
    let target = match orb {
        Some(p) => [p[0] as f32, p[1] as f32],
        None => [home[2] as f32 - 90.0, home[1] as f32 + 90.0],
    };
    let reach = (((home[2] - home[0]) as f32).powi(2) + ((home[3] - home[1]) as f32).powi(2)).sqrt() * 0.5;
    Some(Placement { windows, center, target, reach })
}

/// Particle streams per layer for this GPU (the shader runs three layers).
pub fn particle_budget(kind: wgpu::DeviceType, reduced: bool) -> u32 {
    if reduced {
        return 0;
    }
    match kind {
        wgpu::DeviceType::DiscreteGpu => 48,
        wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::VirtualGpu => 24,
        wgpu::DeviceType::Cpu | wgpu::DeviceType::Other => 10,
    }
}

/// The reduced sequence: asked for, or Windows' animation effects are off, or HUD animations are off.
pub fn reduced_motion(setting: bool, windows_animations: Option<bool>, hud_motion: bool) -> bool {
    setting || windows_animations == Some(false) || !hud_motion
}

// ---------------------------------------------------------------------------
// Uniforms
// ---------------------------------------------------------------------------

/// Mirrors `struct Wake` in `wake.wgsl` field for field.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WakeUniforms {
    pub res: [f32; 4],
    pub origin: [f32; 4],
    pub center: [f32; 4],
    pub orb: [f32; 4],
    pub phase_a: [f32; 4],
    pub phase_b: [f32; 4],
    pub color: [f32; 4],
    pub trail: [[f32; 4]; 4],
}

/// sRGB 0..1 → linear.
fn linear(c: f32) -> f32 {
    let c = clamp01(c);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Everything shared by the monitor windows for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSpec {
    pub state: FxState,
    pub time: f32,
    pub center: [f32; 2],
    pub reach: f32,
    pub orb: [f32; 2],
    pub orb_radius: f32,
    pub trail: [[f32; 2]; 8],
    pub streams: u32,
    pub color: [f32; 3],
    pub scale: f32,
}

impl FrameSpec {
    pub fn new(timeline: Timeline, plan: &Placement, t: f32, color: [f32; 3], orb_radius: f32, streams: u32, scale: f32) -> Self {
        let state = timeline.sample(t);
        let flight = Flight::new(plan.center, plan.target);
        let orb = if state.flight_t > 0.0 { flight.at(state.flight) } else { plan.center };
        let mut trail = [orb; 8];
        if state.flight_t > 0.0 {
            for (slot, p) in trail.iter_mut().zip(flight.trail(state.flight_t, 8)) {
                *slot = p;
            }
        }
        // the orb starts big and white-hot at the centre and shrinks to the overlay's size
        let start_r = (orb_radius * 2.2).max(26.0 * scale);
        let radius = start_r + (orb_radius - start_r) * clamp01(state.flight);
        Self { state, time: t, center: plan.center, reach: plan.reach, orb, orb_radius: radius, trail, streams, color, scale }
    }

    /// Uniforms for the window at `origin` of `size` (px).
    pub fn uniforms(&self, origin: [i32; 2], size: (u32, u32), straight_alpha: bool) -> WakeUniforms {
        let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let s = &self.state;
        let mut trail = [[0.0f32; 4]; 4];
        for (i, pair) in trail.iter_mut().enumerate() {
            let a = self.trail[i * 2];
            let b = self.trail[i * 2 + 1];
            *pair = [a[0], a[1], b[0], b[1]];
        }
        WakeUniforms {
            res: [w, h, 1.0 / w, 1.0 / h],
            origin: [origin[0] as f32, origin[1] as f32, self.scale, self.time],
            center: [self.center[0], self.center[1], self.reach, s.energy],
            orb: [self.orb[0], self.orb[1], self.orb_radius, s.flash],
            phase_a: [s.sweep, s.scan, s.shock, s.collapse],
            phase_b: [clamp01(s.flight_t), s.alpha, self.streams as f32, if straight_alpha { 1.0 } else { 0.0 }],
            color: [linear(self.color[0]), linear(self.color[1]), linear(self.color[2]), 1.0],
            trail,
        }
    }
}

// ---------------------------------------------------------------------------
// Windows and GPU
// ---------------------------------------------------------------------------

/// What the overlay did this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxStatus {
    Running,
    /// The orb just landed: flash the orb overlay now.
    Arrived,
    Done,
}

struct FxWindow {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    origin: [i32; 2],
    straight: bool,
    ubo: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
}

/// The HUD's GPU handles (the shared presenter draws with them).
pub struct HudGpu<'a> {
    pub instance: &'a wgpu::Instance,
    pub adapter: &'a wgpu::Adapter,
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    /// The HUD's swapchain composes per-pixel alpha.
    pub alpha: bool,
}

/// One playing wake sequence (all monitor windows).
pub struct WakeOverlay {
    windows: Vec<FxWindow>,
    gpu: OrbGpu,
    plan: Placement,
    timeline: Timeline,
    started: Instant,
    color: [f32; 3],
    orb_radius: f32,
    streams: u32,
    scale: f32,
    arrived: bool,
}

fn pipeline_for(device: &wgpu::Device, format: wgpu::TextureFormat) -> (wgpu::RenderPipeline, wgpu::Buffer, wgpu::BindGroup) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("kratos-wake"),
        source: wgpu::ShaderSource::Wgsl(crate::hud::frame::wgsl(&["wake.wgsl"], WAKE_WGSL)),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("kratos-wake"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<WakeUniforms>() as u64),
            },
            count: None,
        }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("kratos-wake"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kratos-wake"),
        size: std::mem::size_of::<WakeUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("kratos-wake"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: ubo.as_entire_binding() }],
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("kratos-wake"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    (pipeline, ubo, bind_group)
}

fn pick_format(caps: &wgpu::SurfaceCapabilities) -> Option<wgpu::TextureFormat> {
    caps.formats
        .iter()
        .copied()
        .find(|f| matches!(f, wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb))
        .or_else(|| caps.formats.iter().copied().find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm)))
        .or_else(|| caps.formats.first().copied())
}

impl WakeOverlay {
    /// Open the windows and start playing. `monitors` in virtual px (primary first),
    /// `orb` = the orb's centre and radius (virtual px).
    pub fn start(
        event_loop: &ActiveEventLoop,
        hud: &HudGpu<'_>,
        monitors: &[[i32; 4]],
        orb: Option<([i32; 2], f32)>,
        color: [f32; 3],
        reduced: bool,
    ) -> anyhow::Result<Self> {
        let plan = placement(monitors, orb.map(|o| o.0)).ok_or_else(|| anyhow!("no monitors"))?;
        let windows_host = cfg!(target_os = "windows");
        let presenter = Presenter::plan(windows_host, hud.alpha, false)
            .iter()
            .copied()
            .find(|p| *p != Presenter::Opaque)
            .ok_or_else(|| anyhow!("no transparent presenter here (an opaque full-screen window would hide the desktop)"))?;
        // the device and instance the windows present with
        let (instance, adapter, gpu) = match presenter {
            #[cfg(target_os = "windows")]
            Presenter::Composition => super::orb::composition_device()?,
            _ => (
                hud.instance.clone(),
                hud.adapter.clone(),
                OrbGpu { device: hud.device.clone(), queue: hud.queue.clone(), _instance: None },
            ),
        };
        let style = presenter.window_style(windows_host);
        let streams = particle_budget(adapter.get_info().device_type, reduced);
        let scale = event_loop.primary_monitor().map(|m| m.scale_factor() as f32).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
        let mut windows = Vec::with_capacity(plan.windows.len());
        for rect in &plan.windows {
            #[allow(unused_mut)]
            let mut attrs = Window::default_attributes()
                .with_title("KRATOS wake")
                .with_decorations(false)
                .with_resizable(false)
                .with_visible(false)
                .with_active(false)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_inner_size(PhysicalSize::new((rect[2] - rect[0]) as u32, (rect[3] - rect[1]) as u32))
                .with_position(PhysicalPosition::new(rect[0], rect[1]))
                .with_transparent(style.transparent);
            #[cfg(target_os = "windows")]
            {
                use winit::platform::windows::WindowAttributesExtWindows;
                attrs = attrs
                    .with_skip_taskbar(true)
                    .with_class_name(WINDOW_CLASS)
                    .with_drag_and_drop(false)
                    .with_undecorated_shadow(false)
                    .with_no_redirection_bitmap(style.no_redirection_bitmap);
            }
            let window = Arc::new(event_loop.create_window(attrs).context("cannot open a wake overlay window")?);
            // clicks fall through to whatever is underneath; never focused; never captured
            let _ = window.set_cursor_hittest(false);
            if let Some(hwnd) = native_handle(&window) {
                crate::platform::make_click_through(hwnd);
                crate::platform::exclude_window_from_capture(hwnd);
            }
            // exactly one surface per window, made by the one presenter chosen above
            let surface = instance.create_surface(window.clone()).context("no surface for the wake overlay")?;
            if !adapter.is_surface_supported(&surface) {
                return Err(anyhow!("the GPU cannot present to the wake overlay"));
            }
            let caps = surface.get_capabilities(&adapter);
            let (alpha_mode, mode) = super::orb::OutputMode::choose(&caps.alpha_modes);
            if mode == super::orb::OutputMode::Opaque {
                return Err(anyhow!("this surface cannot compose alpha"));
            }
            let format = pick_format(&caps).ok_or_else(|| anyhow!("no surface format"))?;
            let size = window.inner_size();
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width: size.width.max(1),
                height: size.height.max(1),
                present_mode: wgpu::PresentMode::AutoVsync,
                desired_maximum_frame_latency: 2,
                alpha_mode,
                view_formats: vec![],
                color_space: wgpu::SurfaceColorSpace::Auto,
            };
            surface.configure(&gpu.device, &config);
            let (pipeline, ubo, bind_group) = pipeline_for(&gpu.device, format);
            windows.push(FxWindow {
                window,
                surface,
                config,
                origin: [rect[0], rect[1]],
                straight: mode == super::orb::OutputMode::Straight,
                ubo,
                bind_group,
                pipeline,
            });
        }
        let mut overlay = Self {
            windows,
            gpu,
            plan,
            timeline: Timeline { reduced },
            started: Instant::now(),
            color,
            orb_radius: orb.map(|o| o.1).unwrap_or(40.0 * scale).max(8.0),
            streams,
            scale,
            arrived: false,
        };
        // prime a transparent first frame before showing, so nothing flashes
        overlay.render(0.0);
        for w in &overlay.windows {
            w.window.set_visible(true);
        }
        overlay.started = Instant::now();
        tracing::info!(presenter = presenter.label(), monitors = overlay.windows.len(), streams, reduced, "wake sequence");
        Ok(overlay)
    }

    pub fn owns(&self, id: WindowId) -> bool {
        self.windows.iter().any(|w| w.window.id() == id)
    }

    fn render(&mut self, t: f32) {
        let spec = FrameSpec::new(self.timeline, &self.plan, t, self.color, self.orb_radius, self.streams, self.scale);
        for w in &mut self.windows {
            let frame = match w.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => {
                    w.surface.configure(&self.gpu.device, &w.config);
                    continue;
                }
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => continue,
            };
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
            let u = spec.uniforms(w.origin, (w.config.width, w.config.height), w.straight);
            self.gpu.queue.write_buffer(&w.ubo, 0, bytemuck::bytes_of(&u));
            let mut encoder = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("kratos-wake") });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("kratos-wake"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&w.pipeline);
                pass.set_bind_group(0, &w.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.gpu.queue.submit(Some(encoder.finish()));
            self.gpu.queue.present(frame);
        }
    }

    /// Draw the next frame.
    pub fn frame(&mut self) -> FxStatus {
        let t = self.started.elapsed().as_secs_f32();
        if t >= self.timeline.end() {
            return FxStatus::Done;
        }
        self.render(t);
        if !self.arrived && self.timeline.sample(t).arrived {
            self.arrived = true;
            return FxStatus::Arrived;
        }
        FxStatus::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_curves_are_bounded_and_end_where_they_should() {
        for f in [ease_out_cubic, ease_in_out_cubic, ease_in_quad, spring] {
            assert_eq!(f(0.0), 0.0);
            assert!((f(1.0) - 1.0).abs() < 1e-6);
            assert_eq!(f(f32::NAN), 0.0);
        }
        let peak = (0..=100).map(|i| spring(i as f32 / 100.0)).fold(0.0f32, f32::max);
        assert!(peak > 1.0 && peak < 1.25, "the spring overshoots a little: {peak}");
        assert!(ease_out_cubic(0.5) > 0.5 && ease_in_quad(0.5) < 0.5);
        assert_eq!(window(0.5, 0.0, 1.0), 0.5);
        assert_eq!(window(2.0, 0.0, 1.0), 1.0);
        assert_eq!(window(1.0, 1.0, 1.0), 1.0);
    }

    #[test]
    fn timeline_runs_sweep_scan_shock_collapse_flight_in_order() {
        let tl = Timeline { reduced: false };
        assert!((tl.duration() - 1.6).abs() < 1e-6);
        let at = |t| tl.sample(t);
        assert_eq!(at(0.0).sweep, 0.0);
        assert!(at(0.3).sweep > 0.5 && at(0.3).collapse == 0.0 && at(0.3).flight_t == 0.0);
        assert!(at(0.5).scan > 0.3 && at(0.5).shock == 0.0);
        assert!(at(0.8).shock > 0.3);
        assert!(at(1.0).collapse > 0.3 && at(1.0).flight_t == 0.0);
        assert!(at(1.3).flight_t > 0.2 && at(1.3).collapse == 1.0);
        assert!(!at(1.5).arrived && at(1.57).arrived);
        assert!(at(1.6).flash > 0.5, "the landing flashes");
        assert!(!at(1.7).done && at(1.75).done);
        assert_eq!(at(f32::INFINITY).sweep, 0.0, "non-finite time is treated as the start");
        // every level stays in 0..1 the whole way
        for i in 0..200 {
            let s = at(i as f32 * 0.01);
            for v in [s.sweep, s.scan, s.shock, s.collapse, s.flight_t, s.energy, s.alpha, s.flash] {
                assert!((0.0..=1.0).contains(&v), "{v} at {i}");
            }
        }
        let calm = Timeline { reduced: true };
        assert!((calm.duration() - REDUCED_DURATION).abs() < 1e-6);
        assert_eq!(calm.sample(0.1).sweep, 0.0, "no sweeping energy with reduced motion");
        assert_eq!(calm.sample(0.1).shock, 0.0);
        assert!(calm.sample(REDUCED_DURATION).done && calm.sample(REDUCED_DURATION).arrived);
    }

    #[test]
    fn flight_arcs_upward_and_lands_exactly() {
        let f = Flight::new([960.0, 540.0], [1830.0, 990.0]);
        assert_eq!(f.at(0.0), [960.0, 540.0]);
        let end = f.at(1.0);
        assert!((end[0] - 1830.0).abs() < 1e-3 && (end[1] - 990.0).abs() < 1e-3);
        // bowed upward: the midpoint sits above the straight line's midpoint
        let mid = f.at(0.5);
        assert!(mid[1] < (540.0 + 990.0) / 2.0, "{mid:?}");
        // toward the top-right corner too
        let up = Flight::new([960.0, 540.0], [1830.0, 90.0]);
        assert!(up.control[1] < 540.0);
        let trail = f.trail(0.5, 8);
        assert_eq!(trail.len(), 8);
        let d = |a: [f32; 2], b: [f32; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        let head = f.at(spring(0.5));
        assert!(d(trail[0], head) < d(trail[7], head), "newest trail point is closest to the orb");
        assert_eq!(f.trail(0.0, 3), vec![f.from; 3]);
    }

    #[test]
    fn placement_centres_on_the_orbs_monitor_and_covers_every_screen() {
        let mons = [[0, 0, 1920, 1080], [1920, -200, 4480, 1240]];
        let p = placement(&mons, Some([4300, 1100])).unwrap();
        assert_eq!(p.windows.len(), 2);
        assert_eq!(p.center, [3200.0, 520.0], "the orb lives on the second monitor");
        assert_eq!(p.target, [4300.0, 1100.0]);
        assert!((p.reach - (2560.0f32.powi(2) + 1440.0f32.powi(2)).sqrt() * 0.5).abs() < 0.5);
        let lost = placement(&mons, Some([-5000, -5000])).unwrap();
        assert_eq!(lost.center, [960.0, 540.0], "an off-screen orb falls back to the primary");
        let no_orb = placement(&mons[..1], None).unwrap();
        assert_eq!(no_orb.target, [1830.0, 90.0]);
        assert!(placement(&[], None).is_none());
        assert!(placement(&[[10, 10, 10, 500]], None).is_none(), "empty rects are skipped");
    }

    #[test]
    fn budgets_and_reduced_motion_rules() {
        assert!(particle_budget(wgpu::DeviceType::DiscreteGpu, false) > particle_budget(wgpu::DeviceType::IntegratedGpu, false));
        assert!(particle_budget(wgpu::DeviceType::IntegratedGpu, false) > particle_budget(wgpu::DeviceType::Cpu, false));
        assert_eq!(particle_budget(wgpu::DeviceType::DiscreteGpu, true), 0);
        assert!(reduced_motion(true, Some(true), true));
        assert!(reduced_motion(false, Some(false), true), "Windows' animation setting is respected");
        assert!(reduced_motion(false, None, false));
        assert!(!reduced_motion(false, None, true));
    }

    #[test]
    fn uniforms_match_the_shader_layout_and_carry_the_frame() {
        assert_eq!(std::mem::size_of::<WakeUniforms>(), 11 * 16);
        let plan = placement(&[[0, 0, 1920, 1080], [1920, 0, 3840, 1080]], Some([1800, 980])).unwrap();
        let spec = FrameSpec::new(Timeline { reduced: false }, &plan, 1.4, [1.0, 0.231, 0.122], 48.0, 48, 1.0);
        assert!(spec.state.flight_t > 0.5);
        let left = spec.uniforms([0, 0], (1920, 1080), false);
        let right = spec.uniforms([1920, 0], (1920, 1080), true);
        assert_eq!(left.center, right.center, "one continuous effect across monitors");
        assert_eq!(right.origin[0], 1920.0);
        assert_eq!((left.phase_b[3], right.phase_b[3]), (0.0, 1.0));
        assert!((left.color[0] - 1.0).abs() < 1e-6 && left.color[1] < 0.231, "colour is linearised");
        assert!(left.orb[2] > 48.0 && left.orb[2] < 48.0 * 2.2, "the orb shrinks toward the overlay's size in flight");
        let landed = FrameSpec::new(Timeline { reduced: false }, &plan, 1.6, [1.0, 1.0, 1.0], 48.0, 48, 1.0);
        assert!((landed.orb[0] - 1800.0).abs() < 2.0 && (landed.orb[1] - 980.0).abs() < 2.0);
        assert!((landed.orb_radius - 48.0).abs() < 0.5);
    }

    #[test]
    fn wake_shader_validates() {
        use naga::valid::{Capabilities, ValidationFlags, Validator};
        let module = naga::front::wgsl::parse_str(WAKE_WGSL)
            .unwrap_or_else(|e| panic!("wake.wgsl failed to parse:\n{}", e.emit_to_string(WAKE_WGSL)));
        Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module).expect("wake.wgsl validates");
        // the uniform block in the shader has the same size as the Rust mirror
        let wake = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("Wake")).expect("struct Wake");
        assert_eq!(wake.1.inner.size(module.to_ctx()) as usize, std::mem::size_of::<WakeUniforms>());
    }

    #[cfg(windows)]
    #[test]
    fn the_wake_pipeline_compiles_with_direct3d_12() {
        let (device, _queue) = crate::hud::gpu::dx12_software_device();
        pipeline_for(&device, wgpu::TextureFormat::Bgra8Unorm);
    }
}
