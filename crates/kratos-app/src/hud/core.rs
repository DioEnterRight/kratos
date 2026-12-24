//! The aperture core: two draws of `shaders/core.wgsl` into the premultiplied
//! HDR scene ([`SCENE_FORMAT`]) around the particle heart. [`CoreRenderer::render`]
//! clears the target and paints what lies behind the heart;
//! [`CoreRenderer::render_front`] paints the camera aperture and the near half
//! of the task orbit over it.
//!
//! The shader is a pure function of [`CoreParams`] except for what has history:
//! rotations that stop, align and morph, the voice level behind the pressure
//! waves and the satellites of the running tasks. [`Motion`] integrates those
//! on the CPU every frame (a few dozen flops, no allocation).

use super::frame::{CoreParams, OrbitTask, OrbitTasks, TaskPhase, MAX_TASKS, SCENE_FORMAT};
use bytemuck::{Pod, Zeroable};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// WGSL source of the core passes.
pub const CORE_WGSL: &str = include_str!("shaders/core.wgsl");

/// Lean of the core plane with the cursor centred (rad, top edge away from the viewer).
const BASE_PITCH: f32 = 0.16;
/// Cursor tilt of the core plane per unit of parallax offset at 24 px strength (rad).
const CURSOR_TILT: f32 = 0.085;
/// Alignment spring rate (1/s) while executing / authorising (~280 ms to settle).
const ALIGN_RATE: f32 = 14.0;
/// Decay of the rim flash that marks a mode change, 1/s.
const FLASH_DECAY: f32 = 3.2;
/// Voice level samples kept for the pressure waves, and how often one is taken.
const WAVE_SAMPLES: usize = 32;
const WAVE_HZ: f32 = 30.0;
/// The task orbit (mirrored in `core.wgsl`): radius as a fraction of R, the
/// vertical squash of the circle and its tilt (rad).
pub const ORBIT_R: f32 = 1.18;
pub const ORBIT_SQUASH: f32 = 0.34;
pub const ORBIT_TILT: f32 = -0.20;
/// Where a task that needs the owner (or failed) drifts to.
const ATTENTION_R: f32 = 1.34;
/// Orbit angle where the first of them waits (near right), and the step to the next
/// (up the outside, clear of the level ring).
const ATTENTION_ANGLE: f32 = 0.55;
const ATTENTION_STEP: f32 = -0.46;
/// Radius a satellite launches from and docks into.
const DOCK_R: f32 = 0.45;

/// Screen offset (in units of R, +y down) of a satellite at `angle` on an orbit
/// of `radius`, and its depth -1..1 (positive is toward the viewer). Mirrors
/// `orbit_pos` in the shader, so labels and hit tests line up with the pixels.
pub fn orbit_point(angle: f32, radius: f32) -> ([f32; 2], f32) {
    let flat = [angle.cos() * radius, angle.sin() * ORBIT_SQUASH * radius];
    let (st, ct) = ORBIT_TILT.sin_cos();
    ([flat[0] * ct - flat[1] * st, flat[0] * st + flat[1] * ct], angle.sin())
}

/// One satellite's orbit, kept across frames by task id.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Satellite {
    pub id: u64,
    pub angle: f32,
    /// Fraction of R.
    pub radius: f32,
    /// 0..1 visibility; a free slot has 0.
    pub alpha: f32,
    progress: Option<f32>,
    activity: f32,
    phase: TaskPhase,
    /// Still listed by the caller.
    listed: bool,
    used: bool,
}

impl Satellite {
    fn follow(&mut self, task: &OrbitTask) {
        self.progress = task.progress.filter(|p| p.is_finite()).map(|p| p.clamp(0.0, 1.0));
        self.activity = if task.activity.is_finite() { task.activity.clamp(0.0, 1.0) } else { 0.0 };
        self.phase = task.phase;
        self.listed = true;
    }
}

/// The shortest signed way from `from` to `to` (rad).
fn turn_toward(from: f32, to: f32) -> f32 {
    (to - from + PI).rem_euclid(TAU) - PI
}

