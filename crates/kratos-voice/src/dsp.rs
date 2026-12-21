//! Pure-Rust speech DSP for the Kratos voice matrix.
//!
//! Everything here is deterministic and platform-neutral: biquad filters,
//! voice presets, noise gate, automatic gain control, voice activity
//! detection, a linear resampler and 16-bit PCM WAV encoding. The native
//! microphone / speaker plumbing lives in [`crate::audio`]; nothing in this
//! module touches a device.

use serde::{Deserialize, Serialize};

/// The sample rate the streaming voice models and wake-word path expect.
pub const STREAM_RATE: u32 = 16_000;
/// Sample rate used for spoken replies played back on the host.
pub const REPLY_RATE: u32 = 24_000;

/// A direct-form-II transposed biquad section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn from_coeffs(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        let inv = 1.0 / a0;
        Self { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv, z1: 0.0, z2: 0.0 }
    }

    /// Second-order high-pass section (Butterworth Q).
    pub fn high_pass(sample_rate: f32, cutoff_hz: f32) -> Self {
        let (w0, cos, sin) = prewarp(sample_rate, cutoff_hz);
        let alpha = sin / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let b0 = (1.0 + cos) / 2.0;
        let b1 = -(1.0 + cos);
        let b2 = (1.0 + cos) / 2.0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos;
        let a2 = 1.0 - alpha;
        let _ = w0;
        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    /// Second-order low-pass section (Butterworth Q).
    pub fn low_pass(sample_rate: f32, cutoff_hz: f32) -> Self {
        let (_, cos, sin) = prewarp(sample_rate, cutoff_hz);
        let alpha = sin / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let b0 = (1.0 - cos) / 2.0;
        let b1 = 1.0 - cos;
        let b2 = (1.0 - cos) / 2.0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos;
        let a2 = 1.0 - alpha;
        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    /// Peaking EQ section: boosts or cuts `gain_db` around `center_hz`.
    pub fn peaking(sample_rate: f32, center_hz: f32, gain_db: f32, q: f32) -> Self {
        let (_, cos, sin) = prewarp(sample_rate, center_hz);
        let a = 10f32.powf(gain_db / 40.0);
        let alpha = sin / (2.0 * q.max(0.1));
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos;
        let a2 = 1.0 - alpha / a;
        Self::from_coeffs(b0, b1, b2, a0, a1, a2)
    }

    /// Process one sample in place and return it.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

fn prewarp(sample_rate: f32, cutoff_hz: f32) -> (f32, f32, f32) {
    let nyquist = sample_rate * 0.5;
    let cutoff = cutoff_hz.clamp(10.0, nyquist * 0.98);
    let w0 = std::f32::consts::TAU * cutoff / sample_rate;
    (w0, w0.cos(), w0.sin())
}

/// Named voice presets from the HUD's "voice matrix".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoicePreset {
    /// Calm, clear JARVIS-class delivery: gentle high-pass, light presence lift.
    #[default]
    Executive,
    /// Tighter low end and firmer compression for noisy rooms.
    Tactical,
    /// Softer top end for long listening sessions.
    Warm,
    /// Unprocessed passthrough for diagnostics.
    Bypass,
}

impl VoicePreset {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "executive" | "default" | "jarvis" => Some(Self::Executive),
            "tactical" | "crisp" | "operator" => Some(Self::Tactical),
            "warm" | "studio" => Some(Self::Warm),
            "bypass" | "raw" | "off" => Some(Self::Bypass),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Executive => "executive",
            Self::Tactical => "tactical",
            Self::Warm => "warm",
            Self::Bypass => "bypass",
        }
    }
}

/// Chain of filters implementing one preset.
#[derive(Debug, Clone)]
pub struct VoiceEnhancer {
    preset: VoicePreset,
    high_pass: Biquad,
    low_pass: Biquad,
    presence: Biquad,
    agc_gain: f32,
    agc_target_rms: f32,
}

