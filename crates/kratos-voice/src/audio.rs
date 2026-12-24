//! Native microphone capture and speaker playback through `cpal`.
//!
//! cpal talks WASAPI on Windows 11 and ALSA/Pulse on Linux, so this file is
//! the only place in the voice crate that touches audio hardware. All
//! processing (filters, VAD, resampling, WAV) stays in [`crate::dsp`].

use crate::ring::SampleRing;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Microphone ring: about 1.4 s at 48 kHz (the voice thread reads every few ms).
const CAPTURE_RING: usize = 1 << 16;
/// Largest chunk handed to the voice thread at once.
const CAPTURE_CHUNK_MAX: usize = 4_096;
/// How often a blocked capture read looks at the ring again.
const CAPTURE_POLL: Duration = Duration::from_millis(2);
/// Speaker ring: about 11 s at 48 kHz; longer pushes wait in the producer backlog.
const PLAYBACK_RING: usize = 1 << 19;

/// A microphone or speaker enumerated from the host.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

/// cpal 0.18 exposes a device's name through its description.
fn device_name(device: &cpal::Device) -> String {
    device.description().map(|desc| desc.name().to_string()).unwrap_or_else(|_| device.to_string())
}

fn input_devices() -> Result<Vec<(cpal::Device, AudioDeviceInfo)>, String> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().map(|d| device_name(&d));
    let devices = host.input_devices().map_err(|e| format!("cannot enumerate input devices: {e}"))?;
    let mut out = Vec::new();
    for device in devices {
        let name = device_name(&device);
        let (sample_rate, channels) = match device.default_input_config() {
            Ok(cfg) => (cfg.sample_rate(), cfg.channels()),
            Err(_) => (0, 0),
        };
        let is_default = default_name.as_deref() == Some(name.as_str());
        out.push((device, AudioDeviceInfo { name, is_default, sample_rate, channels }));
    }
    Ok(out)
}

fn output_devices() -> Result<Vec<(cpal::Device, AudioDeviceInfo)>, String> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().map(|d| device_name(&d));
    let devices = host.output_devices().map_err(|e| format!("cannot enumerate output devices: {e}"))?;
    let mut out = Vec::new();
    for device in devices {
        let name = device_name(&device);
        let (sample_rate, channels) = match device.default_output_config() {
            Ok(cfg) => (cfg.sample_rate(), cfg.channels()),
            Err(_) => (0, 0),
        };
        let is_default = default_name.as_deref() == Some(name.as_str());
        out.push((device, AudioDeviceInfo { name, is_default, sample_rate, channels }));
    }
    Ok(out)
}

/// List capture devices. Safe to call when no microphone is attached (empty).
pub fn list_input_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    Ok(input_devices()?.into_iter().map(|(_, info)| info).collect())
}

/// List playback devices.
pub fn list_output_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    Ok(output_devices()?.into_iter().map(|(_, info)| info).collect())
}

/// One chunk of captured mono audio at the device's native rate.
pub type CaptureChunk = (u32, Vec<f32>);

/// Records fatal stream errors reported by the backend's error callback so the
/// voice engine can rebuild a stream after a device is unplugged or the
/// audio service restarts. Benign notifications (an xrun, a rerouted default
/// device, refused realtime priority) are ignored.
#[derive(Default)]
pub struct StreamFault {
    failed: AtomicBool,
    message: Mutex<String>,
}

impl StreamFault {
    /// True for errors after which the stream will not deliver audio again.
    pub fn is_fatal(kind: cpal::ErrorKind) -> bool {
        !matches!(kind, cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::Xrun)
    }

    fn report(&self, label: &str, err: &cpal::Error) {
        if !Self::is_fatal(err.kind()) {
            return;
        }
        if let Ok(mut m) = self.message.lock() {
            *m = format!("{label}: {err}");
        }
        self.failed.store(true, Ordering::Release);
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn message(&self) -> String {
        self.message.lock().map(|m| m.clone()).unwrap_or_default()
    }
}

/// Handle to a live microphone stream. Dropping it stops capture.
pub struct CaptureHandle {
    _stream: Stream,
    pub sample_rate: u32,
    pub channels: u16,
    pub device_name: String,
    /// The configured microphone this one stands in for (it is not connected).
    pub missing: Option<String>,
    ring: Arc<SampleRing>,
    dropped_chunks: Arc<AtomicUsize>,
    fault: Arc<StreamFault>,
}

impl CaptureHandle {
    /// Non-blocking receive of the audio captured since the last call
    /// (at most [`CAPTURE_CHUNK_MAX`] samples).
    pub fn try_next_chunk(&self) -> Option<CaptureChunk> {
        let n = self.ring.len().min(CAPTURE_CHUNK_MAX);
        if n == 0 {
            return None;
        }
        let mut chunk = vec![0.0f32; n];
        let got = self.ring.pop_into(&mut chunk);
        chunk.truncate(got);
        Some((self.sample_rate, chunk))
    }

