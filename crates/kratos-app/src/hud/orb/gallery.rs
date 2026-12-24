//! Offscreen gallery of the orb overlay — idle / listening / thinking /
//! speaking, the radial menu's bloom sequence, the colour arc, hover, the
//! caption under the orb — and the KRATOS cursors (`#[ignore]`d: needs a GPU
//! or a software adapter such as lavapipe/WARP). On a real GPU (PowerShell):
//!
//! `$env:WGPU_POWER_PREF="high"; cargo test --release -p kratos-app hud::orb::gallery -- --ignored --nocapture`
//!
//! Every frame goes through the exact overlay chain (`OrbStage`: HDR orb →
//! bloom → present into an sRGB swapchain-like texture, glyphs and captions
//! painted by `Painter`) and is composited over a dark and a light procedural
//! laptop desktop (1366×768, 40 px taskbar) the way DWM composes a
//! premultiplied window. Output: `$KRATOS_ORB_GALLERY`, else
//! `<temp>/kratos-orb-gallery` (the paths are printed).

use super::overlay::overlay_extras;
use super::paint::{Painter, PanelContent};
use super::panel::{self, CaptionGeom, MenuShape, PanelItem, PanelLayout};
use super::pill_view;
use super::stage::{OrbStage, OutputMode, PanelView, StageFrame, ORB_FRACTION};
use super::store::{self, Corner};
use super::OrbInput;
use crate::hud::cursor::{busy_cursor_frame, cursor_image, working_cursor_image, CursorImage, CursorKind};
use std::path::{Path, PathBuf};

pub(super) const OUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
pub(super) const RED: [f32; 3] = [1.0, 0.231, 0.122];
pub(super) const CYAN: [f32; 3] = [0.0, 0.898, 1.0];
pub(super) const GREEN: [f32; 3] = [0.204, 1.0, 0.478];
const LABEL_TTF: &[u8] = include_bytes!("../../../assets/fonts/ChakraPetch-SemiBold-kratos.ttf");
/// The simulated laptop screen and its work area (taskbar at the bottom).
const SCREEN: (u32, u32) = (1366, 768);
const WORK: [i32; 4] = [0, 0, 1366, 728];
const SIDE: u32 = 120;

pub(super) struct Gpu {
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) label: String,
}

pub(super) fn gpu() -> Gpu {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let mut last = String::new();
    for fallback in [false, true] {
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: fallback,
            compatible_surface: None,
            apply_limit_buckets: false,
        };
        match pollster::block_on(instance.request_adapter(&options)) {
            Ok(adapter) => {
                let info = adapter.get_info();
                let descriptor = wgpu::DeviceDescriptor {
                    label: Some("kratos-orb-gallery"),
                    required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
                    ..Default::default()
                };
                match pollster::block_on(adapter.request_device(&descriptor)) {
                    Ok((device, queue)) => return Gpu { device, queue, label: format!("{} · {:?}", info.name, info.backend) },
                    Err(err) => last = err.to_string(),
                }
            }
            Err(err) => last = err.to_string(),
        }
    }
    panic!("no adapter for the orb gallery: {last}");
}

pub(super) fn read_rgba(gpu: &Gpu, texture: &wgpu::Texture, w: u32, h: u32) -> Vec<u8> {
    let unpadded = w * 4;
    let padded = unpadded.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kratos-orb-readback"),
        size: u64::from(padded) * u64::from(h),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("kratos-orb-readback") });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit(Some(encoder.finish()));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    rx.recv().expect("map callback").expect("map");
    let mut out = Vec::with_capacity((unpadded * h) as usize);
    {
        let data = slice.get_mapped_range().expect("mapped range");
        for row in data.chunks(padded as usize).take(h as usize) {
            out.extend_from_slice(&row[..unpadded as usize]);
        }
    }
    buffer.unmap();
    out
}