impl VoiceEnhancer {
    pub fn new(sample_rate: u32, preset: VoicePreset) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let (hp, lp, presence) = match preset {
            VoicePreset::Executive => (Biquad::high_pass(sr, 85.0), Biquad::low_pass(sr, 7_600.0), Biquad::peaking(sr, 3_000.0, 2.5, 0.9)),
            VoicePreset::Tactical => (Biquad::high_pass(sr, 110.0), Biquad::low_pass(sr, 8_000.0), Biquad::peaking(sr, 2_400.0, 4.0, 1.1)),
            VoicePreset::Warm => (Biquad::high_pass(sr, 75.0), Biquad::low_pass(sr, 5_200.0), Biquad::peaking(sr, 180.0, 1.5, 0.8)),
            VoicePreset::Bypass => (Biquad::high_pass(sr, 10.0), Biquad::low_pass(sr, sr * 0.49), Biquad::peaking(sr, 1_000.0, 0.0, 1.0)),
        };
        Self { preset, high_pass: hp, low_pass: lp, presence, agc_gain: 1.0, agc_target_rms: 0.09 }
    }

    pub fn preset(&self) -> VoicePreset {
        self.preset
    }

    /// Process one buffer in place, applying filters followed by slow AGC.
    pub fn process(&mut self, samples: &mut [f32]) {
        if self.preset == VoicePreset::Bypass {
            return;
        }
        for s in samples.iter_mut() {
            let y = self.low_pass.process(self.presence.process(self.high_pass.process(*s)));
            *s = y;
        }
        // AGC: measure RMS, move gain toward the target, clamp to +-18 dB.
        let rms = rms(samples) * self.agc_gain;
        if rms > 1e-4 {
            let desired = (self.agc_target_rms / rms).clamp(0.125, 8.0);
            // Smooth the gain so individual syllables do not pump.
            self.agc_gain += (desired - self.agc_gain) * 0.05;
        }
        for s in samples.iter_mut() {
            *s = soft_clip(*s * self.agc_gain);
        }
    }
}

/// The spatial J.A.R.V.I.S. treatment for synthesized speech: tonal shaping,
/// a short early-reflection "room", a slow chorus shimmer, a touch of
/// harmonic sheen and a soft compressor. `amount` (0..1) scales the wet paths.
#[derive(Debug, Clone)]
pub struct JarvisFx {
    sr: f32,
    amount: f32,
    high_pass: Biquad,
    presence: Biquad,
    warmth: Biquad,
    air: Biquad,
    delay: Vec<f32>,
    write: usize,
    lfo: f32,
    env: f32,
}

impl JarvisFx {
    pub fn new(sample_rate: u32, amount: f32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        Self {
            sr,
            amount: amount.clamp(0.0, 1.0),
            high_pass: Biquad::high_pass(sr, 95.0),
            presence: Biquad::peaking(sr, 3_200.0, 3.0, 0.9),
            warmth: Biquad::peaking(sr, 190.0, 1.8, 0.7),
            air: Biquad::low_pass(sr, (sr * 0.45).min(11_000.0)),
            delay: vec![0.0; (sr * 0.06) as usize + 2],
            write: 0,
            lfo: 0.0,
            env: 0.0,
        }
    }

    /// The treatment voiced for one of the HUD's voice-matrix presets:
    /// `executive` is the reference sound, `tactical` trades warmth for bite and
    /// a drier room, `warm` rounds off the top end for long sessions and
    /// `bypass` turns the effect off entirely.
    pub fn with_preset(sample_rate: u32, amount: f32, preset: VoicePreset) -> Self {
        let mut fx = Self::new(sample_rate, amount);
        let sr = fx.sr;
        match preset {
            VoicePreset::Executive => {}
            VoicePreset::Tactical => {
                fx.high_pass = Biquad::high_pass(sr, 125.0);
                fx.presence = Biquad::peaking(sr, 2_600.0, 4.5, 1.1);
                fx.warmth = Biquad::peaking(sr, 190.0, -1.0, 0.7);
                fx.amount = (fx.amount * 0.75).clamp(0.0, 1.0);
            }
            VoicePreset::Warm => {
                fx.presence = Biquad::peaking(sr, 3_000.0, 1.0, 0.9);
                fx.warmth = Biquad::peaking(sr, 165.0, 3.0, 0.7);
                fx.air = Biquad::low_pass(sr, (sr * 0.45).min(6_800.0));
            }
            VoicePreset::Bypass => fx.amount = 0.0,
        }
        fx
    }

    /// Effective wet amount (0 means the effect is a passthrough).
    pub fn amount(&self) -> f32 {
        self.amount
    }

    /// Samples of reverberant tail the effect keeps ringing after its input
    /// stops; feed this many zeros at the end of an utterance to flush it.
    pub fn tail_samples(&self) -> usize {
        if self.amount <= 0.0 {
            0
        } else {
            self.delay.len()
        }
    }

    pub fn reset(&mut self) {
        self.delay.iter_mut().for_each(|x| *x = 0.0);
        self.high_pass.reset();
        self.presence.reset();
        self.warmth.reset();
        self.air.reset();
        self.env = 0.0;
    }

