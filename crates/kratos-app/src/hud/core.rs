//! Arc / neural core renderer (HUD Mark II): one full-screen pass of
//! `shaders/core.wgsl` into the premultiplied HDR scene texture
//! ([`SCENE_FORMAT`]), cleared to transparent first.
//!
//! The shader is a pure function of [`CoreParams`] except for the ring phases:
//! rotations must stop when the safety gate latches, snap into alignment while
//! executing or authorising, and freeze under reduced motion. None of that can
//! be derived from `time` alone without the rings jumping, so [`CoreRenderer`]
//! integrates the phases on the CPU every frame (a few dozen flops, no
//! allocation) and uploads them beside the contract uniforms.

use super::frame::{CoreParams, SCENE_FORMAT};
use bytemuck::{Pod, Zeroable};
use std::f32::consts::TAU;

/// WGSL source of the core pass.
pub const CORE_WGSL: &str = include_str!("shaders/core.wgsl");

/// Lean of the core plane with the cursor centred (rad, top edge away from the viewer).
const BASE_PITCH: f32 = 0.16;
/// Cursor tilt of the core plane per unit of parallax offset at 24 px strength (rad).
const CURSOR_TILT: f32 = 0.085;
/// Alignment spring rate (1/s) while executing / authorising (~280 ms to settle).
const ALIGN_RATE: f32 = 14.0;
/// Particle rows the drift phase wraps at (the shader hashes rows modulo 64).
const DRIFT_WRAP: f32 = 64.0;
/// Ember cells the rise phase wraps at (the shader hashes ember rows modulo 256).
const RISE_WRAP: f32 = 256.0;
/// Decay of the rim flash that marks a mode change, 1/s.
const FLASH_DECAY: f32 = 3.2;

/// One integrated ring: base speed (rad/s at tempo 1) and whether it snaps to
/// its symmetry period while aligning.
#[derive(Clone, Copy)]
struct Ring {
    speed: f32,
    aligns: bool,
}

/// Phase slots, in [`CoreMotion`] order.
const RINGS: [Ring; 7] = [
    Ring { speed: 0.20, aligns: true },  // iris (10 segments)
    Ring { speed: 0.06, aligns: true },  // per-core CPU cells (n cores)
    Ring { speed: -0.10, aligns: true }, // tick ring (asymmetric gaps)
    Ring { speed: 0.015, aligns: true }, // bezel (12 majors)
    Ring { speed: -0.14, aligns: true }, // dash ring (64 dashes, 3 arcs at -2/3)
    Ring { speed: 0.85, aligns: false }, // radar sweep
    Ring { speed: 0.10, aligns: false }, // gimbal precession, particle orbits
];

/// Uniform block mirrored by `CoreMotion` in `core.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CoreMotion {
    /// Iris, CPU ring, tick ring, bezel phases (rad).
    pub spin_a: [f32; 4],
    /// Dash ring, radar sweep, gimbal precession (rad), particle drift (rows, wraps at 64).
    pub spin_b: [f32; 4],
    /// Core-plane x axis (xyz) and perspective focal length (px).
    pub axis_x: [f32; 4],
    /// Core-plane y axis (xyz), ember rise phase (cells, wraps at 256).
    pub axis_y: [f32; 4],
    /// Core-plane normal (xyz), mode-change rim flash 0..1.
    pub axis_n: [f32; 4],
}

/// CPU-side integrator of the ring phases and the cursor-tilted core plane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    phases: [f32; 7],
    drift: f32,
    rise: f32,
    flash: f32,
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