/// Exponential approach, framerate independent.
fn approach(value: f32, target: f32, rate: f32, dt: f32) -> f32 {
    value + (target - value) * (1.0 - (-rate * dt).exp())
}

impl Satellite {
    pub fn phase(&self) -> TaskPhase {
        self.phase
    }

    /// Completion 0..1, when the task knows it.
    pub fn progress(&self) -> Option<f32> {
        self.progress
    }
}

/// The satellites of the running tasks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Orbit {
    pub sats: [Satellite; MAX_TASKS],
    /// A satellite is still launching, fading or gliding into place.
    pub settling: bool,
}

impl Orbit {
    /// Advances every satellite by `dt`. `still` (reduced motion) places them
    /// evenly and at rest instead.
    pub fn step(&mut self, tasks: &OrbitTasks, dt: f32, still: bool) {
        for sat in &mut self.sats {
            sat.listed = false;
        }
        for task in tasks.as_slice() {
            let known = self.sats.iter().position(|s| s.used && s.id == task.id);
            let slot = known.or_else(|| {
                // a task that finished before it was ever shown needs no satellite
                (task.phase != TaskPhase::Done).then(|| self.sats.iter().position(|s| !s.used)).flatten()
            });
            let Some(slot) = slot else { continue };
            if known.is_none() {
                // launch from the core, spaced by the golden angle
                let angle = wrap(1.0 + slot as f32 * 2.399_963, TAU);
                self.sats[slot] = Satellite { id: task.id, angle, radius: DOCK_R, used: true, ..Satellite::default() };
            }
            self.sats[slot].follow(task);
        }
        let shown = self.sats.iter().filter(|s| s.used).count().max(1);
        let mut rank = 0;
        let mut waiting = 0;
        self.settling = false;
        for sat in &mut self.sats {
            if !sat.used {
                continue;
            }
            let attention = matches!(sat.phase, TaskPhase::NeedsYou | TaskPhase::Failed);
            let berth = ATTENTION_ANGLE + waiting as f32 * ATTENTION_STEP;
            waiting += usize::from(attention);
            let docking = sat.listed && sat.phase == TaskPhase::Done;
            let (radius, alpha) = match (sat.listed, sat.phase) {
                (false, _) => (sat.radius, 0.0),
                (true, TaskPhase::Done) => (DOCK_R, if sat.radius < DOCK_R + 0.12 { 0.0 } else { 1.0 }),
                (true, _) if attention => (ATTENTION_R, 1.0),
                (true, _) => (ORBIT_R, 1.0),
            };
            if still {
                sat.angle = if attention { berth } else { ATTENTION_ANGLE + rank as f32 * TAU / shown as f32 };
                sat.radius = radius;
                sat.alpha = if docking { 0.0 } else { alpha };
            } else {
                if attention {
                    // glide to the near right side, where it is easy to see, and wait
                    // there side by side
                    sat.angle += turn_toward(sat.angle, berth) * (1.0 - (-2.2 * dt).exp());
                } else {
                    let speed = if docking { 1.6 } else { 0.42 + 0.6 * sat.activity };
                    sat.angle += speed * dt;
                }
                sat.angle = wrap(sat.angle, TAU);
                sat.radius = approach(sat.radius, radius, if docking { 3.5 } else { 5.0 }, dt);
                sat.alpha = approach(sat.alpha, alpha, 8.0, dt);
                self.settling |= (sat.radius - radius).abs() > 0.01
                    || (sat.alpha - alpha).abs() > 0.02
                    || (attention && turn_toward(sat.angle, berth).abs() > 0.03);
            }
            rank += 1;
            if !sat.listed && sat.alpha < 0.01 {
                *sat = Satellite::default();
            }
        }
    }

    /// Visible satellites.
    pub fn visible(&self) -> impl Iterator<Item = &Satellite> {
        self.sats.iter().filter(|s| s.used && s.alpha >= 0.01)
    }