    #[inline]
    fn tap(&self, delay_samples: f32) -> f32 {
        let len = self.delay.len();
        let pos = (self.write as f32 - delay_samples).rem_euclid(len as f32);
        let i = pos.floor() as usize % len;
        let j = (i + 1) % len;
        let frac = pos - pos.floor();
        self.delay[i] * (1.0 - frac) + self.delay[j] * frac
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        if self.amount <= 0.0 {
            return;
        }
        let a = self.amount;
        let ms = self.sr / 1000.0;
        let lfo_step = std::f32::consts::TAU * 0.33 / self.sr;
        for s in samples.iter_mut() {
            let dry = self.air.process(self.warmth.process(self.presence.process(self.high_pass.process(*s))));
            let len = self.delay.len();
            self.delay[self.write] = dry;
            // Early reflections: a small, hard-walled control room.
            let room = self.tap(11.0 * ms) * 0.22 + self.tap(17.0 * ms) * 0.15 + self.tap(23.0 * ms) * 0.10 + self.tap(37.0 * ms) * 0.06;
            // Chorus: a slowly modulated 8 ms delay for the synthetic shimmer.
            self.lfo = (self.lfo + lfo_step) % std::f32::consts::TAU;
            let chorus = self.tap((8.0 + 2.5 * self.lfo.sin()) * ms);
            // Harmonic sheen: gentle saturation of the dry signal.
            let sheen = (dry * 2.2).tanh() * 0.45 - dry * 0.45;
            let mut y = dry + a * (room * 0.9 + chorus * 0.22 + sheen * 0.35);
            // Soft compressor (~3:1 above -18 dBFS).
            let level = y.abs();
            self.env += (level - self.env) * if level > self.env { 0.02 } else { 0.0015 };
            let threshold = 0.125;
            if self.env > threshold {
                let over = self.env / threshold;
                y *= over.powf(-0.66) * 1.15;
            }
            *s = soft_clip(y);
            self.write = (self.write + 1) % len;
        }
    }
}

