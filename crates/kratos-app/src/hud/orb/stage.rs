//! The overlay's render chain: the orb into an HDR target, a two-level bloom,
//! then `orb_present.wgsl` tone-maps the orb and — while they are out —
//! shades the holographic radial menu (glass arc petals, sweep, ticks, colour
//! beads, painted glyphs) and the caption pill into the premultiplied window
//! image (or the opaque fallback).
//!
//! The same chain renders the offscreen gallery, so what the tests show is
//! exactly what the overlay window shows.

use super::paint::Canvas;
use super::panel::{MenuShape, PanelItem, PanelLayout, MAX_SWATCHES, PETALS};
use super::render::OrbRenderer;
use super::OrbInput;
use crate::hud::frame::{TaskPhase, MAX_TASKS};
use bytemuck::{Pod, Zeroable};

pub const BLOOM_WGSL: &str = include_str!("../shaders/orb_bloom.wgsl");
pub const PRESENT_WGSL: &str = include_str!("../shaders/orb_present.wgsl");
/// Format of the orb's HDR target.
pub const STAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Orb sphere radius as a fraction of the collapsed window side (≈88 px of
/// orb and sparks in the default 120 px window).
pub const ORB_FRACTION: f32 = 0.30;

/// Uniform block of `orb_present.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PresentUniforms {
    pub res: [f32; 4],
    pub disc: [f32; 4],
    pub look: [f32; 4],
    pub accent: [f32; 4],
    pub orb: [f32; 4],
    pub fan: [f32; 4],
    pub rings: [f32; 4],
    pub fx: [f32; 4],
    pub ui: [f32; 4],
    pub extra: [f32; 4],
    pub caption: [f32; 4],
    pub petals: [[f32; 4]; PETALS],
    pub dots: [[f32; 4]; MAX_SWATCHES],
    pub dot_colors: [[f32; 4]; MAX_SWATCHES],
    /// Task satellites: centre x, y (px), visibility, depth (>0 in front).
    pub sats: [[f32; 4]; MAX_TASKS],
    /// Phase (0 running, 1 needs you, 2 done, 3 failed), progress (-1 unknown), radius (px).
    pub sat_info: [[f32; 4]; MAX_TASKS],
}

/// Uniform block of `orb_bloom.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct BlurUniforms {
    pub texel: [f32; 2],
    pub dir: [f32; 2],
}

/// How the swapchain composes with the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    /// Premultiplied alpha (DirectComposition / compositors that support it).
    Premultiplied,
    /// Straight alpha (`PostMultiplied` surfaces).
    Straight,
    /// No alpha: a round dark-glass orb clipped by the window region.
    Opaque,
}

impl OutputMode {
    fn code(self) -> f32 {
        match self {
            OutputMode::Premultiplied => 0.0,
            OutputMode::Straight => 1.0,
            OutputMode::Opaque => 2.0,
        }
    }

    /// The best mode a surface offers, with the matching wgpu alpha mode.
    pub fn choose(available: &[wgpu::CompositeAlphaMode]) -> (wgpu::CompositeAlphaMode, OutputMode) {
        use wgpu::CompositeAlphaMode as A;
        if available.contains(&A::PreMultiplied) {
            (A::PreMultiplied, OutputMode::Premultiplied)
        } else if available.contains(&A::PostMultiplied) {
            (A::PostMultiplied, OutputMode::Straight)
        } else if available.contains(&A::Opaque) {
            (A::Opaque, OutputMode::Opaque)
        } else {
            (available.first().copied().unwrap_or(A::Auto), OutputMode::Opaque)
        }
    }
}

/// The radial menu as the present pass draws it.
#[derive(Clone, Debug)]
pub struct PanelView<'a> {
    pub layout: &'a PanelLayout,
    pub shape: MenuShape,
    /// Timeline position 0..1 and the colour arc's 0..1.
    pub progress: f32,
    pub colour: f32,
    pub hover: Option<PanelItem>,
    pub pressed: Option<PanelItem>,
    pub swatches: &'a [[f32; 3]],
    pub selected: Option<usize>,
    /// Quit hold-to-confirm progress 0..1.
    pub hold: f32,
}

