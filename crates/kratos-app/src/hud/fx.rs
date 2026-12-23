//! Holographic compositor (HUD Mark II). Per frame, into the output view:
//!
//! 1. bloom: Karis-weighted, soft-knee threshold of the HDR scene (never the
//!    wings' text) at ¼ resolution, three 13-tap downsamples to 1/32 and tent
//!    upsamples back (`fx_chain.wgsl`, `fx_composite.wgsl::fs_prefilter`);
//! 2. lens: the hottest light squeezed into a ¼ × ⅛ target and smeared by four
//!    widening horizontal Gaussians into an anamorphic streak (`fs_streak`,
//!    `fs_flare`);
//! 3. composite: scene + bloom + flare, both dimmed behind the wings, + the two
//!    perspective-projected wings, supersampled and steady (`fs_base`);
//! 4. Liquid Glass shapes refracting that composite with a ¼-res frosted copy
//!    (`fx_glass.wgsl`), then vignette, tone map, grain, transfer curve and the
//!    premultiplied alpha the transparent window hands to DWM. Without glass
//!    shapes step 3 writes the output directly (`fs_direct`).
//!
//! Every intermediate is premultiplied `Rgba16Float`; size-dependent targets
//! and bind groups are rebuilt only on resize (or when the scene / wing views
//! change), so a steady frame allocates nothing.

use super::frame::{FxParams, SCENE_FORMAT};
use bytemuck::{Pod, Zeroable};

/// Bloom / streak / frost chain (`fs_down4`, `fs_down13`, `fs_up`, `fs_gauss`, `fs_streak`, `fs_smear`, `fs_flare`).
pub const FX_CHAIN_WGSL: &str = include_str!("shaders/fx_chain.wgsl");
/// Prefilter + composite (`fs_prefilter`, `fs_base`, `fs_direct`) behind the shared header.
pub const FX_COMPOSITE_WGSL: &str = concat!(include_str!("shaders/fx_common.wgsl"), include_str!("shaders/fx_composite.wgsl"));
/// Liquid Glass + finalise (`fs_glass`) behind the shared header.
pub const FX_GLASS_WGSL: &str = concat!(include_str!("shaders/fx_common.wgsl"), include_str!("shaders/fx_glass.wgsl"));

/// Format of every internal target (HDR, premultiplied).
const CHAIN_FORMAT: wgpu::TextureFormat = SCENE_FORMAT;
/// Gaussian spread of the frost passes (¼-res texels per tap step).
const FROST_SPREAD: f32 = 2.2;
/// Spreads of the four horizontal streak passes (streak texels per tap step).
const STREAK_SPREADS: [f32; 4] = [1.5, 4.0, 11.0, 30.0];
/// Bloom level (post-threshold) above which light feeds the anamorphic streak, and its gain.
const STREAK_THRESHOLD: f32 = 0.8;
const STREAK_GAIN: f32 = 3.0;
/// Share of each streak pass that is blurred (the rest keeps the sharp core).
const STREAK_MIX: f32 = 0.7;
/// Flare mix: streak gain, unused.
const FLARE_MIX: [f32; 2] = [0.5, 0.0];
/// Weight of each coarser bloom level when it is added back (keeps the wide glow from fogging the frame).
const BLOOM_FALLOFF: f32 = 0.45;
/// Decay of the glass rim flash after a mode (accent) change, 1/s.
const FLASH_DECAY: f32 = 5.0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
struct ChainUniform {
    texel: [f32; 2],
    dir: [f32; 2],
}

/// Sizes of the bloom levels: ¼, ⅛, 1/16 and 1/32 of the output (never zero).
pub fn bloom_sizes(width: u32, height: u32) -> [(u32, u32); 4] {
    let level = |d: u32| (width.max(1).div_ceil(d), height.max(1).div_ceil(d));
    [level(4), level(8), level(16), level(32)]
}

/// Size of the anamorphic streak target: ¼ width × ⅛ height.
pub fn streak_size(width: u32, height: u32) -> (u32, u32) {
    (width.max(1).div_ceil(4), height.max(1).div_ceil(8))
}

/// Glass rim flash envelope: decays over time, re-triggered by fast accent
/// changes (a mode switch sweeps the accent within ~200 ms).
pub fn flash_envelope(previous: f32, accent_delta: f32, dt: f32) -> f32 {
    let dt = if dt.is_finite() { dt.clamp(1e-4, 0.1) } else { 1.0 / 60.0 };
    let delta = if accent_delta.is_finite() { accent_delta.max(0.0) } else { 0.0 };
    let previous = if previous.is_finite() { previous.clamp(0.0, 1.0) } else { 0.0 };
    (previous * (-FLASH_DECAY * dt).exp()).max((delta / dt * 0.35).min(1.0))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Down4,
    Down13,
    Up,
    Gauss,
    Streak,
    Smear,
    Flare,
}

struct ChainPass {
    stage: Stage,
    group: wgpu::BindGroup,
    target: wgpu::TextureView,
    buffer: wgpu::Buffer,
    uniform: ChainUniform,
}

/// Size-dependent targets and the bind groups that only reference them.
struct Targets {
    size: (u32, u32),
    /// The passes' uniforms have been written.
    written: bool,
    bloom0: wgpu::TextureView,
    up0: wgpu::TextureView,
    flare: wgpu::TextureView,
    base: wgpu::TextureView,
    lens_passes: Vec<ChainPass>,
    frost_passes: Vec<ChainPass>,
    glass_group: wgpu::BindGroup,
}

/// Composite bind group for the current scene / wing views.
struct Bound {
    scene: wgpu::TextureView,
    wings: [wgpu::TextureView; 2],
    group: wgpu::BindGroup,
}

struct Pipelines {
    prefilter: wgpu::RenderPipeline,
    base: wgpu::RenderPipeline,
    direct: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    down4: wgpu::RenderPipeline,
    down13: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    gauss: wgpu::RenderPipeline,
    streak: wgpu::RenderPipeline,
    smear: wgpu::RenderPipeline,
    flare: wgpu::RenderPipeline,
}

