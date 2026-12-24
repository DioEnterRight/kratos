//! One command renders every look this layer owns to PNG, for review
//! (`#[ignore]`d: needs a GPU). Fixtures only; nothing here ships.
//!
//! `KRATOS_HUD3_DIR=… cargo test -p kratos-app render_showcase -- --ignored --nocapture`
//!
//! `KRATOS_SHOW=core,time,overlay,guide` renders a subset, and
//! `KRATOS_LIVE_SHADERS=1` (run the test binary directly) re-reads the WGSL.
//!
//! * `core/`     the hero core in all six modes, sizes, reduced motion
//! * `time/`     8 frames across each mode change
//! * `overlay/`  the desktop orb in every state on dark, light and busy
//!   desktops at 100 / 125 / 150 %
//! * `guide/`    KRATOS's pointer, label chip and marks on the same desktops

use super::gallery::{composite, gpu, read_rgba, save_rgb, wallpaper, Gpu, Labels, OUT_FORMAT, RED};
use super::overlay::overlay_extras;
use super::paint::{Canvas, Painter, PanelContent};
use super::panel::CaptionGeom;
use super::pill::{PillInfo, PillState};
use super::pill_view::{self, Capsule};
use super::sim::{self, Sim, DT};
use super::stage::{satellite_marks, OrbStage, OutputMode, StageFrame, ORB_FRACTION};
use super::store::{self, Corner};
use super::OrbInput;
use crate::hud::frame::{OrbitTask, OrbitTasks, TaskPhase};
use crate::hud::ghost::{Aim, Ghost, Marks, Monitor, PlanStep, PointerEvent};
use crate::hud::gpu::Renderer;
use crate::hud::text::TextRenderer;
use kratos_core::agent_pointer::PointerKind;
use kratos_core::OverlayShape;
use std::path::{Path, PathBuf};

/// An RGB image.
#[derive(Clone)]
struct Img {
    px: Vec<u8>,
    w: u32,
    h: u32,
}

impl Img {
    fn new(w: u32, h: u32, color: [u8; 3]) -> Self {
        Self { px: color.iter().copied().cycle().take((w * h * 3) as usize).collect(), w, h }
    }

    fn save(&self, path: &Path) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        save_rgb(path, &self.px, self.w, self.h);
        eprintln!("wrote {}", path.display());
    }

    fn blit(&mut self, src: &Img, x: i32, y: i32) {
        for sy in 0..src.h as i32 {
            let dy = y + sy;
            if dy < 0 || dy >= self.h as i32 {
                continue;
            }
            for sx in 0..src.w as i32 {
                let dx = x + sx;
                if dx < 0 || dx >= self.w as i32 {
                    continue;
                }
                let s = ((sy as u32 * src.w + sx as u32) * 3) as usize;
                let d = ((dy as u32 * self.w + dx as u32) * 3) as usize;
                self.px[d..d + 3].copy_from_slice(&src.px[s..s + 3]);
            }
        }
    }

    fn crop(&self, x: i32, y: i32, w: u32, h: u32) -> Img {
        let mut out = Img::new(w, h, [0; 3]);
        out.blit(self, -x, -y);
        out
    }

    /// Box-filtered half size.
    fn half(&self) -> Img {
        let mut out = Img::new(self.w / 2, self.h / 2, [0; 3]);
        for y in 0..out.h {
            for x in 0..out.w {
                for c in 0..3 {
                    let at = |dx: u32, dy: u32| u32::from(self.px[(((2 * y + dy) * self.w + 2 * x + dx) * 3 + c) as usize]);
                    out.px[((y * out.w + x) * 3 + c) as usize] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
                }
            }
        }
        out
    }
}