/// One overlay frame.
pub struct StageFrame<'a> {
    /// Orb centre in output pixels.
    pub center: [f32; 2],
    /// Orb radius (px).
    pub orb_radius: f32,
    /// Glow radius around the orb (px): half the collapsed window side.
    pub window_radius: f32,
    /// Orb colour, sRGB 0..1.
    pub color: [f32; 3],
    pub input: &'a OrbInput,
    pub panel: Option<PanelView<'a>>,
    /// Caption pill (window px) and its opacity.
    pub caption: Option<([f32; 4], f32)>,
    /// Press flash 0..1.
    pub press: f32,
    /// Task satellites around the orb (see [`satellite_marks`]).
    pub satellites: [[[f32; 4]; MAX_TASKS]; 2],
}

/// Orbit radius of a running task, in orb radii.
const SAT_ORBIT: f32 = 1.42;

/// Screen marks of the orbiting tasks around an orb of `orb_radius` px at
/// `center`, kept inside `window_radius`: `[sats, sat_info]` as uniforms.
pub fn satellite_marks(
    orbit: &crate::hud::core::Orbit,
    center: [f32; 2],
    orb_radius: f32,
    window_radius: f32,
    scale: f32,
) -> [[[f32; 4]; MAX_TASKS]; 2] {
    let mut out = [[[0.0; 4]; MAX_TASKS]; 2];
    for (i, sat) in orbit.visible().enumerate().take(MAX_TASKS) {
        let attention = matches!(sat.phase(), TaskPhase::NeedsYou | TaskPhase::Failed);
        let size = if attention { 4.2 } else { 3.2 } * scale.max(0.5);
        let (at, depth) = crate::hud::core::orbit_point(sat.angle, sat.radius / crate::hud::core::ORBIT_R);
        let reach = (orb_radius * SAT_ORBIT).min(window_radius - size - 4.0 * scale);
        out[0][i] = [center[0] + at[0] * reach, center[1] + at[1] * reach, sat.alpha.clamp(0.0, 1.0), depth];
        let phase = match sat.phase() {
            TaskPhase::Running => 0.0,
            TaskPhase::NeedsYou => 1.0,
            TaskPhase::Done => 2.0,
            TaskPhase::Failed => 3.0,
        };
        out[1][i] = [phase, sat.progress().map_or(-1.0, |p| p.clamp(0.0, 1.0)), size, scale.max(0.5)];
    }
    out
}

struct Targets {
    size: (u32, u32),
    /// The blur passes' uniforms have been written.
    written: bool,
    hdr: wgpu::TextureView,
    passes: Vec<BloomPass>,
}

struct BloomPass {
    gauss: bool,
    dst: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    buffer: wgpu::Buffer,
    uniforms: BlurUniforms,
}

/// Size of each level of the bloom chain for a `w`×`h` output.
pub fn bloom_sizes(w: u32, h: u32) -> [(u32, u32); 3] {
    let level = |d: u32| (w.max(1).div_ceil(d), h.max(1).div_ceil(d));
    [level(2), level(4), level(8)]
}