/// Rotation period a ring snaps to when aligning (rad).
fn symmetry(slot: usize, cores: f32) -> f32 {
    match slot {
        0 => TAU / 10.0,
        1 => TAU / cores.round().clamp(1.0, 32.0),
        3 => TAU / 12.0,
        4 => TAU / 2.0,
        _ => TAU,
    }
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

impl Motion {
    /// Advances the phases by the frame's dt under the frame's mode weights.
    pub fn step(&mut self, p: &CoreParams) {
        let t = if p.time[0].is_finite() { p.time[0] } else { 0.0 };
        if !self.seeded {
            // deterministic start: as if every ring had spun at its base speed since t = 0
            for (phase, ring) in self.phases.iter_mut().zip(RINGS) {
                *phase = wrap(ring.speed * t, TAU);
            }
            self.drift = wrap(0.6 * t, DRIFT_WRAP);
            self.rise = wrap(0.5 * t, RISE_WRAP);
            self.mode = Some(dominant_mode(p));
            self.seeded = true;
            return;
        }
        let dt = if p.time[1].is_finite() { p.time[1].clamp(0.0, 0.1) } else { 0.0 };
        let [_, listening, thinking, executing] = p.mode_a.map(|w| w.clamp(0.0, 1.0));
        let [halted, speaking, confirm, hold] = p.mode_b.map(|w| w.clamp(0.0, 1.0));
        let still = if p.misc[3] > 0.5 { 0.0 } else { 1.0 };
        let cadence = p.audio[3].clamp(0.0, 1.0);
        let sealed = p.lock[0].clamp(0.0, 1.0);
        let live = (1.0 - halted) * (1.0 - sealed);
        let tempo = live * still * (1.0 + 1.5 * thinking + 0.3 * listening + 0.25 * speaking * (1.0 + cadence) + 0.2 * executing);
        let align = executing.max(confirm * (0.4 + 0.6 * hold)) * still;
        let pull = 1.0 - (-ALIGN_RATE * align * dt).exp();
        for (slot, (phase, ring)) in self.phases.iter_mut().zip(RINGS).enumerate() {
            let slow = if ring.aligns { 1.0 - 0.92 * align } else { 1.0 };
            let mut next = *phase + ring.speed * tempo * slow * dt;
            if ring.aligns && pull > 0.0 {
                let period = symmetry(slot, p.misc[0]);
                let target = (next / period).round() * period;
                next += (target - next) * pull;
            }
            *phase = wrap(next, TAU);
        }
        let telem = p.telem.map(|v| v.clamp(0.0, 1.0));
        let activity = (telem[0] * 0.7).max(cadence).max(thinking * 0.7).max(executing * 0.8).max(p.misc[1].clamp(0.0, 1.0));
        let drift_rate = live * still * (0.35 + 0.9 * activity);
        self.drift = wrap(self.drift + drift_rate * dt, DRIFT_WRAP);
        let rise_rate = still * (1.0 - 0.85 * sealed) * (0.3 + 0.7 * activity + 0.5 * p.lock[1].clamp(0.0, 1.0));
        self.rise = wrap(self.rise + rise_rate * dt, RISE_WRAP);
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
        let ph = self.phases;
        CoreMotion {
            spin_a: [ph[0], ph[1], ph[2], ph[3]],
            spin_b: [ph[4], ph[5], ph[6], self.drift],
            axis_x: [x[0], x[1], x[2], focal],
            axis_y: [y[0], y[1], y[2], self.rise],
            axis_n: [n[0], n[1], n[2], self.flash],
        }
    }
}

/// The arc / neural core pass.
pub struct CoreRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    params: wgpu::Buffer,
    motion_buffer: wgpu::Buffer,
    motion: Motion,
}