/// Split text into sentences for low-latency incremental synthesis.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        cur.push(ch);
        let end = matches!(ch, '.' | '!' | '?' | ';' | '\n') && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if end && cur.trim().len() > 1 {
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Break text longer than `max_chars` at word boundaries. A single word that
/// is longer than the limit stays whole.
pub fn wrap_words(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && char_len(&cur) + 1 + char_len(word) > max_chars {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Group text into synthesis chunks. The first chunk is the first sentence
/// (merged with the next ones only while it is shorter than a dozen
/// characters, capped at `first_max`) so the first word is heard quickly;
/// later sentences are merged up to `max_chars` to keep the request count low.
pub fn speech_chunks(text: &str, first_max: usize, max_chars: usize) -> Vec<String> {
    const MIN_FIRST: usize = 12;
    let max_chars = max_chars.max(16);
    let first_max = first_max.clamp(16, max_chars);
    // Pieces never exceed the first-chunk cap; merging below joins them back
    // up to `max_chars` for every later chunk.
    let mut pieces = Vec::new();
    for sentence in sentences(text) {
        pieces.extend(wrap_words(&sentence, first_max));
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for piece in pieces {
        let limit = if out.is_empty() { first_max } else { max_chars };
        if !cur.is_empty() && char_len(&cur) + 1 + char_len(&piece) > limit {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&piece);
        if out.is_empty() && char_len(&cur) >= MIN_FIRST {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Trim leading and trailing near-silence (below `threshold_db` dBFS) while
/// keeping `keep_ms` of padding on both sides so word edges are not clipped.
/// Returns an empty slice when nothing rises above the threshold.
pub fn trim_silence(samples: &[f32], rate: u32, threshold_db: f32, keep_ms: u32) -> &[f32] {
    let threshold = 10f32.powf(threshold_db / 20.0);
    let Some(first) = samples.iter().position(|s| s.abs() > threshold) else {
        return &[];
    };
    let last = samples.iter().rposition(|s| s.abs() > threshold).unwrap_or(first);
    let pad = (u64::from(rate) * u64::from(keep_ms) / 1000) as usize;
    let start = first.saturating_sub(pad);
    let end = last.saturating_add(1).saturating_add(pad).min(samples.len());
    &samples[start..end]
}

/// Anti-aliased sample-rate conversion for microphone audio: when reducing the
/// rate, two cascaded Butterworth low-pass sections at 45 % of the target rate
/// run before the interpolating resampler so sibilants above the new Nyquist
/// frequency do not fold back into the speech band.
#[derive(Debug, Clone)]
pub struct Downsampler {
    from: u32,
    to: u32,
    filters: Option<[Biquad; 2]>,
    resampler: LinearResampler,
}

impl Downsampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let from = from_rate.max(1);
        let to = to_rate.max(1);
        let filters = (from > to).then(|| {
            let cutoff = to as f32 * 0.45;
            [Biquad::low_pass(from as f32, cutoff), Biquad::low_pass(from as f32, cutoff)]
        });
        Self { from, to, filters, resampler: LinearResampler::new(from, to) }
    }

    pub fn from_rate(&self) -> u32 {
        self.from
    }

    pub fn to_rate(&self) -> u32 {
        self.to
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.from == self.to {
            return input.to_vec();
        }
        match self.filters.as_mut() {
            Some([a, b]) => {
                let filtered: Vec<f32> = input.iter().map(|&s| b.process(a.process(s))).collect();
                self.resampler.process(&filtered)
            }
            None => self.resampler.process(input),
        }
    }
}

/// Soft limiter that keeps output inside [-1, 1] without hard clipping edges.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if x > 1.0 {
        1.0 - 0.5 / x
    } else if x < -1.0 {
        -1.0 - 0.5 / x
    } else {
        x
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    (sum / samples.len() as f32).sqrt()
}

pub fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

/// Convert a linear amplitude to dBFS, clamped at -100 dB.
pub fn to_db(amplitude: f32) -> f32 {
    if amplitude <= 1e-5 {
        -100.0
    } else {
        (20.0 * amplitude.log10()).clamp(-100.0, 0.0)
    }
}

/// Events emitted by [`VoiceActivityDetector`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEvent {
    /// No speech; the detector is idle.
    Silence,
    /// Speech just started (first frame above the gate).
    SpeechStart,
    /// Speech continues.
    Speech,
    /// Speech stopped after the hangover window.
    SpeechEnd,
}

/// Zero-crossing rate of a frame (crossings per sample, 0..1).
pub fn zero_crossing_rate(samples: &[f32]) -> f32 {
    if samples.len() < 2 {
        return 0.0;
    }
    let crossings = samples.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count();
    crossings as f32 / (samples.len() - 1) as f32
}

/// High-frequency energy ratio `Σ(Δx)² / Σx²`: about 2 for white / fan noise,
/// well under 1 for voiced speech, whose energy sits below ~1 kHz. A cheap
/// stand-in for spectral flatness that needs no FFT.
pub fn hf_ratio(samples: &[f32]) -> f32 {
    let energy: f32 = samples.iter().map(|x| x * x).sum();
    if energy <= f32::EPSILON {
        return 0.0;
    }
    let diff: f32 = samples.windows(2).map(|w| (w[1] - w[0]) * (w[1] - w[0])).sum();
    diff / energy
}

/// Whether a loud frame looks like a voice rather than broadband noise (fans,
/// keyboard hiss, wind) or a DC/mains rumble: zero crossings in the speech band
/// and energy concentrated low.
pub fn speech_like(samples: &[f32]) -> bool {
    let zcr = zero_crossing_rate(samples);
    (0.008..=0.42).contains(&zcr) && hf_ratio(samples) < 1.1
}

/// Length of one VAD frame (the engine feeds 20 ms frames).
pub const VAD_FRAME_MS: u32 = 20;

/// Hangover frames for a patience (ms of pause that ends a sentence): the
/// local VAD closes the utterance exactly when the user has been quiet that
/// long, matching the Gemini Live end-of-speech silence.
pub fn hangover_for(patience_ms: u32) -> u32 {
    patience_ms.div_ceil(VAD_FRAME_MS).max(1)
}

/// Voice activity detector with an adaptive noise floor and a spectral gate:
/// a frame opens the gate only when it is louder than the floor by a margin
/// *and* [`speech_like`]; once open, energy alone keeps it open (fricatives),
/// and a hangover closes it after the speech stops.
#[derive(Debug, Clone)]
pub struct VoiceActivityDetector {
    /// dB above the raw frame level that counts as speech when the noise floor is unknown.
    pub start_db: f32,
    /// Margin above the tracked noise floor required to open the gate.
    pub floor_margin_db: f32,
    /// Number of silent frames tolerated before closing the gate.
    pub hangover_frames: u32,
    /// Number of loud frames needed to open the gate (debounce clicks).
    pub onset_frames: u32,
    /// Require [`speech_like`] frames to open (on by default).
    pub spectral_gate: bool,
    noise_floor_db: f32,
    loud_run: u32,
    quiet_run: u32,
    active: bool,
    initialized: bool,
}

impl Default for VoiceActivityDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceActivityDetector {
    pub fn new() -> Self {
        Self {
            start_db: -42.0,
            floor_margin_db: 9.0,
            hangover_frames: 18,
            onset_frames: 2,
            spectral_gate: true,
            noise_floor_db: -60.0,
            loud_run: 0,
            quiet_run: 0,
            active: false,
            initialized: false,
        }
    }

    /// Feed one frame; returns the transition that frame caused.
    pub fn push(&mut self, samples: &[f32]) -> VadEvent {
        let level = to_db(rms(samples));
        // Track the floor quickly when quiet, slowly when speech is present.
        if !self.initialized {
            self.noise_floor_db = level;
            self.initialized = true;
        } else if level < self.noise_floor_db {
            self.noise_floor_db += (level - self.noise_floor_db) * 0.25;
        } else {
            self.noise_floor_db += (level - self.noise_floor_db) * 0.004;
        }
        self.noise_floor_db = self.noise_floor_db.clamp(-90.0, -25.0);

        let threshold = self.start_db.max(self.noise_floor_db + self.floor_margin_db);
        let loud = level > threshold && (self.active || !self.spectral_gate || speech_like(samples));

        match (self.active, loud) {
            (false, true) => {
                self.loud_run += 1;
                self.quiet_run = 0;
                if self.loud_run >= self.onset_frames {
                    self.active = true;
                    self.loud_run = 0;
                    VadEvent::SpeechStart
                } else {
                    VadEvent::Silence
                }
            }
            (false, false) => {
                self.loud_run = 0;
                VadEvent::Silence
            }
            (true, true) => {
                self.quiet_run = 0;
                VadEvent::Speech
            }
            (true, false) => {
                self.quiet_run += 1;
                if self.quiet_run >= self.hangover_frames {
                    self.active = false;
                    self.quiet_run = 0;
                    VadEvent::SpeechEnd
                } else {
                    VadEvent::Speech
                }
            }
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn noise_floor_db(&self) -> f32 {
        self.noise_floor_db
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.loud_run = 0;
        self.quiet_run = 0;
    }
}

/// Linear-interpolation resampler that keeps its fractional position between
/// buffers so chunked streams do not click at the seams.
#[derive(Debug, Clone)]
pub struct LinearResampler {
    step: f64,
    pos: f64,
    last: f32,
    primed: bool,
}

impl LinearResampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let step = from_rate.max(1) as f64 / to_rate.max(1) as f64;
        Self { step, pos: 0.0, last: 0.0, primed: false }
    }

    /// Resample one buffer. `pos` indexes into a virtual stream that begins
    /// with the previous buffer's final sample.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        let first = if self.primed { self.last } else { input[0] };
        // Virtual buffer: [first] ++ input, indices 0..=input.len().
        let mut out = Vec::with_capacity(((input.len() as f64) / self.step).ceil() as usize + 1);
        while self.pos < input.len() as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = if i == 0 { first } else { input[i - 1] };
            let b = input[i.min(input.len() - 1)];
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        self.last = *input.last().unwrap_or(&0.0);
        self.primed = true;
        out
    }
}

/// Convert floating point samples to little-endian PCM16.
pub fn f32_to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|&s| {
            let clamped = s.clamp(-1.0, 1.0);
            (clamped * if clamped < 0.0 { 32_768.0 } else { 32_767.0 }).round() as i16
        })
        .collect()
}

