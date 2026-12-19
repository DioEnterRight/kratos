//! Screen text recognition with the built-in Windows OCR engine
//! (`Windows.Media.Ocr`), fed with raw BGRA pixels.
//!
//! [`recognize_bgra`] returns
//! `{"text", "lines": [{"text", "x", "y", "w", "h"}], "language", "width", "height", "angle", "line_count"}`
//! with every box in the caller's pixel space, even when the image had to be
//! shrunk to `OcrEngine::MaxImageDimension` first. Lines are joined with
//! newlines in `text`; each line box is the union of its word boxes.
//!
//! This file also hosts [`ComWorker`], the dedicated COM/WinRT worker thread
//! used by all three winmedia modules (`ocr`, `camera`, `media`): callers may
//! sit on any thread (the HUD's winit thread is an STA), so every COM call runs
//! on a worker that owns its own multithreaded apartment, and every wait is
//! bounded so a stuck OS component can never hang the assistant.
//!
//! Windows-only code is behind `#[cfg(windows)]`; the pure helpers and the
//! worker compile everywhere so their tests also run on Linux CI when this
//! file is included with `#[path]`.

use kratos_core::{KratosError, Result};
use serde_json::{json, Value};
use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, PoisonError};
use std::time::Duration;

/// Upper bound for one OCR request, WinRT activation included.
#[cfg(windows)]
pub(super) const OCR_TIMEOUT: Duration = Duration::from_secs(8);

/// Used when `OcrEngine::MaxImageDimension` cannot be read (the documented
/// value on Windows 10/11 is 2600 px).
#[cfg(windows)]
pub(super) const DEFAULT_MAX_DIMENSION: u32 = 2600;

/// Shown when no OCR language pack is installed.
#[cfg(windows)]
pub(super) const NO_OCR_LANGUAGE: &str = "Windows OCR has no recognizer language installed: add a language with the \
     \"Optical character recognition\" feature under Settings > Time & language > Language & region";

// ---------------------------------------------------------------------------
// COM worker shared by the winmedia modules
// ---------------------------------------------------------------------------

type Job = Box<dyn FnOnce() + Send + 'static>;

/// A lazily started worker thread that owns a COM apartment.
///
/// Jobs run one at a time on that thread and callers wait with a deadline.
/// A job that misses its deadline retires the thread (it finishes, or stays
/// stuck, on its own) and the next request starts a fresh one, so a single
/// hung OS call never wedges later requests.
pub(super) struct ComWorker {
    name: &'static str,
    /// Runs first on the worker thread; the returned guard lives as long as
    /// the thread (e.g. `CoInitializeEx` / `CoUninitialize`).
    enter: fn() -> Box<dyn Any>,
    slot: Mutex<Option<(u64, mpsc::Sender<Job>)>>,
    generation: AtomicU64,
}

impl ComWorker {
    pub(super) const fn new(name: &'static str, enter: fn() -> Box<dyn Any>) -> Self {
        Self { name, enter, slot: Mutex::new(None), generation: AtomicU64::new(0) }
    }

    /// Run `job` on the worker and wait at most `timeout` for its result.
    pub(super) fn run<T, F>(&self, timeout: Duration, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T> + Send + 'static,
    {
        let (done_tx, done_rx) = mpsc::sync_channel::<Result<T>>(1);
        let mut pending: Job = Box::new(move || {
            // The caller may have given up already; then nobody listens.
            let _ = done_tx.send(job());
        });
        let mut attempts = 0;
        let generation = loop {
            let (generation, tx) = self.sender()?;
            match tx.send(pending) {
                Ok(()) => break generation,
                Err(mpsc::SendError(returned)) => {
                    // The thread is gone (a job panicked in a debug build):
                    // start a fresh one and try once more.
                    self.retire(generation);
                    attempts += 1;
                    if attempts >= 2 {
                        return Err(KratosError::Backend(format!("the {} worker thread could not be started", self.name)));
                    }
                    pending = returned;
                }
            }
        };
        match done_rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.retire(generation);
                Err(KratosError::Backend(format!("{} did not answer within {:.1} s", self.name, timeout.as_secs_f32())))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.retire(generation);
                Err(KratosError::Backend(format!("the {} worker stopped before answering", self.name)))
            }
        }
    }

    fn sender(&self) -> Result<(u64, mpsc::Sender<Job>)> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((generation, tx)) = slot.as_ref() {
            return Ok((*generation, tx.clone()));
        }
        let (tx, rx) = mpsc::channel::<Job>();
        let enter = self.enter;
        std::thread::Builder::new()
            .name(format!("kratos-{}", self.name))
            .spawn(move || {
                let _apartment = enter();
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .map_err(|e| KratosError::Backend(format!("could not start the {} worker thread: {e}", self.name)))?;
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        *slot = Some((generation, tx.clone()));
        Ok((generation, tx))
    }

    /// Forget the thread of `generation` (only if it is still the current one).
    fn retire(&self, generation: u64) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(slot.as_ref(), Some((current, _)) if *current == generation) {
            *slot = None;
        }
    }
}

