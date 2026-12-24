//! KRATOS HUD text system.
//!
//! * Three embedded OFL faces (`assets/fonts/FONTS.md`): [`FontFace::Display`] (Chakra Petch
//!   SemiBold, wide technical caps), [`FontFace::Body`] (Inter Medium) and [`FontFace::Mono`]
//!   (JetBrains Mono Medium). Glyphs a face lacks are taken from the other faces, then from system
//!   fonts (Segoe UI, Segoe UI Symbol, Nirmala UI on Windows) loaded lazily on a background thread
//!   the first time a character is missing everywhere.
//! * CPU layout: kerning (legacy `kern` tables baked from GPOS when the fonts were subset),
//!   tracking, tabular digits for Mono, word wrapping (spaces, after `-` `/` `\`) with hard breaks,
//!   alignment inside the layout box and alignment-aware ellipsis for words that cannot wrap.
//! * fontdue rasterization into an R8 coverage atlas: shelf packer, grows up to 4096², and when it
//!   is full it evicts by frame stamp and repacks the glyphs still in use. Below 40 px glyphs are
//!   positioned on a 1/3 px grid: they are rasterized at 3× and box-filtered with the matching
//!   phase, which is exact area coverage at the shifted position, so spacing stays even and stems
//!   stay crisp.
//! * GPU: one growable instance buffer, a 4-vertex strip per glyph, premultiplied alpha,
//!   gamma-tuned coverage and an optional glow halo (`shaders/text.wgsl`).
//!
//! Units are physical pixels. `origin` is the top-left corner of the layout box: the box is
//! `max_width` wide when it is set (lines then wrap at word boundaries), otherwise as wide as the
//! widest line, and [`Align`] places each line inside it. A single word wider than `max_width` is
//! ellipsized: at the end for [`Align::Left`], at the start for [`Align::Right`], in the middle for
//! [`Align::Center`]. For one-line truncation of a whole string use [`TextRenderer::queue_line`] or
//! [`TextRenderer::ellipsize`]. Colors are straight-alpha sRGB (what a designer picks); they are
//! linearized for `*Srgb` targets.
//!
//! Per frame: [`TextRenderer::clear`] → `queue*` calls → [`TextRenderer::prepare`] →
//! [`TextRenderer::render`] inside the render pass that draws onto `target_format`.
//!
//! Batches (HUD Mark II): one renderer, one atlas and one instance buffer serve several render
//! targets per frame — the screen-space overlay and the two holographic wing textures. Select a
//! batch with [`TextRenderer::begin_batch`] before queueing (it also says whether colors are stored
//! linear), give each batch its viewport with [`TextRenderer::set_viewport`], make sure a pipeline
//! exists for every target format with [`TextRenderer::ensure_format`], and draw each batch inside
//! its own pass with [`TextRenderer::render_batch`].

// The renderer is a self-contained API surface for the HUD; a given HUD build uses a subset of
// the helpers (measurement, ellipsis, diagnostics), so unused-item lints are silenced here only.
#![allow(dead_code)]

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use fontdue::{Font, FontSettings, Metrics};

/// WGSL source of the glyph pipeline.
pub const TEXT_WGSL: &str = include_str!("shaders/text.wgsl");

const DISPLAY_TTF: &[u8] = include_bytes!("../../assets/fonts/ChakraPetch-SemiBold-kratos.ttf");
const BODY_TTF: &[u8] = include_bytes!("../../assets/fonts/Inter-Medium-kratos.ttf");
const MONO_TTF: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Medium-kratos.ttf");

/// Symbols every embedded face carries natively (Contract I).
pub const HUD_SYMBOLS: &str = "•·▲▼●○◆→←↑↓°%⏻✓✕…";

const ATLAS_INITIAL: u32 = 1024;
const ATLAS_MAX: u32 = 4096;
/// Glyphs smaller than this are positioned on a 1/3 px grid.
const SUBPIXEL_LIMIT_PX: f32 = 40.0;
const SUBPIXEL_STEPS: i32 = 3;
const MIN_SIZE_PX: f32 = 2.0;
const MAX_SIZE_PX: f32 = 512.0;
/// Empty texels kept right of and below every atlas cell (bilinear safety).
const GUTTER: u32 = 1;
const CACHE_SOFT_LIMIT: usize = 6000;
const STALE_FRAMES: u64 = 900;
const ELLIPSIS: char = '…';
const REPLACEMENT: char = '?';
const TAB_SPACES: f32 = 4.0;
/// Outline flattening scale handed to fontdue (glyphs are rasterized up to ~120 px at 3×).
const FONT_GEOMETRY_SCALE: f32 = 128.0;
const FALLBACK_MAX_BYTES: u64 = 16 * 1024 * 1024;
const FALLBACK_MAX_FONTS: usize = 4;
/// Independent glyph batches per frame (one per render target).
pub const MAX_TEXT_BATCHES: usize = 4;

/// The three embedded faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontFace {
    /// Wide technical caps for labels, mode names and headings (Chakra Petch SemiBold).
    Display,
    /// Readable UI text: captions, feed details, cards (Inter Medium, opsz 14).
    Body,
    /// Telemetry digits, code, paths (JetBrains Mono Medium); digits are tabular.
    Mono,
}

impl FontFace {
    pub const ALL: [FontFace; 3] = [FontFace::Display, FontFace::Body, FontFace::Mono];

    fn index(self) -> usize {
        match self {
            FontFace::Display => 0,
            FontFace::Body => 1,
            FontFace::Mono => 2,
        }
    }

    fn tabular_digits(self) -> bool {
        matches!(self, FontFace::Mono)
    }

    /// Other embedded faces to try, in order, when this face lacks a glyph.
    fn fallback_order(self) -> [usize; 2] {
        match self {
            FontFace::Display => [1, 2],
            FontFace::Body => [2, 0],
            FontFace::Mono => [1, 0],
        }
    }
}

/// Horizontal placement of each line inside the layout box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// How a run of text looks. Build with [`TextStyle::new`] and the builder methods.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub face: FontFace,
    /// Em size in physical pixels (quantized to 0.25 px, clamped to 2..=512).
    pub size_px: f32,
    /// Straight-alpha sRGB.
    pub color: [f32; 4],
    /// Extra space between glyphs, in em (0.12 suits Display caps labels).
    pub tracking_em: f32,
    pub align: Align,
    /// Wrap width in physical pixels; `None` keeps every hard line on one line.
    pub max_width: Option<f32>,
    /// 0..1 soft halo in the text color.
    pub glow: f32,
    /// Line box height as a multiple of `size_px`; 0 uses the font's own line spacing.
    pub line_height: f32,
}

impl TextStyle {
    pub fn new(face: FontFace, size_px: f32, color: [f32; 4]) -> Self {
        Self { face, size_px, color, tracking_em: 0.0, align: Align::Left, max_width: None, glow: 0.0, line_height: 0.0 }
    }

    pub fn tracking(mut self, tracking_em: f32) -> Self {
        self.tracking_em = tracking_em;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn max_width(mut self, max_width: f32) -> Self {
        self.max_width = Some(max_width);
        self
    }

    pub fn glow(mut self, glow: f32) -> Self {
        self.glow = glow;
        self
    }

    pub fn line_height(mut self, multiple: f32) -> Self {
        self.line_height = multiple;
        self
    }

    pub fn color(mut self, color: [f32; 4]) -> Self {
        self.color = color;
        self
    }

    pub fn size(mut self, size_px: f32) -> Self {
        self.size_px = size_px;
        self
    }

    pub fn face(mut self, face: FontFace) -> Self {
        self.face = face;
        self
    }

    /// The em size actually used for layout and rasterization.
    pub fn effective_px(&self) -> f32 {
        let px = if self.size_px.is_finite() { self.size_px } else { 14.0 };
        (px.clamp(MIN_SIZE_PX, MAX_SIZE_PX) * 4.0).round() / 4.0
    }

    fn wrap_width(&self) -> Option<f32> {
        self.max_width.filter(|w| w.is_finite() && *w > 0.0)
    }
}

/// One glyph cell as the GPU sees it (instance-rate vertex data, 64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GlyphInstance {
    /// x, y, width, height of the cell in physical pixels.
    pub rect: [f32; 4],
    /// u0, v0, u1, v1 of the cell in atlas texels.
    pub uv: [f32; 4],
    /// Linear RGB + straight alpha (premultiplied in the shader).
    pub color: [f32; 4],
    /// glow 0..1, coverage exponent, halo radius in texels, batch index (selects the viewport).
    pub params: [f32; 4],
}

impl GlyphInstance {
    pub const ATTRIBUTES: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];

    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GlyphInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

/// Per-batch viewports (`xy` = width, height in physical pixels; `zw` unused).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct TextUniforms {
    viewports: [[f32; 4]; MAX_TEXT_BATCHES],
}

// ---------------------------------------------------------------------------------------------
// Color helpers
// ---------------------------------------------------------------------------------------------

fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_color(color: [f32; 4], srgb_target: bool) -> [f32; 4] {
    let alpha = color[3].clamp(0.0, 1.0);
    if srgb_target {
        [srgb_to_linear(color[0]), srgb_to_linear(color[1]), srgb_to_linear(color[2]), alpha]
    } else {
        [color[0].clamp(0.0, 1.0), color[1].clamp(0.0, 1.0), color[2].clamp(0.0, 1.0), alpha]
    }
}

/// Coverage exponent for the shader. Linear-space blending (sRGB targets) makes light text on a
/// dark background look thin and dark text look heavy; an exponent below 1 restores the weight a
/// designer expects. Gamma-space targets only get a light touch.
fn coverage_exponent(color: [f32; 4], srgb_target: bool) -> f32 {
    let r = color[0].clamp(0.0, 1.0);
    let g = color[1].clamp(0.0, 1.0);
    let b = color[2].clamp(0.0, 1.0);
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if srgb_target {
        1.12 + (0.66 - 1.12) * luma
    } else {
        1.04 + (0.88 - 1.04) * luma
    }
}

/// Zero-coverage ring around every rasterized glyph; also bounds the glow radius.
fn pad_for(px: f32) -> u32 {
    (px * 0.22).round().clamp(2.0, 12.0) as u32
}

fn halo_radius(px: f32, pad: u32) -> f32 {
    (px * 0.12).clamp(1.25, (pad as f32 - 0.75).max(1.25))
}