    /// Screen direction (clockwise from 12 o'clock) of the newest running task,
    /// or 3 o'clock when there is none.
    fn heading(&self, tasks: &OrbitTasks) -> f32 {
        tasks
            .as_slice()
            .iter()
            .rev()
            .find(|t| t.phase == TaskPhase::Running)
            .and_then(|t| self.sats.iter().find(|s| s.used && s.id == t.id))
            .map_or(FRAC_PI_2, |s| {
                let (p, _) = orbit_point(s.angle, s.radius);
                p[0].atan2(-p[1])
            })
    }
}

/// What the level ring shows for the newest running task (the one the aperture
/// points at): kind (0 no task, 1 known share, 2 length unknown) and share.
fn ring_progress(tasks: &OrbitTasks) -> [f32; 2] {
    match tasks.as_slice().iter().rev().find(|t| t.phase == TaskPhase::Running) {
        None => [0.0, 0.0],
        Some(t) => t.progress.filter(|p| p.is_finite()).map_or([2.0, 0.0], |p| [1.0, p.clamp(0.0, 1.0)]),
    }
}

/// Uniform block mirrored by `CoreMotion` in `core.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CoreMotion {
    /// Aperture turn and frame turn (rad), flow and fold phases (cycles).
    pub spin: [f32; 4],
    /// Task direction (rad), mode-change rim flash, wave fraction, satellite count.
    pub aim: [f32; 4],
    /// Core-plane x axis (xyz) and perspective focal length (px).
    pub axis_x: [f32; 4],
    /// Core-plane y axis (xyz).
    pub axis_y: [f32; 4],
    /// Core-plane normal (xyz).
    pub axis_n: [f32; 4],
    /// Voice level history, newest first.
    pub wave: [[f32; 4]; WAVE_SAMPLES / 4],
    /// Orbit angle, radius, progress (-1 unknown), alpha.
    pub sat: [[f32; 4]; MAX_TASKS],
    /// Phase, activity, unused, unused.
    pub tag: [[f32; 4]; MAX_TASKS],
}

/// CPU-side state of everything with history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    turn: f32,
    frame: f32,
    flow: f32,
    fold: f32,
    heading: f32,
    /// The heading task's progress: kind (0 none, 1 known, 2 unknown), share.
    progress: [f32; 2],
    flash: f32,
    wave: [f32; WAVE_SAMPLES],
    wave_clock: f32,
    orbit: Orbit,
    mode: Option<usize>,
    seeded: bool,
}

/// Index of the strongest mode weight (idle, listening, thinking, executing, halted, speaking).
fn dominant_mode(p: &CoreParams) -> usize {
    let w = [p.mode_a[0], p.mode_a[1], p.mode_a[2], p.mode_a[3], p.mode_b[0], p.mode_b[1]];
    let mut best = 0;
    for (i, v) in w.iter().enumerate() {
        if v.is_finite() && *v > w[best] + 1e-4 {
            best = i;
        }
    }
    best
}

fn wrap(value: f32, period: f32) -> f32 {
    let v = value.rem_euclid(period);
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / len, v[1] / len, v[2] / len]
}

/// The rim of the aperture repeats every eighth of a turn.
const BLADE_PERIOD: f32 = TAU / 8.0;