    /// Blocking receive, used by dedicated worker threads. Fails once the
    /// device reports a fatal error.
    pub fn recv_chunk(&self) -> Result<CaptureChunk, String> {
        loop {
            if let Some(chunk) = self.try_next_chunk() {
                return Ok(chunk);
            }
            if self.fault.failed() {
                return Err(format!("capture stream closed: {}", self.fault.message()));
            }
            std::thread::sleep(CAPTURE_POLL);
        }
    }

    /// Blocking receive bounded by `timeout`; `None` on timeout or after a
    /// fatal device error.
    pub fn recv_chunk_timeout(&self, timeout: Duration) -> Option<CaptureChunk> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(chunk) = self.try_next_chunk() {
                return Some(chunk);
            }
            if self.fault.failed() || Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(CAPTURE_POLL);
        }
    }

    /// Number of chunks discarded because the consumer fell behind.
    pub fn dropped_chunks(&self) -> usize {
        self.dropped_chunks.load(Ordering::Relaxed)
    }

    /// The device reported a fatal error (unplugged, service restarted).
    pub fn has_failed(&self) -> bool {
        self.fault.failed()
    }

    /// Description of the fatal error, empty while the stream is healthy.
    pub fn failure(&self) -> String {
        self.fault.message()
    }
}

/// Which device a stream opens on.
#[derive(Debug, PartialEq, Eq)]
enum Choice {
    /// The enumerated device at this index.
    Listed(usize),
    /// Whatever the system uses now; `missing` names the configured device that is not there.
    Default { missing: Option<String> },
}

/// The configured device by name, else the system default. A configured device
/// that is absent is an error when `strict`.
fn choose_device(names: &[String], wanted: Option<&str>, strict: bool) -> Result<Choice, String> {
    let Some(name) = wanted.map(str::trim).filter(|n| !n.is_empty()) else { return Ok(Choice::Default { missing: None }) };
    let needle = name.to_ascii_lowercase();
    // the exact name first: two devices may share a prefix
    let exact = names.iter().position(|n| n.eq_ignore_ascii_case(name));
    match exact.or_else(|| names.iter().position(|n| n.to_ascii_lowercase().contains(&needle))) {
        Some(at) => Ok(Choice::Listed(at)),
        None if strict => Err(format!("audio device matching \"{name}\" was not found")),
        None => Ok(Choice::Default { missing: Some(name.to_string()) }),
    }
}

/// The device to open, its name, and the configured device it stands in for.
/// The default is opened as "the default", never as the endpoint it is right
/// now: the backend then ends the stream when the user switches devices, and
/// the engine reopens it on the new one.
fn target_device(input: bool, wanted: Option<&str>, strict: bool) -> Result<(cpal::Device, String, Option<String>), String> {
    let named = wanted.is_some_and(|w| !w.trim().is_empty());
    let mut listed = match (named, input) {
        (false, _) => Vec::new(),
        (true, true) => input_devices()?,
        (true, false) => output_devices()?,
    };
    let names: Vec<String> = listed.iter().map(|(_, info)| info.name.clone()).collect();
    match choose_device(&names, wanted, strict)? {
        Choice::Listed(at) => {
            let (device, info) = listed.swap_remove(at);
            Ok((device, info.name, None))
        }
        Choice::Default { missing } => {
            let host = cpal::default_host();
            let device = if input { host.default_input_device() } else { host.default_output_device() };
            let device = device.ok_or_else(|| format!("no default {} device", if input { "input" } else { "output" }))?;
            let name = device_name(&device);
            Ok((device, name, missing))
        }
    }
}

fn run_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    ring: Arc<SampleRing>,
    dropped: Arc<AtomicUsize>,
    fault: Arc<StreamFault>,
    label: &str,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let err_label = label.to_string();
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _: &_| {
                // Realtime thread: down-mix straight into the ring. No
                // allocation, no lock; if the voice thread fell behind the
                // overflow is dropped and counted.
                let frames = data.len() / channels;
                let gain = 1.0 / channels as f32;
                let taken = ring
                    .push_with(frames, |i| data[i * channels..(i + 1) * channels].iter().map(|s| f32::from_sample(*s)).sum::<f32>() * gain);
                if taken < frames {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |err| fault.report(&err_label, &err),
            None,
        )
        .map_err(|e| format!("cannot open input stream: {e}"))?;
    stream.play().map_err(|e| format!("cannot start input stream: {e}"))?;
    Ok(stream)
}

/// Dispatch over the device's native sample format.
fn build_input(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    ring: Arc<SampleRing>,
    dropped: Arc<AtomicUsize>,
    fault: Arc<StreamFault>,
    label: &str,
) -> Result<Stream, String> {
    match format {
        SampleFormat::I8 => run_input::<i8>(device, config, ring, dropped, fault, label),
        SampleFormat::I16 => run_input::<i16>(device, config, ring, dropped, fault, label),
        SampleFormat::I32 => run_input::<i32>(device, config, ring, dropped, fault, label),
        SampleFormat::I64 => run_input::<i64>(device, config, ring, dropped, fault, label),
        SampleFormat::U8 => run_input::<u8>(device, config, ring, dropped, fault, label),
        SampleFormat::U16 => run_input::<u16>(device, config, ring, dropped, fault, label),
        SampleFormat::U32 => run_input::<u32>(device, config, ring, dropped, fault, label),
        SampleFormat::U64 => run_input::<u64>(device, config, ring, dropped, fault, label),
        SampleFormat::F32 => run_input::<f32>(device, config, ring, dropped, fault, label),
        SampleFormat::F64 => run_input::<f64>(device, config, ring, dropped, fault, label),
        other => Err(format!("unsupported input sample format: {other}")),
    }
}