/// COM multithreaded apartment for the current thread, released on drop.
#[cfg(windows)]
struct MtaGuard {
    initialized: bool,
}

#[cfg(windows)]
impl MtaGuard {
    fn enter() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        // SAFETY: called once at the start of a thread this module created;
        // a successful call (S_OK or S_FALSE) is balanced in `Drop`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self { initialized: hr.is_ok() }
    }
}

#[cfg(windows)]
impl Drop for MtaGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: balances the successful `CoInitializeEx` on this thread.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// `ComWorker` start hook: join the multithreaded apartment.
#[cfg(windows)]
pub(super) fn enter_mta() -> Box<dyn Any> {
    Box::new(MtaGuard::enter())
}

/// Waits for a WinRT `IAsyncOperation` without blocking forever: polls its
/// status until it leaves `Started` or `$deadline` passes (then it is
/// cancelled). A macro because the operation types live in `windows-future`,
/// which this crate only reaches through `windows` method calls.
#[cfg(windows)]
macro_rules! await_winrt {
    ($operation:expr, $deadline:expr, $what:expr) => {{
        let operation = $operation;
        let mut nap = ::std::time::Duration::from_millis(1);
        loop {
            // AsyncStatus: 0 Started, 1 Completed, 2 Canceled, 3 Error.
            match operation.Status() {
                Ok(status) if status.0 == 0 => {
                    if ::std::time::Instant::now() >= $deadline {
                        let _ = operation.Cancel();
                        break Err(::kratos_core::KratosError::Backend(format!("{} timed out", $what)));
                    }
                    ::std::thread::sleep(nap);
                    nap = (nap * 2).min(::std::time::Duration::from_millis(16));
                }
                Ok(status) if status.0 == 1 => {
                    break operation.GetResults().map_err(|e| ::kratos_core::KratosError::Backend(format!("{}: {}", $what, e)));
                }
                Ok(status) if status.0 == 2 => {
                    break Err(::kratos_core::KratosError::Backend(format!("{} was cancelled", $what)));
                }
                Ok(_) => {
                    break Err(match operation.GetResults() {
                        Err(e) => ::kratos_core::KratosError::Backend(format!("{}: {}", $what, e)),
                        Ok(_) => ::kratos_core::KratosError::Backend(format!("{} failed", $what)),
                    });
                }
                Err(e) => break Err(::kratos_core::KratosError::Backend(format!("{}: {}", $what, e))),
            }
        }
    }};
}
#[cfg(windows)]
pub(super) use await_winrt;

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Checks that a buffer of `len` bytes holds `width * height` tightly packed
/// BGRA pixels and returns the byte count those pixels occupy.
pub(super) fn validate_bgra(len: usize, width: u32, height: u32) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(KratosError::Backend("OCR needs a non-empty image".into()));
    }
    let needed = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| KratosError::Backend(format!("a {width}x{height} image is too large for OCR")))?;
    if len < needed {
        return Err(KratosError::Backend(format!("OCR buffer holds {len} bytes but {width}x{height} BGRA needs {needed}")));
    }
    Ok(needed)
}