fn sampled_texture(
    device: &wgpu::Device,
    label: &str,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    fs: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_full"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// The painted panel content on the GPU.
struct Content {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
}

fn content_texture(device: &wgpu::Device, size: (u32, u32)) -> Content {
    let size = (size.0.max(1), size.1.max(1));
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kratos-orb-panel-content"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Content { texture, view, size }
}

/// Orb → bloom → present, for one output format.
pub struct OrbStage {
    pub renderer: OrbRenderer,
    output_format: wgpu::TextureFormat,
    mode: OutputMode,
    sampler: wgpu::Sampler,
    bloom_bgl: wgpu::BindGroupLayout,
    present_bgl: wgpu::BindGroupLayout,
    down: wgpu::RenderPipeline,
    gauss: wgpu::RenderPipeline,
    present: wgpu::RenderPipeline,
    present_ubo: wgpu::Buffer,
    targets: Targets,
    content: Content,
    present_bg: wgpu::BindGroup,
    bloom_views: [wgpu::TextureView; 2],
}

impl OrbStage {
    pub fn new(device: &wgpu::Device, output_format: wgpu::TextureFormat, mode: OutputMode, particles: u32, size: (u32, u32)) -> Self {
        let renderer = OrbRenderer::new(device, STAGE_FORMAT, particles);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("kratos-orb-linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let bloom_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-orb-bloom"),
            entries: &[texture_entry(0), sampler_entry(1), uniform_entry(2)],
        });
        let present_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-orb-present"),
            entries: &[texture_entry(0), texture_entry(1), texture_entry(2), sampler_entry(3), uniform_entry(4), texture_entry(5)],
        });
        let bloom_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kratos-orb-bloom"),
            source: wgpu::ShaderSource::Wgsl(crate::hud::frame::wgsl(&["orb_bloom.wgsl"], BLOOM_WGSL)),
        });
        let present_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kratos-orb-present"),
            source: wgpu::ShaderSource::Wgsl(crate::hud::frame::wgsl(&["orb_present.wgsl"], PRESENT_WGSL)),
        });
        let bloom_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-orb-bloom"),
            bind_group_layouts: &[Some(&bloom_bgl)],
            immediate_size: 0,
        });
        let present_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-orb-present"),
            bind_group_layouts: &[Some(&present_bgl)],
            immediate_size: 0,
        });
        let down = fullscreen_pipeline(device, "kratos-orb-down", &bloom_module, &bloom_layout, "fs_down", STAGE_FORMAT);
        let gauss = fullscreen_pipeline(device, "kratos-orb-gauss", &bloom_module, &bloom_layout, "fs_blur", STAGE_FORMAT);
        let present = fullscreen_pipeline(device, "kratos-orb-present", &present_module, &present_layout, "fs_present", output_format);
        let present_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kratos-orb-present"),
            size: std::mem::size_of::<PresentUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (targets, bloom_views) = Self::build_targets(device, &bloom_bgl, &sampler, size);
        let content = content_texture(device, (1, 1));
        let present_bg = Self::present_group(device, &present_bgl, &sampler, &present_ubo, &targets.hdr, &bloom_views, &content.view);
        Self {
            renderer,
            output_format,
            mode,
            sampler,
            bloom_bgl,
            present_bgl,
            down,
            gauss,
            present,
            present_ubo,
            targets,
            content,
            present_bg,
            bloom_views,
        }
    }

    fn present_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        ubo: &wgpu::Buffer,
        hdr: &wgpu::TextureView,
        bloom: &[wgpu::TextureView; 2],
        content: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kratos-orb-present"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(hdr) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&bloom[0]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&bloom[1]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 4, resource: ubo.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(content) },
            ],
        })
    }

    fn build_targets(
        device: &wgpu::Device,
        bloom_bgl: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        size: (u32, u32),
    ) -> (Targets, [wgpu::TextureView; 2]) {
        let size = (size.0.max(1), size.1.max(1));
        let [half, quarter, eighth] = bloom_sizes(size.0, size.1);
        let (_, hdr) = sampled_texture(device, "kratos-orb-hdr", size, STAGE_FORMAT);
        let (_, half_t) = sampled_texture(device, "kratos-orb-half", half, STAGE_FORMAT);
        let (_, quarter_t) = sampled_texture(device, "kratos-orb-quarter", quarter, STAGE_FORMAT);
        let (_, quarter_h) = sampled_texture(device, "kratos-orb-quarter-h", quarter, STAGE_FORMAT);
        let (_, quarter_b) = sampled_texture(device, "kratos-orb-quarter-b", quarter, STAGE_FORMAT);
        let (_, eighth_t) = sampled_texture(device, "kratos-orb-eighth", eighth, STAGE_FORMAT);
        let (_, eighth_h) = sampled_texture(device, "kratos-orb-eighth-h", eighth, STAGE_FORMAT);
        let (_, eighth_b) = sampled_texture(device, "kratos-orb-eighth-b", eighth, STAGE_FORMAT);
        let pass = |gauss: bool, src: &wgpu::TextureView, src_size: (u32, u32), dst: &wgpu::TextureView, dir: [f32; 2]| {
            let uniforms = BlurUniforms { texel: [1.0 / src_size.0 as f32, 1.0 / src_size.1 as f32], dir };
            // written at every render: mapping at creation panics on a lost device
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("kratos-orb-bloom"),
                size: std::mem::size_of::<BlurUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("kratos-orb-bloom"),
                layout: bloom_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: buffer.as_entire_binding() },
                ],
            });
            BloomPass { gauss, dst: dst.clone(), bind_group, buffer, uniforms }
        };
        let passes = vec![
            pass(false, &hdr, size, &half_t, [0.0, 0.0]),
            pass(false, &half_t, half, &quarter_t, [0.0, 0.0]),
            pass(true, &quarter_t, quarter, &quarter_h, [1.4, 0.0]),
            pass(true, &quarter_h, quarter, &quarter_b, [0.0, 1.4]),
            pass(false, &quarter_b, quarter, &eighth_t, [0.0, 0.0]),
            pass(true, &eighth_t, eighth, &eighth_h, [1.6, 0.0]),
            pass(true, &eighth_h, eighth, &eighth_b, [0.0, 1.6]),
        ];
        (Targets { size, written: false, hdr, passes }, [quarter_b, eighth_b])
    }

    /// Rebuilds the size-dependent targets when the window size changes.
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let wanted = (width.max(1), height.max(1));
        if wanted != self.targets.size {
            let (targets, bloom) = Self::build_targets(device, &self.bloom_bgl, &self.sampler, wanted);
            self.targets = targets;
            self.bloom_views = bloom;
            self.rebind(device);
        }
    }

    fn rebind(&mut self, device: &wgpu::Device) {
        self.present_bg = Self::present_group(
            device,
            &self.present_bgl,
            &self.sampler,
            &self.present_ubo,
            &self.targets.hdr,
            &self.bloom_views,
            &self.content.view,
        );
    }

    pub fn size(&self) -> (u32, u32) {
        self.targets.size
    }

    /// How the output composes over the desktop.
    pub fn mode(&self) -> OutputMode {
        self.mode
    }

    /// Uploads freshly painted panel content.
    pub fn set_content(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, canvas: &Canvas) {
        let size = (canvas.width, canvas.height);
        if size != self.content.size {
            self.content = content_texture(device, size);
            self.rebind(device);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.content.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &canvas.to_rgba8(),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.0 * 4), rows_per_image: Some(size.1) },
            wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        );
    }

    /// Present-pass uniforms for a frame (pure).
    pub fn present_uniforms(&self, frame: &StageFrame<'_>) -> PresentUniforms {
        present_uniforms(self.targets.size, self.mode, self.output_format, frame)
    }

    /// Renders one frame into `output` (same size as the stage) and submits it.
    pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, output: &wgpu::TextureView, frame: &StageFrame<'_>) {
        let size = self.targets.size;
        let orb = self.renderer.prepare(size, frame.center, frame.orb_radius, frame.color, frame.input);
        self.renderer.upload(queue, &orb);
        let present = self.present_uniforms(frame);
        queue.write_buffer(&self.present_ubo, 0, bytemuck::bytes_of(&present));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("kratos-orb-frame") });
        self.renderer.record(&mut encoder, &self.targets.hdr, true);
        if !self.targets.written {
            for pass in &self.targets.passes {
                queue.write_buffer(&pass.buffer, 0, bytemuck::bytes_of(&pass.uniforms));
            }
            self.targets.written = true;
        }
        for pass in &self.targets.passes {
            let mut rp = begin(&mut encoder, "kratos-orb-bloom", &pass.dst);
            rp.set_pipeline(if pass.gauss { &self.gauss } else { &self.down });
            rp.set_bind_group(0, &pass.bind_group, &[]);
            rp.draw(0..3, 0..1);
        }
        {
            let mut rp = begin(&mut encoder, "kratos-orb-present", output);
            rp.set_pipeline(&self.present);
            rp.set_bind_group(0, &self.present_bg, &[]);
            rp.draw(0..3, 0..1);
        }
        queue.submit(Some(encoder.finish()));
    }
}