impl Motion {
    /// Advances by the frame's dt under the frame's mode weights and tasks.
    pub fn step(&mut self, p: &CoreParams, tasks: &OrbitTasks) {
        let still = p.misc[3] > 0.5;
        let dt = if p.time[1].is_finite() { p.time[1].clamp(0.0, 0.1) } else { 0.0 };
        if !self.seeded {
            // deterministic start: as if the frame had turned at rest speed since t = 0
            let t = if p.time[0].is_finite() { p.time[0] } else { 0.0 };
            self.turn = 0.0;
            self.frame = wrap(0.03 * t, TAU);
            self.heading = FRAC_PI_2;
            self.progress = ring_progress(tasks);
            self.mode = Some(dominant_mode(p));
            self.seeded = true;
            self.orbit.step(tasks, 0.0, still);
            return;
        }
        let [_, listening, thinking, executing] = p.mode_a.map(|w| w.clamp(0.0, 1.0));
        let [halted, speaking, confirm, hold] = p.mode_b.map(|w| w.clamp(0.0, 1.0));
        let sealed = p.lock[0].clamp(0.0, 1.0);
        let live = if still { 0.0 } else { (1.0 - halted) * (1.0 - sealed) };

        self.orbit.step(tasks, dt * (1.0 - halted), still);
        let target = self.orbit.heading(tasks);
        let [kind, share] = ring_progress(tasks);
        let glide = kind == 1.0 && self.progress[0] == 1.0;
        self.progress = [kind, if glide { approach(self.progress[1], share, 6.0, dt) } else { share }];
        self.heading = wrap(self.heading + turn_toward(self.heading, target) * (1.0 - (-6.0 * dt).exp()), TAU);

        // the aperture turns while thinking and lines a blade up with the task
        // while acting or asking
        let align = executing.max(confirm * (0.4 + 0.6 * hold));
        self.turn += 0.55 * thinking * (1.0 - align) * live * dt;
        if live > 0.0 && align > 0.0 {
            let want = if executing > 0.0 { self.heading } else { 0.0 };
            let goal = want + ((self.turn - want) / BLADE_PERIOD).round() * BLADE_PERIOD;
            self.turn += (goal - self.turn) * (1.0 - (-ALIGN_RATE * align * dt).exp());
        }
        self.turn = wrap(self.turn, TAU);
        self.frame = wrap(self.frame + (0.03 + 0.10 * thinking + 0.04 * listening) * live * (1.0 - align) * dt, TAU);
        self.flow = wrap(self.flow + 1.1 * executing * live * dt, 1.0);
        self.fold = wrap(self.fold + 0.75 * thinking * live * dt, 1.0);

        // the voice level behind the pressure waves: what KRATOS is saying, or
        // what it hears
        let level = (p.audio[1].clamp(0.0, 1.0) * speaking).max(p.audio[0].clamp(0.0, 1.0) * listening);
        self.wave_clock += dt * WAVE_HZ;
        while self.wave_clock >= 1.0 {
            self.wave_clock -= 1.0;
            self.wave.copy_within(0..WAVE_SAMPLES - 1, 1);
            self.wave[0] = level;
        }

        let mode = dominant_mode(p);
        self.flash *= (-FLASH_DECAY * dt).exp();
        if self.mode != Some(mode) {
            self.flash = 1.0;
            self.mode = Some(mode);
        }
    }

    /// The uniform block for the frame (`step` first).
    pub fn uniform(&self, p: &CoreParams) -> CoreMotion {
        let still = if p.misc[3] > 0.5 { 0.0 } else { 1.0 };
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let strength = (finite(p.parallax[2]) / 24.0).clamp(0.0, 1.5) * still;
        let cx = finite(p.parallax[0]).clamp(-1.0, 1.0);
        let cy = finite(p.parallax[1]).clamp(-1.0, 1.0);
        let yaw = cx * CURSOR_TILT * strength;
        let pitch = BASE_PITCH - cy * CURSOR_TILT * strength;
        let x = [yaw.cos(), 0.0, yaw.sin()];
        let y0 = [0.0, pitch.cos(), -pitch.sin()];
        let dot = x[0] * y0[0] + x[1] * y0[1] + x[2] * y0[2];
        let y = normalize([y0[0] - dot * x[0], y0[1] - dot * x[1], y0[2] - dot * x[2]]);
        let n = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
        let focal = (1.25 * finite(p.res[1])).max(64.0);

        let mut out = CoreMotion {
            spin: [self.turn, self.frame, self.flow, self.fold],
            aim: [self.heading, self.flash, self.wave_clock.clamp(0.0, 1.0), 0.0],
            axis_x: [x[0], x[1], x[2], focal],
            axis_y: [y[0], y[1], y[2], self.progress[1]],
            axis_n: [n[0], n[1], n[2], self.progress[0]],
            ..CoreMotion::default()
        };
        for (i, level) in self.wave.iter().enumerate() {
            out.wave[i / 4][i % 4] = *level;
        }
        let mut count = 0;
        for sat in self.orbit.visible() {
            out.sat[count] = [sat.angle, sat.radius, sat.progress.unwrap_or(-1.0), sat.alpha];
            out.tag[count] = [f32::from(sat.phase as u8), sat.activity, 0.0, 0.0];
            count += 1;
        }
        out.aim[3] = count as f32;
        out
    }
}