fn align_offset(align: Align, box_width: f32, line_width: f32) -> f32 {
    match align {
        Align::Left => 0.0,
        Align::Center => ((box_width - line_width) * 0.5).max(0.0),
        Align::Right => (box_width - line_width).max(0.0),
    }
}

fn is_zero_width(ch: char) -> bool {
    matches!(ch, '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{FE00}'..='\u{FE0F}' | '\u{00AD}' | '\u{E0100}'..='\u{E01EF}')
}

fn is_pictographic(ch: char) -> bool {
    matches!(ch, '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}')
}

/// Whitespace that allows a line break (no-break spaces do not).
fn is_break_space(ch: char) -> bool {
    ch == ' ' || ch == '\t' || (ch.is_whitespace() && !matches!(ch, '\u{00A0}' | '\u{202F}' | '\u{2007}' | '\n'))
}

/// Splits a paragraph into break units: runs of break spaces, and words that may end after
/// `-`, `/` or `\` (so paths, URLs and compounds can wrap). Returns `(start, end, is_space)`.
fn tokenize(chars: &[char]) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        if is_break_space(chars[i]) {
            while i < chars.len() && is_break_space(chars[i]) {
                i += 1;
            }
            out.push((start, i, true));
        } else {
            while i < chars.len() && !is_break_space(chars[i]) {
                let c = chars[i];
                i += 1;
                if matches!(c, '-' | '/' | '\\') && i < chars.len() && !is_break_space(chars[i]) {
                    break;
                }
            }
            out.push((start, i, false));
        }
    }
    out
}

/// Intersects a cell with a clip rect (`x, y, w, h`), trimming the texel rect 1:1.
fn clip_cell(rect: &mut [f32; 4], uv: &mut [f32; 4], clip: [f32; 4]) -> bool {
    let (cx0, cy0) = (clip[0], clip[1]);
    let (cx1, cy1) = (clip[0] + clip[2].max(0.0), clip[1] + clip[3].max(0.0));
    let (x0, y0, x1, y1) = (rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]);
    let nx0 = x0.max(cx0);
    let ny0 = y0.max(cy0);
    let nx1 = x1.min(cx1);
    let ny1 = y1.min(cy1);
    if nx1 <= nx0 || ny1 <= ny0 {
        return false;
    }
    uv[0] += nx0 - x0;
    uv[1] += ny0 - y0;
    uv[2] -= x1 - nx1;
    uv[3] -= y1 - ny1;
    *rect = [nx0, ny0, nx1 - nx0, ny1 - ny0];
    true
}

/// Box-filters a 3× rasterization down to 1× with the glyph origin shifted right by
/// `phase / 3` px. Returns `(left, top, width, height, coverage)` with `left` relative to the
/// integer pen pixel and `top` relative to the baseline (y down).
fn downsample_3x(m: &Metrics, bitmap: &[u8], phase: i32) -> (i32, i32, usize, usize, Vec<u8>) {
    let (w3, h3) = (m.width, m.height);
    if w3 == 0 || h3 == 0 || bitmap.len() < w3 * h3 {
        return (0, 0, 0, 0, Vec::new());
    }
    let s = SUBPIXEL_STEPS;
    let x_first = m.xmin + phase;
    let i_min = x_first.div_euclid(s);
    let i_max = (x_first + w3 as i32 - 1).div_euclid(s);
    let t_first = -(m.ymin + h3 as i32);
    let j_min = t_first.div_euclid(s);
    let j_max = (t_first + h3 as i32 - 1).div_euclid(s);
    let w = (i_max - i_min + 1) as usize;
    let h = (j_max - j_min + 1) as usize;
    let mut sums = vec![0u32; w * h];
    for (r, row) in bitmap.chunks_exact(w3).take(h3).enumerate() {
        let j = ((t_first + r as i32).div_euclid(s) - j_min) as usize;
        for (c, &v) in row.iter().enumerate() {
            if v != 0 {
                let i = ((x_first + c as i32).div_euclid(s) - i_min) as usize;
                sums[j * w + i] += u32::from(v);
            }
        }
    }
    let area = (s * s) as u32;
    let coverage = sums.iter().map(|&v| ((v + area / 2) / area).min(255) as u8).collect();
    (i_min, j_min, w, h, coverage)
}

// ---------------------------------------------------------------------------------------------
// Glyph cache and atlas
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct GlyphKey {
    font: u8,
    glyph: u16,
    /// Em size × 4.
    size_q: u16,
    /// Horizontal subpixel phase (0..3).
    phase: u8,
}

#[derive(Clone, Debug)]
struct CachedGlyph {
    /// Cell offset from the integer pen pixel (x) and from the baseline (y, down), padding included.
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    coverage: Vec<u8>,
    slot: Option<[u32; 2]>,
    last_used: u64,
}

impl CachedGlyph {
    fn empty() -> Self {
        Self { left: 0, top: 0, width: 0, height: 0, coverage: Vec::new(), slot: None, last_used: 0 }
    }
}

fn rasterize_glyph(font: &Font, key: GlyphKey) -> CachedGlyph {
    let px = f32::from(key.size_q) / 4.0;
    let (left, top, w, h, coverage) = if px < SUBPIXEL_LIMIT_PX {
        let (m, bitmap) = font.rasterize_indexed(key.glyph, px * SUBPIXEL_STEPS as f32);
        downsample_3x(&m, &bitmap, i32::from(key.phase))
    } else {
        let (m, bitmap) = font.rasterize_indexed(key.glyph, px);
        (m.xmin, -(m.ymin + m.height as i32), m.width, m.height, bitmap)
    };
    if w == 0 || h == 0 || coverage.iter().all(|&c| c == 0) {
        return CachedGlyph::empty();
    }
    let pad = pad_for(px) as usize;
    let (pw, ph) = (w + 2 * pad, h + 2 * pad);
    let mut padded = vec![0u8; pw * ph];
    for (y, row) in coverage.chunks_exact(w).enumerate() {
        let start = (y + pad) * pw + pad;
        padded[start..start + w].copy_from_slice(row);
    }
    CachedGlyph {
        left: left - pad as i32,
        top: top - pad as i32,
        width: pw as u32,
        height: ph as u32,
        coverage: padded,
        slot: None,
        last_used: 0,
    }
}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    y: u32,
    height: u32,
    cursor: u32,
}

/// CPU mirror of the R8 atlas texture plus a shelf packer.
#[derive(Debug)]
struct Atlas {
    size: u32,
    max_size: u32,
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    next_y: u32,
    /// Union of texels changed since the last upload: x0, y0, x1, y1.
    dirty: Option<[u32; 4]>,
    full_upload: bool,
    /// Bumped whenever the texture must be recreated (size change).
    generation: u64,
}

impl Atlas {
    fn new(size: u32, max_size: u32) -> Self {
        let size = size.clamp(64, max_size.max(64));
        Self {
            size,
            max_size: max_size.max(size),
            pixels: vec![0; (size as usize) * (size as usize)],
            shelves: Vec::new(),
            next_y: 0,
            dirty: None,
            full_upload: true,
            generation: 0,
        }
    }

    /// Best-fit shelf allocation of a `w × h` region (callers include the gutter).
    fn alloc(&mut self, w: u32, h: u32) -> Option<[u32; 2]> {
        if w == 0 || h == 0 || w > self.size || h > self.size {
            return None;
        }
        let mut best: Option<usize> = None;
        for (i, shelf) in self.shelves.iter().enumerate() {
            let fits = shelf.height >= h && shelf.height <= h + h / 4 + 2 && self.size - shelf.cursor >= w;
            if fits && best.is_none_or(|b| self.shelves[b].height > shelf.height) {
                best = Some(i);
            }
        }
        if let Some(i) = best {
            let shelf = &mut self.shelves[i];
            let pos = [shelf.cursor, shelf.y];
            shelf.cursor += w;
            return Some(pos);
        }
        if self.next_y + h <= self.size {
            let pos = [0, self.next_y];
            self.shelves.push(Shelf { y: self.next_y, height: h, cursor: w });
            self.next_y += h;
            return Some(pos);
        }
        None
    }

    fn blit(&mut self, pos: [u32; 2], w: u32, h: u32, src: &[u8]) {
        let stride = self.size as usize;
        let (x, y) = (pos[0] as usize, pos[1] as usize);
        for (row, line) in src.chunks_exact(w as usize).take(h as usize).enumerate() {
            let start = (y + row) * stride + x;
            self.pixels[start..start + w as usize].copy_from_slice(line);
        }
        let rect = [pos[0], pos[1], pos[0] + w, pos[1] + h];
        self.dirty = Some(match self.dirty {
            None => rect,
            Some(d) => [d[0].min(rect[0]), d[1].min(rect[1]), d[2].max(rect[2]), d[3].max(rect[3])],
        });
    }

    /// Doubles the atlas (up to `max_size`), keeping every placed glyph where it is.
    fn grow(&mut self) -> bool {
        if self.size >= self.max_size {
            return false;
        }
        let new_size = (self.size * 2).min(self.max_size);
        let (old, new) = (self.size as usize, new_size as usize);
        let mut pixels = vec![0u8; new * new];
        for (y, row) in self.pixels.chunks_exact(old).enumerate() {
            pixels[y * new..y * new + old].copy_from_slice(row);
        }
        self.pixels = pixels;
        self.size = new_size;
        self.full_upload = true;
        self.dirty = None;
        self.generation += 1;
        true
    }

    fn reset(&mut self) {
        self.pixels.fill(0);
        self.shelves.clear();
        self.next_y = 0;
        self.full_upload = true;
        self.dirty = None;
    }

    /// Region to upload (`x, y, w, h`), if any; clears the dirty state.
    fn take_upload(&mut self) -> Option<[u32; 4]> {
        if self.full_upload {
            self.full_upload = false;
            self.dirty = None;
            return Some([0, 0, self.size, self.size]);
        }
        self.dirty.take().map(|d| [d[0], d[1], d[2] - d[0], d[3] - d[1]])
    }
}

// ---------------------------------------------------------------------------------------------
// System fallback fonts
// ---------------------------------------------------------------------------------------------

enum FallbackState {
    Disabled,
    Idle,
    Loading(Receiver<Vec<Font>>),
    Done,
}

struct FallbackLoader {
    state: FallbackState,
}

impl FallbackLoader {
    fn new(enabled: bool) -> Self {
        Self { state: if enabled { FallbackState::Idle } else { FallbackState::Disabled } }
    }

