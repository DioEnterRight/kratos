//! Webcam stills through Media Foundation.
//!
//! [`capture`] opens the chosen camera, lets auto-exposure settle, keeps
//! `frames` frames `interval_ms` apart (always the freshest frame at each
//! slot) as tightly packed RGB8 [`kratos_actions::CameraFrame`]s, then shuts
//! the device down before returning: there is never background capture.
//! [`devices`] lists the cameras' friendly names in index order.
//!
//! All Media Foundation work runs on the shared winmedia COM worker
//! (`ocr::ComWorker`), so callers on any thread get a bounded wait.
//! Windows-only code is behind `#[cfg(windows)]`; the pure helpers compile
//! everywhere so their tests also run on Linux CI.

/// Native camera modes larger than this are skipped when a smaller one exists:
/// conversion stays cheap and frames stay small enough for the vision paths.
pub(super) const MAX_CAPTURE_SIZE: (u32, u32) = (1280, 720);
/// Frames per request (bounds memory: 30 × 1280×720 RGB ≈ 80 MB worst case).
pub(super) const MAX_FRAMES: u32 = 30;
/// Longest spacing between kept frames.
pub(super) const MAX_INTERVAL_MS: u64 = 5_000;
/// Longest total capture window (first to last kept frame).
pub(super) const MAX_WINDOW_MS: u64 = 60_000;
/// Auto-exposure settling: at least this many frames and this much time.
const WARMUP_MIN_FRAMES: u32 = 5;
const WARMUP_MIN_MS: u64 = 300;
/// Never discard more than this many frames, even on very fast cameras.
const WARMUP_MAX_FRAMES: u32 = 45;
/// Modes at or above this rate count as smooth when choosing a format.
const SMOOTH_FPS: f32 = 14.5;

/// Frames and spacing actually used: at least one frame, bounded memory and a
/// bounded capture window.
pub(super) fn capture_plan(frames: u32, interval_ms: u64) -> (u32, u64) {
    let frames = frames.clamp(1, MAX_FRAMES);
    let mut interval = interval_ms.min(MAX_INTERVAL_MS);
    if frames > 1 && interval.saturating_mul(u64::from(frames - 1)) > MAX_WINDOW_MS {
        interval = MAX_WINDOW_MS / u64::from(frames - 1);
    }
    (frames, interval)
}

/// How long a caller waits: device start-up and warm-up, the capture window,
/// and per-frame slack.
pub(super) fn capture_timeout(frames: u32, interval_ms: u64) -> std::time::Duration {
    let window = interval_ms.saturating_mul(u64::from(frames.saturating_sub(1)));
    std::time::Duration::from_millis(15_000u64.saturating_add(window).saturating_add(250 * u64::from(frames)))
}

/// True once auto-exposure has had time to settle.
pub(super) fn warmed_up(frames_seen: u32, elapsed: std::time::Duration) -> bool {
    frames_seen >= WARMUP_MAX_FRAMES || (frames_seen >= WARMUP_MIN_FRAMES && elapsed >= std::time::Duration::from_millis(WARMUP_MIN_MS))
}

