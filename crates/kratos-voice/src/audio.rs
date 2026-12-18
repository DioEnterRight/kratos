//! Native microphone capture and speaker playback through `cpal`.
//!
//! cpal talks WASAPI on Windows 11 and ALSA/Pulse on Linux, so this file is
//! the only place in the voice crate that touches audio hardware. All
//! processing (filters, VAD, resampling, WAV) stays in [`crate::dsp`].

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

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
    device
        .description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| device.to_string())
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

/// Handle to a live microphone stream. Dropping it stops capture.
pub struct CaptureHandle {
    _stream: Stream,
    pub sample_rate: u32,
    pub channels: u16,
    pub device_name: String,
    chunks: Receiver<CaptureChunk>,
    dropped_chunks: Arc<AtomicUsize>,
}

impl CaptureHandle {
    /// Non-blocking receive of the next mono chunk.
    pub fn try_next_chunk(&self) -> Option<CaptureChunk> {
        self.chunks.try_recv().ok()
    }

    /// Blocking receive, used by dedicated worker threads.
    pub fn recv_chunk(&self) -> Result<CaptureChunk, String> {
        self.chunks.recv().map_err(|_| "capture stream closed".to_string())
    }

    /// Number of chunks discarded because the consumer fell behind.
    pub fn dropped_chunks(&self) -> usize {
        self.dropped_chunks.load(Ordering::Relaxed)
    }
}

fn pick_device(
    devices: Vec<(cpal::Device, AudioDeviceInfo)>,
    wanted: Option<&str>,
    fallback: &str,
) -> Result<(cpal::Device, AudioDeviceInfo), String> {
    if let Some(name) = wanted.filter(|n| !n.trim().is_empty()) {
        let needle = name.to_ascii_lowercase();
        let hit = devices.into_iter().find(|(_, info)| info.name.to_ascii_lowercase().contains(&needle));
        return hit.ok_or_else(|| format!("audio device matching \"{name}\" was not found"));
    }
    devices.into_iter().find(|(_, info)| info.is_default).ok_or_else(|| format!("no default {fallback} device"))
}

fn run_input<T>(device: &cpal::Device, config: StreamConfig, tx: SyncSender<CaptureChunk>, dropped: Arc<AtomicUsize>, label: &str) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let rate = config.sample_rate;
    let err_label = label.to_string();
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _: &_| {
                let mut mono = Vec::with_capacity(data.len() / channels);
                for frame in data.chunks(channels) {
                    let mut acc = 0.0f32;
                    for s in frame {
                        acc += f32::from_sample(*s);
                    }
                    mono.push(acc / channels as f32);
                }
                // Never block the realtime callback: drop and count if the
                // consumer has fallen behind.
                if let Err(TrySendError::Full(_)) = tx.try_send((rate, mono)) {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |err| eprintln!("[kratos-voice] input stream error on {err_label}: {err}"),
            None,
        )
        .map_err(|e| format!("cannot open input stream: {e}"))?;
    stream.play().map_err(|e| format!("cannot start input stream: {e}"))?;
    Ok(stream)
}

/// Dispatch over the device's native sample format.
fn build_input(device: &cpal::Device, config: StreamConfig, format: SampleFormat, tx: SyncSender<CaptureChunk>, dropped: Arc<AtomicUsize>, label: &str) -> Result<Stream, String> {
    match format {
        SampleFormat::I8 => run_input::<i8>(device, config, tx, dropped, label),
        SampleFormat::I16 => run_input::<i16>(device, config, tx, dropped, label),
        SampleFormat::I32 => run_input::<i32>(device, config, tx, dropped, label),
        SampleFormat::I64 => run_input::<i64>(device, config, tx, dropped, label),
        SampleFormat::U8 => run_input::<u8>(device, config, tx, dropped, label),
        SampleFormat::U16 => run_input::<u16>(device, config, tx, dropped, label),
        SampleFormat::U32 => run_input::<u32>(device, config, tx, dropped, label),
        SampleFormat::U64 => run_input::<u64>(device, config, tx, dropped, label),
        SampleFormat::F32 => run_input::<f32>(device, config, tx, dropped, label),
        SampleFormat::F64 => run_input::<f64>(device, config, tx, dropped, label),
        other => Err(format!("unsupported input sample format: {other}")),
    }
}

/// Start capturing from the default microphone (or the first device whose name
/// contains `device_name`). The returned handle stops capture when dropped.
pub fn start_capture(device_name: Option<&str>) -> Result<CaptureHandle, String> {
    let candidates = input_devices()?;
    let (device, info) = pick_device(candidates, device_name, "input")?;
    let supported = device.default_input_config().map_err(|e| format!("microphone \"{}\" has no usable input config: {e}", info.name))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let (tx, rx) = sync_channel::<CaptureChunk>(32);
    let dropped = Arc::new(AtomicUsize::new(0));
    let stream = build_input(&device, config, format, tx, dropped.clone(), &info.name)?;
    Ok(CaptureHandle {
        _stream: stream,
        sample_rate: config.sample_rate,
        channels: config.channels,
        device_name: info.name,
        chunks: rx,
        dropped_chunks: dropped,
    })
}

struct PlaybackState {
    samples: Mutex<Vec<f32>>,
    position: AtomicUsize,
    finished: AtomicBool,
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
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &_| {
                let samples = match cb_state.samples.lock() {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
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
            move |err| eprintln!("[kratos-voice] output stream error on {err_label}: {err}"),
            None,
        )
        .map_err(|e| format!("cannot open output stream: {e}"))?;
    stream.play().map_err(|e| format!("cannot start output stream: {e}"))?;
    Ok(stream)
}

fn build_output(device: &cpal::Device, config: StreamConfig, format: SampleFormat, state: Arc<PlaybackState>, label: &str) -> Result<Stream, String> {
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
    let candidates = output_devices()?;
    let (device, info) = pick_device(candidates, device_name, "output")?;
    let supported = device.default_output_config().map_err(|e| format!("speaker \"{}\" has no usable output config: {e}", info.name))?;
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
        samples: Mutex::new(ready),
        position: AtomicUsize::new(0),
        finished: AtomicBool::new(false),
    });
    let stream = build_output(&device, config, format, state.clone(), &info.name)?;
    Ok(PlaybackHandle { _stream: stream, state, sample_rate: device_rate, device_name: info.name })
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
    fn unknown_device_is_reported() {
        match start_capture(Some("definitely-not-a-real-microphone-xyz")) {
            Ok(_) => panic!("a nonexistent microphone name should never open a stream"),
            Err(err) => assert!(err.contains("not found") || err.contains("no default"), "unexpected error: {err}"),
        }
    }
}