    fn request(&mut self) {
        if !matches!(self.state, FallbackState::Idle) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("kratos-font-fallback".into()).spawn(move || {
            let _ = tx.send(load_system_fallbacks());
        });
        self.state = match spawned {
            Ok(_) => FallbackState::Loading(rx),
            Err(_) => FallbackState::Done,
        };
    }

    fn poll(&mut self) -> Option<Vec<Font>> {
        let FallbackState::Loading(rx) = &self.state else { return None };
        match rx.try_recv() {
            Ok(fonts) => {
                self.state = FallbackState::Done;
                Some(fonts)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.state = FallbackState::Done;
                None
            }
        }
    }

    /// True once missing glyphs can no longer appear (loaded, failed or disabled).
    fn settled(&self) -> bool {
        matches!(self.state, FallbackState::Disabled | FallbackState::Done)
    }
}

fn system_fallback_paths() -> Vec<PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let fonts = root.join("Fonts");
        ["segoeui.ttf", "seguisym.ttf", "Nirmala.ttc", "Nirmala.ttf"].iter().map(|name| fonts.join(name)).collect()
    } else {
        [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
}

fn load_system_fallbacks() -> Vec<Font> {
    let settings = FontSettings { collection_index: 0, scale: 64.0, load_substitutions: false };
    let mut fonts = Vec::new();
    for path in system_fallback_paths() {
        if fonts.len() >= FALLBACK_MAX_FONTS {
            break;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > FALLBACK_MAX_BYTES {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            match Font::from_bytes(bytes, settings) {
                Ok(font) => {
                    tracing::debug!("text fallback font loaded: {}", path.display());
                    fonts.push(font);
                }
                Err(e) => tracing::debug!("text fallback font {} rejected: {e}", path.display()),
            }
        }
    }
    fonts
}

// ---------------------------------------------------------------------------------------------
// Layout engine (GPU-free)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct LineGlyph {
    font: u8,
    glyph: u16,
    /// Pen position relative to the line start.
    x: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct LaidLine {
    glyphs: Vec<LineGlyph>,
    width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LineBox {
    ascent: f32,
    descent: f32,
    /// Height of one line box.
    height: f32,
    /// Distance from the top of a line box to its baseline.
    baseline: f32,
}

enum Lookup {
    Found(u8, u16),
    /// Not in any loaded face yet; system fallbacks are still loading.
    Pending,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Paint {
    color: [f32; 4],
    params: [f32; 4],
    clip: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct QueuedGlyph {
    key: GlyphKey,
    /// Top-left of the cell in physical pixels.
    x: i32,
    y: i32,
    paint: Paint,
}

/// Fonts, layout, glyph cache and the CPU atlas. Everything except GPU objects.
struct TextEngine {
    fonts: Vec<Font>,
    fallback: FallbackLoader,
    /// Per batch: colors are linearized (sRGB target, or a linear-light texture such as the
    /// holographic wings) instead of kept in gamma space.
    linear: [bool; MAX_TEXT_BATCHES],
    /// Batch new glyphs are queued into.
    batch: usize,
    cache: HashMap<GlyphKey, CachedGlyph>,
    atlas: Atlas,
    queued: Vec<QueuedGlyph>,
    frame: u64,
    /// Laid-out lines by (text, face, size, tracking, wrap width): steady frames re-emit
    /// cached layouts instead of allocating new ones.
    layouts: HashMap<u64, std::rc::Rc<[LaidLine]>>,
}

/// Layouts kept before the cache is dropped and rebuilt.
const LAYOUT_CACHE_LIMIT: usize = 4096;

fn layout_key(text: &str, style: &TextStyle) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    style.face.hash(&mut h);
    style.effective_px().to_bits().hash(&mut h);
    if style.tracking_em.is_finite() { style.tracking_em } else { 0.0 }.to_bits().hash(&mut h);
    style.wrap_width().map(f32::to_bits).hash(&mut h);
    h.finish()
}

fn lookup(font: &Font, ch: char) -> Option<u16> {
    font.chars().get(&ch).map(|g| g.get())
}

fn embedded_fonts() -> Vec<Font> {
    let settings = FontSettings { collection_index: 0, scale: FONT_GEOMETRY_SCALE, load_substitutions: false };
    [("Display", DISPLAY_TTF), ("Body", BODY_TTF), ("Mono", MONO_TTF)]
        .into_iter()
        .map(|(name, bytes)| Font::from_bytes(bytes, settings).unwrap_or_else(|e| panic!("embedded {name} font is corrupt: {e}")))
        .collect()
}

impl TextEngine {
    fn new(srgb_target: bool, system_fallback: bool, atlas_initial: u32, atlas_max: u32) -> Self {
        Self {
            fonts: embedded_fonts(),
            fallback: FallbackLoader::new(system_fallback),
            linear: [srgb_target; MAX_TEXT_BATCHES],
            batch: 0,
            cache: HashMap::new(),
            atlas: Atlas::new(atlas_initial, atlas_max),
            queued: Vec::new(),
            frame: 1,
            layouts: HashMap::new(),
        }
    }

    fn line_box(&self, style: &TextStyle) -> LineBox {
        let px = style.effective_px();
        let font = &self.fonts[style.face.index()];
        let (ascent, descent, gap) =
            font.horizontal_line_metrics(px).map(|m| (m.ascent, m.descent, m.line_gap)).unwrap_or((px * 0.8, -px * 0.2, 0.0));
        let natural = ascent - descent;
        let height = if style.line_height.is_finite() && style.line_height > 0.0 { px * style.line_height } else { natural + gap };
        LineBox { ascent, descent, height, baseline: (height - natural) * 0.5 + ascent }
    }

    fn resolve(&mut self, face: FontFace, ch: char) -> Lookup {
        let primary = face.index();
        if let Some(g) = lookup(&self.fonts[primary], ch) {
            return Lookup::Found(primary as u8, g);
        }
        for idx in face.fallback_order() {
            if let Some(g) = lookup(&self.fonts[idx], ch) {
                return Lookup::Found(idx as u8, g);
            }
        }
        for (idx, font) in self.fonts.iter().enumerate().skip(FontFace::ALL.len()) {
            if let Some(g) = lookup(font, ch) {
                return Lookup::Found(idx as u8, g);
            }
        }
        if self.fallback.settled() {
            Lookup::Missing
        } else {
            self.fallback.request();
            Lookup::Pending
        }
    }

    fn advance_of(&mut self, face: FontFace, ch: char, px: f32) -> f32 {
        match self.resolve(face, ch) {
            Lookup::Found(f, g) => self.fonts[f as usize].metrics_indexed(g, px).advance_width,
            _ => px * 0.5,
        }
    }

    /// Lays out one line of characters (no wrapping).
    fn run(&mut self, chars: &[char], style: &TextStyle) -> LaidLine {
        let px = style.effective_px();
        let tracking = if style.tracking_em.is_finite() { style.tracking_em * px } else { 0.0 };
        let face = style.face;
        let digit_cell = if face.tabular_digits() { Some(self.advance_of(face, '0', px)) } else { None };
        let mut glyphs = Vec::with_capacity(chars.len());
        let mut pen = 0.0f32;
        let mut width = 0.0f32;
        let mut first = true;
        let mut prev: Option<(u8, u16, bool)> = None;
        for &ch in chars {
            if ch == '\t' {
                if !first {
                    pen += tracking;
                }
                pen += self.advance_of(face, ' ', px) * TAB_SPACES;
                width = pen;
                first = false;
                prev = None;
                continue;
            }
            if ch.is_control() || is_zero_width(ch) {
                continue;
            }
            let (font, glyph) = match self.resolve(face, ch) {
                Lookup::Found(f, g) => (f, g),
                Lookup::Pending => continue,
                Lookup::Missing if is_pictographic(ch) => continue,
                Lookup::Missing => match self.resolve(face, REPLACEMENT) {
                    Lookup::Found(f, g) => (f, g),
                    _ => continue,
                },
            };
            let metrics = self.fonts[font as usize].metrics_indexed(glyph, px);
            let tabular = digit_cell.is_some() && ch.is_ascii_digit();
            let (advance, offset) = match digit_cell {
                Some(cell) if tabular => (cell, (cell - metrics.advance_width) * 0.5),
                _ => (metrics.advance_width, 0.0),
            };
            if !first {
                pen += tracking;
            }
            if let Some((pf, pg, prev_tabular)) = prev {
                if pf == font && !tabular && !prev_tabular {
                    pen += self.fonts[font as usize].horizontal_kern_indexed(pg, glyph, px).unwrap_or(0.0);
                }
            }
            glyphs.push(LineGlyph { font, glyph, x: pen + offset });
            pen += advance;
            width = pen;
            first = false;
            prev = Some((font, glyph, tabular));
        }
        LaidLine { glyphs, width: width.max(0.0) }
    }

    fn run_width(&mut self, chars: &[char], style: &TextStyle) -> f32 {
        self.run(chars, style).width
    }

    /// Truncates `chars` to fit `max_width`, placing `…` according to `style.align`.
    fn ellipsize_chars(&mut self, chars: &[char], style: &TextStyle, max_width: f32) -> Vec<char> {
        if self.run_width(chars, style) <= max_width {
            return chars.to_vec();
        }
        if self.run_width(&[ELLIPSIS], style) > max_width {
            return Vec::new();
        }
        let n = chars.len();
        let build = |keep: usize| -> Vec<char> {
            match style.align {
                Align::Left => {
                    let mut v: Vec<char> = chars[..keep].to_vec();
                    while v.last().is_some_and(|c| c.is_whitespace()) {
                        v.pop();
                    }
                    v.push(ELLIPSIS);
                    v
                }
                Align::Right => {
                    let mut tail: Vec<char> = chars[n - keep..].to_vec();
                    while tail.first().is_some_and(|c| c.is_whitespace()) {
                        tail.remove(0);
                    }
                    let mut v = vec![ELLIPSIS];
                    v.extend(tail);
                    v
                }
                Align::Center => {
                    let head = keep.div_ceil(2);
                    let tail = keep / 2;
                    let mut v: Vec<char> = chars[..head].to_vec();
                    while v.last().is_some_and(|c| c.is_whitespace()) {
                        v.pop();
                    }
                    v.push(ELLIPSIS);
                    let mut t: Vec<char> = chars[n - tail..].to_vec();
                    while t.first().is_some_and(|c| c.is_whitespace()) {
                        t.remove(0);
                    }
                    v.extend(t);
                    v
                }
            }
        };
        // Largest number of kept characters that still fits (width grows with `keep`).
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let candidate = build(mid);
            if self.run_width(&candidate, style) <= max_width {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        build(lo)
    }

    /// Greedy word wrap of one paragraph.
    fn wrap_paragraph(&mut self, chars: &[char], style: &TextStyle, max_width: f32) -> Vec<Vec<char>> {
        let mut lines = Vec::new();
        let mut current: Option<(usize, usize)> = None;
        for (start, end, is_space) in tokenize(chars) {
            if is_space {
                continue;
            }
            if let Some((line_start, line_end)) = current {
                if self.run_width(&chars[line_start..end], style) <= max_width {
                    current = Some((line_start, end));
                    continue;
                }
                lines.push(chars[line_start..line_end].to_vec());
                current = None;
            }
            if self.run_width(&chars[start..end], style) > max_width {
                lines.push(self.ellipsize_chars(&chars[start..end], style, max_width));
            } else {
                current = Some((start, end));
            }
        }
        if let Some((line_start, line_end)) = current {
            lines.push(chars[line_start..line_end].to_vec());
        }
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        lines
    }

    fn wrap_text(&mut self, text: &str, style: &TextStyle, max_width: f32) -> Vec<Vec<char>> {
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            let chars: Vec<char> = paragraph.chars().filter(|&c| c != '\r').collect();
            if max_width.is_finite() && max_width > 0.0 {
                lines.extend(self.wrap_paragraph(&chars, style, max_width));
            } else {
                lines.push(chars);
            }
        }
        lines
    }

    fn lay_out(&mut self, text: &str, style: &TextStyle) -> std::rc::Rc<[LaidLine]> {
        let key = layout_key(text, style);
        if let Some(hit) = self.layouts.get(&key) {
            return hit.clone();
        }
        let max = style.wrap_width().unwrap_or(f32::INFINITY);
        let lines = self.wrap_text(text, style, max);
        let laid: std::rc::Rc<[LaidLine]> = lines.iter().map(|line| self.run(line, style)).collect::<Vec<_>>().into();
        if self.layouts.len() >= LAYOUT_CACHE_LIMIT {
            self.layouts.clear();
        }
        self.layouts.insert(key, laid.clone());
        laid
    }

    fn measure(&mut self, text: &str, style: &TextStyle) -> [f32; 2] {
        if text.is_empty() {
            return [0.0, 0.0];
        }
        let lines = self.lay_out(text, style);
        let widest = lines.iter().map(|l| l.width).fold(0.0, f32::max);
        [widest, self.line_box(style).height * lines.len() as f32]
    }

    fn queue(&mut self, text: &str, origin: [f32; 2], style: &TextStyle, clip: Option<[f32; 4]>) -> [f32; 2] {
        if text.is_empty() || !origin[0].is_finite() || !origin[1].is_finite() {
            return [0.0, 0.0];
        }
        let lines = self.lay_out(text, style);
        self.emit(&lines, origin, style, style.wrap_width(), clip)
    }

    fn queue_line(&mut self, text: &str, origin: [f32; 2], style: &TextStyle, max_width: f32, clip: Option<[f32; 4]>) -> [f32; 2] {
        if text.is_empty() || !origin[0].is_finite() || !origin[1].is_finite() {
            return [0.0, 0.0];
        }
        let chars: Vec<char> = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
        let fitted = if max_width.is_finite() && max_width > 0.0 { self.ellipsize_chars(&chars, style, max_width) } else { chars };
        let line = self.run(&fitted, style);
        let box_width = (max_width.is_finite() && max_width > 0.0).then_some(max_width);
        self.emit(&[line], origin, style, box_width, clip)
    }

    fn emit(
        &mut self,
        lines: &[LaidLine],
        origin: [f32; 2],
        style: &TextStyle,
        box_width: Option<f32>,
        clip: Option<[f32; 4]>,
    ) -> [f32; 2] {
        let lb = self.line_box(style);
        let widest = lines.iter().map(|l| l.width).fold(0.0, f32::max);
        let size = [widest, lb.height * lines.len() as f32];
        let visible = style.color[3] > 0.0 && clip.is_none_or(|c| c[2] > 0.0 && c[3] > 0.0);
        if !visible {
            return size;
        }
        let px = style.effective_px();
        let pad = pad_for(px);
        let glow = if style.glow.is_finite() { style.glow.clamp(0.0, 1.0) } else { 0.0 };
        let linear = self.linear[self.batch];
        let paint = Paint {
            color: linear_color(style.color, linear),
            params: [glow, coverage_exponent(style.color, linear), halo_radius(px, pad), self.batch as f32],
            clip,
        };
        let box_w = box_width.unwrap_or(widest);
        for (i, line) in lines.iter().enumerate() {
            let x0 = origin[0] + align_offset(style.align, box_w, line.width);
            let baseline = (origin[1] + lb.height * i as f32 + lb.baseline).round();
            for g in &line.glyphs {
                self.push_glyph(g, x0 + g.x, baseline, px, paint);
            }
        }
        size
    }

    fn push_glyph(&mut self, g: &LineGlyph, pen_x: f32, baseline: f32, px: f32, paint: Paint) {
        let (ix, phase) = if px < SUBPIXEL_LIMIT_PX {
            let floor = pen_x.floor();
            let mut phase = ((pen_x - floor) * SUBPIXEL_STEPS as f32).round() as i32;
            let mut ix = floor as i32;
            if phase >= SUBPIXEL_STEPS {
                phase = 0;
                ix += 1;
            }
            (ix, phase as u8)
        } else {
            (pen_x.round() as i32, 0)
        };
        let key = GlyphKey { font: g.font, glyph: g.glyph, size_q: (px * 4.0).round() as u16, phase };
        let frame = self.frame;
        let fonts = &self.fonts;
        let entry = self.cache.entry(key).or_insert_with(|| rasterize_glyph(&fonts[key.font as usize], key));
        entry.last_used = frame;
        if entry.width == 0 {
            return;
        }
        let (left, top) = (entry.left, entry.top);
        self.queued.push(QueuedGlyph { key, x: ix + left, y: baseline as i32 + top, paint });
    }

    fn try_place(&mut self, key: GlyphKey) -> bool {
        let Some(entry) = self.cache.get_mut(&key) else { return false };
        if entry.slot.is_some() {
            return true;
        }
        match self.atlas.alloc(entry.width + GUTTER, entry.height + GUTTER) {
            Some(pos) => {
                self.atlas.blit(pos, entry.width, entry.height, &entry.coverage);
                entry.slot = Some(pos);
                true
            }
            None => false,
        }
    }

    /// Atlas is full at its maximum size: evict stale glyphs and repack the ones used this frame.
    fn repack(&mut self) {
        let frame = self.frame;
        self.atlas.reset();
        self.cache.retain(|_, e| e.last_used + STALE_FRAMES >= frame);
        for entry in self.cache.values_mut() {
            entry.slot = None;
        }
        let mut keys: Vec<GlyphKey> = self.cache.iter().filter(|(_, e)| e.last_used == frame && e.width > 0).map(|(k, _)| *k).collect();
        keys.sort_by_key(|k| (Reverse(self.cache[k].height), *k));
        for key in keys {
            self.try_place(key);
        }
    }

    /// Gives every queued glyph an atlas slot (growing or repacking as needed).
    fn place_queued(&mut self) {
        let frame = self.frame;
        let mut pending: Vec<GlyphKey> = Vec::new();
        for q in &self.queued {
            if let Some(entry) = self.cache.get_mut(&q.key) {
                entry.last_used = frame;
                if entry.slot.is_none() {
                    pending.push(q.key);
                }
            }
        }
        pending.sort_unstable();
        pending.dedup();
        pending.sort_by_key(|k| (Reverse(self.cache[k].height), *k));
        let mut repacked = false;
        for key in pending {
            loop {
                if self.try_place(key) || (self.atlas.grow() && self.try_place(key)) {
                    break;
                }
                if self.atlas.size < self.atlas.max_size {
                    continue;
                }
                if repacked {
                    break;
                }
                self.repack();
                repacked = true;
            }
        }
    }

    /// Appends this frame's instances grouped by batch (queue order inside a batch) and returns
    /// each batch's `(first instance, count)`.
    fn build_instances(&self, out: &mut Vec<GlyphInstance>) -> [(u32, u32); MAX_TEXT_BATCHES] {
        out.reserve(self.queued.len());
        let mut ranges = [(0u32, 0u32); MAX_TEXT_BATCHES];
        for (batch, range) in ranges.iter_mut().enumerate() {
            let first = out.len() as u32;
            for q in self.queued.iter().filter(|q| q.paint.params[3] as usize == batch) {
                let Some(entry) = self.cache.get(&q.key) else { continue };
                let Some([sx, sy]) = entry.slot else { continue };
                let mut rect = [q.x as f32, q.y as f32, entry.width as f32, entry.height as f32];
                let mut uv = [sx as f32, sy as f32, (sx + entry.width) as f32, (sy + entry.height) as f32];
                if let Some(clip) = q.paint.clip {
                    if !clip_cell(&mut rect, &mut uv, clip) {
                        continue;
                    }
                }
                out.push(GlyphInstance { rect, uv, color: q.paint.color, params: q.paint.params });
            }
            *range = (first, out.len() as u32 - first);
        }
        ranges
    }

    fn clear(&mut self) {
        self.queued.clear();
        self.batch = 0;
        self.frame += 1;
        if let Some(fonts) = self.fallback.poll() {
            let room = 255usize.saturating_sub(self.fonts.len());
            self.fonts.extend(fonts.into_iter().take(room));
            // layouts made while fallbacks were loading may lack glyphs
            self.layouts.clear();
        }
        if self.cache.len() > CACHE_SOFT_LIMIT {
            let frame = self.frame;
            self.cache.retain(|_, e| e.last_used + 120 >= frame);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// GPU renderer
// ---------------------------------------------------------------------------------------------

/// Text renderer: one glyph atlas and instance buffer, drawn into one or more render target
/// formats in batches. See the module docs for the frame protocol.
pub struct TextRenderer {
    engine: TextEngine,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    /// The pipeline of the format given to [`TextRenderer::new`] (with its sample count).
    pipeline: wgpu::RenderPipeline,
    /// Extra single-sample pipelines added with [`TextRenderer::ensure_format`].
    extra_pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    primary_format: wgpu::TextureFormat,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    viewports: [[f32; 4]; MAX_TEXT_BATCHES],
    atlas_texture: wgpu::Texture,
    atlas_generation: u64,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    instance_count: u32,
    ranges: [(u32, u32); MAX_TEXT_BATCHES],
    scratch: Vec<GlyphInstance>,
}

fn create_text_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    sample_count: u32,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("kratos-text-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(GlyphInstance::layout())],
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..wgpu::PrimitiveState::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState { count: sample_count.max(1), mask: !0, alpha_to_coverage_enabled: false },
        fragment: Some(wgpu::FragmentState {
            module: shader,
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

fn create_atlas_texture(device: &wgpu::Device, size: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kratos-text-atlas"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn create_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kratos-text-instances"),
        size: (capacity * std::mem::size_of::<GlyphInstance>()) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    atlas: &wgpu::Texture,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    let view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("kratos-text-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

impl TextRenderer {
    /// Builds the glyph pipeline for `target_format` / `sample_count` and loads the embedded faces.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target_format: wgpu::TextureFormat, sample_count: u32) -> Self {
        let max_dim = device.limits().max_texture_dimension_2d.max(256);
        let engine = TextEngine::new(target_format.is_srgb(), true, ATLAS_INITIAL.min(max_dim), ATLAS_MAX.min(max_dim));

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("kratos-text"),
            source: wgpu::ShaderSource::Wgsl(TEXT_WGSL.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("kratos-text-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<TextUniforms>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("kratos-text-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = create_text_pipeline(device, &shader, &pipeline_layout, target_format, sample_count);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("kratos-text-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..wgpu::SamplerDescriptor::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kratos-text-uniforms"),
            size: std::mem::size_of::<TextUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let viewports = [[1.0, 1.0, 0.0, 0.0]; MAX_TEXT_BATCHES];
        queue.write_buffer(&uniforms, 0, bytemuck::bytes_of(&TextUniforms { viewports }));
        let atlas_texture = create_atlas_texture(device, engine.atlas.size);
        let bind_group = create_bind_group(device, &bind_group_layout, &uniforms, &atlas_texture, &sampler);
        let instance_capacity = 512;
        let instances = create_instance_buffer(device, instance_capacity);
        Self {
            atlas_generation: engine.atlas.generation,
            engine,
            shader,
            pipeline_layout,
            pipeline,
            extra_pipelines: Vec::new(),
            primary_format: target_format,
            bind_group_layout,
            sampler,
            uniforms,
            viewports,
            atlas_texture,
            bind_group,
            instances,
            instance_capacity,
            instance_count: 0,
            ranges: [(0, 0); MAX_TEXT_BATCHES],
            scratch: Vec::new(),
        }
    }

    /// Makes sure a single-sample pipeline exists for `format` so batches can be drawn into it.
    pub fn ensure_format(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if format == self.primary_format || self.extra_pipelines.iter().any(|(f, _)| *f == format) {
            return;
        }
        let pipeline = create_text_pipeline(device, &self.shader, &self.pipeline_layout, format, 1);
        self.extra_pipelines.push((format, pipeline));
    }

    /// Routes the following `queue*` calls into `batch` (clamped to [`MAX_TEXT_BATCHES`]).
    /// `linear_colors`: the batch's target stores linear light (an `*Srgb` format or a linear
    /// offscreen texture), so straight sRGB style colors are linearized.
    pub fn begin_batch(&mut self, batch: usize, linear_colors: bool) {
        let batch = batch.min(MAX_TEXT_BATCHES - 1);
        self.engine.batch = batch;
        self.engine.linear[batch] = linear_colors;
    }

    /// Position in this frame's glyph queue (see [`TextRenderer::rollback`]).
    pub fn mark(&self) -> usize {
        self.engine.queued.len()
    }

    /// Drops every glyph queued after `mark` (a section that did not fit is withdrawn).
    pub fn rollback(&mut self, mark: usize) {
        self.engine.queued.truncate(mark);
    }

    /// Viewport (physical pixels) of `batch`'s render target.
    pub fn set_viewport(&mut self, batch: usize, viewport_px: [f32; 2]) {
        let batch = batch.min(MAX_TEXT_BATCHES - 1);
        self.viewports[batch] = [viewport_px[0].max(1.0), viewport_px[1].max(1.0), 0.0, 0.0];
    }

    /// Size of `text` in physical pixels: `[widest line, line count × line height]`.
    pub fn measure(&mut self, text: &str, style: &TextStyle) -> [f32; 2] {
        self.engine.measure(text, style)
    }

    /// Word-wraps `text` to `max_width` (hard breaks kept; unbreakable words ellipsized).
    pub fn wrap(&mut self, text: &str, style: &TextStyle, max_width: f32) -> Vec<String> {
        self.engine.wrap_text(text, style, max_width).into_iter().map(|line| line.into_iter().collect()).collect()
    }

    /// Height of one line box for `style`.
    pub fn line_height(&self, style: &TextStyle) -> f32 {
        self.engine.line_box(style).height
    }

    /// Distance from the top of a line box to its baseline.
    pub fn baseline(&self, style: &TextStyle) -> f32 {
        self.engine.line_box(style).baseline
    }

    /// Height of a capital `H` — handy for optically centering caps labels in pills and buttons.
    pub fn cap_height(&self, style: &TextStyle) -> f32 {
        let font = &self.engine.fonts[style.face.index()];
        font.metrics('H', style.effective_px()).bounds.height
    }

    /// One-line version of `text` that fits `max_width`, with `…` placed by `style.align`.
    pub fn ellipsize(&mut self, text: &str, style: &TextStyle, max_width: f32) -> String {
        let chars: Vec<char> = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
        self.engine.ellipsize_chars(&chars, style, max_width).into_iter().collect()
    }

    /// A script outside the embedded faces was asked for and its system font is
    /// still being read; [`TextRenderer::clear`] adopts it when it is there.
    pub fn fonts_loading(&self) -> bool {
        matches!(self.engine.fallback.state, FallbackState::Loading(_))
    }

    /// Whether the embedded `face` (not a fallback) has a glyph for `ch`.
    pub fn has_glyph(&self, face: FontFace, ch: char) -> bool {
        lookup(&self.engine.fonts[face.index()], ch).is_some()
    }

    /// Queues `text` with its layout box at `origin` (top-left, physical px). Returns its size.
    pub fn queue(&mut self, text: &str, origin: [f32; 2], style: &TextStyle) -> [f32; 2] {
        self.engine.queue(text, origin, style, None)
    }

    /// Like [`TextRenderer::queue`] but glyph cells are clipped to `clip` (`x, y, w, h`).
    pub fn queue_clipped(&mut self, text: &str, origin: [f32; 2], style: &TextStyle, clip: [f32; 4]) -> [f32; 2] {
        self.engine.queue(text, origin, style, Some(clip))
    }

    /// Queues `text` as a single line ellipsized to `max_width` and aligned inside that width.
    pub fn queue_line(&mut self, text: &str, origin: [f32; 2], style: &TextStyle, max_width: f32) -> [f32; 2] {
        self.engine.queue_line(text, origin, style, max_width, None)
    }

    /// Uploads new glyphs and this frame's instances. Call after the last `queue*` of the frame.
    /// `viewport_px` is batch 0's viewport (other batches keep [`TextRenderer::set_viewport`]).
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, viewport_px: [f32; 2]) {
        self.set_viewport(0, viewport_px);
        self.engine.place_queued();
        if self.engine.atlas.generation != self.atlas_generation {
            self.atlas_texture = create_atlas_texture(device, self.engine.atlas.size);
            self.bind_group = create_bind_group(device, &self.bind_group_layout, &self.uniforms, &self.atlas_texture, &self.sampler);
            self.atlas_generation = self.engine.atlas.generation;
            self.engine.atlas.full_upload = true;
        }
        if let Some([x, y, w, h]) = self.engine.atlas.take_upload() {
            let size = self.engine.atlas.size;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &self.engine.atlas.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: u64::from(y) * u64::from(size) + u64::from(x),
                    bytes_per_row: Some(size),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
        self.scratch.clear();
        self.ranges = self.engine.build_instances(&mut self.scratch);
        if self.scratch.len() > self.instance_capacity {
            self.instance_capacity = self.scratch.len().next_power_of_two();
            self.instances = create_instance_buffer(device, self.instance_capacity);
        }
        if !self.scratch.is_empty() {
            queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.scratch));
        }
        self.instance_count = self.scratch.len() as u32;
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&TextUniforms { viewports: self.viewports }));
    }

    /// Draws every prepared glyph with the pipeline of the format given to [`TextRenderer::new`]
    /// (premultiplied alpha over the target).
    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.instance_count == 0 {
            return;
        }
        let bytes = u64::from(self.instance_count) * std::mem::size_of::<GlyphInstance>() as u64;
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..bytes));
        pass.draw(0..4, 0..self.instance_count);
    }

    /// Draws one batch into a pass whose color target has `format` (see
    /// [`TextRenderer::ensure_format`]; an unknown format draws nothing).
    pub fn render_batch(&self, pass: &mut wgpu::RenderPass<'_>, batch: usize, format: wgpu::TextureFormat) {
        let Some(&(first, count)) = self.ranges.get(batch) else { return };
        if count == 0 {
            return;
        }
        let pipeline = if format == self.primary_format {
            &self.pipeline
        } else {
            match self.extra_pipelines.iter().find(|(f, _)| *f == format) {
                Some((_, p)) => p,
                None => return,
            }
        };
        let stride = std::mem::size_of::<GlyphInstance>() as u64;
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(u64::from(first) * stride..u64::from(first + count) * stride));
        pass.draw(0..4, 0..count);
    }

    /// Starts a new frame: drops queued runs (the glyph cache and atlas are kept).
    pub fn clear(&mut self) {
        self.engine.clear();
    }

    /// Glyph instances drawn by the last [`TextRenderer::prepare`].
    pub fn glyph_count(&self) -> u32 {
        self.instance_count
    }

    /// Current atlas edge length in texels.
    pub fn atlas_size(&self) -> u32 {
        self.engine.atlas.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    const CYAN: [f32; 4] = [0.36, 0.89, 1.0, 1.0];

    fn engine() -> TextEngine {
        TextEngine::new(true, false, 256, 4096)
    }

    fn style(face: FontFace, px: f32) -> TextStyle {
        TextStyle::new(face, px, CYAN)
    }

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn line_strings(lines: Vec<Vec<char>>) -> Vec<String> {
        lines.into_iter().map(|l| l.into_iter().collect()).collect()
    }

    #[test]
    fn text_shader_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(TEXT_WGSL)
            .unwrap_or_else(|e| panic!("text.wgsl failed to parse: {}", e.emit_to_string(TEXT_WGSL)));
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("text.wgsl failed validation: {e:?}"));
        let names: Vec<&str> = module.entry_points.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"vs_main") && names.contains(&"fs_main"), "{names:?}");
    }

    #[test]
    fn instance_and_uniform_layouts_match_the_shader() {
        assert_eq!(std::mem::size_of::<GlyphInstance>(), 64);
        assert_eq!(std::mem::align_of::<GlyphInstance>(), 4);
        assert_eq!(std::mem::size_of::<TextUniforms>(), 16 * MAX_TEXT_BATCHES);
        let module = naga::front::wgsl::parse_str(TEXT_WGSL).expect("text.wgsl parses");
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx()).expect("layout");
        let (_, var) = module.global_variables.iter().find(|(_, v)| v.name.as_deref() == Some("u")).expect("uniform `u`");
        assert_eq!(layouter[var.ty].size as usize, std::mem::size_of::<TextUniforms>());
        let layout = GlyphInstance::layout();
        assert_eq!(layout.array_stride, 64);
        assert_eq!(layout.step_mode, wgpu::VertexStepMode::Instance);
        let offsets: Vec<u64> = layout.attributes.iter().map(|a| a.offset).collect();
        assert_eq!(offsets, vec![0, 16, 32, 48]);
        let locations: Vec<u32> = layout.attributes.iter().map(|a| a.shader_location).collect();
        assert_eq!(locations, vec![0, 1, 2, 3]);
        assert!(layout.attributes.iter().all(|a| a.format == wgpu::VertexFormat::Float32x4));
        assert_eq!(layout.array_stride % wgpu::VERTEX_ALIGNMENT, 0);
    }

    #[test]
    fn embedded_faces_parse_and_carry_the_hud_symbols() {
        let fonts = embedded_fonts();
        assert_eq!(fonts.len(), 3);
        for (font, face) in fonts.iter().zip(FontFace::ALL) {
            let missing: String = HUD_SYMBOLS.chars().filter(|&c| lookup(font, c).is_none()).collect();
            assert!(missing.is_empty(), "{face:?} lacks {missing}");
            for c in (' '..='~').chain('\u{A0}'..='\u{FF}').filter(|&c| c != '\u{AD}') {
                assert!(lookup(font, c).is_some(), "{face:?} lacks {c:?}");
            }
        }
    }

    #[test]
    fn kerning_tightens_classic_pairs() {
        let mut e = engine();
        for (face, pair) in [(FontFace::Body, "AV"), (FontFace::Body, "To"), (FontFace::Display, "AV"), (FontFace::Display, "LT")] {
            let s = style(face, 32.0);
            let pair_w = e.measure(pair, &s)[0];
            let mut it = pair.chars();
            let a = it.next().map(|c| e.measure(&c.to_string(), &s)[0]).unwrap_or_default();
            let b = it.next().map(|c| e.measure(&c.to_string(), &s)[0]).unwrap_or_default();
            assert!(pair_w < a + b - 0.5, "{face:?} {pair}: {pair_w} vs {}", a + b);
        }
        let s = style(FontFace::Body, 32.0);
        let (font, a) = match e.resolve(FontFace::Body, 'A') {
            Lookup::Found(f, g) => (f, g),
            _ => panic!("no A"),
        };
        let Lookup::Found(_, v) = e.resolve(FontFace::Body, 'V') else { panic!("no V") };
        assert!(e.fonts[font as usize].horizontal_kern_indexed(a, v, s.effective_px()).unwrap_or(0.0) < 0.0);
    }

    #[test]
    fn mono_digits_are_tabular() {
        let mut e = engine();
        let s = style(FontFace::Mono, 15.0);
        let ones = e.measure("1111.11", &s)[0];
        let eights = e.measure("8888.88", &s)[0];
        assert!((ones - eights).abs() < 0.01, "{ones} vs {eights}");
        let line = e.run(&chars("10"), &s);
        let cell = e.advance_of(FontFace::Mono, '0', s.effective_px());
        assert!((line.width - 2.0 * cell).abs() < 0.01);
    }

    #[test]
    fn tracking_only_goes_between_glyphs() {
        let mut e = engine();
        let plain = style(FontFace::Display, 20.0);
        let tracked = plain.tracking(0.2);
        let one = e.measure("K", &plain)[0];
        assert!((e.measure("K", &tracked)[0] - one).abs() < 0.01);
        let gap = e.measure("KR", &tracked)[0] - e.measure("KR", &plain)[0];
        assert!((gap - 0.2 * 20.0).abs() < 0.01, "{gap}");
    }

    #[test]
    fn wrap_breaks_at_words_and_keeps_hard_breaks() {
        let mut e = engine();
        let s = style(FontFace::Body, 16.0);
        let text = "Welcome back sir systems are online and all diagnostics report green";
        let max = 180.0;
        let lines = line_strings(e.wrap_text(text, &s, max));
        assert!(lines.len() > 2, "{lines:?}");
        for line in &lines {
            assert!(e.measure(line, &s)[0] <= max + 0.01, "{line:?} too wide");
            assert!(!line.starts_with(' ') && !line.ends_with(' '));
        }
        assert_eq!(lines.join(" "), text);
        let hard = line_strings(e.wrap_text("alpha\n\nbeta", &s, 500.0));
        assert_eq!(hard, vec!["alpha".to_string(), String::new(), "beta".to_string()]);
        let unwrapped = line_strings(e.wrap_text("one two\nthree", &s, f32::INFINITY));
        assert_eq!(unwrapped, vec!["one two".to_string(), "three".to_string()]);
    }

    #[test]
    fn wrap_can_break_after_hyphens_and_slashes() {
        let mut e = engine();
        let s = style(FontFace::Mono, 14.0);
        let tokens: Vec<String> = tokenize(&chars("C:/Users/dexter/kratos-app src"))
            .into_iter()
            .map(|(a, b, _)| chars("C:/Users/dexter/kratos-app src")[a..b].iter().collect())
            .collect();
        assert_eq!(tokens, vec!["C:/", "Users/", "dexter/", "kratos-", "app", " ", "src"]);
        let width = e.measure("C:/Users/dexter/", &s)[0] + 1.0;
        let lines = line_strings(e.wrap_text("C:/Users/dexter/kratos-app", &s, width));
        assert!(lines.len() >= 2, "{lines:?}");
        assert_eq!(lines.concat(), "C:/Users/dexter/kratos-app");
    }

    #[test]
    fn overlong_words_are_ellipsized_by_alignment() {
        let mut e = engine();
        let word = "Supercalifragilisticexpialidocious";
        let max = 120.0;
        for (align, check) in [(Align::Left, 0usize), (Align::Right, 1), (Align::Center, 2)] {
            let s = style(FontFace::Body, 16.0).align(align);
            let lines = line_strings(e.wrap_text(word, &s, max));
            assert_eq!(lines.len(), 1);
            let line = &lines[0];
            assert!(e.measure(line, &s)[0] <= max + 0.01);
            match check {
                0 => assert!(line.ends_with('…') && line.starts_with("Super"), "{line}"),
                1 => assert!(line.starts_with('…') && line.ends_with("cious"), "{line}"),
                _ => {
                    let idx = line.chars().position(|c| c == '…').unwrap_or(0);
                    assert!(idx > 2 && idx < line.chars().count() - 3, "{line}");
                    assert!(line.starts_with("Sup") && line.ends_with("ous"), "{line}");
                }
            }
        }
    }

    #[test]
    fn ellipsize_keeps_text_that_fits_and_handles_tiny_widths() {
        let mut e = engine();
        let s = style(FontFace::Body, 14.0);
        assert_eq!(e.ellipsize_chars(&chars("KRATOS"), &s, 500.0), chars("KRATOS"));
        assert!(e.ellipsize_chars(&chars("KRATOS"), &s, 1.0).is_empty());
        let fitted: String = e.ellipsize_chars(&chars("Visual Studio Code — main.rs"), &s, 90.0).into_iter().collect();
        assert!(fitted.ends_with('…') && !fitted.contains(" …"), "{fitted}");
    }

    #[test]
    fn measure_reports_wrapped_height_and_line_boxes() {
        let mut e = engine();
        let s = style(FontFace::Body, 16.0);
        let lb = e.line_box(&s);
        assert!(lb.height > 16.0 && lb.height < 24.0, "{lb:?}");
        assert!(lb.baseline > 0.0 && lb.baseline < lb.height);
        let one = e.measure("Status nominal", &s);
        assert!((one[1] - lb.height).abs() < 0.01);
        let wrapped = e.measure("Status nominal across every subsystem", &s.max_width(110.0));
        assert!(wrapped[0] <= 110.0 + 0.01);
        assert!((wrapped[1] / lb.height).round() >= 2.0);
        assert_eq!(e.measure("", &s), [0.0, 0.0]);
        let tall = s.line_height(2.0);
        let tb = e.line_box(&tall);
        assert!((tb.height - 32.0).abs() < 0.01);
        assert!((tb.baseline - (lb.baseline + (32.0 - lb.height) * 0.5)).abs() < 0.01);
    }

    #[test]
    fn alignment_places_lines_inside_the_box() {
        let mut e = engine();
        let s = style(FontFace::Display, 18.0);
        let width = e.measure("ONLINE", &s)[0];
        let mut lefts = Vec::new();
        for align in [Align::Left, Align::Center, Align::Right] {
            e.clear();
            e.queue("ONLINE", [100.0, 50.0], &s.align(align).max_width(300.0), None);
            e.place_queued();
            let mut out = Vec::new();
            e.build_instances(&mut out);
            assert_eq!(out.len(), 6);
            lefts.push(out.iter().map(|g| g.rect[0]).fold(f32::INFINITY, f32::min));
        }
        let pad = pad_for(18.0) as f32;
        assert!(lefts[0] >= 100.0 - pad - 2.0 && lefts[0] <= 100.0 + 2.0, "{lefts:?}");
        assert!((lefts[1] - lefts[0] - (300.0 - width) * 0.5).abs() <= 1.5, "{lefts:?}");
        assert!((lefts[2] - lefts[0] - (300.0 - width)).abs() <= 1.5, "{lefts:?}");
    }

    #[test]
    fn subpixel_phases_shift_coverage_by_a_third_pixel() {
        let e = engine();
        let font = &e.fonts[FontFace::Body.index()];
        let glyph = lookup(font, 'l').expect("l");
        let centroid = |phase: u8| {
            let g = rasterize_glyph(font, GlyphKey { font: 1, glyph, size_q: 64, phase });
            let mut sum = 0.0f64;
            let mut weight = 0.0f64;
            for (i, &v) in g.coverage.iter().enumerate() {
                let x = (i % g.width as usize) as f64 + f64::from(g.left) + 0.5;
                sum += x * f64::from(v);
                weight += f64::from(v);
            }
            (sum / weight, weight)
        };
        let (c0, w0) = centroid(0);
        let (c1, w1) = centroid(1);
        let (c2, w2) = centroid(2);
        assert!(((c1 - c0) - 1.0 / 3.0).abs() < 0.08, "{c0} {c1}");
        assert!(((c2 - c0) - 2.0 / 3.0).abs() < 0.08, "{c0} {c2}");
        assert!((w0 - w1).abs() / w0 < 0.02 && (w0 - w2).abs() / w0 < 0.02);
    }

    #[test]
    fn downsampled_coverage_matches_a_direct_raster() {
        let e = engine();
        let font = &e.fonts[FontFace::Display.index()];
        let glyph = lookup(font, 'K').expect("K");
        let (m1, direct) = font.rasterize_indexed(glyph, 24.0);
        let (m3, big) = font.rasterize_indexed(glyph, 72.0);
        let (left, top, w, h, down) = downsample_3x(&m3, &big, 0);
        let total = |v: &[u8]| v.iter().map(|&x| f64::from(x)).sum::<f64>();
        assert!((total(&direct) - total(&down)).abs() / total(&direct) < 0.03);
        assert!((left - m1.xmin).abs() <= 1 && (top + m1.ymin + m1.height as i32).abs() <= 1);
        assert!((w as i32 - m1.width as i32).abs() <= 1 && (h as i32 - m1.height as i32).abs() <= 1);
    }

    #[test]
    fn packer_never_overlaps_and_growth_keeps_pixels() {
        let mut atlas = Atlas::new(64, 256);
        let mut rects: Vec<[u32; 4]> = Vec::new();
        let mut sizes = [(10u32, 12u32), (20, 18), (7, 30), (33, 9), (12, 12)].iter().cycle();
        loop {
            let &(w, h) = sizes.next().expect("cycle");
            match atlas.alloc(w, h) {
                Some([x, y]) => {
                    assert!(x + w <= atlas.size && y + h <= atlas.size);
                    for r in &rects {
                        let overlap = x < r[0] + r[2] && r[0] < x + w && y < r[1] + r[3] && r[1] < y + h;
                        assert!(!overlap, "overlap {x},{y},{w},{h} with {r:?}");
                    }
                    rects.push([x, y, w, h]);
                }
                None => break,
            }
        }
        assert!(rects.len() >= 5, "{rects:?}");
        let used: u32 = rects.iter().map(|r| r[2] * r[3]).sum();
        assert!(used * 2 > 64 * 64 / 2, "packer wastes too much: {used} texels used");
        atlas.blit([rects[0][0], rects[0][1]], 2, 2, &[10, 20, 30, 40]);
        let first = (rects[0][1] * atlas.size + rects[0][0]) as usize;
        assert_eq!(atlas.pixels[first], 10);
        assert!(atlas.grow());
        assert_eq!(atlas.size, 128);
        assert_eq!(atlas.generation, 1);
        let moved = (rects[0][1] * 128 + rects[0][0]) as usize;
        assert_eq!(&atlas.pixels[moved..moved + 2], &[10, 20]);
        assert_eq!(atlas.pixels[moved + 128], 30);
        assert!(atlas.alloc(30, 30).is_some(), "grown atlas has room again");
        assert_eq!(atlas.take_upload(), Some([0, 0, 128, 128]));
        assert_eq!(atlas.take_upload(), None);
        assert!(atlas.grow() && !atlas.grow());
    }

    #[test]
    fn full_atlas_repacks_and_keeps_the_current_frame() {
        let mut e = TextEngine::new(true, false, 64, 128);
        e.queue("ABCDEFGHIJKLMNOPQRSTUVWXYZ", [0.0, 0.0], &style(FontFace::Body, 12.0), None);
        e.place_queued();
        assert_eq!(e.atlas.size, 128, "the first frame grows the atlas");
        let first_frame: Vec<GlyphKey> = e.queued.iter().map(|q| q.key).collect();
        assert!(first_frame.iter().all(|k| e.cache[k].slot.is_some()));
        e.clear();
        let lower = "abcdefghijklmnopqrstuvwxyz0123456789";
        e.queue(lower, [0.0, 0.0], &style(FontFace::Body, 12.0), None);
        e.queue(lower, [0.0, 40.0], &style(FontFace::Body, 13.0), None);
        e.place_queued();
        let used_now: Vec<GlyphKey> = e.queued.iter().map(|q| q.key).collect();
        let placed = used_now.iter().filter(|k| e.cache[*k].slot.is_some()).count();
        assert!(placed > used_now.len() / 2, "{placed} of {}", used_now.len());
        assert!(first_frame.iter().all(|k| e.cache.get(k).is_none_or(|g| g.slot.is_none())), "repack must release last frame's cells");
        let mut out = Vec::new();
        e.build_instances(&mut out);
        assert_eq!(out.len(), placed);
    }

    #[test]
    fn clipping_trims_cells_and_texels_together() {
        let mut rect = [10.0, 10.0, 20.0, 10.0];
        let mut uv = [100.0, 200.0, 120.0, 210.0];
        assert!(clip_cell(&mut rect, &mut uv, [15.0, 0.0, 10.0, 100.0]));
        assert_eq!(rect, [15.0, 10.0, 10.0, 10.0]);
        assert_eq!(uv, [105.0, 200.0, 115.0, 210.0]);
        let mut rect2 = [10.0, 10.0, 20.0, 10.0];
        let mut uv2 = [0.0, 0.0, 20.0, 10.0];
        assert!(!clip_cell(&mut rect2, &mut uv2, [40.0, 0.0, 10.0, 10.0]));
        let mut e = engine();
        let s = style(FontFace::Body, 16.0);
        e.queue_line("ABCDEFGHIJ", [0.0, 0.0], &s, f32::INFINITY, Some([0.0, 0.0, 30.0, 40.0]));
        e.place_queued();
        let mut out = Vec::new();
        e.build_instances(&mut out);
        assert!(!out.is_empty() && out.len() < 10);
        assert!(out.iter().all(|g| g.rect[0] + g.rect[2] <= 30.0 + 1e-3));
    }

    #[test]
    fn missing_glyphs_fall_back_across_faces_then_to_a_replacement() {
        let mut e = engine();
        let display = &e.fonts[FontFace::Display.index()];
        let mono_only = e.fonts[FontFace::Mono.index()]
            .chars()
            .keys()
            .copied()
            .find(|c| lookup(display, *c).is_none() && lookup(&e.fonts[1], *c).is_none());
        if let Some(c) = mono_only {
            assert!(matches!(e.resolve(FontFace::Display, c), Lookup::Found(2, _)), "{c:?}");
        }
        assert!(matches!(e.resolve(FontFace::Display, 'Ж'), Lookup::Missing));
        let line = e.run(&chars("AЖB"), &style(FontFace::Display, 20.0));
        assert_eq!(line.glyphs.len(), 3);
        let q = match e.resolve(FontFace::Display, REPLACEMENT) {
            Lookup::Found(_, g) => g,
            _ => panic!("no replacement glyph"),
        };
        assert_eq!(line.glyphs[1].glyph, q);
        let emoji = e.run(&chars("A😀B"), &style(FontFace::Display, 20.0));
        assert_eq!(emoji.glyphs.len(), 2, "pictographs without a font are skipped, not replaced");
        let zero = e.run(&chars("A\u{200B}B"), &style(FontFace::Display, 20.0));
        assert_eq!(zero.glyphs.len(), 2);
    }

    #[test]
    fn coverage_shaping_and_color_conversion() {
        assert!(coverage_exponent([1.0, 1.0, 1.0, 1.0], true) < 0.75);
        assert!(coverage_exponent([0.0, 0.0, 0.0, 1.0], true) > 1.0);
        assert!(coverage_exponent([1.0, 1.0, 1.0, 1.0], false) > coverage_exponent([1.0, 1.0, 1.0, 1.0], true));
        assert!((srgb_to_linear(0.5) - 0.214).abs() < 0.002);
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
        let lin = linear_color([0.5, 0.5, 0.5, 2.0], true);
        assert!((lin[0] - 0.214).abs() < 0.002 && lin[3] == 1.0);
        assert_eq!(linear_color([0.5, 0.25, 1.5, 0.5], false), [0.5, 0.25, 1.0, 0.5]);
    }

    #[test]
    fn glow_parameters_stay_inside_the_padding() {
        for px in [6.0f32, 12.0, 14.0, 24.0, 48.0, 96.0, 300.0] {
            let pad = pad_for(px);
            assert!((2..=12).contains(&pad));
            let r = halo_radius(px, pad);
            assert!(r >= 1.25 && r <= pad as f32 - 0.5, "px {px}: r {r} pad {pad}");
        }
        let mut e = engine();
        e.queue("GLOW", [0.0, 0.0], &style(FontFace::Display, 24.0).glow(3.0), None);
        assert!(e.queued.iter().all(|q| q.paint.params[0] == 1.0));
        e.clear();
        e.queue("GLOW", [0.0, 0.0], &style(FontFace::Display, 24.0).glow(f32::NAN), None);
        assert!(e.queued.iter().all(|q| q.paint.params[0] == 0.0));
    }

    #[test]
    fn invisible_or_degenerate_input_queues_nothing() {
        let mut e = engine();
        let s = style(FontFace::Body, 14.0);
        assert_eq!(e.queue("", [0.0, 0.0], &s, None), [0.0, 0.0]);
        let size = e.queue("hidden", [0.0, 0.0], &s.color([1.0, 1.0, 1.0, 0.0]), None);
        assert!(size[0] > 0.0 && e.queued.is_empty());
        assert_eq!(e.queue("nan", [f32::NAN, 0.0], &s, None), [0.0, 0.0]);
        e.queue("   ", [0.0, 0.0], &s, None);
        assert!(e.queued.is_empty(), "spaces have no cells");
        let huge = TextStyle::new(FontFace::Body, 10_000.0, CYAN);
        assert_eq!(huge.effective_px(), MAX_SIZE_PX);
        assert_eq!(TextStyle::new(FontFace::Body, f32::NAN, CYAN).effective_px(), 14.0);
        assert_eq!(TextStyle::new(FontFace::Body, 13.13, CYAN).effective_px(), 13.25);
    }

    #[test]
    fn batches_group_instances_and_carry_their_color_space() {
        let mut e = TextEngine::new(false, false, 256, 1024);
        let s = TextStyle::new(FontFace::Mono, 14.0, [0.5, 0.5, 0.5, 1.0]);
        e.queue("AB", [0.0, 0.0], &s, None);
        e.batch = 2;
        e.linear[2] = true;
        e.queue("CDE", [0.0, 20.0], &s, None);
        e.batch = 0;
        e.queue("F", [0.0, 40.0], &s, None);
        e.place_queued();
        let mut out = Vec::new();
        let ranges = e.build_instances(&mut out);
        assert_eq!(ranges[0], (0, 3), "batch 0 keeps its glyphs together, in queue order");
        assert_eq!(ranges[1], (3, 0));
        assert_eq!(ranges[2], (3, 3));
        assert!(out[..3].iter().all(|g| g.params[3] == 0.0) && out[3..].iter().all(|g| g.params[3] == 2.0));
        assert!((out[0].color[0] - 0.5).abs() < 1e-6, "gamma batch keeps sRGB values");
        assert!((out[3].color[0] - 0.214).abs() < 0.002, "linear batch linearizes");
        e.clear();
        assert_eq!(e.batch, 0, "a new frame starts in batch 0");
    }

    #[test]
    fn instances_point_at_their_atlas_cells() {
        let mut e = engine();
        let s = style(FontFace::Mono, 14.0);
        e.queue("42%", [10.5, 20.0], &s, None);
        e.place_queued();
        let mut out = Vec::new();
        e.build_instances(&mut out);
        assert_eq!(out.len(), 3);
        for (inst, q) in out.iter().zip(&e.queued) {
            let entry = &e.cache[&q.key];
            let [sx, sy] = entry.slot.expect("placed");
            assert_eq!(inst.uv, [sx as f32, sy as f32, (sx + entry.width) as f32, (sy + entry.height) as f32]);
            assert_eq!(inst.rect[2], entry.width as f32);
            assert_eq!(inst.rect[0].fract(), 0.0, "cells sit on whole pixels");
            let start = (sy * e.atlas.size + sx) as usize;
            let row = &e.atlas.pixels[start..start + entry.width as usize];
            assert_eq!(row, &entry.coverage[..entry.width as usize]);
        }
        assert!(e.atlas.take_upload().is_some());
    }

    /// Renders a type specimen with the real pipeline on whatever adapter exists (lavapipe works)
    /// and writes `$KRATOS_TEXT_SPECIMEN` (default: temp dir). `cargo test -p kratos-app
    /// hud::text::tests::render_specimen -- --ignored`
    #[test]
    #[ignore = "needs a GPU or software Vulkan adapter"]
    fn render_specimen() {
        let out = std::env::var_os("KRATOS_TEXT_SPECIMEN")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("kratos-text-specimen.png"));
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .or_else(|_| {
                pollster::block_on(
                    instance.request_adapter(&wgpu::RequestAdapterOptions { force_fallback_adapter: true, ..Default::default() }),
                )
            })
            .expect("no wgpu adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("device");
        let (w, h) = (1440u32, 1040u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("specimen"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut text = TextRenderer::new(&device, &queue, format, 1);
        text.clear();
        specimen(&mut text, w as f32);
        text.prepare(&device, &queue, [w as f32, h as f32]);
        let navy = wgpu::Color {
            r: f64::from(srgb_to_linear(0.016)),
            g: f64::from(srgb_to_linear(0.043)),
            b: f64::from(srgb_to_linear(0.086)),
            a: 1.0,
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("specimen") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("specimen"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(navy), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            text.render(&mut pass);
        }
        let row_bytes = (w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("specimen-readback"),
            size: u64::from(row_bytes * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
        device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let mapped = slice.get_mapped_range().expect("mapped range");
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h as usize {
            let start = row * row_bytes as usize;
            rgba.extend_from_slice(&mapped[start..start + (w * 4) as usize]);
        }
        drop(mapped);
        readback.unmap();
        image::save_buffer(&out, &rgba, w, h, image::ColorType::Rgba8).expect("write specimen png");
        assert!(text.glyph_count() > 500, "{}", text.glyph_count());
        eprintln!("specimen: {} ({} glyphs, atlas {}²)", out.display(), text.glyph_count(), text.atlas_size());
    }

    fn specimen(text: &mut TextRenderer, width: f32) {
        let white = [0.93, 0.97, 1.0, 1.0];
        let dim = [0.55, 0.68, 0.80, 1.0];
        let amber = [1.0, 0.74, 0.28, 1.0];
        let crimson = [1.0, 0.27, 0.33, 1.0];
        let x = 56.0;
        let mut y = 40.0;
        let label = TextStyle::new(FontFace::Display, 13.0, dim).tracking(0.22);
        y += text.queue("KRATOS · TEXT SYSTEM SPECIMEN · CONTRACT I", [x, y], &label)[1] + 10.0;
        y += text.queue("SYSTEMS ONLINE", [x, y], &TextStyle::new(FontFace::Display, 64.0, CYAN).tracking(0.06).glow(0.7))[1];
        y += text.queue("Welcome back, sir. All diagnostics report green.", [x, y], &TextStyle::new(FontFace::Body, 26.0, white))[1] + 18.0;

        let modes = TextStyle::new(FontFace::Display, 22.0, CYAN).tracking(0.14);
        let mut mx = x;
        for (name, color, glow) in [
            ("● STANDBY", dim, 0.0),
            ("▲ LISTENING", CYAN, 0.55),
            ("◆ THINKING", white, 0.35),
            ("→ EXECUTING", amber, 0.45),
            ("✕ HALTED", crimson, 0.6),
            ("⏻ ✓ ○ ▼", white, 0.0),
        ] {
            mx += text.queue(name, [mx, y], &modes.color(color).glow(glow))[0] + 34.0;
        }
        y += 52.0;

        for (i, px) in [11.0f32, 12.0, 13.0, 14.0, 16.0, 18.0, 22.0].into_iter().enumerate() {
            let s = TextStyle::new(FontFace::Body, px, if i % 2 == 0 { white } else { dim });
            let sample = format!("{px:.0}px  The quick brown fox jumps over the lazy dog — AVATAR To Ty LT 0123456789 → ✓");
            y += text.queue(&sample, [x, y], &s)[1] + 2.0;
        }
        y += 14.0;

        let col = x + 700.0;
        let top = y;
        let para = "Telemetry sweep complete. CPU load is holding at twenty-three percent across eight cores, memory pressure is nominal and the network uplink is stable at 940 Mbps. I have queued the rebuild of kratos-app and will report back when cargo finishes, sir.";
        y += text.queue(para, [x, y], &TextStyle::new(FontFace::Body, 15.0, white).max_width(600.0).line_height(1.45))[1] + 16.0;
        y += text.queue(
            "RIGHT-ALIGNED WRAP INSIDE A 600 PX BOX — EVERY LINE HUGS THE RIGHT EDGE OF THE PANEL",
            [x, y],
            &label.align(Align::Right).max_width(600.0).color(CYAN),
        )[1] + 16.0;
        let tele = TextStyle::new(FontFace::Mono, 15.0, CYAN);
        let tele_label = TextStyle::new(FontFace::Display, 13.0, dim).tracking(0.2);
        let mut ty = top;
        for (name, value) in [
            ("CPU", "23.4 %"),
            ("GPU", "7.1 %"),
            ("MEMORY", "11.82 GB"),
            ("NET ↓", "940.0 Mb/s"),
            ("DISK", "412.9 GB"),
            ("UPTIME", "03:41:17"),
            ("FPS", "144"),
        ] {
            text.queue(name, [col, ty + 2.0], &tele_label);
            text.queue(value, [col + 120.0, ty], &tele.align(Align::Right).max_width(200.0));
            ty += 24.0;
        }
        text.queue("kratos.exe  pid 4412  ram 182.6 MB  60 fps", [col, ty + 8.0], &TextStyle::new(FontFace::Mono, 12.0, dim));
        ty += 40.0;
        let ell = TextStyle::new(FontFace::Body, 14.0, white);
        for align in [Align::Left, Align::Center, Align::Right] {
            text.queue_line("Visual Studio Code — kratos/crates/kratos-app/src/hud/text.rs", [col, ty], &ell.align(align), 320.0);
            ty += 22.0;
        }
        let clip = [col, ty + 4.0, 180.0, 18.0];
        text.queue_clipped("Clipped to a 180 px window — the rest is cut", [col, ty + 4.0], &ell.color(amber), clip);
        y = y.max(ty + 40.0);

        let glow_off = TextStyle::new(FontFace::Display, 30.0, CYAN).tracking(0.1);
        text.queue("GLOW 0.0", [x, y], &glow_off);
        text.queue("GLOW 0.5", [x + 260.0, y], &glow_off.glow(0.5));
        text.queue("GLOW 1.0", [x + 520.0, y], &glow_off.glow(1.0));
        text.queue("DISPLAY 120", [width - 520.0, y - 60.0], &TextStyle::new(FontFace::Display, 120.0, white).glow(0.25));
        y += 60.0;
        text.queue("JetBrains Mono  fn main() { let fps = 144; } // 0O 1lI |", [x, y], &TextStyle::new(FontFace::Mono, 16.0, white));
        text.queue("Mono 11px  ⏻ ✓ ✕ ● ○ ◆ ▲ ▼ → ← ↑ ↓ ° % • · …", [x + 660.0, y + 2.0], &TextStyle::new(FontFace::Mono, 11.0, dim));
    }
}