/// `MF_MT_FRAME_SIZE` / `MF_MT_FRAME_RATE` pack two u32 values: high, low.
pub(super) fn unpack_pair(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

pub(super) fn pack_pair(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

/// Frames per second from a packed `numerator/denominator` ratio.
pub(super) fn ratio_fps(packed: u64) -> f32 {
    let (numerator, denominator) = unpack_pair(packed);
    if denominator == 0 {
        0.0
    } else {
        numerator as f32 / denominator as f32
    }
}

/// One mode the camera offers natively.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct NativeFormat {
    pub width: u32,
    pub height: u32,
    pub fps: f32,
}

/// Index of the native mode to use: among modes that fit `max`, prefer smooth
/// ones, then the largest area (first on ties, i.e. the driver's preference);
/// if nothing fits, the smallest mode offered.
pub(super) fn pick_native(formats: &[NativeFormat], max: (u32, u32)) -> Option<usize> {
    let area = |f: &NativeFormat| u64::from(f.width) * u64::from(f.height);
    let mut best: Option<(usize, (bool, u64))> = None;
    for (i, f) in formats.iter().enumerate() {
        if f.width == 0 || f.height == 0 || f.width > max.0 || f.height > max.1 {
            continue;
        }
        let key = (f.fps >= SMOOTH_FPS, area(f));
        if best.is_none_or(|(_, current)| key > current) {
            best = Some((i, key));
        }
    }
    if let Some((i, _)) = best {
        return Some(i);
    }
    let mut smallest: Option<(usize, u64)> = None;
    for (i, f) in formats.iter().enumerate() {
        if f.width == 0 || f.height == 0 {
            continue;
        }
        if smallest.is_none_or(|(_, current)| area(f) < current) {
            smallest = Some((i, area(f)));
        }
    }
    smallest.map(|(i, _)| i)
}

/// Byte offset of the visible top row and the signed row step for a buffer
/// whose first row in memory starts at offset 0 and rows are `stride` bytes
/// apart (negative stride = bottom-up image, Media Foundation convention).
pub(super) fn row_layout(width: u32, height: u32, stride: i32) -> (usize, isize) {
    let stride = if stride == 0 { (width as isize).saturating_mul(4) } else { stride as isize };
    if stride < 0 {
        ((height as usize).saturating_sub(1).saturating_mul(stride.unsigned_abs()), stride)
    } else {
        (0, stride)
    }
}

/// Memory covered by a locked 2D buffer whose visible top row starts at
/// `scan0` with signed `pitch`: returns (offset of `scan0` from the lowest
/// row start, total byte length), or `None` when rows would overlap.
pub(super) fn locked_span(width: u32, height: u32, pitch: i32) -> Option<(usize, usize)> {
    let row_bytes = (width as usize).checked_mul(4)?;
    let step = pitch.unsigned_abs() as usize;
    if height == 0 || row_bytes == 0 || step < row_bytes {
        return None;
    }
    let between = (height as usize - 1).checked_mul(step)?;
    let len = between.checked_add(row_bytes)?;
    Some((if pitch < 0 { between } else { 0 }, len))
}

/// Convert Media Foundation RGB32 rows (B, G, R, X per pixel) into tightly
/// packed RGB8, top row first. `top` is the byte offset of the visible top row
/// in `src` and `pitch` the signed step between rows. `None` when the rows do
/// not fit in `src`.
pub(super) fn bgrx_to_rgb(src: &[u8], width: u32, height: u32, top: usize, pitch: isize) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    let row_bytes = w.checked_mul(4)?;
    if w == 0 || h == 0 || pitch.unsigned_abs() < row_bytes {
        return None;
    }
    let mut out = Vec::with_capacity(w.checked_mul(h)?.checked_mul(3)?);
    for y in 0..h {
        let start = (top as isize).checked_add((y as isize).checked_mul(pitch)?)?;
        let start = usize::try_from(start).ok()?;
        let row = src.get(start..start.checked_add(row_bytes)?)?;
        for px in row.chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    Some(out)
}

/// What a camera failure means for the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CameraFault {
    /// Privacy settings or policy block camera access.
    Denied(&'static str),
    /// The device exists but cannot be used right now.
    Unavailable(&'static str),
}

/// Explain the HRESULTs a webcam commonly fails with.
pub(super) fn classify_camera_error(code: u32) -> Option<CameraFault> {
    match code {
        // E_ACCESSDENIED
        0x8007_0005 => {
            Some(CameraFault::Denied("camera access is turned off for desktop apps; allow it under Settings > Privacy & security > Camera"))
        }
        // HRESULT_FROM_WIN32(ERROR_ACCESS_DISABLED_BY_POLICY)
        0x8007_04EC => Some(CameraFault::Denied("camera access is blocked by policy on this PC")),
        // MF_E_HW_MFT_FAILED_START_STREAMING, HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION), MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED
        0xC00D_3704 | 0x8007_0020 | 0xC00D_3EA3 => Some(CameraFault::Unavailable("the camera is busy; another app may be using it")),
        // MF_E_VIDEO_DEVICE_LOCKED
        0xC00D_4E24 => Some(CameraFault::Unavailable("the camera is locked by the system (lock screen or another session)")),
        // MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED, HRESULT_FROM_WIN32(ERROR_DEVICE_NOT_CONNECTED)
        0xC00D_3EA2 | 0x8007_048F => Some(CameraFault::Unavailable("the camera was disconnected")),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Media Foundation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod imp {
    use super::super::ocr::{enter_mta, ComWorker};
    use super::*;
    use kratos_actions::CameraFrame;
    use kratos_core::{KratosError, Result};
    use std::time::{Duration, Instant};
    use windows::core::{Interface, PWSTR};
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader, MFCreateAttributes,
        MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFGetStrideForBitmapInfoHeader, MFMediaType_Video,
        MFShutdown, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_NOSOCKET, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
        MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
    };
    use windows::Win32::System::Com::CoTaskMemFree;

    pub(super) static WORKER: ComWorker = ComWorker::new("camera", enter_mta);

    /// The first video stream of the source reader.
    const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    fn fault(what: &'static str) -> impl Fn(windows::core::Error) -> KratosError {
        move |e| match classify_camera_error(e.code().0 as u32) {
            Some(CameraFault::Denied(message)) => KratosError::Denied(message.into()),
            Some(CameraFault::Unavailable(message)) => KratosError::Backend(format!("{what}: {message}")),
            None => KratosError::Backend(format!("{what}: {e}")),
        }
    }

    /// `MFStartup` for the duration of one request.
    struct MediaFoundation;

    impl MediaFoundation {
        fn start() -> Result<Self> {
            // SAFETY: plain API call on a COM-initialized thread; balanced by `MFShutdown` in `Drop`.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(fault("starting Media Foundation"))?;
            Ok(Self)
        }
    }

    impl Drop for MediaFoundation {
        fn drop(&mut self) {
            // SAFETY: balances the successful `MFStartup` in `start`.
            let _ = unsafe { MFShutdown() };
        }
    }

    /// The activation array from `MFEnumDeviceSources`, released on drop.
    struct Devices {
        list: *mut Option<IMFActivate>,
        count: u32,
    }

    impl Devices {
        fn enumerate() -> Result<Self> {
            let mut attributes: Option<IMFAttributes> = None;
            // SAFETY: out-pointer to a local.
            unsafe { MFCreateAttributes(&mut attributes, 1) }.map_err(fault("creating camera attributes"))?;
            let attributes = attributes.ok_or_else(|| KratosError::Backend("Media Foundation returned no attribute store".into()))?;
            // SAFETY: both GUID pointers reference constants that outlive the call.
            unsafe { attributes.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID) }
                .map_err(fault("selecting video capture devices"))?;
            let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            // SAFETY: out-pointers to locals; the array is released in `Drop`.
            unsafe { MFEnumDeviceSources(&attributes, &mut list, &mut count) }.map_err(fault("listing cameras"))?;
            Ok(Self { list, count: if list.is_null() { 0 } else { count } })
        }

        fn get(&self, index: u32) -> Option<&IMFActivate> {
            if index >= self.count {
                return None;
            }
            // SAFETY: `index < count`, and the array holds `count` initialized entries until `Drop`.
            unsafe { (*self.list.add(index as usize)).as_ref() }
        }

        fn names(&self) -> Vec<String> {
            (0..self.count).map(|i| self.get(i).map(friendly_name).unwrap_or_default()).collect()
        }
    }

    impl Drop for Devices {
        fn drop(&mut self) {
            if self.list.is_null() {
                return;
            }
            for i in 0..self.count as usize {
                // SAFETY: every entry is an owned interface pointer (or None), released exactly once here.
                unsafe { std::ptr::drop_in_place(self.list.add(i)) };
            }
            // SAFETY: the array was allocated by `MFEnumDeviceSources` with CoTaskMemAlloc.
            unsafe { CoTaskMemFree(Some(self.list as *const _)) };
        }
    }

    fn friendly_name(activate: &IMFActivate) -> String {
        let mut raw = PWSTR::null();
        let mut len = 0u32;
        // SAFETY: out-pointers to locals; the string is freed below.
        if unsafe { activate.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut raw, &mut len) }.is_err() || raw.is_null() {
            return String::new();
        }
        // SAFETY: Media Foundation returned `len` UTF-16 units at `raw` (terminator excluded).
        let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(raw.0, len as usize) });
        // SAFETY: allocated by Media Foundation with CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
        name.trim().to_string()
    }

    /// An activated camera, shut down on drop (after its reader is gone).
    struct OpenCamera {
        activate: IMFActivate,
        source: IMFMediaSource,
    }

    impl Drop for OpenCamera {
        fn drop(&mut self) {
            // SAFETY: shutting down objects this request activated; a second
            // shutdown only reports MF_E_SHUTDOWN, which is irrelevant here.
            unsafe {
                let _ = self.source.Shutdown();
                let _ = self.activate.ShutdownObject();
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct FrameFormat {
        width: u32,
        height: u32,
        stride: i32,
    }

    pub(super) fn devices() -> Result<Vec<String>> {
        let _mf = MediaFoundation::start()?;
        Ok(Devices::enumerate()?.names())
    }

    pub(super) fn capture(index: u32, frames: u32, interval_ms: u64) -> Result<Vec<CameraFrame>> {
        let _mf = MediaFoundation::start()?;
        let devices = Devices::enumerate()?;
        if devices.count == 0 {
            return Err(KratosError::NotConfigured(
                "no camera found; connect a webcam or enable the built-in one in Device Manager".into(),
            ));
        }
        let activate = devices.get(index).cloned().ok_or_else(|| {
            KratosError::NotConfigured(format!("camera {index} not found; {} camera(s) available, numbered from 0", devices.count))
        })?;
        // SAFETY: activates the device object; `OpenCamera` shuts it down.
        let source: IMFMediaSource = unsafe { activate.ActivateObject() }.map_err(fault("opening the camera"))?;
        let camera = OpenCamera { activate, source };
        let kept = {
            let reader = open_reader(&camera.source)?;
            let format = configure_rgb32(&reader)?;
            read_frames(&reader, format, frames, interval_ms)?
            // The reader is released here, before the source shuts down.
        };
        drop(camera);
        drop(devices);
        Ok(kept)
    }

    fn open_reader(source: &IMFMediaSource) -> Result<IMFSourceReader> {
        let mut attributes: Option<IMFAttributes> = None;
        // SAFETY: out-pointer to a local.
        unsafe { MFCreateAttributes(&mut attributes, 1) }.map_err(fault("creating reader attributes"))?;
        let attributes = attributes.ok_or_else(|| KratosError::Backend("Media Foundation returned no attribute store".into()))?;
        // Let the reader convert YUV/MJPEG device formats to RGB32 for us.
        // SAFETY: the GUID pointer references a constant.
        unsafe { attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }.map_err(fault("enabling video processing"))?;
        // SAFETY: both interfaces are alive for the call.
        unsafe { MFCreateSourceReaderFromMediaSource(source, &attributes) }.map_err(fault("opening the camera stream"))
    }

    fn rgb32_type(size: Option<(u32, u32)>) -> Result<IMFMediaType> {
        // SAFETY: creates an empty media type we own.
        let media_type = unsafe { MFCreateMediaType() }.map_err(fault("creating a media type"))?;
        // SAFETY: GUID pointers reference constants; the media type is ours.
        unsafe {
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(fault("describing the frame format"))?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(fault("describing the frame format"))?;
            if let Some((width, height)) = size {
                media_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_pair(width, height)).map_err(fault("describing the frame size"))?;
            }
        }
        Ok(media_type)
    }

    fn configure_rgb32(reader: &IMFSourceReader) -> Result<FrameFormat> {
        // SAFETY: plain COM calls on a reader we own.
        unsafe {
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader.SetStreamSelection(STREAM, true).map_err(fault("selecting the camera stream"))?;
        }
        let mut natives = Vec::new();
        let mut formats = Vec::new();
        for i in 0..256 {
            // SAFETY: plain COM call; MF_E_NO_MORE_TYPES (or a device error) ends the list.
            let Ok(media_type) = (unsafe { reader.GetNativeMediaType(STREAM, i) }) else { break };
            // SAFETY: GUID pointers reference constants.
            let (width, height) = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }.map(unpack_pair).unwrap_or((0, 0));
            // SAFETY: as above.
            let fps = unsafe { media_type.GetUINT64(&MF_MT_FRAME_RATE) }.map(ratio_fps).unwrap_or(0.0);
            formats.push(NativeFormat { width, height, fps });
            natives.push(media_type);
        }
        let chosen = pick_native(&formats, MAX_CAPTURE_SIZE);
        if let Some(i) = chosen {
            // Select the device mode first; the RGB32 request below then only adds a converter.
            // SAFETY: `natives[i]` is a media type the reader itself offered.
            let _ = unsafe { reader.SetCurrentMediaType(STREAM, None, &natives[i]) };
        }
        let sized = rgb32_type(chosen.map(|i| (formats[i].width, formats[i].height)))?;
        // SAFETY: the media type is fully initialized above.
        if unsafe { reader.SetCurrentMediaType(STREAM, None, &sized) }.is_err() {
            let plain = rgb32_type(None)?;
            // SAFETY: as above.
            unsafe { reader.SetCurrentMediaType(STREAM, None, &plain) }
                .map_err(|e| KratosError::NotConfigured(format!("this camera cannot deliver RGB frames ({e})")))?;
        }
        current_format(reader)
    }

    fn current_format(reader: &IMFSourceReader) -> Result<FrameFormat> {
        // SAFETY: plain COM call on a reader we own.
        let media_type = unsafe { reader.GetCurrentMediaType(STREAM) }.map_err(fault("reading the camera format"))?;
        // SAFETY: GUID pointer references a constant.
        let (width, height) =
            unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }.map(unpack_pair).map_err(fault("reading the frame size"))?;
        if width == 0 || height == 0 {
            return Err(KratosError::Backend("the camera reported an empty frame size".into()));
        }
        // SAFETY: GUID pointer references a constant.
        let stride = match unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
            // The attribute stores a signed stride in a UINT32.
            Ok(raw) => raw as i32,
            // SAFETY: pure computation from the format code and width.
            Err(_) => {
                unsafe { MFGetStrideForBitmapInfoHeader(MFVideoFormat_RGB32.data1, width) }.unwrap_or((width as i32).saturating_mul(4))
            }
        };
        Ok(FrameFormat { width, height, stride })
    }

    fn read_frames(reader: &IMFSourceReader, mut format: FrameFormat, frames: u32, interval_ms: u64) -> Result<Vec<CameraFrame>> {
        let (frames, interval_ms) = capture_plan(frames, interval_ms);
        let interval = Duration::from_millis(interval_ms);
        let budget = capture_timeout(frames, interval_ms).saturating_sub(Duration::from_secs(2));
        let started = Instant::now();
        let mut warmup_seen = 0u32;
        let mut next_due: Option<Instant> = None;
        let mut kept = Vec::with_capacity(frames as usize);
        while kept.len() < frames as usize && started.elapsed() < budget {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: out-pointers to locals; synchronous read of the selected stream.
            unsafe { reader.ReadSample(STREAM, 0, None, Some(&mut flags as *mut u32), None, Some(&mut sample as *mut Option<IMFSample>)) }
                .map_err(fault("reading a camera frame"))?;
            let flags = flags as i32;
            if flags & MF_SOURCE_READERF_ERROR.0 != 0 {
                return Err(KratosError::Backend("the camera stream reported an error".into()));
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0 {
                format = current_format(reader)?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0 {
                break;
            }
            // Stream ticks (gaps) carry no sample.
            let Some(sample) = sample else { continue };
            if !warmed_up(warmup_seen, started.elapsed()) {
                warmup_seen += 1;
                continue;
            }
            let now = Instant::now();
            // Keep pulling between slots so each kept frame is the freshest one.
            if next_due.is_some_and(|due| now < due) {
                continue;
            }
            kept.push(convert_sample(&sample, format)?);
            next_due = Some(now + interval);
        }
        if kept.is_empty() {
            return Err(KratosError::Backend("the camera delivered no frames".into()));
        }
        Ok(kept)
    }

    fn convert_sample(sample: &IMFSample, format: FrameFormat) -> Result<CameraFrame> {
        // SAFETY: plain COM call on a sample we own.
        let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(fault("reading the frame buffer"))?;
        let rgb = if let Ok(surface) = buffer.cast::<IMF2DBuffer>() {
            let mut scan0: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            // SAFETY: out-pointers to locals; balanced by `Unlock2D` below.
            unsafe { surface.Lock2D(&mut scan0, &mut pitch) }.map_err(fault("locking the frame"))?;
            let rgb = match locked_span(format.width, format.height, pitch) {
                Some((top, len)) if !scan0.is_null() => {
                    // SAFETY: a locked 2D buffer holds `height` rows `pitch` bytes apart
                    // starting at the visible top row `scan0`; `locked_span` covers exactly
                    // that region, starting `top` bytes below `scan0` for bottom-up memory.
                    let bytes = unsafe { std::slice::from_raw_parts(scan0.sub(top), len) };
                    bgrx_to_rgb(bytes, format.width, format.height, top, pitch as isize)
                }
                _ => None,
            };
            // SAFETY: balances the successful `Lock2D`.
            let _ = unsafe { surface.Unlock2D() };
            rgb
        } else {
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            // SAFETY: out-pointers to locals; balanced by `Unlock` below.
            unsafe { buffer.Lock(&mut data, None, Some(&mut len as *mut u32)) }.map_err(fault("locking the frame"))?;
            let rgb = if data.is_null() {
                None
            } else {
                // SAFETY: `Lock` made `len` bytes at `data` readable until `Unlock`.
                let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) };
                let (top, pitch) = row_layout(format.width, format.height, format.stride);
                bgrx_to_rgb(bytes, format.width, format.height, top, pitch)
            };
            // SAFETY: balances the successful `Lock`.
            let _ = unsafe { buffer.Unlock() };
            rgb
        };
        let rgb =
            rgb.ok_or_else(|| KratosError::Backend(format!("a {}x{} camera frame did not match its buffer", format.width, format.height)))?;
        Ok(CameraFrame { width: format.width, height: format.height, rgb })
    }
}

