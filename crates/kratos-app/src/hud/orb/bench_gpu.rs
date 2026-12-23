//! GPU frame-time bench for the HUD and the overlay orb (`#[ignore]`d: needs a
//! GPU with timestamp queries). Writes `bench.txt` (adapter + milliseconds per
//! frame) next to the gallery so every performance claim has a file behind it:
//!
//! `KRATOS_HUD3_DIR=… cargo test -p kratos-app bench_gpu_frames -- --ignored --nocapture`
//!
//! GPU time is measured with timestamp queries around one frame's submission
//! while the queue is still busy with earlier work, so CPU recording time
//! (unoptimised in test builds) is not part of the figure.

use super::sim::Sim;
use super::stage::{OrbStage, OutputMode, StageFrame, ORB_FRACTION};
use super::OrbInput;
use crate::hud::core::CoreRenderer;
use crate::hud::frame::TaskPhase;
use crate::hud::frame::SCENE_FORMAT;
use crate::hud::gpu::{self, Renderer};
use crate::hud::text::TextRenderer;

const W: u32 = 1600;
const H: u32 = 900;
const SAMPLES: usize = 60;
/// Heavy core passes queued before each sample so the GPU never starves.
const BALLAST: usize = 24;

fn target(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kratos-bench"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn device_with_timestamps() -> (wgpu::Device, wgpu::Queue, String) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .expect("a hardware adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("kratos-bench"),
        required_features: wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
        required_limits: gpu::device_limits(&adapter),
        ..Default::default()
    }))
    .expect("a device with timestamp queries");
    (device, queue, gpu::adapter_label(&adapter))
}

struct Timer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    ballast: CoreRenderer,
    ballast_view: wgpu::TextureView,
}

impl Timer {
    fn new(device: &wgpu::Device) -> Self {
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Timestamp, count: 2 });
        let buffer = |usage| device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage, mapped_at_creation: false });
        let ballast_view = target(device, W, H, SCENE_FORMAT).create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            queries,
            resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            ballast: CoreRenderer::new(device),
            ballast_view,
        }
    }

    /// Median GPU milliseconds of the work `frame` submits.
    fn measure(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mut frame: impl FnMut(&mut Sim), mode: usize) -> f64 {
        let mut sim = Sim::new(mode);
        let ballast = sim.frame(W, H).core;
        let mut samples = Vec::with_capacity(SAMPLES);
        for i in 0..SAMPLES + 5 {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            for _ in 0..BALLAST {
                self.ballast.render(queue, &mut enc, &self.ballast_view, &ballast, &Default::default());
            }
            enc.write_timestamp(&self.queries, 0);
            queue.submit(Some(enc.finish()));
            sim.step();
            frame(&mut sim);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            enc.write_timestamp(&self.queries, 1);
            enc.resolve_query_set(&self.queries, 0..2, &self.resolve, 0);
            enc.copy_buffer_to_buffer(&self.resolve, 0, &self.read, 0, 16);
            queue.submit(Some(enc.finish()));
            let slice = self.read.slice(..);
            slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
            device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
            {
                let data = slice.get_mapped_range().expect("range");
                let t: &[u64] = bytemuck::cast_slice(&data);
                if i >= 5 {
                    samples.push(t[1].saturating_sub(t[0]) as f64 * f64::from(queue.get_timestamp_period()) / 1e6);
                }
            }
            self.read.unmap();
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }
}

#[test]
#[ignore = "needs a GPU; writes timings"]
fn bench_gpu_frames() {
    let (device, queue, label) = device_with_timestamps();
    let dir = std::env::var_os("KRATOS_HUD3_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("kratos-hud3"));
    std::fs::create_dir_all(&dir).expect("bench dir");
    let mut report = format!("adapter: {label}\nGPU ms per frame, median of {SAMPLES} timestamped samples\n");
    let mut timer = Timer::new(&device);

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = target(&device, W, H, format);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut renderer = Renderer::new(&device, format, W, H, 12_000);
    let mut text = TextRenderer::new(&device, &queue, format, 1);
    renderer.set_wing_size(&device, (384, 612));
    for (mode, name) in super::sim::MODES.iter().enumerate() {
        let ms = timer.measure(&device, &queue, |sim| renderer.render(&device, &queue, &view, &sim.frame(W, H), &mut text), mode);
        report += &format!("hud {W}x{H} {name}: {ms:.3}\n");
    }

    let mut tasks = crate::hud::frame::OrbitTasks::EMPTY;
    for (id, phase) in [(1, TaskPhase::Failed), (2, TaskPhase::NeedsYou), (3, TaskPhase::Running)] {
        tasks.push(crate::hud::frame::OrbitTask { id, progress: Some(0.6), activity: 0.5, phase });
    }
    let ms = timer.measure(
        &device,
        &queue,
        |sim| {
            let mut sim = sim.clone();
            sim.tasks = tasks;
            renderer.render(&device, &queue, &view, &sim.frame(W, H), &mut text);
        },
        OrbInput::EXECUTING,
    );
    report += &format!("hud {W}x{H} executing, 3 tasks: {ms:.3}\n");

    for side in [120u32, 180] {
        let orb_tex = target(&device, side, side, format);
        let orb_view = orb_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut stage = OrbStage::new(&device, format, OutputMode::Premultiplied, 12_000, (side, side));
        let ms = timer.measure(
            &device,
            &queue,
            |sim| {
                let input: OrbInput = sim.orb_input();
                let frame = StageFrame {
                    satellites: Default::default(),
                    center: [side as f32 * 0.5; 2],
                    orb_radius: side as f32 * ORB_FRACTION,
                    window_radius: side as f32 * 0.5,
                    color: [1.0, 0.231, 0.122],
                    input: &input,
                    panel: None,
                    caption: None,
                    press: 0.0,
                };
                stage.render(&device, &queue, &orb_view, &frame);
            },
            0,
        );
        report += &format!("overlay {side}px idle: {ms:.3}\n");
    }
    eprint!("{report}");
    std::fs::write(dir.join("bench.txt"), report).expect("write bench.txt");
}