/// Start capturing from the default microphone (or the first device whose name
/// contains `device_name`). The returned handle stops capture when dropped.
pub fn start_capture(device_name: Option<&str>) -> Result<CaptureHandle, String> {
    open_capture(device_name, true)
}

/// [`start_capture`]; unless `strict`, a configured microphone that is not
/// connected is replaced by the default one (see [`CaptureHandle::missing`]).
pub fn open_capture(device_name: Option<&str>, strict: bool) -> Result<CaptureHandle, String> {
    let (device, name, missing) = target_device(true, device_name, strict)?;
    let supported = device.default_input_config().map_err(|e| format!("microphone \"{name}\" has no usable input config: {e}"))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let ring = Arc::new(SampleRing::new(CAPTURE_RING));
    let dropped = Arc::new(AtomicUsize::new(0));
    let fault = Arc::new(StreamFault::default());
    let stream = build_input(&device, config, format, ring.clone(), dropped.clone(), fault.clone(), &name)?;
    Ok(CaptureHandle {
        _stream: stream,
        sample_rate: config.sample_rate,
        channels: config.channels,
        device_name: name,
        missing,
        ring,
        dropped_chunks: dropped,
        fault,
    })
}

/// Record up to `seconds` of mono audio from the default (or named)
/// microphone; `stop` ends it early and keeps what was heard so far.
/// Returns the samples and their sample rate.
pub fn record_seconds(seconds: f32, device_name: Option<&str>, stop: &dyn Fn() -> bool) -> Result<(Vec<f32>, u32), String> {
    let capture = start_capture(device_name)?;
    let rate = capture.sample_rate;
    let wanted = (seconds.max(0.1) * rate as f32) as usize;
    let mut samples = Vec::with_capacity(wanted);
    let deadline = Instant::now() + Duration::from_secs_f32(seconds + 3.0);
    while samples.len() < wanted && !stop() {
        if Instant::now() > deadline {
            return Err("the microphone stopped delivering audio".into());
        }
        if capture.has_failed() {
            return Err(format!("capture stream closed: {}", capture.failure()));
        }
        if let Some((_, chunk)) = capture.recv_chunk_timeout(Duration::from_millis(250)) {
            samples.extend_from_slice(&chunk);
        }
    }
    samples.truncate(wanted);
    Ok((samples, rate))
}

/// Samples kept by a [`PlaybackTap`] (a power of two, ≥ two FFT windows).
pub const TAP_LEN: usize = 4096;

/// Lock-free record of the most recent samples the output device actually
/// consumed (silence included). The realtime callback writes one relaxed
/// atomic store per frame and never blocks; the voice thread copies the
/// newest window out for the speech spectrum. A read that races a callback
/// can mix two adjacent periods, which only nudges one display frame.
pub struct PlaybackTap {
    ring: Box<[AtomicU32]>,
    written: AtomicUsize,
}

impl Default for PlaybackTap {
    fn default() -> Self {
        Self { ring: (0..TAP_LEN).map(|_| AtomicU32::new(0)).collect(), written: AtomicUsize::new(0) }
    }
}

impl PlaybackTap {
    #[inline]
    fn cursor(&self) -> usize {
        self.written.load(Ordering::Relaxed)
    }