/// Labelled grid of equally sized tiles.
fn sheet(labels: &Labels, tiles: &[(String, Img)], cols: usize) -> Img {
    let (tw, th) = (tiles[0].1.w, tiles[0].1.h);
    let (gap, head) = (6u32, 22u32);
    let rows = tiles.len().div_ceil(cols) as u32;
    let mut out = Img::new(cols as u32 * (tw + gap) + gap, rows * (th + head + gap) + gap, [40, 42, 48]);
    for (i, (name, tile)) in tiles.iter().enumerate() {
        let x = gap + (i % cols) as u32 * (tw + gap);
        let y = gap + (i / cols) as u32 * (th + head + gap);
        labels.draw(&mut out.px, out.w, [x as i32 + 4, y as i32 + 3], name, 14.0, [220, 224, 232]);
        out.blit(tile, x as i32, (y + head) as i32);
    }
    out
}

/// The HUD renderer drawing into an offscreen swapchain stand-in.
struct Hud {
    renderer: Renderer,
    text: TextRenderer,
    target: wgpu::Texture,
    size: (u32, u32),
}

impl Hud {
    fn new(gpu: &Gpu, w: u32, h: u32) -> Self {
        let target = texture(gpu, w, h);
        let mut renderer = Renderer::new(&gpu.device, OUT_FORMAT, w, h, 12_000);
        renderer.set_wing_size(&gpu.device, ((w as f32 * 0.24) as u32, (h as f32 * 0.68) as u32));
        Self { renderer, text: TextRenderer::new(&gpu.device, &gpu.queue, OUT_FORMAT, 1), target, size: (w, h) }
    }

    fn draw(&mut self, gpu: &Gpu, sim: &Sim) {
        let view = self.target.create_view(&wgpu::TextureViewDescriptor::default());
        self.renderer.render(&gpu.device, &gpu.queue, &view, &sim.frame(self.size.0, self.size.1), &mut self.text);
    }

    fn run(&mut self, gpu: &Gpu, sim: &mut Sim, frames: u32) {
        for _ in 0..frames {
            sim.step();
            self.draw(gpu, sim);
        }
    }

    fn grab(&self, gpu: &Gpu) -> Img {
        let rgba = read_rgba(gpu, &self.target, self.size.0, self.size.1);
        let px = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        Img { px, w: self.size.0, h: self.size.1 }
    }

    /// The square around the core.
    fn core_crop(&self, img: &Img) -> Img {
        let k = (img.w as f32 / 1600.0).min(img.h as f32 / 900.0);
        let half = (320.0 * k) as i32;
        img.crop(img.w as i32 / 2 - half, (img.h as f32 * 0.44) as i32 - half, half as u32 * 2, half as u32 * 2)
    }
}

