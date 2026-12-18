//! Native HUD: a `wgpu` + `winit` window that renders the Liquid Glass
//! instrument cluster entirely with WGSL shaders (no web view, no browser).
//!
//! Two fullscreen pipelines share one uniform buffer:
//! * `hud.wgsl` — background, grid, core rings, orb with faded circuit
//!   pipelines, and the glass rails / deck;
//! * `core.wgsl` — additive overlay with orbiting signal beads, the radar
//!   blade while working, the listening waveform and corner reticles.
//!
//! The shaders are validated offline with `naga` in the tests below.

use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

pub const HUD_WGSL: &str = include_str!("shaders/hud.wgsl");
pub const CORE_WGSL: &str = include_str!("shaders/core.wgsl");

/// Uniform block shared by both pipelines. `mode` uses the codes below.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Uniforms {
    pub time: f32,
    pub width: f32,
    pub height: f32,
    pub mode: f32,
}

/// Map an assistant mode name to the shader's mode code.
pub fn mode_code(name: &str) -> f32 {
    match name.trim().to_ascii_lowercase().as_str() {
        "listening" => 1.0,
        "thinking" => 2.0,
        "executing" => 3.0,
        "halted" | "stopped" => 4.0,
        _ => 0.0,
    }
}

fn build_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    label: &str,
    source: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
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
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    base_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl Gpu {
    fn new(window: Arc<Window>) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window.clone()).map_err(|e| format!("cannot create a GPU surface: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| format!("no compatible GPU adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).map_err(|e| format!("cannot open GPU device: {e}"))?;

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| "the adapter cannot present to this window surface".to_string())?;
        // Fifo (vsync) keeps idle GPU use and CPU wake-ups low.
        config.present_mode = wgpu::PresentMode::Fifo;
        surface.configure(&device, &config);

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-hud-uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-hud-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let base_pipeline = build_pipeline(&device, &layout, "kratos-hud-base", HUD_WGSL, config.format, None);
        let overlay_pipeline = build_pipeline(&device, &layout, "kratos-hud-overlay", CORE_WGSL, config.format, Some(wgpu::BlendState::ALPHA_BLENDING));

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kratos-hud-uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kratos-hud-bind-group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }],
        });

        Ok(Self { surface, device, queue, config, base_pipeline, overlay_pipeline, uniforms, bind_group })
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    fn render(&mut self, time: f32, mode: f32, width: f32, height: f32) -> Result<(), String> {
        let uniforms = Uniforms { time, width, height, mode };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            // Minimised or hidden windows simply skip the frame.
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return Ok(()),
            wgpu::CurrentSurfaceTexture::Validation => return Err("surface validation error".into()),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("kratos-hud-encoder") });
        {
            let color = Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.004, g: 0.012, b: 0.02, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("kratos-hud-pass"),
                color_attachments: &[color],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.base_pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&self.overlay_pipeline);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        Ok(())
    }
}

struct Running {
    window: Arc<Window>,
    gpu: Gpu,
    start: Instant,
    frames: u32,
    title_at: Instant,
}

/// Window event loop state. `mode` can be changed through [`HudApp::set_mode`].
pub struct HudApp {
    mode: f32,
    minimized: bool,
    running: Option<Running>,
    /// Global hotkeys (Alt+Space wake, double-Esc kill switch) on Windows.
    #[cfg(target_os = "windows")]
    hotkeys: Option<std::sync::mpsc::Receiver<crate::platform::windows::hotkeys::HotkeyEvent>>,
}

impl HudApp {
    pub fn new(mode: f32, minimized: bool) -> Self {
        #[cfg(target_os = "windows")]
        let hotkeys = match crate::platform::windows::hotkeys::spawn_listener() {
            Ok(rx) => Some(rx),
            Err(err) => {
                eprintln!("[kratos] global hotkeys unavailable: {err}");
                None
            }
        };
        Self {
            mode,
            minimized,
            running: None,
            #[cfg(target_os = "windows")]
            hotkeys,
        }
    }

    /// Switch the visual mode while the HUD is live (for the future model/voice loop).
    #[allow(dead_code)]
    pub fn set_mode(&mut self, mode: f32) {
        self.mode = mode;
    }
}