fn begin<'e>(encoder: &'e mut wgpu::CommandEncoder, label: &str, view: &wgpu::TextureView) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

fn finite01(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Present uniforms for `frame` on a `size` output (pure, unit tested).
pub fn present_uniforms(size: (u32, u32), mode: OutputMode, format: wgpu::TextureFormat, frame: &StageFrame<'_>) -> PresentUniforms {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let input = frame.input;
    let pulse = finite01(input.event_pulse);
    let halted = finite01(input.mode_weights[OrbInput::HALTED]);
    // chromatic split: a kick on every action, a glitchy shiver while halted
    let shiver = if halted > 0.0 { (input.time * 23.0).sin().abs() * (input.time * 7.0).cos().abs() } else { 0.0 };
    let px_scale = (frame.orb_radius / 50.0).clamp(0.6, 3.0);
    let chroma = (1.8 * pulse * pulse + 1.6 * halted * shiver) * px_scale;
    let (_, encode) = super::render::format_flags(format);
    let accent = super::render::fire_ramp(frame.color, 0.0).hot;
    let t60 = if input.time.is_finite() { input.time.rem_euclid(60.0) } else { 0.0 };
    let mut u = PresentUniforms {
        res: [w, h, 1.0 / w, 1.0 / h],
        disc: [frame.center[0], frame.center[1], frame.window_radius.max(1.0), mode.code()],
        look: [0.5, 0.95, if encode { 1.0 } else { 0.0 }, chroma],
        accent: [accent[0], accent[1], accent[2], t60],
        orb: [frame.orb_radius, 1.0, 0.0, 0.0],
        fx: [finite01(frame.press), 0.0, 0.0, 0.0],
        ui: [-1.0, -1.0, -1.0, 0.0],
        ..PresentUniforms::default()
    };
    u.sats = frame.satellites[0];
    u.sat_info = frame.satellites[1];
    if let Some((pill, alpha)) = frame.caption {
        u.caption = pill;
        u.extra[3] = finite01(alpha);
    }
    if let Some(v) = &frame.panel {
        let l = v.layout;
        let sh = &v.shape;
        u.orb = [frame.orb_radius, l.scale, finite01(v.progress).max(1e-4), finite01(v.colour)];
        u.fan = [l.fan, l.half_span, l.text_r, l.reach];
        u.rings = [l.petals[0].r0, l.petals[0].r1, l.petals[3].r0, l.petals[3].r1];
        u.fx = [finite01(frame.press), sh.sweep, sh.sweep_gain, sh.ticks];
        let id = |item: Option<PanelItem>| item.map(PanelItem::shader_id).unwrap_or(-1.0);
        let count = v.swatches.len().min(l.dots.len()).min(MAX_SWATCHES);
        u.ui = [id(v.hover), id(v.pressed), v.selected.map(|i| i as f32).unwrap_or(-1.0), count as f32];
        let swatch_r = l.dots.first().map(|d| ((d[0] - l.orb[0]).powi(2) + (d[1] - l.orb[1]).powi(2)).sqrt()).unwrap_or(0.0);
        u.extra = [finite01(v.hold), sh.text, swatch_r, u.extra[3]];
        for (i, petal) in l.petals.iter().enumerate() {
            u.petals[i] = [petal.a0, petal.a1, sh.unfold[i], finite01(sh.hover[i])];
        }
        for i in 0..count {
            let d = l.dots[i];
            u.dots[i] = [d[0], d[1], d[2], sh.dots[i]];
            let c = v.swatches[i].map(super::render::srgb_to_linear);
            u.dot_colors[i] = [c[0], c[1], c[2], 1.0];
        }
    }
    u
}

#[cfg(test)]
mod tests {
    use super::super::render::{OrbUniforms, ORB_WGSL};
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    fn shader_sources() -> [(&'static str, &'static str); 3] {
        [("orb.wgsl", ORB_WGSL), ("orb_bloom.wgsl", BLOOM_WGSL), ("orb_present.wgsl", PRESENT_WGSL)]
    }

    fn module(name: &str, source: &str) -> naga::Module {
        let module =
            naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name} failed to parse:\n{}", e.emit_to_string(source)));
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} failed validation: {e:?}"));
        module
    }

    fn global_size(module: &naga::Module, name: &str) -> u32 {
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx()).expect("layout");
        let (_, var) =
            module.global_variables.iter().find(|(_, v)| v.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no global `{name}`"));
        layouter[var.ty].size
    }

    #[test]
    fn shaders_validate_without_optional_capabilities() {
        for (name, source) in shader_sources() {
            let m = module(name, source);
            let entries: Vec<_> = m.entry_points.iter().map(|e| e.name.as_str()).collect();
            let wanted: &[&str] = match name {
                "orb.wgsl" => &["vs_particle", "fs_particle", "vs_halo", "fs_halo"],
                "orb_bloom.wgsl" => &["vs_full", "fs_down", "fs_blur"],
                _ => &["vs_full", "fs_present"],
            };
            for w in wanted {
                assert!(entries.contains(w), "{name} lacks {w}: {entries:?}");
            }
        }
    }

    #[test]
    fn uniform_blocks_match_the_wgsl_layouts() {
        assert_eq!(global_size(&module("orb", ORB_WGSL), "u") as usize, std::mem::size_of::<OrbUniforms>());
        assert_eq!(global_size(&module("present", PRESENT_WGSL), "p") as usize, std::mem::size_of::<PresentUniforms>());
        assert_eq!(global_size(&module("bloom", BLOOM_WGSL), "b") as usize, std::mem::size_of::<BlurUniforms>());
        assert_eq!(std::mem::size_of::<PresentUniforms>(), (11 + PETALS + 2 * MAX_SWATCHES + 2 * MAX_TASKS) * 16);
        let limits = wgpu::Limits::downlevel_defaults();
        for size in [std::mem::size_of::<OrbUniforms>(), std::mem::size_of::<PresentUniforms>()] {
            assert!(size as u64 <= limits.max_uniform_buffer_binding_size && size % 16 == 0);
        }
    }

    #[test]
    fn the_particle_pass_needs_no_vertex_buffers() {
        let m = module("orb", ORB_WGSL);
        let vs = m.entry_points.iter().find(|e| e.name == "vs_particle").unwrap();
        // vertex_index + instance_index only: every particle is computed from its index
        assert_eq!(vs.function.arguments.len(), 2);
        for arg in &vs.function.arguments {
            assert!(matches!(arg.binding, Some(naga::Binding::BuiltIn(_))), "{arg:?}");
        }
    }

    #[test]
    fn alpha_modes_prefer_premultiplied() {
        use wgpu::CompositeAlphaMode as A;
        assert_eq!(OutputMode::choose(&[A::Opaque, A::PreMultiplied]), (A::PreMultiplied, OutputMode::Premultiplied));
        assert_eq!(OutputMode::choose(&[A::Opaque, A::PostMultiplied]), (A::PostMultiplied, OutputMode::Straight));
        assert_eq!(OutputMode::choose(&[A::Opaque]), (A::Opaque, OutputMode::Opaque));
        assert_eq!(OutputMode::choose(&[A::Inherit]), (A::Inherit, OutputMode::Opaque));
        assert_eq!(OutputMode::choose(&[]).1, OutputMode::Opaque);
    }

    #[test]
    fn bloom_levels_never_hit_zero() {
        assert_eq!(bloom_sizes(264, 264), [(132, 132), (66, 66), (33, 33)]);
        assert_eq!(bloom_sizes(0, 3), [(1, 2), (1, 1), (1, 1)]);
    }

    #[test]
    fn present_uniforms_carry_the_menu_caption_and_mode() {
        let input = OrbInput { event_pulse: 1.0, time: 75.0, ..OrbInput::default() };
        let collapsed = StageFrame {
            satellites: Default::default(),
            center: [60.0, 60.0],
            orb_radius: 36.0,
            window_radius: 60.0,
            color: [1.0, 0.231, 0.122],
            input: &input,
            panel: None,
            caption: None,
            press: 0.5,
        };
        let u = present_uniforms((120, 120), OutputMode::Premultiplied, wgpu::TextureFormat::Bgra8Unorm, &collapsed);
        assert_eq!(u.disc, [60.0, 60.0, 60.0, 0.0]);
        assert_eq!(u.look[2], 1.0, "UNORM swapchains are encoded in the shader");
        assert!(u.look[3] > 1.0, "an action kicks the chromatic split");
        assert!((u.accent[3] - 15.0).abs() < 1e-4);
        assert_eq!(u.orb[2], 0.0, "no menu: the menu pass is skipped");
        assert_eq!(u.extra[3], 0.0, "no caption");
        assert_eq!(u.ui, [-1.0, -1.0, -1.0, 0.0]);
        assert_eq!(u.fx[0], 0.5);
        let cap = StageFrame { caption: Some(([10.0, 130.0, 110.0, 150.0], 0.7)), ..collapsed };
        let u = present_uniforms((120, 160), OutputMode::Premultiplied, wgpu::TextureFormat::Bgra8Unorm, &cap);
        assert_eq!((u.caption, u.extra[3]), ([10.0, 130.0, 110.0, 150.0], 0.7));

        let layout = PanelLayout::compute([0, 0, 1920, 1040], [1776, 896], 120, 1.0, 6);
        let swatches = super::super::panel::swatches_for(super::super::panel::PRESETS[1]);
        let mut shape = MenuShape::at(1.0, 1.0);
        shape.hover[1] = 1.0;
        let view = PanelView {
            layout: &layout,
            shape,
            progress: 1.0,
            colour: 1.0,
            hover: Some(PanelItem::Swatch(2)),
            pressed: Some(PanelItem::Quit),
            swatches: &swatches,
            selected: Some(1),
            hold: 0.5,
        };
        let open = StageFrame { center: layout.orb, panel: Some(view), caption: None, ..collapsed };
        let (w, h) = layout.window_size();
        let u = present_uniforms((w, h), OutputMode::Opaque, wgpu::TextureFormat::Bgra8UnormSrgb, &open);
        assert_eq!((u.disc[3], u.look[2]), (2.0, 0.0));
        assert_eq!((u.orb[2], u.orb[3]), (1.0, 1.0));
        assert_eq!(u.ui, [8.0, 5.0, 1.0, 6.0]);
        assert_eq!(u.fan, [layout.fan, layout.half_span, layout.text_r, layout.reach]);
        assert_eq!(u.rings[0], layout.petals[0].r0);
        assert_eq!(u.petals[1][3], 1.0);
        assert_eq!(u.extra[0], 0.5);
        assert!(u.extra[2] > layout.petals[3].r1, "the colour arc sits outside the outer ring");
        assert_eq!(u.dot_colors[5][3], 1.0);
        assert_eq!(u.dot_colors[6][3], 0.0);
    }

    #[cfg(windows)]
    #[test]
    fn every_orb_pipeline_compiles_with_direct3d_12() {
        let (device, _queue) = crate::hud::gpu::dx12_software_device();
        for format in [wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureFormat::Bgra8Unorm] {
            OrbStage::new(&device, format, OutputMode::Premultiplied, 500, (64, 64));
        }
    }
}