impl Pipelines {
    fn chain(&self, stage: Stage) -> &wgpu::RenderPipeline {
        match stage {
            Stage::Down4 => &self.down4,
            Stage::Down13 => &self.down13,
            Stage::Up => &self.up,
            Stage::Gauss => &self.gauss,
            Stage::Streak => &self.streak,
            Stage::Smear => &self.smear,
            Stage::Flare => &self.flare,
        }
    }
}

/// The compositor.
pub struct FxRenderer {
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    chain_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    glass_layout: wgpu::BindGroupLayout,
    pipelines: Pipelines,
    targets: Targets,
    bound: Option<Bound>,
    flash: f32,
    last_accent: Option<[f32; 3]>,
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

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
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

fn make_target(device: &wgpu::Device, label: &str, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: CHAIN_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

struct PipelineSpec<'a> {
    label: &'a str,
    module: &'a wgpu::ShaderModule,
    layout: &'a wgpu::PipelineLayout,
    fs_entry: &'a str,
    format: wgpu::TextureFormat,
    constants: &'a [(&'a str, f64)],
}

fn fullscreen(device: &wgpu::Device, spec: PipelineSpec<'_>) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(spec.label),
        layout: Some(spec.layout),
        vertex: wgpu::VertexState {
            module: spec.module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: spec.module,
            entry_point: Some(spec.fs_entry),
            compilation_options: wgpu::PipelineCompilationOptions { constants: spec.constants, ..Default::default() },
            targets: &[Some(wgpu::ColorTargetState { format: spec.format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn draw(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

struct ChainInput<'a> {
    stage: Stage,
    src: &'a wgpu::TextureView,
    src_size: (u32, u32),
    aux: &'a wgpu::TextureView,
    target: &'a wgpu::TextureView,
    dir: [f32; 2],
}

fn chain_pass(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, input: ChainInput<'_>) -> ChainPass {
    let uniform = ChainUniform { texel: [1.0 / input.src_size.0.max(1) as f32, 1.0 / input.src_size.1.max(1) as f32], dir: input.dir };
    // written at every render: mapping at creation panics on a lost device
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kratos-fx-chain"),
        size: std::mem::size_of::<ChainUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("kratos-fx-chain"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(input.src) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(input.aux) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: buffer.as_entire_binding() },
        ],
    });
    ChainPass { stage: input.stage, group, target: input.target.clone(), buffer, uniform }
}

impl FxRenderer {
    /// Builds the pipelines; `output_format` is the swapchain / snapshot format
    /// (sRGB or not — the transfer curve is applied accordingly).
    pub fn new(device: &wgpu::Device, output_format: wgpu::TextureFormat) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("kratos-fx-linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kratos-fx-params"),
            size: std::mem::size_of::<FxParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let chain_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-fx-chain"),
            entries: &[texture_entry(0), texture_entry(1), sampler_entry(2), uniform_entry(3)],
        });
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-fx-composite"),
            entries: &[
                uniform_entry(0),
                sampler_entry(1),
                texture_entry(2),
                texture_entry(3),
                texture_entry(4),
                texture_entry(5),
                texture_entry(6),
            ],
        });
        let glass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-fx-glass"),
            entries: &[uniform_entry(0), sampler_entry(1), texture_entry(2), texture_entry(3)],
        });
        let module = |label, source: &str| {
            device
                .create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source.into()) })
        };
        use crate::hud::frame::wgsl;
        let chain_module = module("kratos-fx-chain", &wgsl(&["fx_chain.wgsl"], FX_CHAIN_WGSL));
        let composite_module = module("kratos-fx-composite", &wgsl(&["fx_common.wgsl", "fx_composite.wgsl"], FX_COMPOSITE_WGSL));
        let glass_module = module("kratos-fx-glass", &wgsl(&["fx_common.wgsl", "fx_glass.wgsl"], FX_GLASS_WGSL));
        let pipeline_layout = |label, layout: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            })
        };
        let chain_pl = pipeline_layout("kratos-fx-chain", &chain_layout);
        let composite_pl = pipeline_layout("kratos-fx-composite", &composite_layout);
        let glass_pl = pipeline_layout("kratos-fx-glass", &glass_layout);
        let manual = [("MANUAL_SRGB", if output_format.is_srgb() { 0.0 } else { 1.0 })];
        let spec = |label, module, layout, fs_entry, format, constants| PipelineSpec { label, module, layout, fs_entry, format, constants };
        let chain = |fs_entry| fullscreen(device, spec(fs_entry, &chain_module, &chain_pl, fs_entry, CHAIN_FORMAT, &[]));
        let pipelines = Pipelines {
            prefilter: fullscreen(device, spec("kratos-fx-prefilter", &composite_module, &composite_pl, "fs_prefilter", CHAIN_FORMAT, &[])),
            base: fullscreen(device, spec("kratos-fx-base", &composite_module, &composite_pl, "fs_base", CHAIN_FORMAT, &[])),
            direct: fullscreen(device, spec("kratos-fx-direct", &composite_module, &composite_pl, "fs_direct", output_format, &manual)),
            glass: fullscreen(device, spec("kratos-fx-glass", &glass_module, &glass_pl, "fs_glass", output_format, &manual)),
            down4: chain("fs_down4"),
            down13: chain("fs_down13"),
            up: chain("fs_up"),
            gauss: chain("fs_gauss"),
            streak: chain("fs_streak"),
            smear: chain("fs_smear"),
            flare: chain("fs_flare"),
        };
        let targets = Self::build_targets(device, &chain_layout, &glass_layout, &sampler, &params, (1, 1));
        Self {
            sampler,
            params,
            chain_layout,
            composite_layout,
            glass_layout,
            pipelines,
            targets,
            bound: None,
            flash: 0.0,
            last_accent: None,
        }
    }

    fn build_targets(
        device: &wgpu::Device,
        chain_layout: &wgpu::BindGroupLayout,
        glass_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        params: &wgpu::Buffer,
        size: (u32, u32),
    ) -> Targets {
        let size = (size.0.max(1), size.1.max(1));
        let levels = bloom_sizes(size.0, size.1);
        let streak = streak_size(size.0, size.1);
        let down = levels.map(|s| make_target(device, "kratos-fx-bloom-down", s));
        let up = [levels[0], levels[1], levels[2]].map(|s| make_target(device, "kratos-fx-bloom-up", s));
        let streak_a = make_target(device, "kratos-fx-streak-a", streak);
        let streak_b = make_target(device, "kratos-fx-streak-b", streak);
        let flare = make_target(device, "kratos-fx-flare", levels[0]);
        let base = make_target(device, "kratos-fx-base", size);
        let frost = [0; 3].map(|_| make_target(device, "kratos-fx-frost", levels[0]));

        let pass = |input: ChainInput<'_>| chain_pass(device, chain_layout, sampler, input);
        let mut lens_passes = Vec::with_capacity(12);
        for i in 0..3 {
            lens_passes.push(pass(ChainInput {
                stage: Stage::Down13,
                src: &down[i],
                src_size: levels[i],
                aux: &down[i],
                target: &down[i + 1],
                dir: [0.0, 0.0],
            }));
        }
        for i in (0..3).rev() {
            let (src, src_size) = if i == 2 { (&down[3], levels[3]) } else { (&up[i + 1], levels[i + 1]) };
            lens_passes.push(pass(ChainInput {
                stage: Stage::Up,
                src,
                src_size,
                aux: &down[i],
                target: &up[i],
                dir: [1.0, BLOOM_FALLOFF],
            }));
        }
        lens_passes.push(pass(ChainInput {
            stage: Stage::Streak,
            src: &down[0],
            src_size: levels[0],
            aux: &down[0],
            target: &streak_a,
            dir: [STREAK_THRESHOLD, STREAK_GAIN],
        }));
        // four passes ping-pong a → b → a → b → a, so the streak ends in `streak_a`
        for (k, spread) in STREAK_SPREADS.iter().enumerate() {
            let (src, dst) = if k % 2 == 0 { (&streak_a, &streak_b) } else { (&streak_b, &streak_a) };
            lens_passes.push(pass(ChainInput {
                stage: Stage::Smear,
                src,
                src_size: streak,
                aux: src,
                target: dst,
                dir: [*spread, STREAK_MIX],
            }));
        }
        lens_passes.push(pass(ChainInput {
            stage: Stage::Flare,
            src: &streak_a,
            src_size: streak,
            aux: &up[2],
            target: &flare,
            dir: FLARE_MIX,
        }));

        let frost_passes = vec![
            pass(ChainInput { stage: Stage::Down4, src: &base, src_size: size, aux: &base, target: &frost[0], dir: [0.0, 0.0] }),
            pass(ChainInput {
                stage: Stage::Gauss,
                src: &frost[0],
                src_size: levels[0],
                aux: &frost[0],
                target: &frost[1],
                dir: [FROST_SPREAD, 0.0],
            }),
            pass(ChainInput {
                stage: Stage::Gauss,
                src: &frost[1],
                src_size: levels[0],
                aux: &frost[1],
                target: &frost[2],
                dir: [0.0, FROST_SPREAD],
            }),
        ];
        let glass_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kratos-fx-glass"),
            layout: glass_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&base) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&frost[2]) },
            ],
        });
        let [bloom0, ..] = down;
        let [up0, ..] = up;
        Targets { size, written: false, bloom0, up0, flare, base, lens_passes, frost_passes, glass_group }
    }

    /// Rebuilds the internal targets for a new output size (no-op when unchanged).
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let wanted = (width.max(1), height.max(1));
        if wanted != self.targets.size {
            self.targets = Self::build_targets(device, &self.chain_layout, &self.glass_layout, &self.sampler, &self.params, wanted);
            self.bound = None;
        }
    }

    fn bind(&mut self, device: &wgpu::Device, scene: &wgpu::TextureView, wings: [&wgpu::TextureView; 2]) {
        if let Some(b) = &self.bound {
            if b.scene == *scene && b.wings[0] == *wings[0] && b.wings[1] == *wings[1] {
                return;
            }
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kratos-fx-composite"),
            layout: &self.composite_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(scene) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.targets.up0) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(wings[0]) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(wings[1]) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&self.targets.flare) },
            ],
        });
        self.bound = Some(Bound { scene: scene.clone(), wings: [wings[0].clone(), wings[1].clone()], group });
    }

    /// Records the compositor passes into `encoder`, writing every pixel of
    /// `output` (premultiplied). `params.res` is the output size; the internal
    /// targets follow it automatically. Uniforms go through
    /// `queue.write_buffer`, so submit before compositing again.
    #[allow(clippy::too_many_arguments)] // signature fixed by the HUD3 frame contract
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        scene: &wgpu::TextureView,
        wings: [&wgpu::TextureView; 2],
        params: &FxParams,
    ) {
        let (w, h) = (params.res[0], params.res[1]);
        if w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0 {
            self.resize(device, w.round() as u32, h.round() as u32);
        }
        self.bind(device, scene, wings);

        let accent = [params.accent[0], params.accent[1], params.accent[2]];
        let delta = self.last_accent.map_or(0.0, |last| {
            let d = [accent[0] - last[0], accent[1] - last[1], accent[2] - last[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        });
        self.last_accent = Some(accent);
        self.flash = flash_envelope(self.flash, delta, params.time[1]);
        let mut frame = *params;
        let boost = 1.0 + 1.6 * self.flash + 0.8 * params.counts[3].clamp(0.0, 1.0);
        for shape in frame.glass.iter_mut() {
            shape.rim[1] *= boost;
        }
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&frame));

        let Some(bound) = &self.bound else { return };
        let t = &self.targets;
        let p = &self.pipelines;
        draw(encoder, "kratos-fx-prefilter", &t.bloom0, &p.prefilter, &bound.group);
        if !t.written {
            for pass in t.lens_passes.iter().chain(&t.frost_passes) {
                queue.write_buffer(&pass.buffer, 0, bytemuck::bytes_of(&pass.uniform));
            }
        }
        for pass in &t.lens_passes {
            draw(encoder, "kratos-fx-lens", &pass.target, p.chain(pass.stage), &pass.group);
        }
        if frame.counts[0].round() >= 1.0 {
            draw(encoder, "kratos-fx-base", &t.base, &p.base, &bound.group);
            for pass in &t.frost_passes {
                draw(encoder, "kratos-fx-frost", &pass.target, p.chain(pass.stage), &pass.group);
            }
            draw(encoder, "kratos-fx-glass", output, &p.glass, &t.glass_group);
        } else {
            draw(encoder, "kratos-fx-direct", output, &p.direct, &bound.group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::core::tests::{global_size, has_entry, member_offsets, validated};
    use super::super::frame::{GlassShape, WingFx, MAX_GLASS};
    use super::*;

    #[test]
    fn fx_shaders_validate_with_their_entry_points() {
        for (name, source, entries) in [
            (
                "fx_chain.wgsl",
                FX_CHAIN_WGSL,
                &["vs_main", "fs_down4", "fs_down13", "fs_up", "fs_gauss", "fs_streak", "fs_smear", "fs_flare"][..],
            ),
            ("fx_composite.wgsl", FX_COMPOSITE_WGSL, &["vs_main", "fs_prefilter", "fs_base", "fs_direct"][..]),
            ("fx_glass.wgsl", FX_GLASS_WGSL, &["vs_main", "fs_glass"][..]),
        ] {
            let module = validated(name, source);
            for entry in entries {
                assert!(has_entry(&module, entry), "{name} lacks {entry}");
            }
        }
    }

    #[test]
    fn wgsl_structs_mirror_frame_rs() {
        for (name, source) in [("composite", FX_COMPOSITE_WGSL), ("glass", FX_GLASS_WGSL)] {
            let module = validated(name, source);
            assert_eq!(global_size(&module, "fx"), std::mem::size_of::<FxParams>(), "{name}: FxParams size");
            assert_eq!(
                member_offsets(&module, "FxParams"),
                vec![
                    ("res".to_string(), std::mem::offset_of!(FxParams, res)),
                    ("time".to_string(), std::mem::offset_of!(FxParams, time)),
                    ("look".to_string(), std::mem::offset_of!(FxParams, look)),
                    ("accent".to_string(), std::mem::offset_of!(FxParams, accent)),
                    ("counts".to_string(), std::mem::offset_of!(FxParams, counts)),
                    ("wings".to_string(), std::mem::offset_of!(FxParams, wings)),
                    ("glass".to_string(), std::mem::offset_of!(FxParams, glass)),
                ],
                "{name}"
            );
            assert_eq!(
                member_offsets(&module, "WingFx"),
                vec![
                    ("inv_h".to_string(), std::mem::offset_of!(WingFx, inv_h)),
                    ("corners".to_string(), std::mem::offset_of!(WingFx, corners)),
                    ("look".to_string(), std::mem::offset_of!(WingFx, look)),
                    ("tint".to_string(), std::mem::offset_of!(WingFx, tint)),
                ],
                "{name}"
            );
            assert_eq!(
                member_offsets(&module, "GlassShape"),
                vec![
                    ("rect".to_string(), std::mem::offset_of!(GlassShape, rect)),
                    ("shape".to_string(), std::mem::offset_of!(GlassShape, shape)),
                    ("tint".to_string(), std::mem::offset_of!(GlassShape, tint)),
                    ("rim".to_string(), std::mem::offset_of!(GlassShape, rim)),
                ],
                "{name}"
            );
        }
        let chain = validated("chain", FX_CHAIN_WGSL);
        assert_eq!(global_size(&chain, "ch"), std::mem::size_of::<ChainUniform>());
        assert!(std::mem::size_of::<FxParams>() as u64 <= wgpu::Limits::downlevel_defaults().max_uniform_buffer_binding_size);
        assert_eq!(MAX_GLASS, 12, "fx_glass.wgsl declares array<GlassShape, 12>");
    }

    #[test]
    fn chain_sizes_never_hit_zero() {
        assert_eq!(bloom_sizes(1920, 1080), [(480, 270), (240, 135), (120, 68), (60, 34)]);
        assert_eq!(bloom_sizes(0, 0), [(1, 1); 4]);
        assert_eq!(streak_size(1600, 900), (400, 113));
        assert_eq!(streak_size(3, 3), (1, 1));
    }

    #[test]
    fn rim_flash_follows_fast_accent_changes_and_decays() {
        let dt = 1.0 / 60.0;
        assert_eq!(flash_envelope(0.0, 0.0, dt), 0.0);
        let hit = flash_envelope(0.0, 0.04, dt);
        assert!(hit > 0.8, "a mode switch flashes the rims ({hit})");
        let mut f = hit;
        for _ in 0..60 {
            f = flash_envelope(f, 0.0, dt);
        }
        assert!(f < 0.01, "the flash fades within a second ({f})");
        assert!(flash_envelope(f32::NAN, f32::NAN, f32::NAN).is_finite());
    }

    #[test]
    #[ignore = "renders PNGs on a GPU (lavapipe works): KRATOS_GALLERY_DIR=… cargo test -p kratos-app render_fx_gallery -- --ignored"]
    fn render_fx_gallery() {
        super::gallery::render();
    }
}

/// Offscreen gallery behind `tests::render_fx_gallery`:
/// `KRATOS_GALLERY_DIR=… cargo test -p kratos-app render_fx_gallery -- --ignored`
/// (defaults to `<tmp>/kratos-fx-gallery`; `KRATOS_GALLERY_ONLY=idle,halted` limits the states).
#[cfg(test)]
mod gallery {
    use super::super::core::CoreRenderer;
    use super::super::frame::{
        apply_h, glass_kind, pack_corners, square_to_quad, wing_corners, wing_fx_matrix, CoreParams, FxParams, GlassShape, Hinge,
        WingCamera, WingFx, SCENE_FORMAT, WING_FORMAT,
    };
    use super::super::gpu;
    use super::FxRenderer;

    const W: u32 = 1600;
    const H: u32 = 900;

    fn srgb(hex: u32) -> [f32; 3] {
        let ch = |shift: u32| {
            let c = ((hex >> shift) & 0xff) as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        [ch(16), ch(8), ch(0)]
    }

    /// Tiny premultiplied canvas for synthetic wing content.
    struct Canvas {
        w: usize,
        h: usize,
        px: Vec<[f32; 4]>,
    }

    impl Canvas {
        fn new(w: usize, h: usize) -> Self {
            Self { w, h, px: vec![[0.0; 4]; w * h] }
        }

        fn add(&mut self, x: i32, y: i32, c: [f32; 3], a: f32) {
            if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || a <= 0.0 {
                return;
            }
            let p = &mut self.px[y as usize * self.w + x as usize];
            let a = a.min(1.0);
            for k in 0..3 {
                p[k] = c[k] * a + p[k] * (1.0 - a);
            }
            p[3] = a + p[3] * (1.0 - a);
        }

        /// Anti-aliased segment of half width `hw`.
        fn line(&mut self, a: [f32; 2], b: [f32; 2], hw: f32, c: [f32; 3], alpha: f32) {
            let (x0, x1) = (a[0].min(b[0]) - hw - 2.0, a[0].max(b[0]) + hw + 2.0);
            let (y0, y1) = (a[1].min(b[1]) - hw - 2.0, a[1].max(b[1]) + hw + 2.0);
            let ab = [b[0] - a[0], b[1] - a[1]];
            let len2 = (ab[0] * ab[0] + ab[1] * ab[1]).max(1e-6);
            for y in y0.floor() as i32..=y1.ceil() as i32 {
                for x in x0.floor() as i32..=x1.ceil() as i32 {
                    let p = [x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]];
                    let t = ((p[0] * ab[0] + p[1] * ab[1]) / len2).clamp(0.0, 1.0);
                    let d = ((p[0] - ab[0] * t).powi(2) + (p[1] - ab[1] * t).powi(2)).sqrt();
                    self.add(x, y, c, (hw + 0.5 - d).clamp(0.0, 1.0) * alpha);
                }
            }
        }

        fn fade_rule(&mut self, x0: f32, x1: f32, y: f32, c: [f32; 3]) {
            let n = (x1 - x0).max(1.0) as i32;
            for i in 0..n {
                let t = i as f32 / n as f32;
                self.line([x0 + i as f32, y], [x0 + i as f32 + 1.0, y], 0.45, c, (t * (1.0 - t) * 4.0).powf(0.6));
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn arc(&mut self, c0: [f32; 2], r: f32, a0: f32, a1: f32, hw: f32, c: [f32; 3], alpha: f32) {
            let steps = ((a1 - a0).abs() * r / 2.0).max(4.0) as i32;
            for i in 0..steps {
                let t0 = a0 + (a1 - a0) * i as f32 / steps as f32;
                let t1 = a0 + (a1 - a0) * (i + 1) as f32 / steps as f32;
                self.line([c0[0] + t0.sin() * r, c0[1] - t0.cos() * r], [c0[0] + t1.sin() * r, c0[1] - t1.cos() * r], hw, c, alpha);
            }
        }

        /// Pseudo-glyph run (3×5 cell glyphs from a hash): reads as micro text.
        #[allow(clippy::too_many_arguments)]
        fn text(&mut self, x: f32, y: f32, chars: usize, scale: f32, seed: u32, c: [f32; 3], alpha: f32) {
            let mut h = seed.wrapping_mul(2654435761).wrapping_add(12345);
            let mut cx = x;
            for i in 0..chars {
                h ^= h << 13;
                h ^= h >> 17;
                h ^= h << 5;
                if h.is_multiple_of(9) && i > 0 {
                    cx += 3.0 * scale;
                    continue;
                }
                for gy in 0..5u32 {
                    for gx in 0..3u32 {
                        let bit = (h >> ((gy * 3 + gx) % 31)) & 1;
                        let edge = gx == 0 || gy == 0 || gy == 4;
                        if bit == 1 || (edge && (h >> 7) & 3 == 0) {
                            let px = cx + gx as f32 * scale;
                            let py = y + gy as f32 * scale;
                            self.line([px, py], [px + scale * 0.6, py], scale * 0.38, c, alpha);
                        }
                    }
                }
                cx += 4.0 * scale;
            }
        }

        fn rgba8(&self) -> Vec<u8> {
            self.px.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)).collect()
        }
    }

    /// Synthetic wing content: brackets, tick rail, headers, micro text, a gauge, a sparkline, meters.
    fn wing_canvas(w: usize, h: usize, mirrored: bool, acc: [f32; 3], acc2: [f32; 3], seed: u32) -> Canvas {
        let mut cv = Canvas::new(w, h);
        let (wf, hf) = (w as f32, h as f32);
        let mx = |x: f32| if mirrored { wf - x } else { x };
        let white = [1.0, 0.95, 0.9];
        for (cx, cy, sx, sy) in
            [(6.0, 6.0, 1.0, 1.0), (wf - 6.0, 6.0, -1.0, 1.0), (6.0, hf - 6.0, 1.0, -1.0), (wf - 6.0, hf - 6.0, -1.0, -1.0)]
        {
            cv.line([cx, cy], [cx + 22.0 * sx, cy], 0.7, acc2, 0.9);
            cv.line([cx, cy], [cx, cy + 22.0 * sy], 0.7, acc2, 0.9);
        }
        let rail = mx(14.0);
        cv.line([rail, 40.0], [rail, hf - 40.0], 0.4, acc, 0.5);
        let mut y = 40.0;
        while y < hf - 40.0 {
            let major = ((y - 40.0) as i32) % 50 == 0;
            let len = if major { 9.0 } else { 4.0 };
            cv.line([rail, y], [if mirrored { rail - len } else { rail + len }, y], 0.4, acc, if major { 0.85 } else { 0.45 });
            y += 10.0;
        }
        cv.text(if mirrored { wf - 34.0 - 112.0 } else { 34.0 }, 22.0, 14, 2.0, seed, white, 0.95);
        cv.fade_rule(26.0, wf - 26.0, 40.0, acc2);
        let gc = [mx(wf * 0.5), 150.0];
        cv.arc(gc, 62.0, -2.356, 2.356, 0.5, acc, 0.35);
        cv.arc(gc, 62.0, -2.356, -2.356 + 4.712 * 0.62, 2.0, acc2, 0.95);
        cv.arc(gc, 50.0, -2.356, 2.356, 0.4, acc, 0.25);
        for i in 0..=24 {
            let a = -2.356 + 4.712 * i as f32 / 24.0;
            let (r0, r1) = if i % 6 == 0 { (66.0, 76.0) } else { (67.0, 71.0) };
            cv.line([gc[0] + a.sin() * r0, gc[1] - a.cos() * r0], [gc[0] + a.sin() * r1, gc[1] - a.cos() * r1], 0.45, acc, 0.7);
        }
        cv.text(gc[0] - 24.0, gc[1] - 8.0, 3, 4.0, seed + 1, white, 1.0);
        cv.text(gc[0] - 20.0, gc[1] + 18.0, 6, 1.6, seed + 2, acc2, 0.8);
        for row in 0..6 {
            let len = 8 + ((seed as usize + row * 7) % 14);
            let x = if mirrored { wf - 40.0 - len as f32 * 6.0 } else { 40.0 };
            let (c, a) = if row == 0 { (white, 0.9) } else { (acc2, 0.6) };
            cv.text(x, 250.0 + row as f32 * 15.0, len, 1.5, seed + 10 + row as u32, c, a);
        }
        cv.fade_rule(26.0, wf - 26.0, 352.0, acc);
        let (sx0, sx1, sy) = (40.0, wf - 40.0, 420.0);
        for gl in 0..4 {
            cv.line([sx0, sy - gl as f32 * 14.0], [sx1, sy - gl as f32 * 14.0], 0.3, acc, 0.18);
        }
        let mut prev = [sx0, sy - 20.0];
        let mut v = 0.4_f32;
        let mut hsh = seed.wrapping_mul(747796405) | 1;
        for i in 1..=60 {
            hsh ^= hsh << 13;
            hsh ^= hsh >> 17;
            hsh ^= hsh << 5;
            v = (v + ((hsh % 1000) as f32 / 1000.0 - 0.5) * 0.25).clamp(0.05, 0.95);
            let p = [sx0 + (sx1 - sx0) * i as f32 / 60.0, sy - v * 46.0];
            cv.line(prev, p, 0.7, acc2, 0.95);
            prev = p;
        }
        for (b, fill) in [0.82, 0.46, 0.67, 0.28, 0.9].into_iter().enumerate() {
            let yb = 470.0 + b as f32 * 16.0;
            let (x0, x1) = (60.0, wf - 40.0);
            cv.line([mx(x0), yb], [mx(x1), yb], 0.35, acc, 0.25);
            cv.line([mx(x0), yb], [mx(x0 + (x1 - x0) * fill), yb], 1.6, if fill > 0.85 { white } else { acc }, 0.85);
            cv.text(if mirrored { wf - 44.0 } else { 26.0 }, yb - 4.0, 3, 1.4, seed + 40 + b as u32, acc2, 0.7);
        }
        cv.fade_rule(26.0, wf - 26.0, 566.0, acc2);
        cv.text(if mirrored { wf - 200.0 } else { 40.0 }, 578.0, 24, 1.5, seed + 77, acc2, 0.55);
        cv
    }

    /// Neutral procedural desktop to judge the transparent mode against.
    fn wallpaper(x: u32, y: u32) -> [f32; 3] {
        let (u, v) = (x as f32 / W as f32, y as f32 / H as f32);
        let mut c = [0.32 + 0.25 * u, 0.36 + 0.12 * v, 0.44 - 0.1 * u];
        for (cx, cy, r, tint) in [(0.2, 0.3, 0.25, [0.9, 0.6, 0.4]), (0.75, 0.7, 0.3, [0.3, 0.5, 0.8]), (0.55, 0.15, 0.18, [0.8, 0.8, 0.7])]
        {
            let d = ((u - cx).powi(2) * 3.2 + (v - cy).powi(2)).sqrt() / r;
            let k = (1.0 - d).clamp(0.0, 1.0).powf(1.5) * 0.35;
            for i in 0..3 {
                c[i] = c[i] * (1.0 - k) + tint[i] * k;
            }
        }
        if (0.06..0.36).contains(&u) && (0.62..0.94).contains(&v) {
            c = if v < 0.655 { [0.86, 0.87, 0.9] } else { [0.97, 0.97, 0.98] };
            if (0.08..0.3).contains(&u) && ((v * 60.0) as i32) % 3 == 0 && v > 0.68 {
                c = [0.55, 0.57, 0.6];
            }
        }
        c
    }

    struct State {
        name: &'static str,
        mode_a: [f32; 4],
        mode_b: [f32; 4],
        accent: u32,
        accent2: u32,
        audio: [f32; 4],
        pulse: f32,
        mem_pulse: f32,
        flicker: f32,
        alarm: f32,
        lock: [f32; 4],
    }

    const fn state(name: &'static str, mode_a: [f32; 4], mode_b: [f32; 4], accent: u32, accent2: u32) -> State {
        State {
            name,
            mode_a,
            mode_b,
            accent,
            accent2,
            audio: [0.02, 0.0, 0.0, 0.05],
            pulse: 0.0,
            mem_pulse: 0.0,
            flicker: 0.0,
            alarm: 0.0,
            lock: [0.0; 4],
        }
    }

    fn states() -> Vec<State> {
        let idle = [1.0, 0.0, 0.0, 0.0];
        vec![
            State { lock: [1.0, 0.0, 0.0, 6.0], ..state("sealed", idle, [0.0; 4], 0xFF3B1F, 0xFFB08A) },
            State { lock: [0.25, 0.8, 0.0, 0.3], pulse: 0.5, ..state("unlock", idle, [0.0; 4], 0xFF3B1F, 0xFFB08A) },
            state("idle", idle, [0.0; 4], 0xFF3B1F, 0xFFB08A),
            State { audio: [0.62, 0.0, 1.0, 0.58], ..state("listening", [0.0, 1.0, 0.0, 0.0], [0.0; 4], 0xFF5A2E, 0xFFD2B8) },
            State { audio: [0.0, 0.0, 1.0, 0.2], flicker: 0.35, ..state("thinking", [0.0, 0.0, 1.0, 0.0], [0.0; 4], 0xFF4A6A, 0xFFB3C8) },
            State {
                audio: [0.0, 0.0, 1.0, 0.15],
                pulse: 0.72,
                flicker: 0.1,
                ..state("executing", [0.0, 0.0, 0.0, 1.0], [0.0; 4], 0xFF8A2A, 0xFFE3A8)
            },
            State { audio: [0.0; 4], flicker: 0.6, alarm: 0.85, ..state("halted", [0.0; 4], [1.0, 0.0, 0.0, 0.0], 0xFF3B1F, 0xFFB08A) },
            State {
                audio: [0.0, 0.74, 1.0, 0.68],
                mem_pulse: 0.55,
                ..state("speaking", [0.0; 4], [0.0, 1.0, 0.0, 0.0], 0xFF6040, 0xFFF0E6)
            },
            State { audio: [0.0; 4], ..state("confirm", idle, [0.0, 0.0, 1.0, 0.62], 0xFF7A2A, 0xFFE0B0) },
            State { lock: [0.0, 0.0, 0.65, 40.0], pulse: 0.3, ..state("directive", [0.0, 0.0, 1.0, 0.0], [0.0; 4], 0xFF4A3A, 0xFFC8B0) },
        ]
    }

    fn core_params(st: &State, t: f32, transparent: bool) -> CoreParams {
        let (a, b) = (srgb(st.accent), srgb(st.accent2));
        let mut p = CoreParams {
            res: [W as f32, H as f32, 1.0 / W as f32, 1.0 / H as f32],
            time: [t, 1.0 / 60.0, 600.0, if transparent { 1.0 } else { 0.0 }],
            center: [800.0, 396.0, 230.0, 1.0],
            parallax: [0.18, -0.12, 18.0, 1.05],
            mode_a: st.mode_a,
            mode_b: st.mode_b,
            audio: st.audio,
            telem: [0.37, 0.58, 0.42, 0.27],
            color_a: [a[0], a[1], a[2], 1.0],
            color_b: [b[0], b[1], b[2], 1.0],
            color_alert: [1.0, 0.04, 0.06, st.alarm],
            backdrop: [0.008, 0.004, 0.005, 0.5],
            misc: [12.0, st.pulse, st.mem_pulse, 0.0],
            lock: st.lock,
            ..Default::default()
        };
        let voice = st.audio[0].max(st.audio[1]);
        let bins: Vec<f32> = (0..48)
            .map(|i| {
                let x = i as f32;
                let f0 = 3.2 + 0.6 * (t * 1.3).sin();
                let v: f32 = (1..7).map(|k| (-((x - f0 * k as f32 * 1.9) / 1.6).powi(2)).exp() / (k as f32).sqrt()).sum();
                (v * voice * (0.75 + 0.25 * (t * 7.0 + x).sin()) + 0.02).min(1.0)
            })
            .collect();
        CoreParams::pack(&mut p.spectrum, &bins);
        let cores: Vec<f32> = (0..12).map(|i| ((i as f32 * 1.7 + t).sin() * 0.5 + 0.5).powf(1.6) * 0.95 + 0.04).collect();
        CoreParams::pack(&mut p.cores, &cores);
        let hist: Vec<f32> = (0..64)
            .map(|i| 0.33 + 0.18 * (i as f32 * 0.21).sin() + 0.1 * (i as f32 * 0.77 + 1.0).sin() + if i > 52 { 0.2 } else { 0.0 })
            .collect();
        CoreParams::pack(&mut p.history, &hist);
        p
    }

    fn wing_fx(rect: [f32; 4], hinge: Hinge, cam: &WingCamera, tint: [f32; 3], flicker: f32) -> (WingFx, [[f32; 2]; 4]) {
        let corners = wing_corners(rect, hinge, 0.33, 0.05, cam);
        let fx = WingFx {
            inv_h: wing_fx_matrix(corners),
            corners: pack_corners(corners),
            look: [0.95, flicker, 36.0, 1.6],
            tint: [tint[0], tint[1], tint[2], 0.09],
        };
        (fx, corners)
    }

    fn upload_wing(device: &wgpu::Device, queue: &wgpu::Queue, cv: &Canvas) -> wgpu::TextureView {
        let size = wgpu::Extent3d { width: cv.w as u32, height: cv.h as u32, depth_or_array_layers: 1 };
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gallery-wing"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: WING_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &cv.rgba8(),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(cv.w as u32 * 4), rows_per_image: Some(cv.h as u32) },
            size,
        );
        tex.create_view(&wgpu::TextureViewDescriptor::default())
    }

    fn glass(rect: [f32; 4], shape: [f32; 4], tint: [f32; 4], rim: [f32; 4]) -> GlassShape {
        GlassShape { rect, shape, tint, rim }
    }

    fn texture(device: &wgpu::Device, label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }

    /// Renders every state in opaque and transparent mode into `KRATOS_GALLERY_DIR`.
    pub(super) fn render() {
        let (device, queue, label) = gpu::headless_device().expect("an offscreen GPU adapter");
        let dir = std::env::var_os("KRATOS_GALLERY_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("kratos-fx-gallery"));
        std::fs::create_dir_all(&dir).expect("gallery dir");
        eprintln!("rendering the fx gallery on {label} into {}", dir.display());
        let scene_tex =
            texture(&device, "gallery-scene", SCENE_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let scene = scene_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let out_tex = texture(
            &device,
            "gallery-out",
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let out = out_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut core = CoreRenderer::new(&device);
        let mut fx = FxRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        fx.resize(&device, W, H);

        let cam = WingCamera { view_center: [W as f32 * 0.5, H as f32 * 0.5], focal: 1.25 * H as f32 };
        let left_rect = [0.03 * W as f32, 0.15 * H as f32, 0.24 * W as f32, 0.68 * H as f32];
        let right_rect = [W as f32 - left_rect[0] - left_rect[2], left_rect[1], left_rect[2], left_rect[3]];
        let (ww, wh) = (left_rect[2] as usize, left_rect[3] as usize);
        let only = std::env::var("KRATOS_GALLERY_ONLY").unwrap_or_default();
        for (si, st) in states().iter().enumerate() {
            if !only.is_empty() && !only.split(',').any(|n| n == st.name) {
                continue;
            }
            let (acc, acc2) = (srgb(st.accent), srgb(st.accent2));
            let (acc, acc2) = if st.lock[0] > 0.5 { (srgb(0x2A7BFF), srgb(0xB8E4FF)) } else { (acc, acc2) };
            let wing_l = upload_wing(&device, &queue, &wing_canvas(ww, wh, false, acc, acc2, 11));
            let wing_r = upload_wing(&device, &queue, &wing_canvas(ww, wh, true, acc, acc2, 23));
            for transparent in [false, true] {
                let t = 17.0 + si as f32 * 3.1;
                let cp = core_params(st, t, transparent);
                let slab = acc2.map(|c| c * 0.5);
                let (lw, lc) = wing_fx(left_rect, Hinge::Right, &cam, slab, st.flicker);
                let (rw, rc) = wing_fx(right_rect, Hinge::Left, &cam, slab, st.flicker);
                let lens_at = |corners: [[f32; 2]; 4]| apply_h(&square_to_quad(corners), [0.5, 150.0 / wh as f32]).unwrap_or([0.0, 0.0]);
                let (ll, rl) = (lens_at(lc), lens_at(rc));
                let tint = [acc[0] * 0.06, acc[1] * 0.06, acc[2] * 0.06, 0.3];
                let rim = [1.4, 0.9, -2.2, 1.8];
                let mut shapes = vec![
                    glass([500.0, 812.0, 600.0, 56.0], [glass_kind::CAPSULE, 28.0, 12.0, 0.6], tint, rim),
                    glass([ll[0] - 82.0, ll[1] - 82.0, 164.0, 164.0], [glass_kind::LENS, 0.0, 18.0, 0.15], [0.0, 0.0, 0.0, 0.12], rim),
                    glass([rl[0] - 82.0, rl[1] - 82.0, 164.0, 164.0], [glass_kind::LENS, 0.0, 18.0, 0.15], [0.0, 0.0, 0.0, 0.12], rim),
                ];
                if st.name == "confirm" {
                    let r = 1.36 * 230.0;
                    shapes.push(glass(
                        [800.0 - r, 396.0 - r, 2.0 * r, 2.0 * r],
                        [glass_kind::RING, 26.0, 10.0, 0.25],
                        [0.0, 0.0, 0.0, 0.1],
                        [1.2, 1.1, -2.2, 2.2],
                    ));
                }
                if st.name == "halted" {
                    shapes.push(glass(
                        [1078.0, 150.0, 84.0, 74.0],
                        [glass_kind::HEXAGON, 0.0, 9.0, 0.5],
                        [0.35, 0.02, 0.02, 0.45],
                        [1.3, 1.2, -2.2, 1.5],
                    ));
                }
                let mut fp = FxParams {
                    res: [W as f32, H as f32, 1.0 / W as f32, 1.0 / H as f32],
                    time: [t, 1.0 / 60.0, 600.0, if transparent { 1.0 } else { 0.0 }],
                    look: [1.0, 0.55, 0.3, 1.2],
                    accent: [acc[0], acc[1], acc[2], 1.0],
                    counts: [shapes.len() as f32, 2.0, 0.0, st.alarm],
                    wings: [lw, rw],
                    ..Default::default()
                };
                for (slot, shape) in fp.glass.iter_mut().zip(&shapes) {
                    *slot = *shape;
                }
                core.reseed();
                let started = std::time::Instant::now();
                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gallery-core") });
                core.render(&queue, &mut enc, &scene, &cp, &Default::default());
                core.render_front(&mut enc, &scene);
                queue.submit(Some(enc.finish()));
                device.poll(wgpu::PollType::wait_indefinitely()).expect("core pass");
                let core_ms = started.elapsed().as_secs_f64() * 1e3;
                let started = std::time::Instant::now();
                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gallery-fx") });
                fx.render(&device, &queue, &mut enc, &out, &scene, [&wing_l, &wing_r], &fp);
                queue.submit(Some(enc.finish()));
                device.poll(wgpu::PollType::wait_indefinitely()).expect("fx passes");
                let fx_ms = started.elapsed().as_secs_f64() * 1e3;
                let mut rgba = gpu::read_rgba(&device, &queue, &out_tex, W, H).expect("readback");
                if transparent {
                    for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
                        let wall = wallpaper(i as u32 % W, i as u32 / W).map(|c| c.powf(1.0 / 2.2));
                        let a = f32::from(px[3]) / 255.0;
                        for k in 0..3 {
                            px[k] = (f32::from(px[k]) + (1.0 - a) * wall[k] * 255.0).min(255.0) as u8;
                        }
                        px[3] = 255;
                    }
                }
                let name = format!("{}-{}.png", st.name, if transparent { "transparent" } else { "opaque" });
                image::save_buffer(dir.join(&name), &rgba, W, H, image::ColorType::Rgba8).expect("png");
                eprintln!("  wrote {name} (core {core_ms:.0} ms, fx {fx_ms:.0} ms on {label})");
            }
        }
    }
}
