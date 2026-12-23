//! GPU side of the HUD (Mark II): device bring-up (window or headless) and the
//! per-frame render graph.
//!
//! 1. [`CoreRenderer`] → scene texture ([`SCENE_FORMAT`], cleared transparent):
//!    the multi-layer arc/neural core.
//! 2. [`OrbRenderer`] → the particle heart drawn into the scene at the core centre
//!    (the same visual as the overlay orb).
//! 3. Two wing passes: UI primitives + text in wing-local pixels into two
//!    [`WING_FORMAT`] targets (cleared transparent, linear premultiplied).
//! 4. [`FxRenderer`] → output: backdrop, bloom, scene, the perspective-projected
//!    holographic wings and the Liquid Glass shapes.
//! 5. Overlay pass on the output: screen-space UI primitives + text.
//!
//! Uniform blocks are plain `#[repr(C)]` mirrors of the WGSL structs; the
//! tests compare their sizes against naga's layouter.

use super::core::CoreRenderer;
use super::frame::{CoreParams, FxParams, SCENE_FORMAT, WING_FORMAT};
use super::fx::FxRenderer;
use super::orb::{OrbExtras, OrbInput, OrbRenderer};
use super::text::TextRenderer;
use anyhow::{anyhow, Context};
use bytemuck::{Pod, Zeroable};

pub const UI_WGSL: &str = include_str!("shaders/ui.wgsl");

/// Clip rectangles addressable by UI primitives (index 0 = none).
pub const MAX_CLIPS: usize = 16;
/// Layers with their own primitives, text batch and render target.
pub const LAYERS: usize = 3;
/// Screen-space overlay (drawn on the output after the compositor).
pub const LAYER_OVERLAY: usize = 0;
/// Left wing texture (the right wing is `LAYER_WING_L + 1`).
pub const LAYER_WING_L: usize = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct UiUniforms {
    pub res: [f32; 4],
    pub misc: [f32; 4],
    pub clips: [[f32; 4]; MAX_CLIPS],
}

/// One instanced UI primitive (see `ui.wgsl`; `info.x` is the kind).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Prim {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub color2: [f32; 4],
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub info: [f32; 4],
}

/// Primitives + uniforms of one layer.
#[derive(Default)]
pub struct Layer {
    pub ui: UiUniforms,
    pub prims: Vec<Prim>,
}

/// The particle heart at the core centre.
pub struct Heart {
    pub center: [f32; 2],
    pub radius: f32,
    /// Straight sRGB orb colour.
    pub color: [f32; 3],
    pub input: OrbInput,
}

/// Everything the GPU needs for one frame besides the queued text.
pub struct FrameData {
    pub core: CoreParams,
    pub fx: FxParams,
    pub heart: Heart,
    pub layers: [Layer; LAYERS],
}

impl FrameData {
    pub fn new() -> Self {
        Self {
            core: CoreParams::default(),
            fx: FxParams::default(),
            heart: Heart { center: [0.0; 2], radius: 0.0, color: [1.0; 3], input: OrbInput::default() },
            layers: std::array::from_fn(|_| Layer::default()),
        }
    }
}

const PRIM_ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
    0 => Float32x4,
    1 => Float32x4,
    2 => Float32x4,
    3 => Float32x4,
    4 => Float32x4,
    5 => Float32x4
];

/// Device limits that every Windows 11 GPU (and WARP/lavapipe) satisfies,
/// raised to the adapter's texture size so 4K/5K/8K windows work.
pub fn device_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits())
}

pub fn request_device(adapter: &wgpu::Adapter) -> anyhow::Result<(wgpu::Device, wgpu::Queue)> {
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("kratos-hud"),
        required_limits: device_limits(adapter),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    };
    pollster::block_on(adapter.request_device(&descriptor)).context("cannot open the GPU device")
}