/// The size the OCR engine accepts: same aspect ratio, longest side at most
/// `max_dimension`. Images that already fit keep their size.
pub(super) fn fit_within(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    let max_dimension = max_dimension.max(1);
    let longest = width.max(height);
    if longest <= max_dimension {
        return (width, height);
    }
    // Integer math keeps the result exact; the longest side lands on the limit.
    let fit = |side: u32| ((u64::from(side) * u64::from(max_dimension) / u64::from(longest)) as u32).clamp(1, max_dimension);
    (fit(width), fit(height))
}

/// Source range `[start, end)` covered by destination index `i` when `src`
/// samples are box-filtered into `dst` samples (`dst <= src`).
fn box_span(i: usize, src: usize, dst: usize) -> (usize, usize) {
    let start = i * src / dst;
    let end = ((i + 1) * src / dst).max(start + 1).min(src);
    (start, end)
}

/// Area-average resample of tightly packed BGRA to `out_w` x `out_h`, with
/// alpha forced opaque (GDI captures often carry alpha 0, which a
/// premultiplied bitmap would read as fully transparent).
pub(super) fn resample_bgra_opaque(src: &[u8], width: u32, height: u32, out_w: u32, out_h: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let (ow, oh) = (out_w.max(1) as usize, out_h.max(1) as usize);
    let mut out = vec![0u8; ow * oh * 4];
    if w == 0 || h == 0 || src.len() < w * h * 4 {
        return out;
    }
    if ow == w && oh == h {
        for (dst, px) in out.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            dst[..3].copy_from_slice(&px[..3]);
            dst[3] = 255;
        }
        return out;
    }
    let columns: Vec<(usize, usize)> = (0..ow).map(|x| box_span(x, w, ow)).collect();
    for (y, out_row) in out.chunks_exact_mut(ow * 4).enumerate() {
        let (y0, y1) = box_span(y, h, oh);
        for (dst, &(x0, x1)) in out_row.chunks_exact_mut(4).zip(columns.iter()) {
            let mut sum = [0u64; 3];
            for row in src[y0 * w * 4..y1 * w * 4].chunks_exact(w * 4) {
                for px in row[x0 * 4..x1 * 4].chunks_exact(4) {
                    sum[0] += u64::from(px[0]);
                    sum[1] += u64::from(px[1]);
                    sum[2] += u64::from(px[2]);
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u64;
            for (channel, total) in dst[..3].iter_mut().zip(sum) {
                *channel = ((total + count / 2) / count) as u8;
            }
            dst[3] = 255;
        }
    }
    out
}

/// A box in floating-point pixels, as Windows OCR reports word bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BoxF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Smallest box containing every valid input box (finite, non-negative size).
pub(super) fn union_boxes(boxes: &[BoxF]) -> Option<BoxF> {
    let mut valid = boxes.iter().filter(|b| [b.x, b.y, b.w, b.h].iter().all(|v| v.is_finite()) && b.w >= 0.0 && b.h >= 0.0);
    let first = *valid.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first.x, first.y, first.x + first.w, first.y + first.h);
    for b in valid {
        x0 = x0.min(b.x);
        y0 = y0.min(b.y);
        x1 = x1.max(b.x + b.w);
        y1 = y1.max(b.y + b.h);
    }
    Some(BoxF { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
}

/// Map a box from the recognized image back to whole source pixels
/// (`[x, y, w, h]`), growing outwards and clamping to the source bounds.
pub(super) fn to_source_pixels(bounds: BoxF, scale_x: f64, scale_y: f64, width: u32, height: u32) -> [u32; 4] {
    let clamp = |v: f64, max: u32| v.clamp(0.0, f64::from(max)) as u32;
    let x0 = clamp((f64::from(bounds.x) * scale_x).floor(), width);
    let y0 = clamp((f64::from(bounds.y) * scale_y).floor(), height);
    let x1 = clamp((f64::from(bounds.x + bounds.w) * scale_x).ceil(), width);
    let y1 = clamp((f64::from(bounds.y + bounds.h) * scale_y).ceil(), height);
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

/// One recognized line before it is mapped back to source pixels.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RecognizedLine {
    pub text: String,
    pub bounds: Option<BoxF>,
}

/// Build the Contract G JSON. `source` is the caller's image size and
/// `recognized` the size the engine actually saw.
pub(super) fn shape_ocr(lines: &[RecognizedLine], language: &str, angle: Option<f64>, source: (u32, u32), recognized: (u32, u32)) -> Value {
    let scale_x = f64::from(source.0) / f64::from(recognized.0.max(1));
    let scale_y = f64::from(source.1) / f64::from(recognized.1.max(1));
    let kept: Vec<(&str, Option<BoxF>)> = lines.iter().map(|l| (l.text.trim(), l.bounds)).filter(|(text, _)| !text.is_empty()).collect();
    let text = kept.iter().map(|(text, _)| *text).collect::<Vec<_>>().join("\n");
    let boxes: Vec<Value> = kept
        .iter()
        .map(|(text, bounds)| {
            let [x, y, w, h] = bounds.map(|b| to_source_pixels(b, scale_x, scale_y, source.0, source.1)).unwrap_or([0; 4]);
            json!({ "text": text, "x": x, "y": y, "w": w, "h": h })
        })
        .collect();
    json!({
        "text": text,
        "line_count": boxes.len(),
        "lines": boxes,
        "language": language,
        "width": source.0,
        "height": source.1,
        "angle": angle.filter(|a| a.is_finite()),
    })
}

// ---------------------------------------------------------------------------
// Windows OCR
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod imp {
    use super::*;
    use std::time::Instant;
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    pub(super) static WORKER: ComWorker = ComWorker::new("ocr", enter_mta);

    fn backend(what: &'static str) -> impl Fn(windows::core::Error) -> KratosError {
        move |e| KratosError::Backend(format!("{what}: {e}"))
    }

    /// An engine for the user's profile languages, else the first installed
    /// recognizer language.
    pub(super) fn engine() -> Result<OcrEngine> {
        // A null engine (no OCR pack for any profile language) comes back as
        // an error; the fallback below decides whether OCR works at all.
        if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
            return Ok(engine);
        }
        let languages = OcrEngine::AvailableRecognizerLanguages().map_err(backend("listing OCR languages"))?;
        for language in &languages {
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&language) {
                return Ok(engine);
            }
        }
        Err(KratosError::NotConfigured(NO_OCR_LANGUAGE.into()))
    }

    pub(super) fn recognize(pixels: Vec<u8>, width: u32, height: u32) -> Result<Value> {
        // Leave the caller some headroom inside the worker deadline.
        let deadline = Instant::now() + OCR_TIMEOUT.saturating_sub(Duration::from_millis(600));
        let engine = engine()?;
        let max_dimension = OcrEngine::MaxImageDimension().unwrap_or(DEFAULT_MAX_DIMENSION);
        let (out_w, out_h) = fit_within(width, height, max_dimension);
        let prepared = resample_bgra_opaque(&pixels, width, height, out_w, out_h);
        drop(pixels);

        let writer = DataWriter::new().map_err(backend("creating the OCR buffer"))?;
        writer.WriteBytes(&prepared).map_err(backend("filling the OCR buffer"))?;
        let buffer = writer.DetachBuffer().map_err(backend("detaching the OCR buffer"))?;
        drop(prepared);
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            out_w as i32,
            out_h as i32,
            BitmapAlphaMode::Premultiplied,
        )
        .map_err(backend("creating the OCR bitmap"))?;

        let operation = engine.RecognizeAsync(&bitmap).map_err(backend("starting Windows OCR"))?;
        let outcome = await_winrt!(operation, deadline, "Windows OCR");
        // Release the bitmap's pixel memory now rather than at the next GC of the WinRT heap.
        let _ = bitmap.Close();
        let result = outcome?;

        let language = engine.RecognizerLanguage().and_then(|l| l.LanguageTag()).map(|t| t.to_string_lossy()).unwrap_or_default();
        let angle = result.TextAngle().ok().and_then(|a| a.Value().ok());
        let mut lines = Vec::new();
        for line in &result.Lines().map_err(backend("reading OCR lines"))? {
            let text = line.Text().map(|t| t.to_string_lossy()).unwrap_or_default();
            let mut boxes = Vec::new();
            if let Ok(words) = line.Words() {
                for word in &words {
                    if let Ok(r) = word.BoundingRect() {
                        boxes.push(BoxF { x: r.X, y: r.Y, w: r.Width, h: r.Height });
                    }
                }
            }
            lines.push(RecognizedLine { text, bounds: union_boxes(&boxes) });
        }
        Ok(shape_ocr(&lines, &language, angle, (width, height), (out_w, out_h)))
    }
}