    #[inline]
    fn put(&self, position: usize, value: f32) {
        self.ring[position & (TAP_LEN - 1)].store(value.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn commit(&self, position: usize) {
        self.written.store(position, Ordering::Release);
    }

    /// Append samples as if the device had just played them.
    pub fn record(&self, samples: &[f32]) {
        let mut position = self.cursor();
        for &s in samples {
            self.put(position, s);
            position = position.wrapping_add(1);
        }
        self.commit(position);
    }

    /// Copy the newest `out.len()` played samples (at most [`TAP_LEN`]),
    /// oldest first; slots never written read as silence. Returns how many
    /// samples have been played in total, so callers can tell fresh audio.
    pub fn latest(&self, out: &mut [f32]) -> usize {
        let end = self.written.load(Ordering::Acquire);
        let n = out.len().min(TAP_LEN);
        let missing = n.saturating_sub(end);
        for (i, slot) in out[..n].iter_mut().enumerate() {
            *slot = if i < missing {
                0.0
            } else {
                let position = end.wrapping_sub(n).wrapping_add(i);
                f32::from_bits(self.ring[position & (TAP_LEN - 1)].load(Ordering::Relaxed))
            };
        }
        out[n..].fill(0.0);
        end
    }
}

/// Shared queue behind a [`StreamingPlayer`]: the realtime callback pops
/// from a wait-free ring, the voice thread pushes. Audio that does not fit
/// the ring waits in `backlog`, which only the voice thread touches (every
/// push and every `queued()` poll moves as much as fits). `level` is the RMS
/// of the most recent callback; `tap` holds what the device played most recently.
pub struct StreamQueue {
    ring: SampleRing,
    backlog: Mutex<std::collections::VecDeque<f32>>,
    level: AtomicU32,
    played: AtomicUsize,
    fault: StreamFault,
    tap: PlaybackTap,
    /// `clear()` ran: the next audio is a new stream, not an underrun.
    fresh: AtomicBool,
    /// Jitter-buffer depth in device samples (adaptive, see [`JitterBuffer`]).
    target: AtomicUsize,
    /// Underruns observed mid-stream since the player opened.
    underruns: AtomicUsize,
    /// Playing at [`DUCK_GAIN`].
    ducked: AtomicBool,
}

/// Playback level while the user talks over KRATOS (about -12 dB).
const DUCK_GAIN: f32 = 0.25;

/// Adaptive jitter buffer run inside the device callback: playback starts
/// once `target` samples are queued (≈60 ms at first) or once a short tail
/// has waited that long, so network chunks arriving a little late never
/// chop the first words. A real underrun (audio resumes within 300 ms of
/// running dry) deepens the buffer by 20 ms up to 200 ms; a new stream after
/// a pause relaxes it back towards 60 ms.
struct JitterBuffer {
    rate: usize,
    buffering: bool,
    waited: usize,
    dry: usize,
    was_playing: bool,
}

impl JitterBuffer {
    const MIN_MS: usize = 60;
    const MAX_MS: usize = 200;
    const STEP_MS: usize = 20;
    const RESUME_MS: usize = 300;

    fn new(rate: usize) -> Self {
        Self { rate: rate.max(1), buffering: true, waited: 0, dry: 0, was_playing: false }
    }

    fn ms(&self, ms: usize) -> usize {
        self.rate * ms / 1000
    }

    /// Decide for one callback of `frames` device frames with `available`
    /// queued samples whether to play. Adjusts `target` on stream starts.
    fn admit(&mut self, available: usize, frames: usize, queue: &StreamQueue) -> bool {
        if queue.fresh.swap(false, Ordering::Relaxed) {
            self.buffering = true;
            self.waited = 0;
            self.dry = 0;
            self.was_playing = false;
        }
        if !self.buffering {
            return true;
        }
        let target = queue.target.load(Ordering::Relaxed).max(1);
        if available == 0 {
            self.dry = self.dry.saturating_add(frames);
            self.waited = 0;
            return false;
        }
        if available >= target || self.waited >= target {
            if self.was_playing {
                let step = self.ms(Self::STEP_MS);
                if self.dry < self.ms(Self::RESUME_MS) {
                    queue.underruns.fetch_add(1, Ordering::Relaxed);
                    queue.target.store((target + step).min(self.ms(Self::MAX_MS)), Ordering::Relaxed);
                } else {
                    queue.target.store(target.saturating_sub(step).max(self.ms(Self::MIN_MS)), Ordering::Relaxed);
                }
            }
            self.buffering = false;
            self.waited = 0;
            self.dry = 0;
            return true;
        }
        self.waited = self.waited.saturating_add(frames);
        false
    }

    /// The queue ran dry while playing.
    fn ran_dry(&mut self) {
        self.buffering = true;
        self.was_playing = true;
        self.waited = 0;
        self.dry = 0;
    }
}

/// Gentle limiter for the device: transparent below 0.8, smoothly saturating above,
/// so DSP peaks never hard-clip into crackle.
fn soft_clip(v: f32) -> f32 {
    let a = v.abs();
    if a <= 0.8 {
        v
    } else {
        let over = (a - 0.8) / 0.2;
        (0.8 + 0.2 * over.tanh()).copysign(v)
    }
}

impl StreamQueue {
    fn new() -> Self {
        Self {
            ring: SampleRing::new(PLAYBACK_RING),
            backlog: Mutex::new(std::collections::VecDeque::new()),
            level: AtomicU32::new(0),
            played: AtomicUsize::new(0),
            fault: StreamFault::default(),
            tap: PlaybackTap::default(),
            fresh: AtomicBool::new(false),
            target: AtomicUsize::new(0),
            underruns: AtomicUsize::new(0),
            ducked: AtomicBool::new(false),
        }
    }

    /// Mid-stream underruns so far (the jitter buffer grows after each).
    pub fn underruns(&self) -> usize {
        self.underruns.load(Ordering::Relaxed)
    }

    /// The samples the device consumed most recently (see [`PlaybackTap`]).
    pub fn tap(&self) -> &PlaybackTap {
        &self.tap
    }

    /// Voice thread: queue samples (the ring first, the rest in the backlog).
    pub fn push(&self, samples: &[f32]) {
        let mut backlog = self.backlog.lock().unwrap_or_else(|p| p.into_inner());
        Self::flush(&self.ring, &mut backlog);
        if backlog.is_empty() {
            let taken = self.ring.push(samples);
            backlog.extend(samples[taken..].iter().copied());
        } else {
            backlog.extend(samples.iter().copied());
        }
    }

    /// Move as much of the backlog into the ring as fits.
    fn flush(ring: &SampleRing, backlog: &mut std::collections::VecDeque<f32>) {
        while !backlog.is_empty() {
            let (front, _) = backlog.as_slices();
            let wanted = front.len();
            let taken = ring.push(front);
            backlog.drain(..taken);
            if taken < wanted || taken == 0 {
                break;
            }
        }
    }

    /// Quieter playback while the user talks over KRATOS; [`Self::clear`] ends it.
    pub fn duck(&self, on: bool) {
        self.ducked.store(on, Ordering::Relaxed);
    }

    /// Everything still queued, in order (only once the device stopped reading).
    fn drain_all(&self) -> Vec<f32> {
        let mut backlog = self.backlog.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = vec![0.0f32; self.ring.len()];
        let got = self.ring.pop_into(&mut out);
        out.truncate(got);
        out.extend(backlog.drain(..));
        out
    }

    /// Drop everything queued (barge-in, hard stop).
    pub fn clear(&self) {
        let mut backlog = self.backlog.lock().unwrap_or_else(|p| p.into_inner());
        backlog.clear();
        self.ring.clear();
        self.ducked.store(false, Ordering::Relaxed);
        self.fresh.store(true, Ordering::Relaxed);
        self.level.store(0f32.to_bits(), Ordering::Relaxed);
    }

    /// Samples still waiting (ring and backlog); tops the ring up from the backlog.
    pub fn queued(&self) -> usize {
        let mut backlog = self.backlog.lock().unwrap_or_else(|p| p.into_inner());
        Self::flush(&self.ring, &mut backlog);
        self.ring.len() + backlog.len()
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn played(&self) -> usize {
        self.played.load(Ordering::Relaxed)
    }

    /// The output device reported a fatal error.
    pub fn has_failed(&self) -> bool {
        self.fault.failed()
    }

    pub fn failure(&self) -> String {
        self.fault.message()
    }
}

/// A continuously running output stream fed from a queue: the right shape
/// for streamed model audio and for chaining synthesized sentences.
pub struct StreamingPlayer {
    _stream: Stream,
    pub queue: Arc<StreamQueue>,
    pub sample_rate: u32,
    pub device_name: String,
    /// The configured speaker this one stands in for (it is not connected).
    pub missing: Option<String>,
    /// One resampler per stream: chunk boundaries keep their phase (a fresh
    /// resampler per chunk clicked at every boundary).
    resampler: Mutex<Option<(u32, crate::dsp::LinearResampler)>>,
}

impl StreamingPlayer {
    /// Queue mono samples recorded at `rate`; they are resampled to the device rate.
    pub fn push(&self, samples: &[f32], rate: u32) {
        if rate == self.sample_rate || rate == 0 {
            self.queue.push(samples);
            return;
        }
        let out = match self.resampler.lock() {
            Ok(mut slot) => {
                if slot.as_ref().is_none_or(|(r, _)| *r != rate) {
                    *slot = Some((rate, crate::dsp::LinearResampler::new(rate, self.sample_rate)));
                }
                slot.as_mut().map(|(_, rs)| rs.process(samples)).unwrap_or_default()
            }
            Err(_) => crate::dsp::LinearResampler::new(rate, self.sample_rate).process(samples),
        };
        self.queue.push(&out);
    }

    /// Play quieter (someone is talking over KRATOS) or at full level again.
    pub fn duck(&self, on: bool) {
        self.queue.duck(on);
    }

    /// Close a stream whose device went away and return what it did not play
    /// yet, with its rate, for the stream that replaces it.
    pub fn into_unplayed(self) -> (Vec<f32>, u32) {
        let (queue, rate) = (self.queue.clone(), self.sample_rate);
        // joins the device thread: nobody else reads the ring from here on
        drop(self);
        (queue.drain_all(), rate)
    }

    /// Drop queued audio; the next push starts a new stream.
    pub fn clear(&self) {
        self.queue.clear();
        if let Ok(mut slot) = self.resampler.lock() {
            *slot = None;
        }
    }

    pub fn is_idle(&self) -> bool {
        self.queue.queued() == 0
    }

    /// Samples still waiting to reach the device.
    pub fn queued(&self) -> usize {
        self.queue.queued()
    }

    /// RMS of the most recent device callback (0..1, linear).
    pub fn level(&self) -> f32 {
        self.queue.level()
    }

    /// Samples written to the device since the player opened.
    pub fn played(&self) -> usize {
        self.queue.played()
    }

    /// Copy the newest samples the device played (at the device rate,
    /// oldest first) into `out`; returns the running total of played samples.
    pub fn recent(&self, out: &mut [f32]) -> usize {
        self.queue.tap.latest(out)
    }

    pub fn has_failed(&self) -> bool {
        self.queue.has_failed()
    }

    pub fn failure(&self) -> String {
        self.queue.failure()
    }
}

fn run_streaming<T>(device: &cpal::Device, config: StreamConfig, queue: Arc<StreamQueue>, label: &str) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let err_label = label.to_string();
    let err_queue = queue.clone();
    let mut jitter = JitterBuffer::new(config.sample_rate as usize);
    queue.target.store(jitter.ms(JitterBuffer::MIN_MS), Ordering::Relaxed);
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &_| {
                let mut sum = 0.0f32;
                let mut n = 0usize;
                let mut tap_at = queue.tap.cursor();
                // Realtime thread: wait-free ring reads only (no lock, no allocation).
                let frames = data.len() / channels;
                let play = jitter.admit(queue.ring.len(), frames, &queue);
                let gain = if queue.ducked.load(Ordering::Relaxed) { DUCK_GAIN } else { 1.0 };
                let mut dried = false;
                for frame in data.chunks_mut(channels) {
                    let next = if play { queue.ring.pop() } else { None };
                    if play && next.is_none() {
                        dried = true;
                    }
                    let v = soft_clip(next.unwrap_or(0.0)) * gain;
                    sum += v * v;
                    n += 1;
                    queue.tap.put(tap_at, v);
                    tap_at = tap_at.wrapping_add(1);
                    let out: T = T::from_sample(v);
                    for s in frame.iter_mut() {
                        *s = out;
                    }
                }
                if dried {
                    jitter.ran_dry();
                }
                queue.tap.commit(tap_at);
                let rms = if n > 0 { (sum / n as f32).sqrt() } else { 0.0 };
                queue.level.store(rms.to_bits(), Ordering::Relaxed);
                queue.played.fetch_add(n, Ordering::Relaxed);
            },
            move |err| err_queue.fault.report(&err_label, &err),
            None,
        )
        .map_err(|e| format!("cannot open output stream: {e}"))?;
    stream.play().map_err(|e| format!("cannot start output stream: {e}"))?;
    Ok(stream)
}

/// Open a streaming player on the default (or named) output device.
pub fn start_streaming_player(device_name: Option<&str>) -> Result<StreamingPlayer, String> {
    open_player(device_name, true)
}

/// [`start_streaming_player`]; unless `strict`, a configured speaker that is
/// not connected is replaced by the default one (see [`StreamingPlayer::missing`]).
pub fn open_player(device_name: Option<&str>, strict: bool) -> Result<StreamingPlayer, String> {
    let (device, name, missing) = target_device(false, device_name, strict)?;
    let supported = device.default_output_config().map_err(|e| format!("speaker \"{name}\" has no usable output config: {e}"))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let rate = config.sample_rate;
    let queue = Arc::new(StreamQueue::new());
    let stream = match format {
        SampleFormat::I16 => run_streaming::<i16>(&device, config, queue.clone(), &name)?,
        SampleFormat::I32 => run_streaming::<i32>(&device, config, queue.clone(), &name)?,
        SampleFormat::U16 => run_streaming::<u16>(&device, config, queue.clone(), &name)?,
        SampleFormat::F32 => run_streaming::<f32>(&device, config, queue.clone(), &name)?,
        SampleFormat::F64 => run_streaming::<f64>(&device, config, queue.clone(), &name)?,
        other => return Err(format!("unsupported output sample format: {other}")),
    };
    Ok(StreamingPlayer { _stream: stream, queue, sample_rate: rate, device_name: name, missing, resampler: Mutex::new(None) })
}

/// RMS level of a capture chunk mapped to a 0..1 meter value.
pub fn meter(samples: &[f32]) -> f32 {
    let db = crate::dsp::to_db(crate::dsp::rms(samples));
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

struct PlaybackState {
    /// Fixed before the stream starts: the callback reads it without a lock.
    samples: Box<[f32]>,
    position: AtomicUsize,
    finished: AtomicBool,
    fault: StreamFault,
}

/// Handle to a playback stream. `is_finished` becomes true once every sample
/// has been written to the device.
pub struct PlaybackHandle {
    _stream: Stream,
    state: Arc<PlaybackState>,
    pub sample_rate: u32,
    pub device_name: String,
}

impl PlaybackHandle {
    pub fn is_finished(&self) -> bool {
        self.state.finished.load(Ordering::Acquire)
    }

    /// The device failed during playback (the buffer did not finish).
    pub fn has_failed(&self) -> bool {
        self.state.fault.failed()
    }

    /// Block until playback completes or `timeout` elapses. Returns true when
    /// the whole buffer was played.
    pub fn wait(&self, timeout: std::time::Duration) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            if self.is_finished() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.is_finished()
    }
}

fn run_output<T>(device: &cpal::Device, config: StreamConfig, state: Arc<PlaybackState>, label: &str) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let err_label = label.to_string();
    let cb_state = state.clone();
    let err_state = state.clone();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &_| {
                let samples = &cb_state.samples;
                let total = samples.len();
                for frame in data.chunks_mut(channels) {
                    let pos = cb_state.position.fetch_add(1, Ordering::Relaxed);
                    let value = if pos < total { samples[pos] } else { 0.0 };
                    let out: T = T::from_sample(value);
                    for s in frame.iter_mut() {
                        *s = out;
                    }
                }
                if cb_state.position.load(Ordering::Relaxed) >= total {
                    cb_state.finished.store(true, Ordering::Release);
                }
            },
            move |err| {
                err_state.fault.report(&err_label, &err);
                // A dead device never drains: release anyone waiting on it.
                if err_state.fault.failed() {
                    err_state.finished.store(true, Ordering::Release);
                }
            },
            None,
        )
        .map_err(|e| format!("cannot open output stream: {e}"))?;
    stream.play().map_err(|e| format!("cannot start output stream: {e}"))?;
    Ok(stream)
}