/// Open camera `index`, grab `frames` RGB8 frames `interval_ms` apart and
/// release the device before returning.
#[cfg(windows)]
pub fn capture(index: u32, frames: u32, interval_ms: u64) -> kratos_core::Result<Vec<kratos_actions::CameraFrame>> {
    let (frames, interval_ms) = capture_plan(frames, interval_ms);
    imp::WORKER.run(capture_timeout(frames, interval_ms), move || imp::capture(index, frames, interval_ms))
}

/// Friendly names of the cameras, in the index order `capture` uses.
#[cfg(windows)]
#[allow(dead_code)] // part of Contract G; `platform_checks` reports camera availability with it.
pub fn devices() -> kratos_core::Result<Vec<String>> {
    imp::WORKER.run(std::time::Duration::from_secs(8), imp::devices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn plans_bounded_captures() {
        assert_eq!(capture_plan(0, 100), (1, 100));
        assert_eq!(capture_plan(6, 400), (6, 400));
        assert_eq!(capture_plan(500, 100), (MAX_FRAMES, 100));
        assert_eq!(capture_plan(3, 60_000), (3, MAX_INTERVAL_MS));
        let (frames, interval) = capture_plan(30, 5_000);
        assert!(interval * u64::from(frames - 1) <= MAX_WINDOW_MS);
        assert!(capture_timeout(6, 400) > Duration::from_millis(15_000 + 2_000));
        assert!(capture_timeout(u32::MAX, u64::MAX) >= Duration::from_secs(15));
    }

    #[test]
    fn warm_up_needs_frames_and_time() {
        assert!(!warmed_up(0, Duration::from_secs(5)));
        assert!(!warmed_up(10, Duration::from_millis(100)));
        assert!(warmed_up(5, Duration::from_millis(300)));
        assert!(warmed_up(WARMUP_MAX_FRAMES, Duration::ZERO));
    }

    #[test]
    fn packs_and_unpacks_media_pairs() {
        assert_eq!(unpack_pair(pack_pair(1280, 720)), (1280, 720));
        assert_eq!(unpack_pair(0x0000_0280_0000_01E0), (640, 480));
        assert!((ratio_fps(pack_pair(30_000, 1_001)) - 29.97).abs() < 0.01);
        assert_eq!(ratio_fps(pack_pair(30, 0)), 0.0);
    }

    #[test]
    fn picks_the_largest_smooth_mode_that_fits() {
        let modes = [
            NativeFormat { width: 1920, height: 1080, fps: 30.0 },
            NativeFormat { width: 1280, height: 720, fps: 10.0 },
            NativeFormat { width: 640, height: 480, fps: 30.0 },
            NativeFormat { width: 960, height: 540, fps: 30.0 },
            NativeFormat { width: 960, height: 540, fps: 30.0 },
        ];
        // 1280x720 only runs at 10 fps, so the smooth 960x540 wins (first of the tie).
        assert_eq!(pick_native(&modes, MAX_CAPTURE_SIZE), Some(3));
        // Without a smooth option, the largest fitting mode.
        let slow = [NativeFormat { width: 640, height: 480, fps: 5.0 }, NativeFormat { width: 1280, height: 720, fps: 7.5 }];
        assert_eq!(pick_native(&slow, MAX_CAPTURE_SIZE), Some(1));
        // Nothing fits: the smallest offered.
        let big = [NativeFormat { width: 3840, height: 2160, fps: 30.0 }, NativeFormat { width: 1920, height: 1080, fps: 30.0 }];
        assert_eq!(pick_native(&big, MAX_CAPTURE_SIZE), Some(1));
        assert_eq!(pick_native(&[NativeFormat { width: 0, height: 0, fps: 0.0 }], MAX_CAPTURE_SIZE), None);
        assert_eq!(pick_native(&[], MAX_CAPTURE_SIZE), None);
    }

    /// 2x2 BGRX image: rows "top" (red, green) and "bottom" (blue, white),
    /// stored with `padding` bytes after each row, top row first.
    fn sample_rows(padding: usize) -> (Vec<u8>, usize) {
        let mut top = vec![0, 0, 255, 0, 0, 255, 0, 0];
        let mut bottom = vec![255, 0, 0, 0, 255, 255, 255, 0];
        top.extend(std::iter::repeat_n(0xAA, padding));
        bottom.extend(std::iter::repeat_n(0xAA, padding));
        let stride = top.len();
        ([top, bottom].concat(), stride)
    }

    const RGB_TOP_DOWN: [u8; 12] = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];

    #[test]
    fn converts_top_down_rows_with_padding() {
        let (bytes, stride) = sample_rows(8);
        let (top, pitch) = row_layout(2, 2, stride as i32);
        assert_eq!((top, pitch), (0, stride as isize));
        assert_eq!(bgrx_to_rgb(&bytes, 2, 2, top, pitch).unwrap(), RGB_TOP_DOWN);
    }

    #[test]
    fn converts_bottom_up_rows() {
        // Bottom-up memory: the visible bottom row comes first.
        let (top_down, stride) = sample_rows(0);
        let bytes = [&top_down[stride..], &top_down[..stride]].concat();
        let (top, pitch) = row_layout(2, 2, -(stride as i32));
        assert_eq!((top, pitch), (stride, -(stride as isize)));
        assert_eq!(bgrx_to_rgb(&bytes, 2, 2, top, pitch).unwrap(), RGB_TOP_DOWN);
    }

    #[test]
    fn zero_stride_means_tightly_packed() {
        let (bytes, _) = sample_rows(0);
        let (top, pitch) = row_layout(2, 2, 0);
        assert_eq!(bgrx_to_rgb(&bytes, 2, 2, top, pitch).unwrap(), RGB_TOP_DOWN);
    }

    #[test]
    fn rejects_buffers_that_are_too_small() {
        let (bytes, stride) = sample_rows(0);
        assert!(bgrx_to_rgb(&bytes[..bytes.len() - 1], 2, 2, 0, stride as isize).is_none());
        assert!(bgrx_to_rgb(&bytes, 2, 2, 0, 4).is_none(), "pitch smaller than a row");
        assert!(bgrx_to_rgb(&bytes, 0, 2, 0, 8).is_none());
        assert!(bgrx_to_rgb(&bytes, 2, 2, 0, -8).is_none(), "negative pitch from offset 0 walks out of the buffer");
    }

    #[test]
    fn locked_spans_cover_exactly_the_rows() {
        assert_eq!(locked_span(2, 2, 16), Some((0, 24)));
        assert_eq!(locked_span(2, 2, -16), Some((16, 24)));
        assert_eq!(locked_span(640, 480, 2560), Some((0, 479 * 2560 + 2560)));
        assert_eq!(locked_span(2, 2, 4), None);
        assert_eq!(locked_span(2, 0, 16), None);
        // A bottom-up locked buffer converts back to top-down RGB.
        let (top_down, stride) = sample_rows(8);
        let memory = [&top_down[stride..], &top_down[..stride]].concat();
        let (top, len) = locked_span(2, 2, -(stride as i32)).unwrap();
        assert_eq!(bgrx_to_rgb(&memory[..len], 2, 2, top, -(stride as isize)).unwrap(), RGB_TOP_DOWN);
    }

    #[test]
    fn explains_common_camera_failures() {
        assert!(matches!(classify_camera_error(0x8007_0005), Some(CameraFault::Denied(m)) if m.contains("Privacy")));
        assert!(matches!(classify_camera_error(0xC00D_3704), Some(CameraFault::Unavailable(m)) if m.contains("busy")));
        assert!(matches!(classify_camera_error(0xC00D_3EA2), Some(CameraFault::Unavailable(m)) if m.contains("disconnected")));
        assert_eq!(classify_camera_error(0x8000_4005), None);
    }
}