/// Recognize the text in a tightly packed BGRA8 image (e.g. a GDI screen
/// capture). Boxes come back in this image's pixel coordinates.
#[cfg(windows)]
pub fn recognize_bgra(bgra: &[u8], width: u32, height: u32) -> Result<Value> {
    let needed = validate_bgra(bgra.len(), width, height)?;
    let pixels = bgra[..needed].to_vec();
    imp::WORKER.run(OCR_TIMEOUT, move || imp::recognize(pixels, width, height))
}

/// True when an OCR engine can be created (a recognizer language is installed).
#[cfg(windows)]
pub fn available() -> bool {
    imp::WORKER.run(Duration::from_secs(5), || imp::engine().map(|_| ())).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(width: u32, height: u32) -> Vec<u8> {
        let mut px = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                px.extend_from_slice(&[v, v / 2, 10, 0]);
            }
        }
        px
    }

    #[test]
    fn validates_buffer_sizes() {
        assert_eq!(validate_bgra(16, 2, 2).unwrap(), 16);
        assert_eq!(validate_bgra(20, 2, 2).unwrap(), 16, "trailing bytes are ignored");
        assert!(validate_bgra(15, 2, 2).is_err());
        assert!(validate_bgra(16, 0, 2).is_err());
        assert!(validate_bgra(usize::MAX, u32::MAX, u32::MAX).is_err(), "byte count overflows");
    }

    #[test]
    fn fits_the_longest_side_and_keeps_small_images() {
        assert_eq!(fit_within(1920, 1080, 2600), (1920, 1080));
        assert_eq!(fit_within(3840, 2160, 2600), (2600, 1462));
        assert_eq!(fit_within(2160, 3840, 2600), (1462, 2600));
        assert_eq!(fit_within(10_000, 1, 2600), (2600, 1));
        assert_eq!(fit_within(5, 5, 0), (1, 1));
    }

    #[test]
    fn same_size_copy_forces_opaque_alpha() {
        let src = checker(3, 2);
        let out = resample_bgra_opaque(&src, 3, 2, 3, 2);
        assert_eq!(out.len(), src.len());
        for (a, b) in out.chunks_exact(4).zip(src.chunks_exact(4)) {
            assert_eq!(&a[..3], &b[..3]);
            assert_eq!(a[3], 255);
        }
    }

    #[test]
    fn halving_averages_two_by_two_blocks() {
        let src = checker(4, 4);
        let out = resample_bgra_opaque(&src, 4, 4, 2, 2);
        assert_eq!(out.len(), 2 * 2 * 4);
        for px in out.chunks_exact(4) {
            // Two 255s and two 0s per block → 128 (rounded), green 127.5 → 64.
            assert_eq!(px, &[128, 64, 10, 255]);
        }
    }

    #[test]
    fn uneven_downscale_covers_every_source_pixel() {
        let (w, h) = (7u32, 5u32);
        let src: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 100, 50, 7]).collect();
        let out = resample_bgra_opaque(&src, w, h, 3, 2);
        assert!(out.chunks_exact(4).all(|px| px == [200, 100, 50, 255]));
        // Spans tile the source exactly.
        let mut covered = 0;
        for i in 0..3 {
            let (a, b) = box_span(i, 7, 3);
            assert!(b > a);
            covered += b - a;
        }
        assert_eq!(covered, 7);
    }

    #[test]
    fn short_buffers_never_panic() {
        assert_eq!(resample_bgra_opaque(&[1, 2, 3], 4, 4, 2, 2), vec![0; 16]);
    }

    #[test]
    fn unions_word_boxes_and_skips_garbage() {
        let boxes = [
            BoxF { x: 10.0, y: 5.0, w: 20.0, h: 10.0 },
            BoxF { x: 35.0, y: 4.0, w: 15.0, h: 12.0 },
            BoxF { x: f32::NAN, y: 0.0, w: 1.0, h: 1.0 },
            BoxF { x: 0.0, y: 0.0, w: -3.0, h: 1.0 },
        ];
        assert_eq!(union_boxes(&boxes), Some(BoxF { x: 10.0, y: 4.0, w: 40.0, h: 12.0 }));
        assert_eq!(union_boxes(&[]), None);
    }

    #[test]
    fn maps_boxes_back_to_source_pixels() {
        let b = BoxF { x: 100.0, y: 50.0, w: 10.5, h: 20.0 };
        assert_eq!(to_source_pixels(b, 1.0, 1.0, 1000, 1000), [100, 50, 11, 20]);
        assert_eq!(to_source_pixels(b, 2.0, 1.5, 1000, 1000), [200, 75, 21, 30]);
        // Clamped to the image.
        assert_eq!(to_source_pixels(BoxF { x: 990.0, y: -4.0, w: 50.0, h: 10.0 }, 1.0, 1.0, 1000, 1000), [990, 0, 10, 6]);
    }

    #[test]
    fn shapes_contract_json() {
        let lines = vec![
            RecognizedLine { text: " Hello world ".into(), bounds: Some(BoxF { x: 10.0, y: 10.0, w: 100.0, h: 20.0 }) },
            RecognizedLine { text: "   ".into(), bounds: None },
            RecognizedLine { text: "Second".into(), bounds: None },
        ];
        let v = shape_ocr(&lines, "en-US", Some(0.5), (3840, 2160), (2600, 1462));
        assert_eq!(v["text"], "Hello world\nSecond");
        assert_eq!(v["line_count"], 2);
        assert_eq!(v["language"], "en-US");
        assert_eq!(v["width"], 3840);
        assert_eq!(v["height"], 2160);
        assert_eq!(v["angle"], 0.5);
        let first = &v["lines"][0];
        assert_eq!(first["text"], "Hello world");
        assert_eq!(first["x"], 14); // 10 * 3840/2600 = 14.77 → floor
        assert_eq!(first["y"], 14);
        assert!(first["w"].as_u64().unwrap() >= 147);
        assert_eq!(v["lines"][1]["w"], 0);
        assert!(shape_ocr(&[], "", Some(f64::NAN), (1, 1), (1, 1))["angle"].is_null());
    }

    fn no_apartment() -> Box<dyn Any> {
        Box::new(())
    }

    #[test]
    fn worker_runs_jobs_in_order_on_one_thread() {
        static WORKER: ComWorker = ComWorker::new("test-order", no_apartment);
        let first = WORKER.run(Duration::from_secs(5), || Ok(std::thread::current().id())).unwrap();
        let second = WORKER.run(Duration::from_secs(5), || Ok(std::thread::current().id())).unwrap();
        assert_eq!(first, second);
        assert_ne!(first, std::thread::current().id());
        let err = WORKER.run(Duration::from_secs(5), || -> Result<()> { Err(KratosError::Backend("nope".into())) });
        assert!(matches!(err, Err(KratosError::Backend(m)) if m == "nope"));
    }

    #[test]
    fn worker_times_out_and_recovers_with_a_fresh_thread() {
        static WORKER: ComWorker = ComWorker::new("test-timeout", no_apartment);
        let stuck = WORKER.run(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(std::thread::current().id())
        });
        assert!(matches!(stuck, Err(KratosError::Backend(ref m)) if m.contains("did not answer")), "{stuck:?}");
        // The next call does not queue behind the stuck job.
        let started = std::time::Instant::now();
        let fresh = WORKER.run(Duration::from_secs(5), || Ok(7)).unwrap();
        assert_eq!(fresh, 7);
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[test]
    fn worker_survives_a_panicking_job() {
        static WORKER: ComWorker = ComWorker::new("test-panic", no_apartment);
        let gone = WORKER.run(Duration::from_secs(5), || -> Result<()> { panic!("job blew up") });
        assert!(matches!(gone, Err(KratosError::Backend(ref m)) if m.contains("stopped")), "{gone:?}");
        assert_eq!(WORKER.run(Duration::from_secs(5), || Ok("back")).unwrap(), "back");
    }
}