fn build_output(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    state: Arc<PlaybackState>,
    label: &str,
) -> Result<Stream, String> {
    match format {
        SampleFormat::I8 => run_output::<i8>(device, config, state, label),
        SampleFormat::I16 => run_output::<i16>(device, config, state, label),
        SampleFormat::I32 => run_output::<i32>(device, config, state, label),
        SampleFormat::I64 => run_output::<i64>(device, config, state, label),
        SampleFormat::U8 => run_output::<u8>(device, config, state, label),
        SampleFormat::U16 => run_output::<u16>(device, config, state, label),
        SampleFormat::U32 => run_output::<u32>(device, config, state, label),
        SampleFormat::U64 => run_output::<u64>(device, config, state, label),
        SampleFormat::F32 => run_output::<f32>(device, config, state, label),
        SampleFormat::F64 => run_output::<f64>(device, config, state, label),
        other => Err(format!("unsupported output sample format: {other}")),
    }
}

/// Play mono samples at `rate` on the default output device (or the first
/// device whose name contains `device_name`). Samples are resampled to the
/// device rate before playback starts.
pub fn play_samples(samples: &[f32], rate: u32, device_name: Option<&str>) -> Result<PlaybackHandle, String> {
    if samples.is_empty() {
        return Err("nothing to play".into());
    }
    let (device, name, _) = target_device(false, device_name, true)?;
    let supported = device.default_output_config().map_err(|e| format!("speaker \"{name}\" has no usable output config: {e}"))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let device_rate = config.sample_rate;
    let ready = if device_rate == rate || rate == 0 {
        samples.to_vec()
    } else {
        let mut rs = crate::dsp::LinearResampler::new(rate, device_rate);
        rs.process(samples)
    };
    let state = Arc::new(PlaybackState {
        samples: ready.into_boxed_slice(),
        position: AtomicUsize::new(0),
        finished: AtomicBool::new(false),
        fault: StreamFault::default(),
    });
    let stream = build_output(&device, config, format, state.clone(), &name)?;
    Ok(PlaybackHandle { _stream: stream, state, sample_rate: device_rate, device_name: name })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerating_devices_never_panics_without_hardware() {
        // CI machines and the build sandbox have no audio devices; the calls
        // must still return cleanly.
        let _ = list_input_devices();
        let _ = list_output_devices();
    }

    #[test]
    fn empty_playback_is_rejected() {
        assert!(play_samples(&[], 16_000, None).is_err());
    }

    #[test]
    fn jitter_buffer_waits_for_depth_and_grows_after_underruns() {
        let q = StreamQueue::new();
        let mut j = JitterBuffer::new(48_000);
        q.target.store(j.ms(JitterBuffer::MIN_MS), Ordering::Relaxed);
        assert_eq!(q.target.load(Ordering::Relaxed), 2_880, "60 ms at 48 kHz");
        // a first 20 ms chunk waits for depth …
        assert!(!j.admit(960, 480, &q));
        // … and plays once 60 ms are queued
        assert!(j.admit(2_880, 480, &q));
        // a short tail plays after waiting the target out
        let mut j2 = JitterBuffer::new(48_000);
        let mut played = false;
        for _ in 0..8 {
            played |= j2.admit(480, 480, &q);
        }
        assert!(played, "a tail shorter than the buffer still plays");
        // running dry and resuming quickly is an underrun: the buffer deepens
        j.ran_dry();
        assert!(!j.admit(0, 480, &q));
        assert!(j.admit(4_000, 480, &q));
        assert_eq!(q.underruns(), 1);
        assert_eq!(q.target.load(Ordering::Relaxed), 2_880 + 960);
        // a new stream after a long pause relaxes it again
        j.ran_dry();
        for _ in 0..40 {
            assert!(!j.admit(0, 480, &q));
        }
        assert!(j.admit(10_000, 480, &q));
        assert_eq!(q.target.load(Ordering::Relaxed), 2_880);
        // clear() marks a fresh stream: no underrun is counted
        j.ran_dry();
        q.clear();
        assert!(j.admit(10_000, 480, &q));
        assert_eq!(q.underruns(), 1);
    }

    #[test]
    fn stream_queue_push_clear_and_meter() {
        let q = StreamQueue::new();
        q.push(&[0.1, 0.2, 0.3]);
        assert_eq!(q.queued(), 3);
        q.clear();
        assert_eq!(q.queued(), 0);
        // more than the ring holds: the rest waits in the backlog, in order
        let long: Vec<f32> = (0..PLAYBACK_RING + 1_000).map(|i| (i % 1_000) as f32 / 1_000.0).collect();
        q.push(&long);
        assert_eq!(q.queued(), long.len());
        let mut head = vec![0.0f32; PLAYBACK_RING];
        assert_eq!(q.ring.pop_into(&mut head), PLAYBACK_RING, "the device side sees a full ring");
        assert_eq!(q.queued(), 1_000, "the poll moves the backlog in");
        assert_eq!(q.ring.pop(), Some(long[PLAYBACK_RING]));
        q.clear();
        assert_eq!(q.queued(), 0, "a clear drops ring and backlog");
        assert_eq!(meter(&[0.0; 64]), 0.0);
        assert!(meter(&[0.5; 64]) > 0.8);
    }

    #[test]
    fn playback_tap_returns_the_newest_samples_oldest_first() {
        let tap = PlaybackTap::default();
        let mut out = vec![9.0f32; 8];
        assert_eq!(tap.latest(&mut out), 0);
        assert_eq!(out, vec![0.0; 8], "nothing played yet reads as silence");
        tap.record(&[1.0, 2.0, 3.0]);
        assert_eq!(tap.latest(&mut out), 3);
        assert_eq!(out, vec![0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        // Wrap the ring several times: only the newest window survives.
        let long: Vec<f32> = (0..(TAP_LEN * 2 + 5)).map(|i| i as f32).collect();
        tap.record(&long);
        let mut window = vec![0.0f32; 1024];
        let total = tap.latest(&mut window);
        assert_eq!(total, 3 + long.len());
        let newest = *long.last().unwrap();
        assert_eq!(window[1023], newest);
        assert_eq!(window[0], newest - 1023.0);
        assert!(window.windows(2).all(|w| w[1] - w[0] == 1.0));
        // Asking for more than the ring holds pads the excess with silence.
        let mut huge = vec![5.0f32; TAP_LEN + 10];
        tap.latest(&mut huge);
        assert!(huge[TAP_LEN..].iter().all(|v| *v == 0.0));
        assert_eq!(huge[TAP_LEN - 1], newest);
        let q = StreamQueue::new();
        q.tap().record(&[0.5; 4]);
        let mut four = [0.0f32; 4];
        assert_eq!(q.tap().latest(&mut four), 4);
        assert_eq!(four, [0.5; 4]);
    }

    #[test]
    fn stream_faults_ignore_benign_notifications() {
        assert!(!StreamFault::is_fatal(cpal::ErrorKind::Xrun));
        assert!(!StreamFault::is_fatal(cpal::ErrorKind::DeviceChanged));
        assert!(!StreamFault::is_fatal(cpal::ErrorKind::RealtimeDenied));
        assert!(StreamFault::is_fatal(cpal::ErrorKind::DeviceNotAvailable));
        assert!(StreamFault::is_fatal(cpal::ErrorKind::StreamInvalidated));
        let fault = StreamFault::default();
        fault.report("speaker", &cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(!fault.failed());
        fault.report("speaker", &cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(fault.failed());
        assert!(fault.message().starts_with("speaker:"));
        let q = StreamQueue::new();
        assert!(!q.has_failed());
        assert!(q.failure().is_empty());
    }

    #[test]
    fn a_missing_configured_device_gives_way_to_the_default() {
        let names = vec!["Headset (USB)".to_string(), "Headset".to_string(), "Laptop".to_string()];
        assert_eq!(choose_device(&names, None, false), Ok(Choice::Default { missing: None }), "no name: the default, not today's endpoint");
        assert_eq!(choose_device(&names, Some("  "), true), Ok(Choice::Default { missing: None }));
        assert_eq!(choose_device(&names, Some("headset"), false), Ok(Choice::Listed(1)), "the exact name wins");
        assert_eq!(choose_device(&names, Some("usb"), false), Ok(Choice::Listed(0)));
        assert_eq!(choose_device(&names, Some("Buds"), false), Ok(Choice::Default { missing: Some("Buds".into()) }));
        assert!(choose_device(&names, Some("Buds"), true).unwrap_err().contains("not found"));
    }

    #[test]
    fn what_a_lost_speaker_did_not_play_is_kept_in_order() {
        let q = StreamQueue::new();
        let long: Vec<f32> = (0..PLAYBACK_RING + 500).map(|i| (i % 97) as f32).collect();
        q.push(&long);
        assert_eq!(q.drain_all(), long);
        assert_eq!(q.queued(), 0);
        q.duck(true);
        q.clear();
        assert!(!q.ducked.load(Ordering::Relaxed), "a new stream starts at full level");
    }

    #[test]
    fn unknown_device_is_reported() {
        match start_capture(Some("definitely-not-a-real-microphone-xyz")) {
            Ok(_) => panic!("a nonexistent microphone name should never open a stream"),
            Err(err) => assert!(err.contains("not found") || err.contains("no default"), "unexpected error: {err}"),
        }
    }

    #[test]
    fn soft_clip_is_transparent_then_saturates() {
        assert_eq!(super::soft_clip(0.5), 0.5);
        assert!(super::soft_clip(3.0) <= 1.0 && super::soft_clip(3.0) > 0.95);
        assert!(super::soft_clip(0.9) < 0.9 && super::soft_clip(0.9) > 0.85);
        assert!(super::soft_clip(-3.0) >= -1.0);
    }
}