/// A dark desktop (deep navy with a faint vignette) or a light Windows-11-like
/// bloom wallpaper, as sRGB bytes.
pub(super) fn wallpaper(w: u32, h: u32, light: bool, seed: f32) -> Vec<u8> {
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / w.max(1) as f32;
            let v = y as f32 / h.max(1) as f32;
            let c = if light {
                let swirl = ((u * 5.0 + seed).sin() * (v * 4.0 - seed * 0.7).cos() * 0.5 + 0.5) * 0.5
                    + ((u * 11.0 - v * 7.0 + seed * 1.3).sin() * 0.5 + 0.5) * 0.15;
                let base = [0.86 - 0.08 * v, 0.9 - 0.05 * v, 0.97];
                [base[0] - swirl * 0.12, base[1] - swirl * 0.06, base[2] - swirl * 0.02]
            } else {
                let d = ((u - 0.5).powi(2) + (v - 0.45).powi(2)).sqrt();
                let glow = (1.0 - d * 1.4).max(0.0) * 0.03;
                [0.028 + glow, 0.034 + glow, 0.055 + glow * 1.6]
            };
            px.extend(c.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8));
        }
    }
    px
}

/// DWM-style "over" of a premultiplied, sRGB-encoded RGBA tile onto an RGB background.
pub(super) fn composite(tile: &[u8], bg: &mut [u8]) {
    for (t, b) in tile.chunks_exact(4).zip(bg.chunks_exact_mut(3)) {
        let a = f32::from(t[3]) / 255.0;
        for c in 0..3 {
            let v = f32::from(t[c]) + f32::from(b[c]) * (1.0 - a);
            b[c] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn out_dir() -> PathBuf {
    let dir = std::env::var_os("KRATOS_ORB_GALLERY").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("kratos-orb-gallery"));
    if std::fs::create_dir_all(&dir).is_ok() {
        dir
    } else {
        let tmp = std::env::temp_dir().join("kratos-orb-gallery");
        std::fs::create_dir_all(&tmp).expect("gallery dir");
        tmp
    }
}

pub(super) fn save_rgb(path: &Path, rgb: &[u8], w: u32, h: u32) {
    image::save_buffer(path, rgb, w, h, image::ColorType::Rgb8).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
}

/// Tiny label rasteriser (fontdue) for the contact sheets.
pub(super) struct Labels {
    font: fontdue::Font,
}

impl Labels {
    pub(super) fn new() -> Self {
        Self { font: fontdue::Font::from_bytes(LABEL_TTF, fontdue::FontSettings::default()).expect("label font") }
    }

    pub(super) fn draw(&self, rgb: &mut [u8], width: u32, origin: [i32; 2], text: &str, px: f32, color: [u8; 3]) {
        let [x, y] = origin;
        let mut pen = x as f32;
        let height = rgb.len() as i32 / (width as i32 * 3);
        for ch in text.chars() {
            let (m, bitmap) = self.font.rasterize(ch, px);
            let gx = pen.round() as i32 + m.xmin;
            let gy = y + (px * 0.8) as i32 - m.height as i32 - m.ymin;
            for row in 0..m.height {
                for col in 0..m.width {
                    let a = f32::from(bitmap[row * m.width + col]) / 255.0;
                    let (tx, ty) = (gx + col as i32, gy + row as i32);
                    if a <= 0.0 || tx < 0 || ty < 0 || tx >= width as i32 || ty >= height {
                        continue;
                    }
                    let i = ((ty as u32 * width + tx as u32) * 3) as usize;
                    for c in 0..3 {
                        rgb[i + c] = (f32::from(rgb[i + c]) * (1.0 - a) + f32::from(color[c]) * a).round() as u8;
                    }
                }
            }
            pen += m.advance_width + px * 0.06;
        }
    }
}

/// A synthetic voice spectrum: formant bumps over a falling floor.
pub(super) fn voice_spectrum(level: f32, wobble: f32) -> [f32; 48] {
    let mut s = [0.0f32; 48];
    for (i, v) in s.iter_mut().enumerate() {
        let x = i as f32;
        let bumps = 0.9 * (-((x - 5.0 - wobble) / 4.5).powi(2)).exp()
            + 0.6 * (-((x - 16.0 + wobble) / 4.0).powi(2)).exp()
            + 0.35 * (-((x - 29.0) / 6.0).powi(2)).exp();
        let grain = ((x * 12.9898 + wobble * 3.0).sin() * 43758.547).fract().abs() * 0.12;
        *v = ((bumps + grain) * level).clamp(0.0, 1.0);
    }
    s
}

pub(super) fn weights(i: usize) -> [f32; 6] {
    let mut w = [0.0; 6];
    w[i] = 1.0;
    w
}

#[derive(Clone, Copy)]
struct State {
    name: &'static str,
    input: OrbInput,
}

fn states() -> [State; 4] {
    let base = OrbInput { time: 14.0, dt: 1.0 / 60.0, ..OrbInput::default() };
    [
        State { name: "idle", input: base },
        State {
            name: "listening",
            input: OrbInput { mode_weights: weights(OrbInput::LISTENING), input_level: 0.6, spectrum: voice_spectrum(0.8, 0.7), ..base },
        },
        State { name: "thinking", input: OrbInput { mode_weights: weights(OrbInput::THINKING), ..base } },
        State {
            name: "speaking",
            input: OrbInput { mode_weights: weights(OrbInput::SPEAKING), output_level: 0.75, spectrum: voice_spectrum(0.9, 0.4), ..base },
        },
    ]
}

/// Renders overlay frames through `OrbStage` exactly as the window does.
pub(super) struct Scene {
    stage: OrbStage,
    target: Option<((u32, u32), wgpu::Texture)>,
    painter: Painter,
}

impl Scene {
    pub(super) fn new(gpu: &Gpu) -> Self {
        Self {
            stage: OrbStage::new(&gpu.device, OUT_FORMAT, OutputMode::Premultiplied, 12_000, (SIDE, SIDE)),
            target: None,
            painter: Painter::new(),
        }
    }

    /// One frame of a `size` window with the orb at `center`.
    pub(super) fn render(&mut self, gpu: &Gpu, size: (u32, u32), center: [f32; 2], input: &OrbInput, shot: Shot<'_>) -> Vec<u8> {
        self.stage.resize(&gpu.device, size.0, size.1);
        if self.target.as_ref().is_none_or(|(s, _)| *s != size) {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("kratos-orb-gallery"),
                size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OUT_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.target = Some((size, texture));
        }
        // fresh clocks per shot, warmed up for two seconds of motion; a reply
        // starts half a second before the shot (speaking shockwave mid-flight)
        let r = SIDE as f32 * ORB_FRACTION;
        self.stage.renderer.reset_clocks();
        self.stage.renderer.set_extras(overlay_extras([0.0; 2], 0.0, 0.0, [0.0; 2], 1.0, SIDE as f32 * 0.5 / r));
        let mut warm = OrbInput { mode_weights: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0], output_level: 0.0, ..*input };
        warm.time -= 2.0;
        for i in 0..120 {
            if i == 90 {
                warm = OrbInput { time: warm.time, ..*input };
            }
            warm.time += warm.dt;
            self.stage.renderer.advance_only(&warm);
        }
        let mut input = *input;
        input.time = warm.time + input.dt;
        let swatches = panel::swatches_for(RED);
        let (view, caption) = match shot {
            Shot::Orb => (None, None),
            Shot::Menu { layout, progress, colour, hover } => {
                let content = PanelContent {
                    mode: Some(panel::mode_word(&input)),
                    clock: "21:47".into(),
                    layout: Some(layout.clone()),
                    caption: None,
                    scale: layout.scale,
                    size,
                };
                let canvas = self.painter.paint(&content, RED);
                self.stage.set_content(&gpu.device, &gpu.queue, &canvas);
                let mut shape = MenuShape::at(progress, colour);
                if let Some(i) = hover.and_then(|h| PanelItem::PETALS.iter().position(|p| *p == h)) {
                    shape.hover[i] = 1.0;
                }
                let view = PanelView {
                    layout,
                    shape,
                    progress,
                    colour,
                    hover,
                    pressed: None,
                    swatches: &swatches,
                    selected: Some(1),
                    hold: if hover == Some(PanelItem::Quit) { 0.6 } else { 0.0 },
                };
                (Some(view), None)
            }
            Shot::Caption { geom, set } => {
                let content = PanelContent {
                    mode: None,
                    clock: String::new(),
                    layout: None,
                    caption: Some((set.clone(), geom.pill)),
                    scale: 1.0,
                    size,
                };
                let canvas = self.painter.paint(&content, RED);
                self.stage.set_content(&gpu.device, &gpu.queue, &canvas);
                (None, Some((geom.pill, 1.0)))
            }
        };
        let frame = StageFrame {
            satellites: Default::default(),
            center,
            orb_radius: r,
            window_radius: SIDE as f32 * 0.5,
            color: RED,
            input: &input,
            panel: view,
            caption,
            press: 0.0,
        };
        let (_, texture) = self.target.as_ref().expect("target");
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.stage.render(&gpu.device, &gpu.queue, &view, &frame);
        read_rgba(gpu, texture, size.0, size.1)
    }
}

/// What a gallery frame shows besides the orb.
#[derive(Clone, Copy)]
pub(super) enum Shot<'a> {
    Orb,
    Menu { layout: &'a PanelLayout, progress: f32, colour: f32, hover: Option<PanelItem> },
    Caption { geom: CaptionGeom, set: &'a pill_view::Set },
}

/// A laptop desktop with a taskbar strip.
fn desktop_bg(light: bool) -> Vec<u8> {
    let (w, h) = SCREEN;
    let mut bg = wallpaper(w, h, light, 1.3);
    let bar = if light { [236u8, 240, 247] } else { [18u8, 20, 26] };
    for y in WORK[3] as u32..h {
        for x in 0..w {
            let i = ((y * w + x) * 3) as usize;
            bg[i..i + 3].copy_from_slice(&bar);
        }
    }
    bg
}

/// Places a premultiplied RGBA tile at `origin` on the desktop.
fn place(bg: &mut [u8], tile: &[u8], tile_size: (u32, u32), origin: [i32; 2]) {
    let (w, h) = SCREEN;
    for ty in 0..tile_size.1 {
        let y = origin[1] + ty as i32;
        if y < 0 || y >= h as i32 {
            continue;
        }
        let row = (ty * tile_size.0 * 4) as usize;
        let tx0 = (-origin[0]).max(0) as u32;
        let tx1 = tile_size.0.min((w as i32 - origin[0]).max(0) as u32);
        if tx0 >= tx1 {
            continue;
        }
        let x0 = (origin[0] + tx0 as i32) as u32;
        let src = &tile[row + tx0 as usize * 4..row + tx1 as usize * 4];
        let dst_start = ((y as u32 * w + x0) * 3) as usize;
        let dst = &mut bg[dst_start..dst_start + (tx1 - tx0) as usize * 3];
        composite(src, dst);
    }
}

/// Crops `[x, y, w, h]` out of the desktop and scales it up by an integer factor.
fn crop(bg: &[u8], rect: [u32; 4], zoom: u32) -> (Vec<u8>, u32, u32) {
    let (sw, _) = SCREEN;
    let (cw, ch) = (rect[2] * zoom, rect[3] * zoom);
    let mut out = vec![0u8; (cw * ch * 3) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let sx = rect[0] + x / zoom;
            let sy = rect[1] + y / zoom;
            let s = ((sy * sw + sx) * 3) as usize;
            let d = ((y * cw + x) * 3) as usize;
            out[d..d + 3].copy_from_slice(&bg[s..s + 3]);
        }
    }
    (out, cw, ch)
}

fn orb_origin() -> [i32; 2] {
    store::corner_position(WORK, (SIDE, SIDE), Corner::BottomRight, store::CORNER_MARGIN as i32)
}

fn cursor_tile(img: &CursorImage, zoom: u32, light: bool) -> (Vec<u8>, u32) {
    let side = u32::from(img.width) * zoom;
    let mut rgb = Vec::with_capacity((side * side * 3) as usize);
    for y in 0..side {
        for x in 0..side {
            // checker hint of the background so edges can be judged
            let checker = ((x / (4 * zoom)) + (y / (4 * zoom))).is_multiple_of(2);
            let base: [f32; 3] = match (light, checker) {
                (true, true) => [0.96, 0.97, 0.99],
                (true, false) => [0.9, 0.92, 0.95],
                (false, true) => [0.07, 0.08, 0.1],
                (false, false) => [0.1, 0.11, 0.14],
            };
            let i = ((y / zoom) * u32::from(img.width) + x / zoom) as usize * 4;
            let a = f32::from(img.rgba[i + 3]) / 255.0;
            for (c, b) in base.iter().enumerate() {
                let v = f32::from(img.rgba[i + c]) / 255.0 * a + b * (1.0 - a);
                rgb.push((v * 255.0).round() as u8);
            }
        }
    }
    (rgb, side)
}

fn cursor_sheet(labels: &Labels, dir: &Path) -> PathBuf {
    let zoom = 4;
    let tile = 32 * zoom;
    let gap = 14;
    let head = 22;
    let images = |c: [f32; 3]| {
        vec![
            ("arrow", cursor_image(CursorKind::Arrow, c, 1.0)),
            ("hand", cursor_image(CursorKind::Hand, c, 1.0)),
            ("text", cursor_image(CursorKind::Text, c, 1.0)),
            ("busy", cursor_image(CursorKind::Busy, c, 1.0)),
            ("busy+", busy_cursor_frame(c, 1.0, 0.4)),
            ("working", working_cursor_image(c, 1.0)),
        ]
    };
    let colors = [("RED", RED), ("CYAN", CYAN), ("GREEN", GREEN)];
    let cols = 6u32;
    let rows = (colors.len() * 2) as u32;
    let w = cols * (tile + gap) + gap;
    let h = rows * (tile + head + gap) + gap;
    let mut sheet = vec![0u8; (w * h * 3) as usize];
    for (ri, (light, (name, color))) in [false, true].iter().flat_map(|l| colors.iter().map(move |c| (*l, *c))).enumerate() {
        let y0 = gap + ri as u32 * (tile + head + gap);
        let bg = if light { [214u8, 220, 230] } else { [10u8, 12, 16] };
        for y in y0.saturating_sub(gap / 2)..(y0 + tile + head + gap / 2).min(h) {
            for x in 0..w {
                let i = ((y * w + x) * 3) as usize;
                sheet[i..i + 3].copy_from_slice(&bg);
            }
        }
        for (ci, (label, img)) in images(color).iter().enumerate() {
            let x0 = gap + ci as u32 * (tile + gap);
            let text_c = if light { [40, 44, 52] } else { [200, 206, 216] };
            labels.draw(&mut sheet, w, [x0 as i32, y0 as i32], &format!("{name} {label}"), 13.0, text_c);
            let (t, side) = cursor_tile(img, zoom, light);
            for y in 0..side {
                for x in 0..side {
                    let s = ((y * side + x) * 3) as usize;
                    let d = (((y0 + head + y) * w + x0 + x) * 3) as usize;
                    sheet[d..d + 3].copy_from_slice(&t[s..s + 3]);
                }
            }
            // hotspot marker: a 1-zoom-pixel magenta cross arm left of the hotspot
            let (hx, hy) = img.hotspot;
            let mx = x0 + u32::from(hx) * zoom;
            let my = y0 + head + u32::from(hy) * zoom;
            for k in 1..=3 {
                if mx >= k {
                    let d = ((my * w + mx - k) * 3) as usize;
                    sheet[d..d + 3].copy_from_slice(&[255, 0, 255]);
                }
            }
        }
    }
    let path = dir.join("cursors-4x.png");
    save_rgb(&path, &sheet, w, h);
    path
}

#[test]
#[ignore = "needs a GPU or software adapter (lavapipe/WARP)"]
fn render_orb_gallery() {
    let gpu = gpu();
    eprintln!("orb gallery on {}", gpu.label);
    let dir = out_dir();
    let labels = Labels::new();
    let mut scene = Scene::new(&gpu);
    let mut files = Vec::new();
    let origin = orb_origin();
    let center = [SIDE as f32 * 0.5, SIDE as f32 * 0.5];
    // the bottom-right corner of the laptop screen, shown at 2x
    let corner_crop = [SCREEN.0 - 300, WORK[3] as u32 - 200, 300, 240];

    // 1. collapsed overlay on dark and light desktops: idle, listening, thinking, speaking
    for light in [false, true] {
        for st in states() {
            let tile = scene.render(&gpu, (SIDE, SIDE), center, &st.input, Shot::Orb);
            let mut bg = desktop_bg(light);
            place(&mut bg, &tile, (SIDE, SIDE), origin);
            let (img, w, h) = crop(&bg, corner_crop, 2);
            let name = format!("overlay-{}-{}.png", st.name, if light { "light" } else { "dark" });
            let path = dir.join(&name);
            save_rgb(&path, &img, w, h);
            files.push(path);
        }
    }

    // 2. the radial menu: bloom sequence (4 frames), open, colour arc, hover + Quit hold
    let layout = PanelLayout::compute(WORK, origin, SIDE, 1.0, panel::swatches_for(RED).len());
    let (ww, wh) = layout.window_size();
    let win_origin = [layout.window[0], layout.window[1]];
    let region = [layout.window[0].max(0) as u32, layout.window[1].max(0) as u32, ww.min(SCREEN.0), wh];
    let idle = states()[0].input;
    let steps = [0.2f32, 0.42, 0.66, 1.0];
    let mut frames = Vec::new();
    for p in steps {
        let tile = scene.render(&gpu, (ww, wh), layout.orb, &idle, Shot::Menu { layout: &layout, progress: p, colour: 0.0, hover: None });
        let mut bg = desktop_bg(false);
        place(&mut bg, &tile, (ww, wh), win_origin);
        frames.push(crop(&bg, region, 1));
    }
    let gap = 8;
    let (fw, fh) = (frames[0].1, frames[0].2);
    let sw = frames.len() as u32 * (fw + gap) - gap;
    let mut strip = vec![0u8; (sw * (fh + 24) * 3) as usize];
    for (i, (img, w, h)) in frames.iter().enumerate() {
        let x0 = i as u32 * (fw + gap);
        for y in 0..*h {
            let s = (y * w * 3) as usize;
            let d = (((y + 24) * sw + x0) * 3) as usize;
            strip[d..d + (*w * 3) as usize].copy_from_slice(&img[s..s + (*w * 3) as usize]);
        }
        labels.draw(&mut strip, sw, [x0 as i32 + 6, 4], &format!("t = {:.2}", steps[i]), 13.0, [200, 206, 216]);
    }
    let path = dir.join("menu-open-strip.png");
    save_rgb(&path, &strip, sw, fh + 24);
    files.push(path);
    for (light, colour, hover, name) in [
        (false, 0.0, None, "menu-open-dark.png"),
        (true, 0.0, None, "menu-open-light.png"),
        (false, 1.0, Some(PanelItem::Colour), "menu-colour-dark.png"),
        (false, 0.0, Some(PanelItem::Quit), "menu-quit-hold-dark.png"),
    ] {
        let tile = scene.render(&gpu, (ww, wh), layout.orb, &idle, Shot::Menu { layout: &layout, progress: 1.0, colour, hover });
        let mut bg = desktop_bg(light);
        place(&mut bg, &tile, (ww, wh), win_origin);
        let (img, w, h) = crop(&bg, region, 2);
        let path = dir.join(name);
        save_rgb(&path, &img, w, h);
        files.push(path);
    }

    // 2b. the caption under a speaking orb
    let text = panel::caveman_summary("Sure! I've opened Spotify and queued your focus playlist.");
    let pill = super::pill::PillInfo { state: super::pill::PillState::Speaking, ..Default::default() };
    let capsule = pill_view::Capsule::compose(&pill, Some(&text), false).expect("speaking shows a pill");
    let set = pill_view::set(&scene.painter, &capsule, 1.0);
    let geom = CaptionGeom::place(WORK, origin, SIDE, 1.0, set.size, None);
    let size = ((geom.window[2] - geom.window[0]) as u32, (geom.window[3] - geom.window[1]) as u32);
    let tile = scene.render(&gpu, size, geom.orb, &states()[3].input, Shot::Caption { geom, set: &set });
    let mut bg = desktop_bg(false);
    place(&mut bg, &tile, size, [geom.window[0], geom.window[1]]);
    let (img, w, h) = crop(&bg, corner_crop, 2);
    let path = dir.join("caption-speaking-dark.png");
    save_rgb(&path, &img, w, h);
    files.push(path);

    // 3. cursors at 4x
    files.push(cursor_sheet(&labels, &dir));
    for f in &files {
        eprintln!("wrote {}", f.display());
    }
}