impl CoreRenderer {
    /// Builds the pipeline (renders into [`SCENE_FORMAT`]).
    pub fn new(device: &wgpu::Device) -> Self {
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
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
            source: wgpu::ShaderSource::Wgsl(CORE_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-core"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("kratos-core"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState { format: SCENE_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, bind_group, params, motion_buffer, motion: Motion::default() }
    }

    /// Records the core pass into `encoder`, clearing `target` to transparent
    /// first. The uniforms go through `queue.write_buffer`, so submit the
    /// encoder before rendering the core again.
    pub fn render(&mut self, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, params: &CoreParams) {
        self.motion.step(params);
        let motion = self.motion.uniform(params);
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
        queue.write_buffer(&self.motion_buffer, 0, bytemuck::bytes_of(&motion));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("kratos-core"),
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
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Restarts the phases from `time` on the next frame (offscreen galleries).
    #[cfg(test)]
    pub(crate) fn reseed(&mut self) {
        self.motion = Motion::default();
    }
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
    fn core_shader_validates_and_mirrors_the_contract() {
        let module = validated("core.wgsl", CORE_WGSL);
        assert!(has_entry(&module, "vs_main") && has_entry(&module, "fs_main"));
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
                ("spin_a", std::mem::offset_of!(CoreMotion, spin_a)),
                ("spin_b", std::mem::offset_of!(CoreMotion, spin_b)),
                ("axis_x", std::mem::offset_of!(CoreMotion, axis_x)),
                ("axis_y", std::mem::offset_of!(CoreMotion, axis_y)),
                ("axis_n", std::mem::offset_of!(CoreMotion, axis_n)),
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

    #[test]
    fn first_frame_seeds_deterministically_from_time() {
        let mut a = Motion::default();
        let mut b = Motion::default();
        a.step(&params(12.5, 0.016));
        b.step(&params(12.5, 0.9));
        assert_eq!(a, b);
        let u = a.uniform(&params(12.5, 0.0));
        assert!((u.spin_a[0] - wrap(0.2 * 12.5, TAU)).abs() < 1e-5);
        assert!(u.spin_b[3] >= 0.0 && u.spin_b[3] < DRIFT_WRAP);
    }

    #[test]
    fn halted_and_reduced_motion_freeze_the_rings() {
        for frozen in [
            CoreParams { mode_b: [1.0, 0.0, 0.0, 0.0], ..params(3.0, 1.0 / 60.0) },
            CoreParams { misc: [8.0, 0.0, 0.0, 1.0], ..params(3.0, 1.0 / 60.0) },
            CoreParams { lock: [1.0, 0.0, 0.0, 4.0], ..params(3.0, 1.0 / 60.0) },
        ] {
            let mut m = Motion::default();
            m.step(&frozen);
            let before = m;
            for _ in 0..30 {
                m.step(&frozen);
            }
            assert_eq!(m.phases, before.phases);
            assert_eq!(m.drift, before.drift);
        }
        let mut sealed = Motion::default();
        let p = CoreParams { lock: [1.0, 0.0, 0.0, 4.0], ..params(3.0, 1.0 / 60.0) };
        sealed.step(&p);
        let start = sealed.rise;
        sealed.step(&p);
        assert!(sealed.rise > start, "cold dust keeps drifting while sealed");
        let mut live = Motion::default();
        let p = params(3.0, 1.0 / 60.0);
        live.step(&p);
        let before = live;
        live.step(&p);
        assert_ne!(live.phases, before.phases);
    }

    #[test]
    fn executing_snaps_rings_to_their_symmetry() {
        let mut m = Motion::default();
        let mut p = params(7.3, 1.0 / 60.0);
        p.misc[0] = 8.0;
        m.step(&p);
        p.mode_a = [0.0, 0.0, 0.0, 1.0];
        for _ in 0..60 {
            m.step(&p);
        }
        for (slot, ring) in RINGS.iter().enumerate() {
            if !ring.aligns {
                continue;
            }
            let period = symmetry(slot, 8.0);
            let off = m.phases[slot] / period;
            let err = (off - off.round()).abs() * period;
            assert!(err < 0.01, "ring {slot} misaligned by {err} rad");
        }
    }

    #[test]
    fn thinking_spins_faster_than_idle() {
        let advance = |mode_a: [f32; 4]| {
            let mut m = Motion::default();
            let mut p = params(1.0, 1.0 / 60.0);
            p.mode_a = mode_a;
            m.step(&p);
            let start = m.phases[0];
            m.step(&p);
            wrap(m.phases[0] - start, TAU)
        };
        let idle = advance([1.0, 0.0, 0.0, 0.0]);
        let think = advance([0.0, 0.0, 1.0, 0.0]);
        assert!(think > idle * 2.0, "idle {idle} think {think}");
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
        let mut p = params(2.0, 1.0 / 60.0);
        m.step(&p);
        m.step(&p);
        assert_eq!(m.uniform(&p).axis_n[3], 0.0);
        p.mode_a = [0.2, 0.8, 0.0, 0.0];
        m.step(&p);
        assert_eq!(m.uniform(&p).axis_n[3], 1.0);
        for _ in 0..120 {
            m.step(&p);
        }
        assert!(m.uniform(&p).axis_n[3] < 0.01);
    }
}