/// Convert PCM16 samples back to floats in [-1, 1].
pub fn pcm16_to_f32(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|&s| s as f32 / 32_768.0).collect()
}

/// Encode mono f32 samples as a 16-bit PCM WAV file.
pub fn encode_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data = f32_to_pcm16(samples);
    let data_bytes = (data.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for s in data {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Decode a 16-bit PCM mono/stereo WAV file into mono f32 samples.
pub fn decode_wav(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut channels = 1u16;
    let mut rate = 0u32;
    let mut bits = 0u16;
    let mut data: Option<&[u8]> = None;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(len).min(bytes.len());
        let body = &bytes[body_start..body_end];
        match id {
            b"fmt " if body.len() >= 16 => {
                channels = u16::from_le_bytes([body[2], body[3]]).max(1);
                rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
                bits = u16::from_le_bytes([body[14], body[15]]);
            }
            b"data" => data = Some(body),
            _ => {}
        }
        pos = body_end + (len & 1);
    }
    let body = data.ok_or_else(|| "WAV has no data chunk".to_string())?;
    if bits != 16 {
        return Err(format!("unsupported WAV bit depth: {bits}"));
    }
    let frames = body.len() / 2 / channels as usize;
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut acc = 0f32;
        for c in 0..channels as usize {
            let i = (f * channels as usize + c) * 2;
            acc += i16::from_le_bytes([body[i], body[i + 1]]) as f32 / 32_768.0;
        }
        out.push(acc / channels as f32);
    }
    Ok((out, rate))
}