fn texture(gpu: &Gpu, w: u32, h: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kratos-showcase"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OUT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// The orb colours the core is reviewed in.
const ACCENTS: [(&str, [f32; 3]); 3] = [("violet", [0.651, 0.42, 1.0]), ("cyan", [0.2, 0.83, 1.0]), ("red", RED)];

/// Running, waiting and failed tasks, the newest running one `progress` done.
fn fixture_tasks(progress: Option<f32>) -> OrbitTasks {
    let mut tasks = OrbitTasks::EMPTY;
    for (id, phase, progress) in [
        (1, TaskPhase::Failed, Some(0.3)),
        (2, TaskPhase::NeedsYou, Some(0.5)),
        (3, TaskPhase::Running, None),
        (4, TaskPhase::Running, progress),
    ] {
        tasks.push(OrbitTask { id, progress, activity: 0.5, phase });
    }
    tasks
}

fn core_shots(gpu: &Gpu, labels: &Labels, dir: &Path) {
    for (accent, color) in ACCENTS {
        let shot = |mode: usize, reduced: bool, tasks: OrbitTasks, w: u32, h: u32| {
            let mut hud = Hud::new(gpu, w, h);
            let mut s = Sim::new(mode);
            (s.color, s.reduced, s.tasks) = (color, reduced, tasks);
            hud.run(gpu, &mut s, 110);
            let img = hud.grab(gpu);
            let crop = hud.core_crop(&img);
            (img, crop)
        };
        let mut tiles = Vec::new();
        for (mode, name) in sim::MODES.iter().enumerate() {
            let tasks = if mode == OrbInput::EXECUTING { fixture_tasks(Some(0.65)) } else { OrbitTasks::EMPTY };
            let (img, crop) = shot(mode, false, tasks, 1600, 900);
            img.save(&dir.join(format!("core/{accent}-{name}.png")));
            tiles.push(((*name).to_string(), crop));
        }
        let mut one = OrbitTasks::EMPTY;
        one.push(OrbitTask { id: 9, progress: None, activity: 0.5, phase: TaskPhase::Running });
        tiles.push(("working · length unknown".into(), shot(OrbInput::EXECUTING, false, one, 1600, 900).1));
        tiles.push(("idle · tasks in orbit".into(), shot(OrbInput::IDLE, false, fixture_tasks(Some(0.3)), 1600, 900).1));
        sheet(labels, &tiles, 4).save(&dir.join(format!("core/sheet-{accent}.png")));
    }
    for (w, h) in [(1280, 720), (2560, 1440)] {
        let mut hud = Hud::new(gpu, w, h);
        let mut s = Sim::new(OrbInput::IDLE);
        s.color = ACCENTS[0].1;
        hud.run(gpu, &mut s, 60);
        hud.grab(gpu).save(&dir.join(format!("core/idle-{w}x{h}.png")));
    }
    let mut hud = Hud::new(gpu, 1600, 900);
    let mut s = Sim::new(OrbInput::SPEAKING);
    s.reduced = true;
    hud.run(gpu, &mut s, 40);
    let img = hud.grab(gpu);
    hud.core_crop(&img).save(&dir.join("core/reduced-speaking.png"));
}

/// 8 frames, 100 ms apart, across each mode change.
fn time_strips(gpu: &Gpu, labels: &Labels, dir: &Path) {
    use OrbInput as I;
    let changes = [
        (I::IDLE, I::LISTENING),
        (I::LISTENING, I::THINKING),
        (I::THINKING, I::EXECUTING),
        (I::EXECUTING, I::SPEAKING),
        (I::SPEAKING, I::HALTED),
        (I::HALTED, I::IDLE),
    ];
    for (from, to) in changes {
        let mut hud = Hud::new(gpu, 1600, 900);
        let mut s = Sim::new(from);
        hud.run(gpu, &mut s, 90);
        s.mode = to;
        let mut tiles = Vec::new();
        for i in 0..8 {
            hud.run(gpu, &mut s, if i == 0 { 1 } else { 6 });
            let img = hud.grab(gpu);
            tiles.push((format!("{} ms", ((i * 6 + 1) as f32 * DT * 1000.0).round()), hud.core_crop(&img).half()));
        }
        sheet(labels, &tiles, 4).save(&dir.join(format!("time/{}-{}.png", sim::MODES[from], sim::MODES[to])));
    }
}

/// The three desktops every overlay look is judged over.
pub const DESKTOPS: [&str; 3] = ["dark", "light", "busy"];

/// A laptop desktop of `w`×`h` logical px at `s` scale: wallpaper, a window
/// full of text and a taskbar.
fn desktop(painter: &Painter, kind: &str, w: u32, h: u32, s: f32) -> Img {
    let (pw, ph) = ((w as f32 * s).round() as u32, (h as f32 * s).round() as u32);
    let light = kind == "light";
    let mut img = Img { px: wallpaper(pw, ph, light, 1.3), w: pw, h: ph };
    if kind == "busy" {
        for y in 0..ph {
            for x in 0..pw {
                let (u, v) = (x as f32 / (90.0 * s), y as f32 / (70.0 * s));
                let c = [(u * 1.3 + v).sin(), (u * 0.7 - v * 1.9 + 2.0).sin(), (u * 2.1 + v * 0.4 + 4.0).sin()];
                let i = ((y * pw + x) * 3) as usize;
                for (px, c) in img.px[i..i + 3].iter_mut().zip(c) {
                    *px = (128.0 + 105.0 * c) as u8;
                }
            }
        }
    }
    // a document / editor window with real glyphs, so legibility can be judged
    let mut canvas = Canvas::new(pw, ph);
    let (bg, ink): ([f32; 3], [f32; 3]) = match kind {
        "dark" => ([0.012, 0.013, 0.018], [0.55, 0.6, 0.68]),
        "light" => ([0.93, 0.94, 0.95], [0.03, 0.035, 0.045]),
        _ => ([0.75, 0.73, 0.68], [0.05, 0.03, 0.09]),
    };
    let window = [14.0 * s, 14.0 * s, pw as f32 * 0.62, ph as f32 - 58.0 * s];
    canvas.fill_sdf(window, bg, 1.0, |_, _| -1.0);
    let lines = [
        "Quarterly report · draft 4",
        "Revenue grew 12% on the prior period,",
        "driven by renewals and two new",
        "regions. Costs stayed flat.",
        "Next: send to finance by Friday.",
        "fn main() { println!(\"ready\"); }",
    ];
    for (i, line) in lines.iter().cycle().take(11).enumerate() {
        painter.body_text(&mut canvas, line, 13.0 * s, window[0] + 14.0 * s, window[1] + (26.0 + 19.0 * i as f32) * s, ink, 1.0);
    }
    lay(&mut img, &canvas, [0, 0]);
    let bar = if light { [236u8, 240, 247] } else { [24u8, 26, 32] };
    let top = ph - (40.0 * s) as u32;
    for y in top..ph {
        for x in 0..pw {
            let i = ((y * pw + x) * 3) as usize;
            img.px[i..i + 3].copy_from_slice(&bar);
        }
    }
    img
}

/// Composites a CPU canvas the way a layered window is composited.
fn lay(img: &mut Img, canvas: &Canvas, origin: [i32; 2]) {
    let bgra = canvas.to_bgra8_srgb();
    let (cw, ch) = (canvas.width, canvas.height);
    for y in 0..ch as i32 {
        let dy = origin[1] + y;
        if dy < 0 || dy >= img.h as i32 {
            continue;
        }
        for x in 0..cw as i32 {
            let dx = origin[0] + x;
            if dx < 0 || dx >= img.w as i32 {
                continue;
            }
            let s = ((y as u32 * cw + x as u32) * 4) as usize;
            let tile = [bgra[s + 2], bgra[s + 1], bgra[s], bgra[s + 3]];
            let d = ((dy as u32 * img.w + dx as u32) * 3) as usize;
            composite(&tile, &mut img.px[d..d + 3]);
        }
    }
}

/// One overlay state: name, mode, voice level, the pill's words, approval.
struct OverlayState {
    name: &'static str,
    mode: usize,
    level: f32,
    pill: PillState,
    step: &'static str,
    caption: &'static str,
    looking: bool,
    approval: bool,
    tasks: &'static [(TaskPhase, Option<f32>)],
}

impl OverlayState {
    const fn new(name: &'static str, mode: usize, level: f32, pill: PillState) -> Self {
        Self { name, mode, level, pill, step: "", caption: "", looking: false, approval: false, tasks: &[] }
    }

    const fn step(mut self, step: &'static str) -> Self {
        self.step = step;
        self
    }

    const fn caption(mut self, caption: &'static str) -> Self {
        self.caption = caption;
        self
    }

    const fn tasks(mut self, tasks: &'static [(TaskPhase, Option<f32>)]) -> Self {
        self.tasks = tasks;
        self
    }
}

const OVERLAY_STATES: [OverlayState; 12] = [
    OverlayState::new("ready, pointer on the orb", OrbInput::IDLE, 0.0, PillState::Idle),
    OverlayState::new("listening", OrbInput::LISTENING, 0.7, PillState::Listening).caption("…open chrome and"),
    OverlayState::new("thinking", OrbInput::THINKING, 0.0, PillState::Thinking),
    OverlayState::new("working", OrbInput::EXECUTING, 0.0, PillState::Working)
        .step("Opening Chrome")
        .tasks(&[(TaskPhase::Running, Some(0.4))]),
    OverlayState::new("speaking", OrbInput::SPEAKING, 0.8, PillState::Speaking).caption("Chrome is open."),
    OverlayState {
        approval: true,
        ..OverlayState::new("needs ok", OrbInput::IDLE, 0.0, PillState::NeedsYou)
            .step("Delete 3 files from your Downloads folder, including report-final.docx")
            .tasks(&[(TaskPhase::NeedsYou, Some(0.5))])
    },
    OverlayState::new("paused", OrbInput::IDLE, 0.0, PillState::Paused).tasks(&[(TaskPhase::Running, Some(0.6))]),
    OverlayState::new("stopped", OrbInput::HALTED, 0.0, PillState::Stopped),
    OverlayState { looking: true, ..OverlayState::new("looking", OrbInput::IDLE, 0.0, PillState::Idle) },
    OverlayState::new("offline", OrbInput::IDLE, 0.0, PillState::Offline),
    OverlayState::new("done", OrbInput::IDLE, 0.0, PillState::Done).tasks(&[(TaskPhase::Running, None), (TaskPhase::Done, Some(1.0))]),
    OverlayState::new("three tasks", OrbInput::EXECUTING, 0.0, PillState::Working).step("Moving photos, 2 of 4 steps").tasks(&[
        (TaskPhase::Running, Some(0.5)),
        (TaskPhase::Running, None),
        (TaskPhase::Failed, Some(0.7)),
    ]),
];

/// Logical size of the desktop corner each overlay tile shows.
const CORNER: (u32, u32) = (360, 230);
const ORB_SIDE: f32 = 120.0;

fn overlay_tile(gpu: &Gpu, stage: &mut OrbStage, painter: &Painter, st: &OverlayState, desk: &Img, s: f32) -> Img {
    let side = (ORB_SIDE * s).round() as u32;
    let work = [0, 0, desk.w as i32, desk.h as i32 - (40.0 * s) as i32];
    let origin = store::corner_position(work, (side, side), Corner::BottomRight, (store::CORNER_MARGIN as f32 * s) as i32);
    let pill = PillInfo { state: st.pill, step: (!st.step.is_empty()).then(|| st.step.to_string()), looking: st.looking, avoid: None };
    let caption = (!st.caption.is_empty()).then_some(st.caption);
    let capsule = Capsule::compose(&pill, caption, true).expect("a hovered orb always has a pill");
    let set = pill_view::set(painter, &capsule, s);
    let geom = CaptionGeom::place(work, origin, side, s, set.size, None);
    let size = ((geom.window[2] - geom.window[0]) as u32, (geom.window[3] - geom.window[1]) as u32);
    stage.resize(&gpu.device, size.0, size.1);
    let target = texture(gpu, size.0, size.1);
    let r = side as f32 * ORB_FRACTION;
    let mut extras = overlay_extras([0.0; 2], 0.0, 0.0, [0.0; 2], 1.0, side as f32 * 0.5 / r);
    extras.ornaments = if st.approval { 1.0 } else { 0.0 };
    stage.renderer.reset_clocks();
    stage.renderer.set_extras(extras);
    let mut weights = [0.0; 6];
    weights[st.mode] = 1.0;
    let mut input = OrbInput {
        mode_weights: weights,
        input_level: if st.mode == OrbInput::LISTENING { st.level } else { 0.0 },
        output_level: if st.mode == OrbInput::SPEAKING { st.level } else { 0.0 },
        spectrum: if st.level > 0.0 { sim::spectrum(st.level, 0.8) } else { [0.0; 48] },
        confirm_progress: if st.approval { 0.45 } else { 0.0 },
        time: 8.0,
        dt: DT,
        ..OrbInput::default()
    };
    for _ in 0..90 {
        input.time += DT;
        stage.renderer.advance_only(&input);
    }
    let content = PanelContent { mode: None, clock: String::new(), layout: None, caption: Some((set, geom.pill)), scale: s, size };
    let mut orbit = crate::hud::core::Orbit::default();
    let mut tasks = OrbitTasks::EMPTY;
    for (i, &(phase, progress)) in st.tasks.iter().enumerate() {
        tasks.push(OrbitTask { id: i as u64 + 1, progress, activity: 0.5, phase });
    }
    for _ in 0..150 {
        orbit.step(&tasks, DT, false);
    }
    stage.set_content(&gpu.device, &gpu.queue, &painter.paint(&content, RED));
    let frame = StageFrame {
        satellites: satellite_marks(&orbit, geom.orb, r, side as f32 * 0.5, s),
        center: geom.orb,
        orb_radius: r,
        window_radius: side as f32 * 0.5,
        color: RED,
        input: &input,
        panel: None,
        caption: Some((geom.pill, 1.0)),
        press: 0.0,
    };
    stage.render(&gpu.device, &gpu.queue, &target.create_view(&wgpu::TextureViewDescriptor::default()), &frame);
    let rgba = read_rgba(gpu, &target, size.0, size.1);
    let mut img = desk.clone();
    for ty in 0..size.1 as i32 {
        let dy = geom.window[1] + ty;
        for tx in 0..size.0 as i32 {
            let dx = geom.window[0] + tx;
            if dx < 0 || dy < 0 || dx >= img.w as i32 || dy >= img.h as i32 {
                continue;
            }
            let from = ((ty as u32 * size.0 + tx as u32) * 4) as usize;
            let d = ((dy as u32 * img.w + dx as u32) * 3) as usize;
            composite(&rgba[from..from + 4], &mut img.px[d..d + 3]);
        }
    }
    img
}

fn overlay_shots(gpu: &Gpu, labels: &Labels, dir: &Path) {
    let painter = Painter::new();
    let mut stage = OrbStage::new(&gpu.device, OUT_FORMAT, OutputMode::Premultiplied, 12_000, (120, 120));
    for s in [1.0f32, 1.25, 1.5] {
        let mut tiles = Vec::new();
        for kind in DESKTOPS {
            let desk = desktop(&painter, kind, CORNER.0, CORNER.1, s);
            for st in &OVERLAY_STATES {
                tiles.push((format!("{} · {kind}", st.name), overlay_tile(gpu, &mut stage, &painter, st, &desk, s)));
            }
        }
        sheet(labels, &tiles, 4).save(&dir.join(format!("overlay/scale-{}.png", (s * 100.0) as u32)));
    }
}

/// KRATOS's pointer, chip and marks over a desktop.
fn guide_shots(labels: &Labels, dir: &Path) {
    let painter = Painter::new();
    let mut tiles = Vec::new();
    for s in [1.0f32, 1.25, 1.5] {
        for kind in DESKTOPS {
            let mut img = desktop(&painter, kind, 560, 340, s);
            let monitors = [Monitor { rect: [0, 0, img.w as i32, img.h as i32], scale: s }];
            let at = |x: f32, y: f32| [(x * s) as i32, (y * s) as i32];
            let mut marks = Marks::default();
            let [cx, cy] = at(150.0, 88.0);
            let [ax, ay] = at(430.0, 40.0);
            let [bx, by] = at(300.0, 104.0);
            let [ux, uy] = at(28.0, 180.0);
            let [tx, ty] = at(380.0, 150.0);
            marks.draw(
                vec![
                    OverlayShape::Circle {
                        x: cx,
                        y: cy,
                        radius: (70.0 * s) as i32,
                        ry: Some((20.0 * s) as i32),
                        label: Some("this number".into()),
                        color: None,
                    },
                    OverlayShape::Arrow { from_x: ax, from_y: ay, to_x: bx, to_y: by, label: Some("then here".into()), color: None },
                    OverlayShape::Underline { x: ux, y: uy, width: (210.0 * s) as i32, label: None, color: None },
                    OverlayShape::Text { x: tx, y: ty, text: "Due Friday".into(), size: None, color: None },
                ],
                false,
                45.0,
            );
            for _ in 0..90 {
                marks.step(DT);
            }
            if let Some((canvas, origin)) = marks.paint(&painter, RED, &monitors) {
                lay(&mut img, &canvas, origin);
            }
            let mut ghost = Ghost::new();
            let ev = PointerEvent { seq: 1, at: at(300.0, 250.0), kind: PointerKind::Click, label: "click Search".into() };
            ghost.push(&ev, Some(at(100.0, 310.0)));
            // found by name (solid ring) or guessed from pixels (dashed ring)
            let [l, t] = at(258.0, 236.0);
            let [r, b] = at(342.0, 264.0);
            let aim = Aim { rect: Some([l, t, r, b]), identified: kind != DESKTOPS[2] };
            ghost.set_plan(vec![
                PlanStep { at: at(438.0, 208.0), label: "Open result".into() },
                PlanStep { at: at(470.0, 300.0), label: "Copy link".into() },
            ]);
            for _ in 0..27 {
                ghost.step(DT);
            }
            ghost.set_aim(aim);
            if let Some((canvas, origin)) = ghost.paint_plan(&painter, RED, &monitors) {
                lay(&mut img, &canvas, origin);
            }
            if let Some((canvas, origin)) = ghost.paint(&painter, RED, &monitors) {
                lay(&mut img, &canvas, origin);
            }
            tiles.push((format!("{kind} · {}%", (s * 100.0) as u32), img));
        }
    }
    for (row, percent) in tiles.chunks(3).zip([100, 125, 150]) {
        sheet(labels, row, 3).save(&dir.join(format!("guide/scale-{percent}.png")));
    }

    // glide, press and fade, one frame per tile
    let mut ghost = Ghost::new();
    let monitors = [Monitor { rect: [0, 0, 420, 240], scale: 1.0 }];
    let ev = PointerEvent { seq: 1, at: [300, 80], kind: PointerKind::Click, label: "click Search".into() };
    ghost.push(&ev, Some([50, 190]));
    ghost.set_aim(Aim { rect: Some([270, 68, 330, 92]), identified: true });
    let mut strip = Vec::new();
    let mut frame = 0;
    for stop in [1u32, 5, 9, 14, 17, 21, 210, 228] {
        while frame < stop {
            ghost.step(DT);
            frame += 1;
        }
        let mut img = desktop(&painter, "dark", 420, 240, 1.0);
        if let Some((canvas, origin)) = ghost.paint(&painter, RED, &monitors) {
            lay(&mut img, &canvas, origin);
        }
        strip.push((format!("{} ms", (stop as f32 * DT * 1000.0).round()), img));
    }
    sheet(labels, &strip, 4).save(&dir.join("guide/glide.png"));
}

/// Green over red light of a halted core on an orb of `color`.
fn halted_warmth(gpu: &Gpu, color: [f32; 3]) -> f32 {
    let mut hud = Hud::new(gpu, 480, 270);
    let mut s = Sim::new(OrbInput::HALTED);
    (s.color, s.reduced) = (color, true);
    hud.run(gpu, &mut s, 6);
    let img = hud.core_crop(&hud.grab(gpu));
    let (mut red, mut green) = (0.0f32, 0.0f32);
    for p in img.px.chunks_exact(3).filter(|p| p[0].max(p[1]) > 60) {
        red += f32::from(p[0]);
        green += f32::from(p[1]);
    }
    assert!(red > 0.0, "a halted core still shows its alert light");
    green / red
}

/// A red orb halts in the theme's yellow, not in the red it already has; any
/// other orb halts in crimson.
#[test]
fn a_halted_core_shows_the_themes_alert_colour() {
    let gpu = gpu();
    let (on_red, on_cyan) = (halted_warmth(&gpu, RED), halted_warmth(&gpu, ACCENTS[1].1));
    assert!(on_red > on_cyan + 0.25, "green/red {on_red} on a red orb, {on_cyan} on a cyan one ({})", gpu.label);
}

#[test]
#[ignore = "needs a GPU; writes the review renders"]
fn render_showcase() {
    let gpu = gpu();
    let dir = std::env::var_os("KRATOS_HUD3_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("kratos-hud3"));
    std::fs::create_dir_all(&dir).expect("showcase dir");
    std::fs::write(dir.join("adapter.txt"), format!("{}\n", gpu.label)).expect("adapter.txt");
    eprintln!("showcase on {}", gpu.label);
    let want = std::env::var("KRATOS_SHOW").unwrap_or_else(|_| "core,time,overlay,guide".into());
    let labels = Labels::new();
    if want.contains("core") {
        core_shots(&gpu, &labels, &dir);
    }
    if want.contains("time") {
        time_strips(&gpu, &labels, &dir);
    }
    if want.contains("overlay") {
        overlay_shots(&gpu, &labels, &dir);
    }
    if want.contains("guide") {
        guide_shots(&labels, &dir);
    }
}