/// Direct3D 12 on Microsoft's software renderer, which every Windows PC and CI runner has.
/// Creating a pipeline there runs the DX12 shader compiler (FXC): naga accepts shaders that FXC
/// refuses, and a refused pipeline ends the HUD on every PC that draws it with DX12. wgpu
/// panics on such an error, so the tests only have to build the pipelines.
#[cfg(all(test, windows))]
pub(super) fn dx12_software_device() -> (wgpu::Device, wgpu::Queue) {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::None,
        force_fallback_adapter: true,
        compatible_surface: None,
        apply_limit_buckets: false,
    };
    let adapter = pollster::block_on(wgpu::Instance::new(desc).request_adapter(&options)).expect("the DX12 software adapter");
    request_device(&adapter).expect("a DX12 device")
}

/// "NVIDIA GeForce RTX 4070 · Dx12"
pub fn adapter_label(adapter: &wgpu::Adapter) -> String {
    let info = adapter.get_info();
    format!("{} · {:?}", info.name.trim(), info.backend)
}

/// Adapter for an offscreen render: the preferred hardware adapter first,
/// then the software fallback (WARP on Windows, lavapipe/llvmpipe on Linux).
pub fn headless_device() -> anyhow::Result<(wgpu::Device, wgpu::Queue, String)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let preference = wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance);
    let mut last_error = String::new();
    for fallback in [false, true] {
        let options = wgpu::RequestAdapterOptions {
            power_preference: preference,
            force_fallback_adapter: fallback,
            compatible_surface: None,
            apply_limit_buckets: false,
        };
        match pollster::block_on(instance.request_adapter(&options)) {
            Ok(adapter) => {
                let label = adapter_label(&adapter);
                match request_device(&adapter) {
                    Ok((device, queue)) => return Ok((device, queue, label)),
                    Err(err) => last_error = format!("{label}: {err:#}"),
                }
            }
            Err(err) => last_error = err.to_string(),
        }
    }
    Err(anyhow!("no GPU adapter could render offscreen ({last_error}); install a GPU driver or WARP/lavapipe"))
}

/// Read back an `Rgba8Unorm(Srgb)` texture as tightly packed RGBA bytes.
pub fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture, width: u32, height: u32) -> anyhow::Result<Vec<u8>> {
    let unpadded = width * 4;
    let padded = unpadded.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kratos-hud-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("kratos-hud-readback") });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit(Some(encoder.finish()));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).context("waiting for the GPU")?;
    rx.recv().context("readback callback dropped")?.context("mapping the readback buffer")?;
    let mut pixels = Vec::with_capacity((unpadded * height) as usize);
    {
        let data = slice.get_mapped_range().context("reading the mapped buffer")?;
        for row in data.chunks(padded as usize).take(height as usize) {
            pixels.extend_from_slice(&row[..unpadded as usize]);
        }
    }
    buffer.unmap();
    Ok(pixels)
}

struct Target {
    view: wgpu::TextureView,
    size: (u32, u32),
}

fn make_target(device: &wgpu::Device, label: &str, size: (u32, u32), format: wgpu::TextureFormat) -> Target {
    let size = (size.0.max(1), size.1.max(1));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Target { view, size }
}