/// The two core passes.
pub struct CoreRenderer {
    back: wgpu::RenderPipeline,
    front: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    params: wgpu::Buffer,
    motion_buffer: wgpu::Buffer,
    motion: Motion,
}

impl CoreRenderer {
    /// Builds the pipelines (they render into [`SCENE_FORMAT`]).
    pub fn new(device: &wgpu::Device) -> Self {
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let layout = device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("kratos-core"), entries: &[uniform(0), uniform(1)] });
        let buffer = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let params = buffer("kratos-core-params", std::mem::size_of::<CoreParams>());
        let motion_buffer = buffer("kratos-core-motion", std::mem::size_of::<CoreMotion>());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kratos-core"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: motion_buffer.as_entire_binding() },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kratos-core"),
            source: wgpu::ShaderSource::Wgsl(crate::hud::frame::wgsl(&["core.wgsl"], CORE_WGSL)),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-core"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |label, vertex: &str, fragment: &str, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: SCENE_FORMAT, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let back = pipeline("kratos-core", "vs_main", "fs_main", None);
        let front = pipeline("kratos-core-front", "vs_front", "fs_front", Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        Self { back, front, bind_group, params, motion_buffer, motion: Motion::default() }
    }

    /// Records the back pass into `encoder`, clearing `target`. The uniforms go
    /// through `queue.write_buffer`, so submit the encoder before rendering the
    /// core again.
    pub fn render(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        params: &CoreParams,
        tasks: &OrbitTasks,
    ) {
        self.motion.step(params, tasks);
        let motion = self.motion.uniform(params);
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
        queue.write_buffer(&self.motion_buffer, 0, bytemuck::bytes_of(&motion));
        let mut pass = begin(encoder, "kratos-core", target, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        pass.set_pipeline(&self.back);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Records the aperture and the near satellites over `target` (after the
    /// heart, same frame as [`CoreRenderer::render`]).
    pub fn render_front(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        let mut pass = begin(encoder, "kratos-core-front", target, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.front);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..4, 0..1);
    }

    /// Restarts from `time` on the next frame (offscreen galleries).
    #[cfg(test)]
    pub(crate) fn reseed(&mut self) {
        self.motion = Motion::default();
    }
}

fn begin<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    pub(crate) fn validated(name: &str, source: &str) -> naga::Module {
        let module =
            naga::front::wgsl::parse_str(source).unwrap_or_else(|e| panic!("{name} failed to parse:\n{}", e.emit_to_string(source)));
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} failed validation: {e:?}"));
        module
    }

    /// Size of the struct behind the named global, as naga lays it out for WGSL.
    pub(crate) fn global_size(module: &naga::Module, name: &str) -> usize {
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx()).expect("layout");
        let (_, var) =
            module.global_variables.iter().find(|(_, v)| v.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no global `{name}`"));
        layouter[var.ty].size as usize
    }

    pub(crate) fn has_entry(module: &naga::Module, name: &str) -> bool {
        module.entry_points.iter().any(|e| e.name == name)
    }

    /// Member names and byte offsets of the named WGSL struct, as naga lays them out.
    pub(crate) fn member_offsets(module: &naga::Module, name: &str) -> Vec<(String, usize)> {
        let (_, ty) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no struct `{name}`"));
        match &ty.inner {
            naga::TypeInner::Struct { members, .. } => {
                members.iter().map(|m| (m.name.clone().unwrap_or_default(), m.offset as usize)).collect()
            }
            other => panic!("`{name}` is not a struct: {other:?}"),
        }
    }

    #[test]
    fn the_level_ring_shows_only_the_running_tasks_real_progress() {
        let show = |list: &[(TaskPhase, Option<f32>)]| {
            let mut tasks = OrbitTasks::EMPTY;
            for (id, &(phase, progress)) in (1..).zip(list) {
                tasks.push(crate::hud::frame::OrbitTask { id, progress, activity: 0.5, phase });
            }
            ring_progress(&tasks)
        };
        assert_eq!(show(&[]), [0.0, 0.0]);
        assert_eq!(show(&[(TaskPhase::Failed, Some(0.4)), (TaskPhase::NeedsYou, Some(0.6))]), [0.0, 0.0], "nothing runs");
        assert_eq!(show(&[(TaskPhase::Running, Some(0.2)), (TaskPhase::Running, Some(0.65))]), [1.0, 0.65], "the newest one");
        assert_eq!(show(&[(TaskPhase::Running, Some(1.7))]), [1.0, 1.0]);
        assert_eq!(show(&[(TaskPhase::Running, None)]), [2.0, 0.0], "length unknown");
        assert_eq!(show(&[(TaskPhase::Running, Some(f32::NAN))]), [2.0, 0.0]);
    }

    #[test]
    fn core_shader_validates_and_mirrors_the_contract() {
        let module = validated("core.wgsl", CORE_WGSL);
        for entry in ["vs_main", "fs_main", "vs_front", "fs_front"] {
            assert!(has_entry(&module, entry), "{entry}");
        }
        assert_eq!(global_size(&module, "u"), std::mem::size_of::<CoreParams>());
        assert_eq!(global_size(&module, "m"), std::mem::size_of::<CoreMotion>());
        let expect = |pairs: &[(&str, usize)]| pairs.iter().map(|(n, o)| (n.to_string(), *o)).collect::<Vec<_>>();
        assert_eq!(
            member_offsets(&module, "CoreParams"),
            expect(&[
                ("res", std::mem::offset_of!(CoreParams, res)),
                ("time", std::mem::offset_of!(CoreParams, time)),
                ("center", std::mem::offset_of!(CoreParams, center)),
                ("parallax", std::mem::offset_of!(CoreParams, parallax)),
                ("mode_a", std::mem::offset_of!(CoreParams, mode_a)),
                ("mode_b", std::mem::offset_of!(CoreParams, mode_b)),
                ("audio", std::mem::offset_of!(CoreParams, audio)),
                ("telem", std::mem::offset_of!(CoreParams, telem)),
                ("color_a", std::mem::offset_of!(CoreParams, color_a)),
                ("color_b", std::mem::offset_of!(CoreParams, color_b)),
                ("color_alert", std::mem::offset_of!(CoreParams, color_alert)),
                ("backdrop", std::mem::offset_of!(CoreParams, backdrop)),
                ("spectrum", std::mem::offset_of!(CoreParams, spectrum)),
                ("cores", std::mem::offset_of!(CoreParams, cores)),
                ("history", std::mem::offset_of!(CoreParams, history)),
                ("misc", std::mem::offset_of!(CoreParams, misc)),
                ("lock", std::mem::offset_of!(CoreParams, lock)),
            ])
        );
        assert_eq!(
            member_offsets(&module, "CoreMotion"),
            expect(&[
                ("spin", std::mem::offset_of!(CoreMotion, spin)),
                ("aim", std::mem::offset_of!(CoreMotion, aim)),
                ("axis_x", std::mem::offset_of!(CoreMotion, axis_x)),
                ("axis_y", std::mem::offset_of!(CoreMotion, axis_y)),
                ("axis_n", std::mem::offset_of!(CoreMotion, axis_n)),
                ("wave", std::mem::offset_of!(CoreMotion, wave)),
                ("sat", std::mem::offset_of!(CoreMotion, sat)),
                ("tag", std::mem::offset_of!(CoreMotion, tag)),
            ])
        );
        assert!(std::mem::size_of::<CoreMotion>() as u64 <= wgpu::Limits::downlevel_defaults().max_uniform_buffer_binding_size);
    }

    fn params(time: f32, dt: f32) -> CoreParams {
        CoreParams {
            time: [time, dt, 0.0, 1.0],
            res: [1600.0, 900.0, 1.0 / 1600.0, 1.0 / 900.0],
            mode_a: [1.0, 0.0, 0.0, 0.0],
            ..Default::default()
        }
    }

    const NONE: OrbitTasks = OrbitTasks::EMPTY;
    const DT: f32 = 1.0 / 60.0;

    fn run(m: &mut Motion, p: &CoreParams, tasks: &OrbitTasks, frames: usize) {
        for _ in 0..frames {
            m.step(p, tasks);
        }
    }

    fn tasks(list: &[(u64, TaskPhase)]) -> OrbitTasks {
        let mut t = OrbitTasks::default();
        for &(id, phase) in list {
            assert!(t.push(OrbitTask { id, progress: Some(0.5), activity: 0.5, phase }));
        }
        t
    }

    #[test]
    fn first_frame_seeds_deterministically_from_time() {
        let mut a = Motion::default();
        let mut b = Motion::default();
        a.step(&params(12.5, 0.016), &NONE);
        b.step(&params(12.5, 0.9), &NONE);
        assert_eq!(a, b);
        assert!((a.uniform(&params(12.5, 0.0)).spin[1] - wrap(0.03 * 12.5, TAU)).abs() < 1e-5);
    }

    #[test]
    fn halted_sealed_and_reduced_motion_hold_still() {
        for frozen in [
            CoreParams { mode_a: [0.0; 4], mode_b: [1.0, 0.0, 0.0, 0.0], ..params(3.0, DT) },
            CoreParams { misc: [8.0, 0.0, 0.0, 1.0], ..params(3.0, DT) },
            CoreParams { lock: [1.0, 0.0, 0.0, 4.0], ..params(3.0, DT) },
        ] {
            let mut m = Motion::default();
            m.step(&frozen, &NONE);
            let before = m;
            run(&mut m, &frozen, &NONE, 30);
            assert_eq!((m.turn, m.frame, m.flow, m.fold), (before.turn, before.frame, before.flow, before.fold));
        }
        let mut live = Motion::default();
        live.step(&params(3.0, DT), &NONE);
        let before = live.frame;
        live.step(&params(3.0, DT), &NONE);
        assert_ne!(live.frame, before);
    }

    #[test]
    fn thinking_turns_the_aperture_and_executing_lines_a_blade_up_with_the_task() {
        let mut m = Motion::default();
        let mut p = params(7.3, DT);
        m.step(&p, &NONE);
        p.mode_a = [0.0, 0.0, 1.0, 0.0];
        run(&mut m, &p, &NONE, 30);
        assert!(m.turn > 0.2, "{}", m.turn);
        p.mode_a = [0.0, 0.0, 0.0, 1.0];
        let running = tasks(&[(1, TaskPhase::Running)]);
        run(&mut m, &p, &running, 90);
        let off = turn_toward(m.turn, m.heading) / BLADE_PERIOD;
        assert!((off - off.round()).abs() * BLADE_PERIOD < 0.1, "turn {} heading {}", m.turn, m.heading);
    }

    #[test]
    fn the_wave_history_follows_the_real_voice_level() {
        let mut m = Motion::default();
        let mut p = params(1.0, DT);
        m.step(&p, &NONE);
        run(&mut m, &p, &NONE, 30);
        assert!(m.wave.iter().all(|v| *v == 0.0), "silence draws no waves");
        p.mode_a = [0.0; 4];
        p.mode_b = [0.0, 1.0, 0.0, 0.0];
        p.audio = [0.0, 0.8, 1.0, 0.0];
        run(&mut m, &p, &NONE, 12);
        assert!((m.wave[0] - 0.8).abs() < 1e-6);
        assert_eq!(m.wave[WAVE_SAMPLES - 1], 0.0, "old samples are still the silence before");
    }

    #[test]
    fn satellites_launch_orbit_drift_out_and_dock() {
        let mut orbit = Orbit::default();
        let running = tasks(&[(7, TaskPhase::Running), (8, TaskPhase::Running)]);
        orbit.step(&running, DT, false);
        assert!(orbit.sats[0].radius < 0.6, "launches from the core");
        for _ in 0..120 {
            orbit.step(&running, DT, false);
        }
        let [a, b] = [orbit.sats[0], orbit.sats[1]];
        assert!((a.radius - ORBIT_R).abs() < 0.02 && a.alpha > 0.99);
        assert!(turn_toward(a.angle, b.angle).abs() > 0.5, "spread apart");

        let asking = tasks(&[(7, TaskPhase::NeedsYou), (8, TaskPhase::Done)]);
        for _ in 0..240 {
            orbit.step(&asking, DT, false);
        }
        assert!(orbit.sats[0].radius > ORBIT_R + 0.1, "drifts out to be seen");
        assert!(turn_toward(orbit.sats[0].angle, 0.55).abs() < 0.05);
        assert!(orbit.sats[1].alpha < 0.05 && orbit.sats[1].radius < 0.7, "docked");

        for _ in 0..120 {
            orbit.step(&OrbitTasks::EMPTY, DT, false);
        }
        assert_eq!(orbit, Orbit::default(), "unlisted tasks leave and free their orbit");
        orbit.step(&tasks(&[(9, TaskPhase::Done)]), DT, false);
        assert_eq!(orbit, Orbit::default(), "a task already done never appears");
    }

    #[test]
    fn tasks_that_wait_for_the_owner_never_cover_each_other() {
        let list = tasks(&[(1, TaskPhase::NeedsYou), (2, TaskPhase::Failed), (3, TaskPhase::NeedsYou)]);
        for still in [false, true] {
            let mut orbit = Orbit::default();
            for _ in 0..300 {
                orbit.step(&list, DT, still);
            }
            assert!(!orbit.settling);
            let at: Vec<[f32; 2]> = orbit.visible().map(|s| orbit_point(s.angle, s.radius).0).collect();
            assert_eq!(at.len(), 3);
            for (i, a) in at.iter().enumerate() {
                assert!(a[0].hypot(a[1]) > 1.1, "outside the rings: {a:?}");
                for b in &at[i + 1..] {
                    assert!((a[0] - b[0]).hypot(a[1] - b[1]) > 0.2, "{a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn reduced_motion_places_satellites_without_orbiting() {
        let mut orbit = Orbit::default();
        let running = tasks(&[(1, TaskPhase::Running), (2, TaskPhase::Running)]);
        orbit.step(&running, DT, true);
        let first = orbit;
        orbit.step(&running, DT, true);
        assert_eq!(first, orbit);
        assert!((turn_toward(orbit.sats[0].angle, orbit.sats[1].angle).abs() - PI).abs() < 1e-3);
    }

    #[test]
    fn core_plane_basis_is_orthonormal_and_follows_the_cursor() {
        let m = Motion::default();
        let mut p = params(0.0, 0.0);
        p.parallax = [0.8, -0.5, 24.0, 1.05];
        let u = m.uniform(&p);
        let dot = |a: [f32; 4], b: [f32; 4]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        assert!(dot(u.axis_x, u.axis_y).abs() < 1e-5);
        assert!((dot(u.axis_x, u.axis_x) - 1.0).abs() < 1e-5 && (dot(u.axis_n, u.axis_n) - 1.0).abs() < 1e-5);
        assert!(u.axis_n[2] > 0.9, "the core keeps facing the viewer");
        assert!(u.axis_x[2] > 0.0, "cursor to the right swings the right side away");
        p.parallax[2] = 0.0;
        let flat = m.uniform(&p);
        assert_eq!(flat.axis_x[2], 0.0);
        assert!((flat.axis_x[3] - 1125.0).abs() < 1e-3);
    }

    #[test]
    fn a_mode_change_flashes_the_rims_then_fades() {
        let mut m = Motion::default();
        let mut p = params(2.0, DT);
        m.step(&p, &NONE);
        m.step(&p, &NONE);
        assert_eq!(m.uniform(&p).aim[1], 0.0);
        p.mode_a = [0.2, 0.8, 0.0, 0.0];
        m.step(&p, &NONE);
        assert_eq!(m.uniform(&p).aim[1], 1.0);
        run(&mut m, &p, &NONE, 120);
        assert!(m.uniform(&p).aim[1] < 0.01);
    }
}