/// Lower-case, strip punctuation and collapse whitespace for wake-word checks.
pub fn normalize_transcript(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

/// Detect the wake word and return the command that follows it, if any.
///
/// Accepts "kratos ...", "hey kratos ...", "ok kratos ..." and common
/// speech-to-text spellings such as "cratos".
pub fn extract_wake_command(transcript: &str, wake_words: &[String]) -> Option<String> {
    let norm = normalize_transcript(transcript);
    let mut words: Vec<String> = wake_words.iter().map(|w| normalize_transcript(w)).filter(|w| !w.is_empty()).collect();
    // Common speech-to-text spellings of the assistant name.
    for alias in ["kratos", "cratos"] {
        if !words.iter().any(|w| w == alias) {
            words.push(alias.to_string());
        }
    }
    let tokens: Vec<&str> = norm.split(' ').collect();
    for (i, tok) in tokens.iter().enumerate() {
        if words.iter().any(|w| w == tok) {
            let rest = tokens[i + 1..].join(" ");
            return Some(rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, seconds: f32, amp: f32) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n).map(|i| (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin() * amp).collect()
    }

    #[test]
    fn high_pass_attenuates_dc_and_rumble() {
        let mut hp = Biquad::high_pass(16_000.0, 100.0);
        let mut buf = vec![1.0f32; 4_000];
        for s in buf.iter_mut() {
            *s = hp.process(*s);
        }
        let tail = &buf[2_000..];
        assert!(rms(tail) < 0.02, "dc should be removed, rms={}", rms(tail));
    }

    #[test]
    fn low_pass_attenuates_high_frequencies() {
        let input = sine(9_000.0, 48_000, 0.1, 0.5);
        let mut lp = Biquad::low_pass(48_000.0, 2_000.0);
        let out: Vec<f32> = input.iter().map(|&s| lp.process(s)).collect();
        let tail = &out[2_000..];
        assert!(rms(tail) < 0.05, "9 kHz should be attenuated, rms={}", rms(tail));
    }

    #[test]
    fn peak_filter_boosts_center_frequency() {
        let rate = 48_000;
        let input = sine(3_000.0, rate, 0.25, 0.1);
        let mut pk = Biquad::peaking(rate as f32, 3_000.0, 6.0, 1.0);
        let out: Vec<f32> = input.iter().map(|&s| pk.process(s)).collect();
        // `to_db` clamps at 0 dB (level metering), so a boost is measured directly.
        let ratio = rms(&out[4_000..]) / rms(&input[4_000..]);
        let gain_db = 20.0 * ratio.log10();
        assert!((gain_db - 6.0).abs() < 1.2, "gain was {gain_db} dB");
    }

    #[test]
    fn enhancer_preserves_signal_and_stays_bounded() {
        let mut enh = VoiceEnhancer::new(16_000, VoicePreset::Executive);
        let mut buf = sine(440.0, 16_000, 0.25, 0.3);
        enh.process(&mut buf);
        assert!(peak(&buf) <= 1.0 + 1e-4);
        assert!(rms(&buf[2_000..]) > 0.02);
    }

    #[test]
    fn bypass_preset_is_untouched() {
        let mut enh = VoiceEnhancer::new(16_000, VoicePreset::Bypass);
        let orig = vec![0.1, -0.2, 0.3, 0.0];
        let mut buf = orig.clone();
        enh.process(&mut buf);
        assert_eq!(buf, orig);
    }

    #[test]
    fn presets_parse_aliases() {
        assert_eq!(VoicePreset::parse("JARVIS"), Some(VoicePreset::Executive));
        assert_eq!(VoicePreset::parse("operator"), Some(VoicePreset::Tactical));
        assert_eq!(VoicePreset::parse("nope"), None);
    }

    #[test]
    fn vad_opens_on_speech_and_closes_after_hangover() {
        let mut vad = VoiceActivityDetector::new();
        let silent = vec![0.0001f32; 320];
        for _ in 0..10 {
            assert_eq!(vad.push(&silent), VadEvent::Silence);
        }
        let loud = sine(300.0, 16_000, 0.02, 0.4);
        let _ = vad.push(&loud);
        assert_eq!(vad.push(&loud), VadEvent::SpeechStart);
        assert!(vad.is_active());
        assert_eq!(vad.push(&loud), VadEvent::Speech);
        let mut closed = false;
        for _ in 0..40 {
            if vad.push(&silent) == VadEvent::SpeechEnd {
                closed = true;
                break;
            }
        }
        assert!(closed, "vad never closed after hangover");
        assert!(!vad.is_active());
    }

    fn white_noise(n: usize, amp: f32, seed: &mut u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                (*seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    /// A speech-like burst: a 140 Hz voiced buzz with formant-ish harmonics.
    fn voiced(n: usize, amp: f32, phase: &mut f32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *phase += std::f32::consts::TAU * 140.0 / 16_000.0;
                let p = *phase;
                amp * (0.6 * p.sin() + 0.3 * (3.0 * p).sin() + 0.15 * (5.0 * p).sin() + 0.08 * (11.0 * p).sin())
            })
            .collect()
    }

    #[test]
    fn spectral_features_separate_voice_from_noise() {
        let mut seed = 0x1234_5678;
        let noise = white_noise(320, 0.2, &mut seed);
        let mut phase = 0.0;
        let voice = voiced(320, 0.3, &mut phase);
        assert!(hf_ratio(&noise) > 1.5, "white noise hf {}", hf_ratio(&noise));
        assert!(hf_ratio(&voice) < 0.5, "voiced hf {}", hf_ratio(&voice));
        assert!(speech_like(&voice));
        assert!(!speech_like(&noise));
        assert!(!speech_like(&vec![0.3f32; 320]), "DC is not speech");
        assert!(zero_crossing_rate(&noise) > 0.3);
    }

    #[test]
    fn vad_ignores_fan_noise_but_catches_speech_bursts() {
        let mut vad = VoiceActivityDetector::new();
        let mut seed = 0xBEEF_u32;
        // a fan starts suddenly, much louder than the quiet room the floor learned
        for _ in 0..20 {
            let _ = vad.push(&white_noise(320, 0.001, &mut seed));
        }
        for _ in 0..200 {
            assert_ne!(vad.push(&white_noise(320, 0.15, &mut seed)), VadEvent::SpeechStart, "fan noise opened the gate");
        }
        // speech over the fan opens it, the hangover closes it after the burst
        let mut phase = 0.0;
        let mut opened = false;
        for _ in 0..15 {
            let mut frame = voiced(320, 0.5, &mut phase);
            for (f, n) in frame.iter_mut().zip(white_noise(320, 0.05, &mut seed)) {
                *f += n;
            }
            opened |= vad.push(&frame) == VadEvent::SpeechStart;
        }
        assert!(opened, "speech burst did not open the gate");
        let mut closed = false;
        for _ in 0..60 {
            closed |= vad.push(&white_noise(320, 0.02, &mut seed)) == VadEvent::SpeechEnd;
        }
        assert!(closed, "gate stayed open after the speech ended");
    }

    #[test]
    fn vad_adapts_floor_to_constant_noise() {
        let mut vad = VoiceActivityDetector::new();
        let noise: Vec<f32> = (0..320).map(|i| if i % 2 == 0 { 0.02 } else { -0.02 }).collect();
        for _ in 0..400 {
            let _ = vad.push(&noise);
        }
        assert!(vad.noise_floor_db() > -45.0, "floor was {}", vad.noise_floor_db());
        assert!(!vad.is_active(), "steady noise must not trigger speech");
    }

    #[test]
    fn resampler_halves_sample_count() {
        let mut rs = LinearResampler::new(48_000, 16_000);
        let input = sine(1_000.0, 48_000, 0.01, 0.5);
        let out = rs.process(&input);
        assert!((out.len() as i64 - 160).abs() <= 2, "len={}", out.len());
        // Chunked processing should produce the same total count.
        let mut rs2 = LinearResampler::new(48_000, 16_000);
        let mut total = 0;
        for chunk in input.chunks(97) {
            total += rs2.process(chunk).len();
        }
        assert!((total as i64 - 160).abs() <= 2, "chunked total={total}");
    }

    #[test]
    fn wav_roundtrip_is_lossless_within_quantization() {
        let samples = sine(440.0, 16_000, 0.05, 0.5);
        let wav = encode_wav(&samples, 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        let (decoded, rate) = decode_wav(&wav).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(decoded.len(), samples.len());
        let max_err = decoded.iter().zip(&samples).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_err < 1e-3, "max quantization error {max_err}");
    }

    #[test]
    fn decode_wav_rejects_garbage() {
        assert!(decode_wav(b"not a wav").is_err());
    }

    #[test]
    fn wake_word_extracts_command() {
        let wake = vec!["kratos".to_string(), "hey kratos".to_string()];
        assert_eq!(extract_wake_command("Kratos, open the terminal.", &wake).as_deref(), Some("open the terminal"));
        assert_eq!(extract_wake_command("hey cratos what's the weather", &wake).as_deref(), Some("what s the weather"));
        assert_eq!(extract_wake_command("nothing here", &wake), None);
    }

    #[test]
    fn jarvis_fx_is_bounded_and_adds_a_tail() {
        let mut fx = JarvisFx::new(24_000, 0.8);
        let mut buf = vec![0.0f32; 4_800];
        for s in buf.iter_mut().take(240) {
            *s = 0.8;
        }
        fx.process(&mut buf);
        assert!(peak(&buf) <= 1.0 + 1e-4);
        // Reflections keep energy after the impulse ends.
        assert!(rms(&buf[300..1_200]) > 1e-3, "no reflection tail");
        let mut off = JarvisFx::new(24_000, 0.0);
        let mut same = vec![0.3f32; 16];
        off.process(&mut same);
        assert_eq!(same, vec![0.3f32; 16]);
    }

    #[test]
    fn sentences_split_for_streaming_speech() {
        assert_eq!(sentences("Systems online. All green! Ready?"), vec!["Systems online.", "All green!", "Ready?"]);
        assert_eq!(sentences("Version 1.5 is live"), vec!["Version 1.5 is live"]);
        assert!(sentences("   ").is_empty());
    }

    #[test]
    fn jarvis_presets_shape_the_effect() {
        let impulse = |fx: &mut JarvisFx| {
            let mut buf = vec![0.0f32; 4_800];
            buf[0] = 0.9;
            fx.process(&mut buf);
            buf
        };
        let mut bypass = JarvisFx::with_preset(24_000, 0.7, VoicePreset::Bypass);
        assert_eq!(bypass.amount(), 0.0);
        assert_eq!(bypass.tail_samples(), 0);
        let mut raw = vec![0.25f32; 32];
        bypass.process(&mut raw);
        assert_eq!(raw, vec![0.25f32; 32]);

        let mut exec = JarvisFx::with_preset(24_000, 0.7, VoicePreset::Executive);
        let mut tactical = JarvisFx::with_preset(24_000, 0.7, VoicePreset::Tactical);
        let mut warm = JarvisFx::with_preset(24_000, 0.7, VoicePreset::Warm);
        assert!(tactical.amount() < exec.amount(), "tactical runs a drier room");
        assert!(exec.tail_samples() > 24_000 / 100, "the room rings for tens of milliseconds");
        let e = impulse(&mut exec);
        let t = impulse(&mut tactical);
        let w = impulse(&mut warm);
        for buf in [&e, &t, &w] {
            assert!(peak(buf) <= 1.0 + 1e-4);
            assert!(rms(&buf[200..1_200]) > 1e-4, "every voiced preset keeps a reflection tail");
        }
        assert_ne!(e, t);
        assert_ne!(e, w);
    }

    #[test]
    fn wrap_and_chunk_text_for_synthesis() {
        assert_eq!(wrap_words("alpha beta gamma delta", 11), vec!["alpha beta", "gamma delta"]);
        assert_eq!(wrap_words("supercalifragilistic word", 5), vec!["supercalifragilistic", "word"]);
        assert!(wrap_words("   ", 10).is_empty());

        assert_eq!(speech_chunks("Systems online. All green! Ready?", 160, 400), vec!["Systems online.", "All green! Ready?"]);
        // A tiny opener is merged so the first request is still a real phrase.
        assert_eq!(
            speech_chunks("Hi. Good evening, sir. Your schedule is clear.", 160, 400),
            vec!["Hi. Good evening, sir.", "Your schedule is clear."]
        );
        // Long sentences are wrapped and later chunks respect the cap.
        let long = "word ".repeat(120);
        let chunks = speech_chunks(&long, 60, 100);
        assert!(chunks.len() >= 6);
        assert!(chunks.iter().all(|c| c.chars().count() <= 100), "{chunks:?}");
        assert!(chunks[0].chars().count() <= 60);
        assert!(speech_chunks("", 160, 400).is_empty());
    }

    #[test]
    fn trim_silence_keeps_padding() {
        let rate = 16_000;
        let mut buf = vec![0.0f32; 16_000];
        for s in buf.iter_mut().skip(8_000).take(1_600) {
            *s = 0.3;
        }
        let trimmed = trim_silence(&buf, rate, -50.0, 50);
        // 1 600 loud samples + 2 x 800 samples of padding.
        assert_eq!(trimmed.len(), 3_200);
        assert_eq!(trimmed[0], 0.0);
        assert!(trim_silence(&[0.0; 512], rate, -50.0, 50).is_empty());
        let edge = [0.5f32, 0.0, 0.0];
        assert_eq!(trim_silence(&edge, rate, -50.0, 0), &[0.5]);
    }

    #[test]
    fn downsampler_rejects_aliases_and_keeps_speech() {
        let mut keep = Downsampler::new(48_000, 16_000);
        assert_eq!((keep.from_rate(), keep.to_rate()), (48_000, 16_000));
        let speech = keep.process(&sine(1_000.0, 48_000, 0.2, 0.5));
        assert!((speech.len() as i64 - 3_200).abs() <= 2, "len={}", speech.len());
        assert!(rms(&speech[400..]) > 0.3, "1 kHz must pass, rms={}", rms(&speech[400..]));

        let mut alias = Downsampler::new(48_000, 16_000);
        let folded = alias.process(&sine(12_000.0, 48_000, 0.2, 0.5));
        assert!(rms(&folded[400..]) < 0.06, "12 kHz must not fold into the band, rms={}", rms(&folded[400..]));

        // The plain resampler would have aliased that tone at full strength.
        let mut naive = LinearResampler::new(48_000, 16_000);
        let raw = naive.process(&sine(12_000.0, 48_000, 0.2, 0.5));
        assert!(rms(&raw[400..]) > 0.15);

        let mut same = Downsampler::new(16_000, 16_000);
        assert_eq!(same.process(&[0.1, 0.2]), vec![0.1, 0.2]);
        let mut up = Downsampler::new(16_000, 48_000);
        assert!((up.process(&vec![0.0; 160]).len() as i64 - 480).abs() <= 2);
    }

    #[test]
    fn pcm_conversion_clamps() {
        let pcm = f32_to_pcm16(&[-2.0, 0.0, 2.0, 0.5]);
        assert_eq!(pcm, vec![-32768, 0, 32767, 16384]);
        let back = pcm16_to_f32(&pcm);
        assert!((back[3] - 0.5).abs() < 1e-4);
    }
}