fn ui_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let buffers = [Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Prim>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &PRIM_ATTRIBUTES,
    })];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("kratos-hud-ui"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &buffers,
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub struct Renderer {
    core: CoreRenderer,
    fx: FxRenderer,
    heart: OrbRenderer,
    ui_wing: wgpu::RenderPipeline,
    ui_out: wgpu::RenderPipeline,
    ui_ubos: [wgpu::Buffer; LAYERS],
    ui_groups: [wgpu::BindGroup; LAYERS],
    prim_buffer: wgpu::Buffer,
    prim_capacity: usize,
    prim_scratch: Vec<Prim>,
    scene: Target,
    wings: [Target; 2],
    output_format: wgpu::TextureFormat,
}

impl Renderer {
    /// `output_format` is the final target's format (swapchain or snapshot texture);
    /// `particles` sizes the heart.
    pub fn new(device: &wgpu::Device, output_format: wgpu::TextureFormat, width: u32, height: u32, particles: u32) -> Self {
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-hud-ui"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-hud-ui"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kratos-hud-ui"),
            source: wgpu::ShaderSource::Wgsl(UI_WGSL.into()),
        });
        let ui_wing = ui_pipeline(device, &module, &layout, WING_FORMAT);
        let ui_out = ui_pipeline(device, &module, &layout, output_format);
        let ui_ubos: [wgpu::Buffer; LAYERS] = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("kratos-hud-ui"),
                size: std::mem::size_of::<UiUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let ui_groups = std::array::from_fn(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("kratos-hud-ui"),
                layout: &bgl,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: ui_ubos[i].as_entire_binding() }],
            })
        });
        let prim_capacity = 4096;
        let mut fx = FxRenderer::new(device, output_format);
        fx.resize(device, width.max(1), height.max(1));
        // the heart inside the core: the overlay orb's particles without its own ornaments
        let mut heart = OrbRenderer::new(device, SCENE_FORMAT, particles);
        heart.set_extras(OrbExtras { ornaments: 0.0, ..Default::default() });
        Self {
            core: CoreRenderer::new(device),
            fx,
            heart,
            ui_wing,
            ui_out,
            ui_ubos,
            ui_groups,
            prim_buffer: Self::prim_buffer(device, prim_capacity),
            prim_capacity,
            prim_scratch: Vec::with_capacity(prim_capacity),
            scene: make_target(device, "kratos-hud-scene", (width, height), SCENE_FORMAT),
            wings: [
                make_target(device, "kratos-hud-wing-l", (1, 1), WING_FORMAT),
                make_target(device, "kratos-hud-wing-r", (1, 1), WING_FORMAT),
            ],
            output_format,
        }
    }

    fn prim_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kratos-hud-prims"),
            size: (capacity * std::mem::size_of::<Prim>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Recreate the size-dependent targets when the window size changes.
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let wanted = (width.max(1), height.max(1));
        if wanted != self.scene.size {
            self.scene = make_target(device, "kratos-hud-scene", wanted, SCENE_FORMAT);
            self.fx.resize(device, wanted.0, wanted.1);
        }
    }

    /// Wing texture size (from the layout); recreated when it changes.
    pub fn set_wing_size(&mut self, device: &wgpu::Device, size: (u32, u32)) {
        let size = (size.0.max(1), size.1.max(1));
        for (i, wing) in self.wings.iter_mut().enumerate() {
            if wing.size != size {
                *wing = make_target(device, if i == 0 { "kratos-hud-wing-l" } else { "kratos-hud-wing-r" }, size, WING_FORMAT);
            }
        }
    }

    /// Render one frame into `target` (same size as the last `resize`).
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        frame: &FrameData,
        text: &mut TextRenderer,
    ) {
        text.ensure_format(device, WING_FORMAT);
        text.ensure_format(device, self.output_format);
        // all layers' primitives in one instance buffer
        self.prim_scratch.clear();
        let mut ranges = [(0u32, 0u32); LAYERS];
        for (i, layer) in frame.layers.iter().enumerate() {
            let first = self.prim_scratch.len() as u32;
            self.prim_scratch.extend_from_slice(&layer.prims);
            ranges[i] = (first, layer.prims.len() as u32);
            queue.write_buffer(&self.ui_ubos[i], 0, bytemuck::bytes_of(&layer.ui));
        }
        if self.prim_scratch.len() > self.prim_capacity {
            self.prim_capacity = self.prim_scratch.len().next_power_of_two();
            self.prim_buffer = Self::prim_buffer(device, self.prim_capacity);
        }
        if !self.prim_scratch.is_empty() {
            queue.write_buffer(&self.prim_buffer, 0, bytemuck::cast_slice(&self.prim_scratch));
        }
        let (w, h) = self.scene.size;
        text.prepare(device, queue, [w as f32, h as f32]);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("kratos-hud-frame") });
        self.core.render(queue, &mut encoder, &self.scene.view, &frame.core);
        let heart = &frame.heart;
        if heart.radius > 1.0 {
            self.heart.render(queue, &mut encoder, &self.scene.view, (w, h), heart.center, heart.radius, heart.color, &heart.input);
        }
        for (i, wing) in self.wings.iter().enumerate() {
            let layer = LAYER_WING_L + i;
            let mut pass = begin(&mut encoder, "kratos-hud-wing", &wing.view, true);
            draw_prims(&mut pass, &self.ui_wing, &self.ui_groups[layer], &self.prim_buffer, ranges[layer]);
            text.render_batch(&mut pass, layer, WING_FORMAT);
        }
        self.fx.render(device, queue, &mut encoder, target, &self.scene.view, [&self.wings[0].view, &self.wings[1].view], &frame.fx);
        {
            let mut pass = begin(&mut encoder, "kratos-hud-overlay", target, false);
            draw_prims(&mut pass, &self.ui_out, &self.ui_groups[LAYER_OVERLAY], &self.prim_buffer, ranges[LAYER_OVERLAY]);
            text.render_batch(&mut pass, LAYER_OVERLAY, self.output_format);
        }
        queue.submit(Some(encoder.finish()));
    }
}