impl ApplicationHandler for HudApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("KRATOS · HUD")
            .with_inner_size(LogicalSize::new(1600.0, 900.0))
            .with_min_inner_size(LogicalSize::new(960.0, 600.0));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(err) => {
                eprintln!("[kratos] cannot create HUD window: {err}");
                event_loop.exit();
                return;
            }
        };
        // `kratos run --minimized` (used by the startup entry) opens straight
        // to the taskbar so sign-in does not cover the desktop.
        window.set_minimized(self.minimized);
        // Keep the HUD out of screenshots and screen capture on Windows.
        #[cfg(target_os = "windows")]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = window.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    if !crate::platform::windows::exclude_from_capture(win32.hwnd.get()) {
                        eprintln!("[kratos] warning: could not exclude the HUD from screen capture");
                    }
                }
            }
        }
        match Gpu::new(window.clone()) {
            Ok(gpu) => {
                let now = Instant::now();
                self.running = Some(Running { window, gpu, start: now, frames: 0, title_at: now });
            }
            Err(err) => {
                eprintln!("[kratos] HUD GPU unavailable: {err}");
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _window_id: WindowId, event: WindowEvent) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed && event.logical_key == Key::Named(NamedKey::Escape) {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => running.gpu.resize(size.width, size.height),
            WindowEvent::RedrawRequested => {
                let elapsed = running.start.elapsed();
                let width = running.gpu.config.width as f32;
                let height = running.gpu.config.height as f32;
                if let Err(err) = running.gpu.render(elapsed.as_secs_f32(), self.mode, width, height) {
                    eprintln!("[kratos] HUD render error: {err}");
                }
                running.frames += 1;
                if running.title_at.elapsed() >= Duration::from_secs(1) {
                    let fps = running.frames as f32 / running.title_at.elapsed().as_secs_f32().max(0.001);
                    running.window.set_title(&format!("KRATOS · HUD · {fps:.0} FPS"));
                    running.frames = 0;
                    running.title_at = Instant::now();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        // Poll the global hotkey channel on every loop turn (non-blocking).
        #[cfg(target_os = "windows")]
        if let Some(rx) = &self.hotkeys {
            use crate::platform::windows::hotkeys::HotkeyEvent;
            while let Ok(event) = rx.try_recv() {
                match event {
                    HotkeyEvent::Wake => {
                        // Alt+Space: bring the HUD forward in listening mode.
                        self.mode = 1.0;
                        if let Some(running) = &self.running {
                            running.window.set_minimized(false);
                            running.window.focus_window();
                        }
                    }
                    // Double-Esc: hard stop. The HUD shows the halted (crimson) state.
                    HotkeyEvent::Kill => self.mode = 4.0,
                }
            }
        }
        if let Some(running) = &self.running {
            running.window.request_redraw();
        }
    }
}

/// Open the HUD window and block until it closes. When `minimized` is true the
/// window starts in the taskbar (used by the sign-in startup entry).
pub fn run(initial_mode: f32, minimized: bool) -> anyhow::Result<()> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = HudApp::new(initial_mode, minimized);
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    fn validate(name: &str, source: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name} failed to parse: {}", e.emit_to_string(source)));
        let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
        validator.validate(&module).unwrap_or_else(|e| panic!("{name} failed validation: {e:?}"));
        module
    }

    #[test]
    fn hud_shader_parses_and_validates() {
        let module = validate("hud.wgsl", HUD_WGSL);
        assert!(module.entry_points.iter().any(|e| e.name == "vs_main"));
        assert!(module.entry_points.iter().any(|e| e.name == "fs_main"));
    }

    #[test]
    fn core_overlay_shader_parses_and_validates() {
        let module = validate("core.wgsl", CORE_WGSL);
        assert_eq!(module.entry_points.len(), 2);
    }

    #[test]
    fn uniform_block_matches_shader_layout() {
        // Four f32 fields: time, width, height, mode.
        let u = Uniforms { time: 1.0, width: 2.0, height: 3.0, mode: 4.0 };
        let bytes = bytemuck::bytes_of(&u);
        assert_eq!(bytes.len(), 16);
        assert_eq!(std::mem::size_of::<Uniforms>(), 16);
        for (i, chunk) in bytes.chunks_exact(4).enumerate() {
            let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            assert_eq!(value, (i + 1) as f32);
        }
    }

    #[test]
    fn mode_codes_cover_every_state() {
        assert_eq!(mode_code("idle"), 0.0);
        assert_eq!(mode_code("LISTENING"), 1.0);
        assert_eq!(mode_code("thinking"), 2.0);
        assert_eq!(mode_code("executing"), 3.0);
        assert_eq!(mode_code("halted"), 4.0);
        assert_eq!(mode_code("stopped"), 4.0);
        assert_eq!(mode_code("anything else"), 0.0);
    }
}