fn draw_prims(
    pass: &mut wgpu::RenderPass<'_>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
    buffer: &wgpu::Buffer,
    range: (u32, u32),
) {
    if range.1 == 0 {
        return;
    }
    let stride = std::mem::size_of::<Prim>() as u64;
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.set_vertex_buffer(0, buffer.slice(u64::from(range.0) * stride..u64::from(range.0 + range.1) * stride));
    pass.draw(0..4, 0..range.1);
}

fn begin<'e>(encoder: &'e mut wgpu::CommandEncoder, label: &str, view: &wgpu::TextureView, clear: bool) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: if clear { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load },
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    fn module(name: &str, source: &str) -> naga::Module {
        let module =
            naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name} failed to parse:\n{}", e.emit_to_string(source)));
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} failed validation: {e:?}"));
        module
    }

    /// Size of the struct behind the named global, as naga lays it out.
    fn global_size(module: &naga::Module, name: &str) -> u32 {
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx()).expect("layout");
        let (_, var) =
            module.global_variables.iter().find(|(_, v)| v.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no global `{name}`"));
        layouter[var.ty].size
    }

    #[test]
    fn ui_shader_parses_validates_and_matches_its_uniforms() {
        let m = module("ui.wgsl", UI_WGSL);
        let names: Vec<&str> = m.entry_points.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"vs_main") && names.contains(&"fs_main"), "{names:?}");
        assert_eq!(global_size(&m, "u") as usize, std::mem::size_of::<UiUniforms>());
        assert_eq!(std::mem::size_of::<Prim>(), 96);
    }

    #[test]
    fn instance_attributes_cover_the_prim_struct() {
        let stride: u64 = PRIM_ATTRIBUTES.iter().map(|a| a.format.size()).sum();
        assert_eq!(stride as usize, std::mem::size_of::<Prim>());
        let m = module("ui", UI_WGSL);
        let vs = m.entry_points.iter().find(|e| e.name == "vs_main").unwrap();
        // vertex_index + the instance struct
        assert_eq!(vs.function.arguments.len(), 2);
    }

    #[test]
    fn uniform_sizes_fit_downlevel_limits() {
        let limits = wgpu::Limits::downlevel_defaults();
        for size in [std::mem::size_of::<UiUniforms>(), std::mem::size_of::<CoreParams>(), std::mem::size_of::<FxParams>()] {
            assert!(size as u64 <= limits.max_uniform_buffer_binding_size, "{size} bytes");
            assert_eq!(size % 16, 0);
        }
    }

    #[test]
    fn frame_data_starts_empty_and_idle() {
        let f = FrameData::new();
        assert!(f.layers.iter().all(|l| l.prims.is_empty()));
        assert_eq!(f.heart.input.mode_weights[0], 1.0);
        assert_eq!(LAYER_WING_L + 1, LAYERS - 1);
    }

    #[cfg(windows)]
    #[test]
    fn every_hud_pipeline_compiles_with_direct3d_12() {
        let (device, queue) = dx12_software_device();
        for format in [wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureFormat::Bgra8Unorm] {
            Renderer::new(&device, format, 320, 200, 500);
            TextRenderer::new(&device, &queue, format, 1);
        }
    }
}
