//! Voice lock: local, free speaker verification in pure Rust.
//!
//! Nothing here touches the network or downloads a model. The pipeline runs on
//! 16 kHz mono audio:
//!
//! * **Features** ([`FeatureExtractor`]): pre-emphasis (0.97), 25 ms Hann frames
//!   every 10 ms, a 512-point FFT (the crate's own radix-2 transform), a 40-band
//!   mel filterbank (60 Hz..7.6 kHz), log, DCT-II → 20 cepstra (c1..c20), ±2-frame
//!   deltas, online cepstral mean normalisation seeded with the enrollment mean,
//!   and energy-based frame selection (only voiced frames are scored).
//! * **Speaker model** ([`SpeakerModel`]): a diagonal-covariance GMM (16–32
//!   components, k-means++ initialisation, EM with a variance floor) trained on
//!   the owner's enrollment, scored against a compact background GMM built from
//!   the same features with widened variances (so the log-likelihood ratio
//!   measures how *tightly* a frame fits the owner). A second, independent check
//!   compares an utterance embedding (mean + std of the cepstra) with the
//!   owner's by cosine similarity; both scores are z-normalised and fused.
//! * **Calibration**: leave-one-phrase-out at enrollment — each phrase is scored
//!   in decision-length windows against a model trained on the others — gives
//!   the owner's score distribution; the thresholds for strict / normal /
//!   relaxed target ≈16 % / ≤5 % / ≈1 % false rejects.
//! * **Gate** ([`SpeakerGate`]): scores every 10 ms frame incrementally (a few
//!   microseconds each in release builds), decides as soon as ~0.6 s of voiced
//!   speech is in, keeps verifying over a sliding window and flips to
//!   [`Verdict::Reject`] mid-utterance if the score falls away. Clear rejects feed
//!   an in-memory impostor cohort that tightens the threshold and vetoes
//!   utterances closer to a known impostor than to the owner.
//!
//! Honest limits: this is classic MFCC-GMM verification, good at telling the
//! owner from other people in the room or on a video, not a defence against a
//! recording of the owner. Push-to-talk stays the bulletproof option.

// Fixed-size DSP and EM loops index several parallel arrays by dimension;
// index loops read clearer (and vectorize as well) as zipped iterators here.
#![allow(clippy::needless_range_loop)]

use crate::spectrum::Fft;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// Sample rate the whole pipeline runs at.
pub const RATE: u32 = 16_000;
/// Analysis frame: 25 ms.
pub const FRAME_LEN: usize = 400;
/// Hop: 10 ms.
pub const HOP: usize = 160;
const NFFT: usize = 512;
const N_BINS: usize = NFFT / 2 + 1;
const N_MELS: usize = 40;
/// Cepstra per frame (c1..c20; c0 is left out: it is loudness, not voice).
pub const N_CEPS: usize = 20;
/// Feature dimension: cepstra + deltas.
pub const DIM: usize = 2 * N_CEPS;
const PRE_EMPHASIS: f32 = 0.97;
const MEL_LOW_HZ: f32 = 60.0;
const MEL_HIGH_HZ: f32 = 7_600.0;
/// Mel band energies are floored this far (70 dB) below the loudest band.
const DYNAMIC_RANGE: f32 = 1e-7;
/// Weight (in frames) of the enrollment mean in the online CMN.
const CMN_PRIOR_FRAMES: f32 = 40.0;
/// Frames quieter than this never count as speech.
const VOICED_ABS_DB: f32 = -50.0;
/// A frame must also stand this far above the tracked noise floor.
const VOICED_OVER_FLOOR_DB: f32 = 10.0;

/// Voiced frames after which the gate decides (0.6 s of speech).
pub const DECIDE_VOICED: usize = 60;
/// The gate also decides once this many frames (1.0 s) have passed since the
/// first voiced one, given at least [`MIN_VOICED`] voiced frames.
pub const DECIDE_FRAMES: usize = 100;
/// Fewest voiced frames a verdict is ever based on.
pub const MIN_VOICED: usize = 25;
/// Sliding window for continued verification (1.5 s of voiced speech).
const WINDOW: usize = 150;
/// Continued verification re-checks every this many voiced frames …
const RECHECK_EVERY: usize = 10;
/// … once the window holds at least this many.
const RECHECK_MIN: usize = 100;
/// Mid-utterance the score may sag this far below the threshold before the uplink is cut.
const HYSTERESIS: f32 = 0.9;
/// Fusion weights (GMM ratio, embedding cosine).
const W_GMM: f32 = 0.75;
const W_COS: f32 = 0.25;
/// Background model: components and variance widening.
const UBM_COMPONENTS: usize = 4;
const UBM_WIDEN: f32 = 3.0;
/// Variance floor relative to the global per-dimension variance.
const VAR_FLOOR_RATIO: f32 = 0.05;
const KMEANS_ITERS: usize = 8;
const EM_ITERS: usize = 20;
/// Enrollment minimums.
pub const MIN_PHRASES: usize = 3;
pub const MIN_TRAIN_FRAMES: usize = 300;
/// Impostor cohort size kept in memory.
const COHORT_MAX: usize = 16;

const MAGIC: &[u8; 4] = b"KVPR";
/// Voiceprint file format version.
pub const FORMAT_VERSION: u16 = 1;

// ---------------------------------------------------------------------------
// Sensitivity
// ---------------------------------------------------------------------------

/// `[voice].voice_lock_sensitivity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sensitivity {
    /// Fewer impostors get through; the owner is asked to repeat more often (~16 %).
    Strict,
    /// ≤5 % false rejects for the owner at enrollment.
    #[default]
    Normal,
    /// ~1 % false rejects; easier for a similar voice to pass.
    Relaxed,
}

impl Sensitivity {
    pub const NAMES: [&'static str; 3] = ["strict", "normal", "relaxed"];

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "strict" => Some(Self::Strict),
            "normal" => Some(Self::Normal),
            "relaxed" => Some(Self::Relaxed),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        Self::NAMES[self.index()]
    }

    pub fn index(self) -> usize {
        match self {
            Self::Strict => 0,
            Self::Normal => 1,
            Self::Relaxed => 2,
        }
    }
}

// ---------------------------------------------------------------------------
// Features
// ---------------------------------------------------------------------------

/// One voiced frame: the normalised feature vector and the raw cepstra (for the embedding).
#[derive(Debug, Clone, Copy)]
pub struct FeatureFrame {
    pub vec: [f32; DIM],
    pub raw: [f32; N_CEPS],
}

#[derive(Debug, Clone, Copy)]
struct Static {
    ceps: [f32; N_CEPS],
    voiced: bool,
}

/// Triangular mel filters over the FFT bins.
#[derive(Debug, Clone)]
struct MelBank {
    /// `(first bin, weights)` per band.
    bands: Vec<(usize, Vec<f32>)>,
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10f32.powf(mel / 2595.0) - 1.0)
}

impl MelBank {
    fn new() -> Self {
        let lo = hz_to_mel(MEL_LOW_HZ);
        let hi = hz_to_mel(MEL_HIGH_HZ);
        let edges: Vec<f32> = (0..N_MELS + 2).map(|i| mel_to_hz(lo + (hi - lo) * i as f32 / (N_MELS + 1) as f32)).collect();
        let bin_hz = RATE as f32 / NFFT as f32;
        let bands = (0..N_MELS)
            .map(|m| {
                let (left, center, right) = (edges[m], edges[m + 1], edges[m + 2]);
                let first = (left / bin_hz).floor().max(0.0) as usize;
                let last = ((right / bin_hz).ceil() as usize).min(N_BINS - 1);
                let mut weights: Vec<f32> = (first..=last)
                    .map(|b| {
                        let f = b as f32 * bin_hz;
                        if f <= left || f >= right {
                            0.0
                        } else if f <= center {
                            (f - left) / (center - left)
                        } else {
                            (right - f) / (right - center)
                        }
                    })
                    .collect();
                // narrow low bands can fall between bins: give them the nearest bin
                if weights.iter().all(|w| *w <= 0.0) {
                    let nearest = ((center / bin_hz).round() as usize).clamp(first, last);
                    weights[nearest - first] = 1.0;
                }
                (first, weights)
            })
            .collect();
        Self { bands }
    }
}

/// Energy-based voiced-frame selection with a slowly rising noise floor.
#[derive(Debug, Clone, Copy)]
struct EnergyGate {
    floor_db: f32,
}

impl EnergyGate {
    /// The floor never falls below this: digital silence says nothing about the room.
    const LOWEST_DB: f32 = -75.0;

    fn new() -> Self {
        Self { floor_db: f32::NAN }
    }

    fn voiced(&mut self, db: f32) -> bool {
        if self.floor_db.is_nan() {
            // the stream starts at the level of the room; capped, so that a stream
            // that starts with speech is still voiced
            self.floor_db = db.clamp(Self::LOWEST_DB, VOICED_ABS_DB);
        }
        let voiced = db > VOICED_ABS_DB && db > self.floor_db + VOICED_OVER_FLOOR_DB;
        if db < self.floor_db {
            self.floor_db = 0.5 * (self.floor_db + db.max(Self::LOWEST_DB));
        } else {
            self.floor_db += (0.01 * (db - self.floor_db)).min(0.05);
        }
        voiced
    }
}

/// Streaming MFCC front end: push any number of 16 kHz samples, get voiced
/// feature frames back. No allocation after construction.
#[derive(Debug, Clone)]
pub struct FeatureExtractor {
    fft: Fft,
    window: Vec<f32>,
    mel: MelBank,
    dct: Vec<f32>,
    /// Pre-emphasised samples not yet consumed by a hop.
    samples: Vec<f32>,
    /// The same samples before pre-emphasis (loudness for voicing).
    raw: Vec<f32>,
    last_input: f32,
    re: Vec<f32>,
    im: Vec<f32>,
    power: Vec<f32>,
    energy: EnergyGate,
    /// Static cepstra of the last 5 frames (delta context).
    history: VecDeque<Static>,
    /// The left context of the stream start has been padded.
    primed: bool,
    cmn_prior: [f32; N_CEPS],
    cmn_sum: [f32; N_CEPS],
    cmn_count: f32,
    /// Frames analysed since the last reset.
    pub frames: usize,
}

impl FeatureExtractor {
    /// A front end whose CMN starts from `cmn_prior` (the enrollment mean; zeros when unknown).
    pub fn new(cmn_prior: [f32; N_CEPS]) -> Self {
        let window = (0..FRAME_LEN).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (FRAME_LEN - 1) as f32).cos()).collect();
        let mut dct = vec![0.0; N_CEPS * N_MELS];
        for k in 0..N_CEPS {
            for m in 0..N_MELS {
                dct[k * N_MELS + m] =
                    (std::f32::consts::PI * (k + 1) as f32 * (m as f32 + 0.5) / N_MELS as f32).cos() * (2.0 / N_MELS as f32).sqrt();
            }
        }
        Self {
            fft: Fft::new(NFFT),
            window,
            mel: MelBank::new(),
            dct,
            samples: Vec::with_capacity(FRAME_LEN + 4 * HOP),
            raw: Vec::with_capacity(FRAME_LEN + 4 * HOP),
            last_input: 0.0,
            re: vec![0.0; NFFT],
            im: vec![0.0; NFFT],
            power: vec![0.0; N_BINS],
            energy: EnergyGate::new(),
            history: VecDeque::with_capacity(5),
            primed: false,
            cmn_prior,
            cmn_sum: [0.0; N_CEPS],
            cmn_count: 0.0,
            frames: 0,
        }
    }

    /// Start a new stream (the CMN prior is kept).
    pub fn reset(&mut self) {
        self.samples.clear();
        self.raw.clear();
        self.last_input = 0.0;
        self.energy = EnergyGate::new();
        self.history.clear();
        self.primed = false;
        self.cmn_sum = [0.0; N_CEPS];
        self.cmn_count = 0.0;
        self.frames = 0;
    }

    /// Forget what a long stream taught the energy gate above `db`: a steady
    /// sound must not make the gate deaf to speech that is only a little louder.
    pub(crate) fn cap_noise_floor(&mut self, db: f32) {
        self.energy.floor_db = self.energy.floor_db.min(db);
    }

    /// Feed samples; `emit` gets every voiced frame whose delta context is complete.
    pub fn push(&mut self, input: &[f32], mut emit: impl FnMut(&FeatureFrame)) {
        for &x in input {
            let x = if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
            self.samples.push(x - PRE_EMPHASIS * self.last_input);
            self.raw.push(x);
            self.last_input = x;
            if self.samples.len() >= FRAME_LEN {
                let st = self.analyse();
                self.samples.drain(..HOP);
                self.raw.drain(..HOP);
                self.advance(st, &mut emit);
            }
        }
    }

    /// End of stream: emit the last two frames (their right context is the last frame repeated).
    pub fn flush(&mut self, mut emit: impl FnMut(&FeatureFrame)) {
        if let Some(last) = self.history.back().copied() {
            for _ in 0..2 {
                self.advance(Static { voiced: false, ..last }, &mut emit);
            }
        }
        self.history.clear();
        self.primed = false;
    }

    /// Static cepstra and voicing of the current 25 ms frame.
    fn analyse(&mut self) -> Static {
        self.frames += 1;
        let mut energy = 0.0f32;
        for i in 0..FRAME_LEN {
            let s = self.samples[i];
            energy += self.raw[i] * self.raw[i];
            self.re[i] = s * self.window[i];
            self.im[i] = 0.0;
        }
        for i in FRAME_LEN..NFFT {
            self.re[i] = 0.0;
            self.im[i] = 0.0;
        }
        // loudness before pre-emphasis: low-F1 vowels (/i/, /u/) lose most of their energy to it
        let db = 10.0 * (energy / FRAME_LEN as f32 + 1e-12).log10();
        let voiced = self.energy.voiced(db);
        self.fft.forward(&mut self.re, &mut self.im);
        for b in 0..N_BINS {
            self.power[b] = self.re[b] * self.re[b] + self.im[b] * self.im[b];
        }
        let mut logmel = [0.0f32; N_MELS];
        let mut loudest = 0.0f32;
        for (m, (first, weights)) in self.mel.bands.iter().enumerate() {
            let e: f32 = weights.iter().zip(&self.power[*first..]).map(|(w, p)| w * p).sum();
            logmel[m] = e;
            loudest = loudest.max(e);
        }
        // 70 dB of dynamic range: window side lobes and empty bands would
        // otherwise turn into large, random log values
        let floor = (loudest * DYNAMIC_RANGE).max(1e-10);
        for v in logmel.iter_mut() {
            *v = v.max(floor).ln();
        }
        let mut ceps = [0.0f32; N_CEPS];
        for (k, c) in ceps.iter_mut().enumerate() {
            let row = &self.dct[k * N_MELS..(k + 1) * N_MELS];
            *c = row.iter().zip(&logmel).map(|(a, b)| a * b).sum();
        }
        Static { ceps, voiced }
    }

    fn advance(&mut self, st: Static, emit: &mut impl FnMut(&FeatureFrame)) {
        if !self.primed {
            // pad the left context with the first frame (unvoiced copies are never emitted)
            self.history.push_back(Static { voiced: false, ..st });
            self.history.push_back(Static { voiced: false, ..st });
            self.primed = true;
        }
        self.history.push_back(st);
        if self.history.len() < 5 {
            return;
        }
        if self.history.len() > 5 {
            self.history.pop_front();
        }
        let center = self.history[2];
        if !center.voiced {
            return;
        }
        for k in 0..N_CEPS {
            self.cmn_sum[k] += center.ceps[k];
        }
        self.cmn_count += 1.0;
        let denom = CMN_PRIOR_FRAMES + self.cmn_count;
        let mut frame = FeatureFrame { vec: [0.0; DIM], raw: center.ceps };
        for k in 0..N_CEPS {
            let mean = (self.cmn_prior[k] * CMN_PRIOR_FRAMES + self.cmn_sum[k]) / denom;
            frame.vec[k] = center.ceps[k] - mean;
            let d = (self.history[3].ceps[k] - self.history[1].ceps[k]) + 2.0 * (self.history[4].ceps[k] - self.history[0].ceps[k]);
            frame.vec[N_CEPS + k] = d / 10.0;
        }
        emit(&frame);
    }
}

/// All voiced frames of one utterance (stream reset before, flushed after).
pub fn extract(samples: &[f32], cmn_prior: [f32; N_CEPS]) -> Vec<FeatureFrame> {
    let mut fx = FeatureExtractor::new(cmn_prior);
    let mut out = Vec::new();
    fx.push(samples, |f| out.push(*f));
    fx.flush(|f| out.push(*f));
    out
}

// ---------------------------------------------------------------------------
// GMM
// ---------------------------------------------------------------------------

/// Small deterministic PRNG (xorshift64*) for k-means++.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn next_f32(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
}

/// Diagonal-covariance Gaussian mixture over [`DIM`]-dimensional features.
#[derive(Debug, Clone, PartialEq)]
pub struct Gmm {
    weights: Vec<f32>,
    means: Vec<f32>,
    vars: Vec<f32>,
    inv_vars: Vec<f32>,
    /// `ln w − ½ Σ ln(2π σ²)` per component.
    log_consts: Vec<f32>,
}

fn sq_dist(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

impl Gmm {
    fn from_parts(weights: Vec<f32>, means: Vec<f32>, vars: Vec<f32>) -> Self {
        let mut g = Self { weights, means, vars, inv_vars: Vec::new(), log_consts: Vec::new() };
        g.refresh();
        g
    }

    fn refresh(&mut self) {
        let k = self.weights.len();
        self.inv_vars = self.vars.iter().map(|v| 1.0 / v.max(1e-6)).collect();
        self.log_consts = (0..k)
            .map(|c| {
                let log_det: f32 = self.vars[c * DIM..(c + 1) * DIM].iter().map(|v| (std::f32::consts::TAU * v.max(1e-6)).ln()).sum();
                self.weights[c].max(1e-12).ln() - 0.5 * log_det
            })
            .collect();
    }

    pub fn components(&self) -> usize {
        self.weights.len()
    }

    fn component_log(&self, c: usize, x: &[f32; DIM]) -> f32 {
        let mean = &self.means[c * DIM..(c + 1) * DIM];
        let inv = &self.inv_vars[c * DIM..(c + 1) * DIM];
        let mut q = 0.0f32;
        for d in 0..DIM {
            let diff = x[d] - mean[d];
            q += diff * diff * inv[d];
        }
        self.log_consts[c] - 0.5 * q
    }

    /// `ln p(x)`.
    pub fn log_likelihood(&self, x: &[f32; DIM]) -> f32 {
        let mut best = f32::NEG_INFINITY;
        let mut logs = [0.0f32; 32];
        let k = self.weights.len().min(32);
        for (c, slot) in logs.iter_mut().enumerate().take(k) {
            *slot = self.component_log(c, x);
            best = best.max(*slot);
        }
        if !best.is_finite() {
            return best;
        }
        let s: f32 = logs[..k].iter().map(|l| (l - best).exp()).sum();
        best + s.ln()
    }

    /// Mean `ln p(x)` over `data`.
    pub fn mean_log_likelihood(&self, data: &[[f32; DIM]]) -> f32 {
        if data.is_empty() {
            return f32::NEG_INFINITY;
        }
        (data.iter().map(|x| f64::from(self.log_likelihood(x))).sum::<f64>() / data.len() as f64) as f32
    }

    /// Train with k-means++ initialisation, Lloyd refinement and EM; `on_iter`
    /// sees the mean log-likelihood after every EM step.
    pub fn train(data: &[[f32; DIM]], k: usize, iters: usize, seed: u64, mut on_iter: impl FnMut(f32)) -> Option<Self> {
        let n = data.len();
        let k = k.clamp(1, 32).min(n.max(1));
        if n < 2 * k {
            return None;
        }
        // global statistics and the variance floor
        let mut gmean = [0.0f64; DIM];
        for x in data {
            for d in 0..DIM {
                gmean[d] += f64::from(x[d]);
            }
        }
        gmean.iter_mut().for_each(|m| *m /= n as f64);
        let mut gvar = [0.0f64; DIM];
        for x in data {
            for d in 0..DIM {
                let diff = f64::from(x[d]) - gmean[d];
                gvar[d] += diff * diff;
            }
        }
        let floor: Vec<f32> = gvar.iter().map(|v| ((v / n as f64) as f32 * VAR_FLOOR_RATIO).max(1e-4)).collect();
        let global_var: Vec<f32> = gvar.iter().map(|v| ((v / n as f64) as f32).max(1e-4)).collect();

        // k-means++ seeding
        let mut rng = Rng(seed ^ 0x9E37_79B9_7F4A_7C15 ^ (n as u64).wrapping_mul(0x1000_0001));
        let mut centers: Vec<[f32; DIM]> = Vec::with_capacity(k);
        centers.push(data[((rng.next_f32() * n as f32) as usize).min(n - 1)]);
        let mut d2: Vec<f32> = data.iter().map(|x| sq_dist(x, &centers[0])).collect();
        while centers.len() < k {
            let total: f32 = d2.iter().sum();
            let pick = if total > 0.0 {
                let mut target = rng.next_f32() * total;
                let mut idx = n - 1;
                for (i, d) in d2.iter().enumerate() {
                    target -= d;
                    if target <= 0.0 {
                        idx = i;
                        break;
                    }
                }
                idx
            } else {
                ((rng.next_f32() * n as f32) as usize).min(n - 1)
            };
            let c = data[pick];
            for (i, x) in data.iter().enumerate() {
                d2[i] = d2[i].min(sq_dist(x, &c));
            }
            centers.push(c);
        }
        // Lloyd iterations
        let mut assign = vec![0usize; n];
        for _ in 0..KMEANS_ITERS {
            for (i, x) in data.iter().enumerate() {
                let mut best = (f32::INFINITY, 0);
                for (c, center) in centers.iter().enumerate() {
                    let dist = sq_dist(x, center);
                    if dist < best.0 {
                        best = (dist, c);
                    }
                }
                assign[i] = best.1;
            }
            let mut sums = vec![[0.0f64; DIM]; k];
            let mut counts = vec![0usize; k];
            for (i, x) in data.iter().enumerate() {
                counts[assign[i]] += 1;
                for d in 0..DIM {
                    sums[assign[i]][d] += f64::from(x[d]);
                }
            }
            for c in 0..k {
                if counts[c] > 0 {
                    for d in 0..DIM {
                        centers[c][d] = (sums[c][d] / counts[c] as f64) as f32;
                    }
                }
            }
        }
        // initial mixture from the clusters
        let mut weights = vec![0.0f32; k];
        let mut means = vec![0.0f32; k * DIM];
        let mut vars = vec![0.0f32; k * DIM];
        let mut counts = vec![0usize; k];
        for (i, x) in data.iter().enumerate() {
            let c = assign[i];
            counts[c] += 1;
            for d in 0..DIM {
                let diff = x[d] - centers[c][d];
                vars[c * DIM + d] += diff * diff;
            }
        }
        for c in 0..k {
            weights[c] = (counts[c].max(1) as f32) / (n + k) as f32;
            for d in 0..DIM {
                means[c * DIM + d] = centers[c][d];
                vars[c * DIM + d] = if counts[c] > 1 { vars[c * DIM + d] / counts[c] as f32 } else { global_var[d] }.max(floor[d]);
            }
        }
        let wsum: f32 = weights.iter().sum();
        weights.iter_mut().for_each(|w| *w /= wsum);
        let mut gmm = Gmm::from_parts(weights, means, vars);

        // EM
        let mut resp = vec![0.0f32; k];
        for _ in 0..iters {
            let mut nk = vec![0.0f64; k];
            let mut sx = vec![0.0f64; k * DIM];
            let mut sxx = vec![0.0f64; k * DIM];
            for x in data {
                let mut best = f32::NEG_INFINITY;
                for (c, r) in resp.iter_mut().enumerate() {
                    *r = gmm.component_log(c, x);
                    best = best.max(*r);
                }
                let mut total = 0.0f32;
                for r in resp.iter_mut() {
                    *r = (*r - best).exp();
                    total += *r;
                }
                for (c, r) in resp.iter().enumerate() {
                    let g = f64::from(r / total);
                    if g < 1e-6 {
                        continue;
                    }
                    nk[c] += g;
                    for d in 0..DIM {
                        let v = f64::from(x[d]);
                        sx[c * DIM + d] += g * v;
                        sxx[c * DIM + d] += g * v * v;
                    }
                }
            }
            for c in 0..k {
                if nk[c] < 2.0 {
                    // starved component: keep its mean, reset its spread, give it a small weight
                    gmm.weights[c] = 1.0 / (n as f32);
                    for d in 0..DIM {
                        gmm.vars[c * DIM + d] = global_var[d];
                    }
                    continue;
                }
                gmm.weights[c] = (nk[c] / n as f64) as f32;
                for d in 0..DIM {
                    let mean = sx[c * DIM + d] / nk[c];
                    let var = (sxx[c * DIM + d] / nk[c] - mean * mean) as f32;
                    gmm.means[c * DIM + d] = mean as f32;
                    gmm.vars[c * DIM + d] = var.max(floor[d]);
                }
            }
            let wsum: f32 = gmm.weights.iter().sum();
            gmm.weights.iter_mut().for_each(|w| *w /= wsum);
            gmm.refresh();
            on_iter(gmm.mean_log_likelihood(data));
        }
        Some(gmm)
    }

    /// The same mixture with every variance multiplied by `factor`.
    fn widened(&self, factor: f32) -> Self {
        Gmm::from_parts(self.weights.clone(), self.means.clone(), self.vars.iter().map(|v| v * factor).collect())
    }
}

// ---------------------------------------------------------------------------
// Embedding
// ---------------------------------------------------------------------------

/// Running mean + std of raw cepstra.
#[derive(Debug, Clone, Copy)]
struct EmbedAcc {
    sum: [f32; N_CEPS],
    sumsq: [f32; N_CEPS],
    n: f32,
}

impl EmbedAcc {
    const fn new() -> Self {
        Self { sum: [0.0; N_CEPS], sumsq: [0.0; N_CEPS], n: 0.0 }
    }

    fn add(&mut self, raw: &[f32; N_CEPS], sign: f32) {
        for k in 0..N_CEPS {
            self.sum[k] += sign * raw[k];
            self.sumsq[k] += sign * raw[k] * raw[k];
        }
        self.n += sign;
    }

    fn embedding(&self) -> [f32; DIM] {
        let mut e = [0.0f32; DIM];
        let n = self.n.max(1.0);
        for k in 0..N_CEPS {
            let mean = self.sum[k] / n;
            e[k] = mean;
            e[N_CEPS + k] = 0.5 * (self.sumsq[k] / n - mean * mean).max(0.0).sqrt();
        }
        e
    }
}

fn cosine(a: &[f32; DIM], b: &[f32; DIM]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na <= 1e-9 || nb <= 1e-9 {
        0.0
    } else {
        dot / (na * nb)
    }
}

fn embedding_of(frames: &[FeatureFrame]) -> [f32; DIM] {
    let mut acc = EmbedAcc::new();
    for f in frames {
        acc.add(&f.raw, 1.0);
    }
    acc.embedding()
}

// ---------------------------------------------------------------------------
// Speaker model
// ---------------------------------------------------------------------------

/// Score normalisation and thresholds from leave-one-phrase-out calibration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calibration {
    pub gmm_mean: f32,
    pub gmm_std: f32,
    pub cos_mean: f32,
    pub cos_std: f32,
    /// Fused thresholds for strict, normal, relaxed.
    pub thresholds: [f32; 3],
    /// Held-out owner windows the calibration saw.
    pub windows: u32,
}

impl Calibration {
    fn fuse(&self, llr: f32, cos: f32) -> f32 {
        W_GMM * (llr - self.gmm_mean) / self.gmm_std + W_COS * (cos - self.cos_mean) / self.cos_std
    }

    pub fn threshold(&self, s: Sensitivity) -> f32 {
        self.thresholds[s.index()]
    }
}

/// The owner's voiceprint.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeakerModel {
    pub owner: Gmm,
    pub background: Gmm,
    pub cmn_prior: [f32; N_CEPS],
    pub embedding: [f32; DIM],
    pub calibration: Calibration,
    pub trained_frames: u32,
    /// Seconds since the Unix epoch when the model was trained.
    pub created_unix: u64,
}

/// Why enrollment training failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrainError {
    TooFewPhrases(usize),
    TooLittleSpeech(usize),
    Degenerate,
}

impl fmt::Display for TrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewPhrases(n) => write!(f, "need at least {MIN_PHRASES} recorded phrases, got {n}"),
            Self::TooLittleSpeech(n) => write!(f, "too little clear speech ({n} voiced frames, need {MIN_TRAIN_FRAMES})"),
            Self::Degenerate => write!(f, "the recordings are too uniform to model; record again in a normal voice"),
        }
    }
}

impl std::error::Error for TrainError {}

fn components_for(frames: usize) -> usize {
    (frames / 60).clamp(16, 32)
}

fn train_pair(frames: &[[f32; DIM]]) -> Option<(Gmm, Gmm)> {
    let owner = Gmm::train(frames, components_for(frames.len()), EM_ITERS, 0x5EED_0001, |_| {})?;
    let background = Gmm::train(frames, UBM_COMPONENTS, 8, 0x5EED_0002, |_| {})?.widened(UBM_WIDEN);
    Some((owner, background))
}

fn mean_llr(owner: &Gmm, background: &Gmm, frames: &[FeatureFrame]) -> f32 {
    if frames.is_empty() {
        return f32::NEG_INFINITY;
    }
    frames.iter().map(|f| owner.log_likelihood(&f.vec) - background.log_likelihood(&f.vec)).sum::<f32>() / frames.len() as f32
}

fn mean_std(values: &[f32]) -> (f32, f32) {
    let n = values.len().max(1) as f32;
    let mean = values.iter().sum::<f32>() / n;
    let var = values.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    (mean, var.sqrt())
}

fn quantile(sorted: &[f32], q: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let pos = (q * (sorted.len() - 1) as f32).clamp(0.0, (sorted.len() - 1) as f32);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f32)
}

impl SpeakerModel {
    /// Train from enrollment phrases (16 kHz mono). The audio is not kept.
    pub fn train(phrases: &[Vec<f32>]) -> Result<Self, TrainError> {
        if phrases.len() < MIN_PHRASES {
            return Err(TrainError::TooFewPhrases(phrases.len()));
        }
        // pass 1: the enrollment cepstral mean seeds the online CMN
        let raw: Vec<Vec<FeatureFrame>> = phrases.iter().map(|p| extract(p, [0.0; N_CEPS])).collect();
        let total: usize = raw.iter().map(Vec::len).sum();
        if total < MIN_TRAIN_FRAMES {
            return Err(TrainError::TooLittleSpeech(total));
        }
        let mut prior = [0.0f32; N_CEPS];
        for f in raw.iter().flatten() {
            for k in 0..N_CEPS {
                prior[k] += f.raw[k];
            }
        }
        prior.iter_mut().for_each(|p| *p /= total as f32);
        // pass 2: features exactly as the gate will see them
        let per_phrase: Vec<Vec<FeatureFrame>> = phrases.iter().map(|p| extract(p, prior)).collect();
        let usable: Vec<usize> = (0..per_phrase.len()).filter(|&i| per_phrase[i].len() >= MIN_VOICED).collect();
        if usable.len() < MIN_PHRASES {
            return Err(TrainError::TooFewPhrases(usable.len()));
        }

        // leave-one-phrase-out: owner scores in decision-length windows
        let mut llrs = Vec::new();
        let mut coss = Vec::new();
        for &held in &usable {
            let train: Vec<[f32; DIM]> = usable.iter().filter(|&&i| i != held).flat_map(|&i| per_phrase[i].iter().map(|f| f.vec)).collect();
            let train_raw: Vec<FeatureFrame> = usable.iter().filter(|&&i| i != held).flat_map(|&i| per_phrase[i].iter().copied()).collect();
            let Some((owner, background)) = train_pair(&train) else { continue };
            let emb = embedding_of(&train_raw);
            let test = &per_phrase[held];
            let win = DECIDE_VOICED.min(test.len());
            let mut start = 0;
            while start + win <= test.len() {
                let w = &test[start..start + win];
                llrs.push(mean_llr(&owner, &background, w));
                coss.push(cosine(&embedding_of(w), &emb));
                start += (DECIDE_VOICED / 3).max(1);
            }
        }
        if llrs.len() < 3 {
            return Err(TrainError::Degenerate);
        }
        let (gmm_mean, gmm_std) = mean_std(&llrs);
        let (cos_mean, cos_std) = mean_std(&coss);
        // floors keep a too-uniform enrollment from producing a hair trigger
        let gmm_std = gmm_std.max(0.25).max(0.08 * gmm_mean.abs());
        let cos_std = cos_std.max(0.02);
        let mut calibration = Calibration { gmm_mean, gmm_std, cos_mean, cos_std, thresholds: [0.0; 3], windows: llrs.len() as u32 };
        let mut fused: Vec<f32> = llrs.iter().zip(&coss).map(|(l, c)| calibration.fuse(*l, *c)).collect();
        fused.sort_by(f32::total_cmp);
        let (fmean, fstd) = mean_std(&fused);
        let fstd = fstd.max(0.3);
        let strict = (fmean - 1.0 * fstd).min(quantile(&fused, 0.16));
        let normal = (fmean - 1.645 * fstd).min(quantile(&fused, 0.05)).max(-4.0);
        let relaxed = (fmean - 2.33 * fstd).min(quantile(&fused, 0.01)).max(-5.0);
        calibration.thresholds = [strict.max(normal), normal, relaxed.min(normal)];

        // the final model sees every phrase
        let all: Vec<[f32; DIM]> = usable.iter().flat_map(|&i| per_phrase[i].iter().map(|f| f.vec)).collect();
        let all_raw: Vec<FeatureFrame> = usable.iter().flat_map(|&i| per_phrase[i].iter().copied()).collect();
        let (owner, background) = train_pair(&all).ok_or(TrainError::Degenerate)?;
        let created_unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        Ok(Self {
            owner,
            background,
            cmn_prior: prior,
            embedding: embedding_of(&all_raw),
            calibration,
            trained_frames: all.len() as u32,
            created_unix,
        })
    }

    /// Fused score of a whole utterance (offline; the gate does the same incrementally).
    pub fn score(&self, samples: &[f32]) -> Option<f32> {
        let frames = extract(samples, self.cmn_prior);
        (frames.len() >= MIN_VOICED).then(|| {
            self.calibration.fuse(mean_llr(&self.owner, &self.background, &frames), cosine(&embedding_of(&frames), &self.embedding))
        })
    }

    // ----- persistence -------------------------------------------------------

    /// Versioned little-endian binary.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer(Vec::with_capacity(64 * 1024));
        w.0.extend_from_slice(MAGIC);
        w.u16(FORMAT_VERSION);
        w.u16(DIM as u16);
        w.u16(N_CEPS as u16);
        w.u64(self.created_unix);
        w.u32(self.trained_frames);
        for g in [&self.owner, &self.background] {
            w.u16(g.components() as u16);
            w.floats(&g.weights);
            w.floats(&g.means);
            w.floats(&g.vars);
        }
        w.floats(&self.cmn_prior);
        w.floats(&self.embedding);
        let c = &self.calibration;
        w.floats(&[c.gmm_mean, c.gmm_std, c.cos_mean, c.cos_std]);
        w.floats(&c.thresholds);
        w.u32(c.windows);
        w.0
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { b: bytes, at: 0 };
        if r.take(4)? != MAGIC {
            return Err("not a KRATOS voiceprint".into());
        }
        let version = r.u16()?;
        if version != FORMAT_VERSION {
            return Err(format!("voiceprint format v{version} is not supported (expected v{FORMAT_VERSION}); re-enroll"));
        }
        if r.u16()? as usize != DIM || r.u16()? as usize != N_CEPS {
            return Err("voiceprint feature layout differs; re-enroll".into());
        }
        let created_unix = r.u64()?;
        let trained_frames = r.u32()?;
        let mut gmms = Vec::with_capacity(2);
        for _ in 0..2 {
            let k = r.u16()? as usize;
            if !(1..=32).contains(&k) {
                return Err(format!("voiceprint has {k} components"));
            }
            let weights = r.floats(k)?;
            let means = r.floats(k * DIM)?;
            let vars = r.floats(k * DIM)?;
            if vars.iter().any(|v| *v <= 0.0) || weights.iter().any(|w| *w < 0.0) {
                return Err("voiceprint is corrupt".into());
            }
            gmms.push(Gmm::from_parts(weights, means, vars));
        }
        let background = gmms.pop().ok_or("voiceprint is truncated")?;
        let owner = gmms.pop().ok_or("voiceprint is truncated")?;
        let mut cmn_prior = [0.0; N_CEPS];
        cmn_prior.copy_from_slice(&r.floats(N_CEPS)?);
        let mut embedding = [0.0; DIM];
        embedding.copy_from_slice(&r.floats(DIM)?);
        let c = r.floats(4)?;
        let t = r.floats(3)?;
        let windows = r.u32()?;
        if r.at != bytes.len() {
            return Err("voiceprint has trailing bytes".into());
        }
        if c[1] <= 0.0 || c[3] <= 0.0 {
            return Err("voiceprint calibration is corrupt".into());
        }
        Ok(Self {
            owner,
            background,
            cmn_prior,
            embedding,
            calibration: Calibration {
                gmm_mean: c[0],
                gmm_std: c[1],
                cos_mean: c[2],
                cos_std: c[3],
                thresholds: [t[0], t[1], t[2]],
                windows,
            },
            trained_frames,
            created_unix,
        })
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn floats(&mut self, v: &[f32]) {
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.b.len()).ok_or("voiceprint is truncated")?;
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn floats(&mut self, n: usize) -> Result<Vec<f32>, String> {
        let s = self.take(n.checked_mul(4).ok_or("voiceprint is corrupt")?)?;
        let v: Vec<f32> = s.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        if v.iter().any(|x| !x.is_finite()) {
            return Err("voiceprint holds non-finite numbers".into());
        }
        Ok(v)
    }
}

// ---------------------------------------------------------------------------
// Enrollment take quality
// ---------------------------------------------------------------------------

/// Verdict on one recorded enrollment phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeQuality {
    Good,
    TooQuiet,
    TooShort,
    Clipping,
}

impl TakeQuality {
    /// What the enrollment sheet tells the user.
    pub fn advice(self) -> &'static str {
        match self {
            Self::Good => "Got it.",
            Self::TooQuiet => "Too quiet — move closer to the mic and try again.",
            Self::TooShort => "Too short — say the whole sentence, then pause.",
            Self::Clipping => "Too loud (clipping) — move back a little and try again.",
        }
    }
}

/// Voiced frames a phrase needs (1.2 s of speech).
pub const TAKE_MIN_VOICED: usize = 120;

/// Check one phrase before it is used for training.
pub fn assess_take(samples: &[f32]) -> TakeQuality {
    if samples.is_empty() {
        return TakeQuality::TooQuiet;
    }
    let clipped = samples.iter().filter(|s| s.abs() >= 0.985).count();
    if clipped * 1000 > samples.len() * 2 {
        return TakeQuality::Clipping;
    }
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let mut loud = 0usize;
    let frame = (RATE as usize) / 100;
    for chunk in samples.chunks(frame) {
        let ms = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
        if 10.0 * (ms + 1e-12).log10() > -42.0 {
            loud += 1;
        }
    }
    if peak < 0.03 || loud < 20 {
        return TakeQuality::TooQuiet;
    }
    if extract(samples, [0.0; N_CEPS]).len() < TAKE_MIN_VOICED {
        return TakeQuality::TooShort;
    }
    TakeQuality::Good
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// Owner verdict for the utterance in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not enough speech yet: hold the audio.
    Pending,
    /// The owner: release the held audio and stream.
    Accept,
    /// Someone else (or the score fell away mid-utterance): drop it all.
    Reject,
}

/// Impostor cohort: embeddings and scores of clear rejects (this session only).
#[derive(Debug, Clone, Default)]
struct Cohort {
    embeddings: VecDeque<[f32; DIM]>,
    scores: VecDeque<f32>,
}

impl Cohort {
    fn record(&mut self, emb: [f32; DIM], score: f32) {
        if self.embeddings.len() >= COHORT_MAX {
            self.embeddings.pop_front();
            self.scores.pop_front();
        }
        self.embeddings.push_back(emb);
        self.scores.push_back(score);
    }

    /// Base threshold tightened by impostor statistics (bounded, so a bad run cannot lock the owner out).
    fn threshold(&self, base: f32) -> f32 {
        if self.scores.len() < 5 {
            return base;
        }
        let v: Vec<f32> = self.scores.iter().copied().collect();
        let (mean, std) = mean_std(&v);
        (mean + 3.0 * std).clamp(base, base + 0.5)
    }

    fn nearest(&self, emb: &[f32; DIM]) -> Option<f32> {
        self.embeddings.iter().map(|c| cosine(emb, c)).reduce(f32::max)
    }
}

/// Incremental owner check for one stream of 16 kHz audio. Feed it every
/// captured frame of an utterance (any length) with [`SpeakerGate::push`];
/// call [`SpeakerGate::finish`] when the utterance ends and
/// [`SpeakerGate::reset`] before the next one.
#[derive(Debug, Clone)]
pub struct SpeakerGate {
    model: Arc<SpeakerModel>,
    sensitivity: Sensitivity,
    fx: FeatureExtractor,
    window: VecDeque<(f32, [f32; N_CEPS])>,
    llr_sum: f32,
    embed: EmbedAcc,
    voiced: usize,
    /// Frames analysed when the first voiced one arrived.
    first_voiced_at: Option<usize>,
    since_check: usize,
    state: Verdict,
    last_score: Option<f32>,
    cohort: Cohort,
}

impl SpeakerGate {
    pub fn new(model: Arc<SpeakerModel>, sensitivity: Sensitivity) -> Self {
        let fx = FeatureExtractor::new(model.cmn_prior);
        Self {
            model,
            sensitivity,
            fx,
            window: VecDeque::with_capacity(WINDOW + 1),
            llr_sum: 0.0,
            embed: EmbedAcc::new(),
            voiced: 0,
            first_voiced_at: None,
            since_check: 0,
            state: Verdict::Pending,
            last_score: None,
            cohort: Cohort::default(),
        }
    }

    /// Forget the utterance (the impostor cohort is kept).
    pub fn reset(&mut self) {
        self.fx.reset();
        self.window.clear();
        self.llr_sum = 0.0;
        self.embed = EmbedAcc::new();
        self.voiced = 0;
        self.first_voiced_at = None;
        self.since_check = 0;
        self.state = Verdict::Pending;
        self.last_score = None;
    }

    pub fn verdict(&self) -> Verdict {
        self.state
    }

    /// Latest fused score (`None` before any decision).
    pub fn last_score(&self) -> Option<f32> {
        self.last_score
    }

    /// The threshold in force (base threshold tightened by the impostor cohort).
    pub fn threshold(&self) -> f32 {
        self.cohort.threshold(self.model.calibration.threshold(self.sensitivity))
    }

    pub fn cohort_size(&self) -> usize {
        self.cohort.embeddings.len()
    }

    /// Voiced frames scored in this utterance.
    pub fn voiced_frames(&self) -> usize {
        self.voiced
    }

    fn fused(&self) -> (f32, [f32; DIM]) {
        let n = self.window.len().max(1) as f32;
        let emb = self.embed.embedding();
        (self.model.calibration.fuse(self.llr_sum / n, cosine(&emb, &self.model.embedding)), emb)
    }

    fn on_frame(&mut self, f: &FeatureFrame) {
        let llr = self.model.owner.log_likelihood(&f.vec) - self.model.background.log_likelihood(&f.vec);
        let llr = if llr.is_finite() { llr.clamp(-60.0, 60.0) } else { -60.0 };
        self.window.push_back((llr, f.raw));
        self.llr_sum += llr;
        self.embed.add(&f.raw, 1.0);
        if self.window.len() > WINDOW {
            if let Some((old, raw)) = self.window.pop_front() {
                self.llr_sum -= old;
                self.embed.add(&raw, -1.0);
            }
        }
        self.voiced += 1;
        self.since_check += 1;
    }

    /// Decide now on what has been heard.
    fn decide(&mut self) -> Verdict {
        let (score, emb) = self.fused();
        self.last_score = Some(score);
        let threshold = self.threshold();
        let owner_cos = cosine(&emb, &self.model.embedding);
        let closer_to_impostor = self.cohort.nearest(&emb).is_some_and(|c| c > owner_cos + 0.02) && score < threshold + 1.0;
        if score >= threshold && !closer_to_impostor {
            Verdict::Accept
        } else {
            if score < threshold - 1.0 {
                self.cohort.record(emb, score);
            }
            Verdict::Reject
        }
    }

    /// Feed captured audio; returns the verdict so far.
    pub fn push(&mut self, frame: &[f32]) -> Verdict {
        if self.state == Verdict::Reject {
            return Verdict::Reject;
        }
        let mut fresh: [Option<FeatureFrame>; 8] = [None; 8];
        let mut count = 0usize;
        let mut overflow: Vec<FeatureFrame> = Vec::new();
        self.fx.push(frame, |f| {
            if count < fresh.len() {
                fresh[count] = Some(*f);
            } else {
                overflow.push(*f);
            }
            count += 1;
        });
        for f in fresh.iter().flatten().copied().chain(overflow) {
            self.on_frame(&f);
        }
        if self.voiced > 0 && self.first_voiced_at.is_none() {
            self.first_voiced_at = Some(self.fx.frames.saturating_sub(self.voiced));
        }
        match self.state {
            Verdict::Pending => {
                let elapsed = self.first_voiced_at.map(|at| self.fx.frames.saturating_sub(at)).unwrap_or(0);
                if self.voiced >= DECIDE_VOICED || (elapsed >= DECIDE_FRAMES && self.voiced >= MIN_VOICED) {
                    self.since_check = 0;
                    self.state = self.decide();
                }
            }
            Verdict::Accept => {
                if self.since_check >= RECHECK_EVERY && self.window.len() >= RECHECK_MIN {
                    self.since_check = 0;
                    let (score, _) = self.fused();
                    self.last_score = Some(score);
                    if score < self.threshold() - HYSTERESIS {
                        self.state = Verdict::Reject;
                    }
                }
            }
            Verdict::Reject => {}
        }
        self.state
    }

    /// The utterance ended: a pending verdict is settled on what was heard
    /// (fewer than [`MIN_VOICED`] voiced frames cannot be verified → reject).
    pub fn finish(&mut self) -> Verdict {
        if self.state == Verdict::Pending {
            let mut tail = Vec::new();
            self.fx.flush(|f| tail.push(*f));
            for f in &tail {
                self.on_frame(f);
            }
            self.state = if self.voiced >= MIN_VOICED { self.decide() } else { Verdict::Reject };
        }
        self.state
    }

    /// Verify a complete utterance in one go (local STT routes): resets, feeds
    /// it in 10 ms steps and settles the verdict.
    pub fn verify_utterance(&mut self, samples: &[f32]) -> Verdict {
        self.reset();
        for chunk in samples.chunks(HOP) {
            if self.push(chunk) == Verdict::Reject {
                break;
            }
        }
        let v = self.finish();
        self.reset_keep_verdict(v)
    }

    fn reset_keep_verdict(&mut self, v: Verdict) -> Verdict {
        let score = self.last_score;
        self.reset();
        self.last_score = score;
        v
    }
}

/// Holds an utterance's audio until the owner is verified, then releases it.
/// The uplink calls [`VoiceLockGate::admit`] with every frame it would send.
#[derive(Debug, Clone)]
pub struct VoiceLockGate {
    pub gate: SpeakerGate,
    held: Vec<f32>,
    /// Longest hold (3 s): past it the decision is forced, or, while nobody has
    /// spoken yet, the oldest audio is let go.
    max_hold: usize,
}

impl VoiceLockGate {
    pub fn new(model: Arc<SpeakerModel>, sensitivity: Sensitivity) -> Self {
        Self { gate: SpeakerGate::new(model, sensitivity), held: Vec::new(), max_hold: RATE as usize * 3 }
    }

    /// Route `frame` (16 kHz) for the utterance in progress: held while
    /// pending, appended to `out` with everything held once accepted, dropped
    /// on reject. Returns the verdict.
    pub fn admit(&mut self, frame: &[f32], out: &mut Vec<f32>) -> Verdict {
        let mut verdict = self.gate.push(frame);
        if verdict == Verdict::Pending && self.held.len() + frame.len() > self.max_hold {
            if self.gate.voiced_frames() >= MIN_VOICED {
                verdict = self.gate.finish();
            } else {
                // a pause before the first word is not someone else speaking
                let excess = (self.held.len() + frame.len() - self.max_hold).min(self.held.len());
                self.held.drain(..excess);
            }
        }
        match verdict {
            Verdict::Pending => self.held.extend_from_slice(frame),
            Verdict::Accept => {
                out.append(&mut self.held);
                out.extend_from_slice(frame);
            }
            Verdict::Reject => self.held.clear(),
        }
        verdict
    }

    /// The utterance ended: settle a pending verdict; accepted audio still held goes to `out`.
    pub fn end_utterance(&mut self, out: &mut Vec<f32>) -> Verdict {
        let v = self.gate.finish();
        if v == Verdict::Accept {
            out.append(&mut self.held);
        }
        self.held.clear();
        self.gate.reset();
        v
    }

    /// Drop everything (microphone closed, session restarted).
    pub fn reset(&mut self) {
        self.held.clear();
        self.gate.reset();
    }

    pub fn verdict(&self) -> Verdict {
        self.gate.verdict()
    }

    /// Samples held back right now.
    pub fn held(&self) -> usize {
        self.held.len()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A formant-synthesized "speaker": glottal pulse train through three resonators.
    #[derive(Clone, Copy)]
    pub(crate) struct Voice {
        pub f0: f32,
        /// Formant scale (vocal tract length).
        pub scale: f32,
        pub tilt: f32,
    }

    pub(crate) const SPEAKER_A: Voice = Voice { f0: 120.0, scale: 1.0, tilt: 0.92 };
    pub(crate) const SPEAKER_B: Voice = Voice { f0: 210.0, scale: 1.17, tilt: 0.80 };

    /// Formants (F1, F2, F3) of five vowels.
    const VOWELS: [[f32; 3]; 5] =
        [[730.0, 1090.0, 2440.0], [270.0, 2290.0, 3010.0], [300.0, 870.0, 2240.0], [530.0, 1840.0, 2480.0], [570.0, 840.0, 2410.0]];

    struct Resonator {
        a1: f32,
        a2: f32,
        g: f32,
        y1: f32,
        y2: f32,
    }

    impl Resonator {
        fn new() -> Self {
            Self { a1: 0.0, a2: 0.0, g: 0.0, y1: 0.0, y2: 0.0 }
        }
        fn tune(&mut self, f: f32, bw: f32) {
            let r = (-std::f32::consts::PI * bw / RATE as f32).exp();
            let theta = std::f32::consts::TAU * f / RATE as f32;
            self.a1 = 2.0 * r * theta.cos();
            self.a2 = -r * r;
            self.g = 1.0 - r;
        }
        fn run(&mut self, x: f32) -> f32 {
            let y = self.g * x + self.a1 * self.y1 + self.a2 * self.y2;
            self.y2 = self.y1;
            self.y1 = y;
            y
        }
    }

    /// `vowels` spoken by `voice` (~180 ms each with glides), framed by silence.
    pub(crate) fn synth(voice: Voice, vowels: &[usize], seed: u32) -> Vec<f32> {
        let mut out = vec![0.0f32; 4_800];
        let mut rs = [Resonator::new(), Resonator::new(), Resonator::new()];
        let mut phase = 0.0f32;
        let mut noise = seed.wrapping_mul(2_654_435_761).max(1);
        let mut glottal = 0.0f32;
        let seg = 2_880usize;
        for (i, &v) in vowels.iter().enumerate() {
            let next = vowels.get(i + 1).copied().unwrap_or(v);
            let wobble = 1.0 + 0.04 * ((i as f32 * 1.7 + seed as f32).sin());
            for n in 0..seg {
                let t = n as f32 / seg as f32;
                let glide = ((t - 0.75) / 0.25).clamp(0.0, 1.0);
                for (j, r) in rs.iter_mut().enumerate() {
                    let f = (VOWELS[v][j] * (1.0 - glide) + VOWELS[next][j] * glide) * voice.scale;
                    r.tune(f, 60.0 + 30.0 * j as f32);
                }
                let f0 = voice.f0 * wobble * (1.0 + 0.03 * (std::f32::consts::TAU * 4.0 * n as f32 / RATE as f32).sin());
                phase += f0 / RATE as f32;
                let pulse = if phase >= 1.0 {
                    phase -= 1.0;
                    1.0
                } else {
                    0.0
                };
                glottal = voice.tilt * glottal + pulse;
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                let breath = (noise as f32 / u32::MAX as f32 - 0.5) * 0.02;
                let mut y = glottal + breath;
                for r in rs.iter_mut() {
                    y = r.run(y) * 4.0;
                }
                out.push(y);
            }
        }
        out.extend(std::iter::repeat_n(0.0, 4_800));
        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs())).max(1e-6);
        let gain = 0.35 / peak;
        let mut floor = seed.wrapping_add(7).max(1);
        out.iter_mut()
            .map(|s| {
                floor ^= floor << 13;
                floor ^= floor >> 17;
                floor ^= floor << 5;
                *s * gain + (floor as f32 / u32::MAX as f32 - 0.5) * 0.002
            })
            .collect()
    }

    pub(crate) fn enroll_phrases(voice: Voice) -> Vec<Vec<f32>> {
        let orders: [&[usize]; 5] = [
            &[0, 1, 2, 3, 4, 0, 2, 1, 3, 4, 1, 0],
            &[3, 0, 4, 1, 2, 4, 0, 3, 2, 1, 4, 3],
            &[1, 4, 0, 2, 3, 1, 3, 0, 4, 2, 0, 1],
            &[2, 3, 1, 0, 4, 2, 1, 4, 3, 0, 2, 4],
            &[4, 2, 3, 1, 0, 3, 4, 2, 0, 1, 3, 2],
        ];
        orders.iter().enumerate().map(|(i, o)| synth(voice, o, 11 + i as u32)).collect()
    }

    pub(crate) fn trained_a() -> Arc<SpeakerModel> {
        use std::sync::OnceLock;
        static MODEL: OnceLock<Arc<SpeakerModel>> = OnceLock::new();
        MODEL.get_or_init(|| Arc::new(SpeakerModel::train(&enroll_phrases(SPEAKER_A)).expect("enrollment trains"))).clone()
    }

    fn tone(freq: f32, secs: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| 0.3 * (std::f32::consts::TAU * freq * i as f32 / RATE as f32).sin()).collect()
    }

    fn white(secs: f32, seed: u32) -> Vec<f32> {
        let mut s = seed.max(1);
        (0..(secs * RATE as f32) as usize)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 0.4
            })
            .collect()
    }

    #[test]
    fn mfcc_shapes_differ_for_sine_and_noise() {
        let sine = extract(&tone(440.0, 1.0), [0.0; N_CEPS]);
        let noise = extract(&white(1.0, 3), [0.0; N_CEPS]);
        assert!(sine.len() > 80 && noise.len() > 80, "both are loud enough to be voiced");
        let var = |frames: &[FeatureFrame]| -> f32 {
            let e = embedding_of(frames);
            e[4..N_CEPS].iter().map(|x| x * x).sum::<f32>()
        };
        // a pure tone is one sharp peak in the log-mel spectrum: energy across the
        // higher cepstra; (pre-emphasised) white noise is a smooth tilt that lives
        // in the first few coefficients only
        assert!(var(&sine) > 4.0 * var(&noise), "sine {} vs noise {}", var(&sine), var(&noise));
        // a steady tone barely moves between frames; noise jitters every frame
        let mean_delta = |frames: &[FeatureFrame]| -> f32 {
            frames.iter().map(|f| f.vec[N_CEPS..].iter().map(|d| d.abs()).sum::<f32>()).sum::<f32>() / frames.len() as f32
        };
        assert!(mean_delta(&sine) * 2.0 < mean_delta(&noise), "delta sine {} noise {}", mean_delta(&sine), mean_delta(&noise));
        // silence is never voiced
        assert!(extract(&vec![0.0; 16_000], [0.0; N_CEPS]).is_empty());
    }

    #[test]
    fn em_increases_likelihood() {
        let frames: Vec<[f32; DIM]> =
            enroll_phrases(SPEAKER_A).iter().take(3).flat_map(|p| extract(p, [0.0; N_CEPS])).map(|f| f.vec).collect();
        let mut history = Vec::new();
        let gmm = Gmm::train(&frames, 16, 12, 1, |ll| history.push(ll)).expect("trains");
        assert_eq!(gmm.components(), 16);
        assert!(history.len() == 12);
        for w in history.windows(2) {
            assert!(w[1] >= w[0] - 1e-3, "EM must not decrease the likelihood: {history:?}");
        }
        assert!(history.last().unwrap() > history.first().unwrap());
        let one = Gmm::train(&frames, 1, 3, 1, |_| {}).unwrap();
        assert!(gmm.mean_log_likelihood(&frames) > one.mean_log_likelihood(&frames));
    }

    #[test]
    fn enrollment_accepts_the_owner_and_rejects_another_voice() {
        let model = trained_a();
        let t = model.calibration.threshold(Sensitivity::Normal);
        let held_a = [synth(SPEAKER_A, &[2, 0, 3, 3, 1, 4, 2, 0, 1], 101), synth(SPEAKER_A, &[4, 4, 1, 0, 2, 3, 0, 1], 202)];
        let other_b = [synth(SPEAKER_B, &[2, 0, 3, 3, 1, 4, 2, 0, 1], 101), synth(SPEAKER_B, &[0, 1, 2, 3, 4, 0, 2, 1, 3], 303)];
        for a in &held_a {
            let s = model.score(a).unwrap();
            assert!(s >= t, "owner scored {s} under threshold {t}");
            let mut gate = SpeakerGate::new(model.clone(), Sensitivity::Normal);
            assert_eq!(gate.verify_utterance(a), Verdict::Accept);
        }
        for b in &other_b {
            let s = model.score(b).unwrap();
            assert!(s < t, "impostor scored {s} over threshold {t}");
            let mut gate = SpeakerGate::new(model.clone(), Sensitivity::Normal);
            assert_eq!(gate.verify_utterance(b), Verdict::Reject);
        }
        let c = &model.calibration;
        assert!(c.thresholds[0] >= c.thresholds[1] && c.thresholds[1] >= c.thresholds[2]);
        assert!(c.windows >= 10);
    }

    #[test]
    fn training_refuses_too_little_audio() {
        assert_eq!(SpeakerModel::train(&[vec![0.0; 100]]), Err(TrainError::TooFewPhrases(1)));
        let silent = vec![vec![0.0f32; 16_000]; 4];
        assert!(matches!(SpeakerModel::train(&silent), Err(TrainError::TooLittleSpeech(0))));
    }

    #[test]
    fn voiceprint_round_trips_and_rejects_garbage() {
        let model = trained_a();
        let bytes = model.to_bytes();
        let back = SpeakerModel::from_bytes(&bytes).expect("parses");
        assert_eq!(*model, back);
        assert!(SpeakerModel::from_bytes(&bytes[..bytes.len() - 3]).is_err());
        assert!(SpeakerModel::from_bytes(b"nope").is_err());
        let mut wrong = bytes.clone();
        wrong[4] = 99;
        assert!(SpeakerModel::from_bytes(&wrong).unwrap_err().contains("re-enroll"));
        let mut extra = bytes;
        extra.push(0);
        assert!(SpeakerModel::from_bytes(&extra).is_err());
    }

    #[test]
    fn gate_accepts_within_a_second_of_speech() {
        let model = trained_a();
        let audio = synth(SPEAKER_A, &[1, 3, 0, 2, 4, 1, 0, 3, 2, 4], 77);
        let mut gate = VoiceLockGate::new(model, Sensitivity::Normal);
        let mut out = Vec::new();
        let mut accepted_at = None;
        // 20 ms frames, as the voice engine sends them
        for (i, frame) in audio.chunks(320).enumerate() {
            if gate.admit(frame, &mut out) == Verdict::Accept && accepted_at.is_none() {
                accepted_at = Some(i);
                // everything held so far is released at once, in order
                assert_eq!(out.len(), (i + 1) * 320);
                assert_eq!(&out[..], &audio[..out.len()]);
            }
        }
        let at = accepted_at.expect("owner accepted");
        // 300 ms of leading silence + ≤1 s of speech, in 20 ms frames
        assert!(at <= (300 + 1_000) / 20, "accepted only after frame {at}");
        // once accepted, every later frame streams straight through
        assert_eq!(out.len(), audio.len());
    }

    #[test]
    fn a_pause_before_speaking_does_not_reject_the_owner() {
        let mut gate = VoiceLockGate::new(trained_a(), Sensitivity::Normal);
        let mut out = Vec::new();
        for frame in white(4.0, 5).iter().map(|s| s * 0.003).collect::<Vec<f32>>().chunks(320) {
            assert_eq!(gate.admit(frame, &mut out), Verdict::Pending);
        }
        assert!(gate.held() <= RATE as usize * 3, "the hold stays bounded");
        let audio = synth(SPEAKER_A, &[1, 3, 0, 2, 4, 1, 0, 3, 2, 4], 77);
        let verdicts: Vec<Verdict> = audio.chunks(320).map(|frame| gate.admit(frame, &mut out)).collect();
        assert!(!verdicts.contains(&Verdict::Reject));
        assert_eq!(verdicts.last(), Some(&Verdict::Accept));
        assert!(out.ends_with(&audio), "nothing the owner said is lost");
    }

    #[test]
    fn steady_room_noise_is_not_judged_as_a_voice() {
        // about -45 dBFS, well above the absolute limit for speech
        let noise: Vec<f32> = white(2.0, 5).iter().map(|s| s * 0.0487).collect();
        let level = crate::dsp::to_db(crate::dsp::rms(&noise));
        assert!((level + 45.0).abs() < 1.0, "{level}");
        let mut gate = SpeakerGate::new(trained_a(), Sensitivity::Normal);
        assert_eq!(gate.push(&noise), Verdict::Pending);
        assert_eq!(gate.voiced_frames(), 0);
        assert_eq!(gate.push(&synth(SPEAKER_A, &[1, 3, 0, 2, 4, 1, 0, 3], 77)), Verdict::Accept);
        // a stream that starts with speech is voiced from the start
        let speech = synth(SPEAKER_A, &[0, 1, 2, 3], 5);
        assert!(extract(&speech[4_800..speech.len() - 4_800], [0.0; N_CEPS]).len() > 50);
    }

    #[test]
    fn reject_drops_the_audio() {
        let model = trained_a();
        let audio = synth(SPEAKER_B, &[1, 3, 0, 2, 4, 1, 0, 3, 2, 4], 78);
        let mut gate = VoiceLockGate::new(model, Sensitivity::Normal);
        let mut out = Vec::new();
        let mut verdicts = Vec::new();
        for frame in audio.chunks(320) {
            verdicts.push(gate.admit(frame, &mut out));
        }
        assert!(out.is_empty(), "nothing may be forwarded for another voice");
        assert_eq!(gate.held(), 0);
        assert_eq!(*verdicts.last().unwrap(), Verdict::Reject);
        assert!(!verdicts.contains(&Verdict::Accept));
        assert_eq!(gate.end_utterance(&mut out), Verdict::Reject);
        assert!(out.is_empty());
    }

    #[test]
    fn a_switch_of_speaker_mid_utterance_cuts_the_uplink() {
        let model = trained_a();
        let mut audio = synth(SPEAKER_A, &[1, 3, 0, 2, 4, 1, 0], 90);
        let a_len = audio.len();
        for _ in 0..2 {
            audio.extend(synth(SPEAKER_B, &[0, 1, 2, 3, 4, 2, 1, 0, 3, 4, 2], 91).into_iter().skip(4_800));
        }
        let mut gate = VoiceLockGate::new(model, Sensitivity::Normal);
        let mut out = Vec::new();
        let mut saw_accept = false;
        let mut cut_at = None;
        for (i, frame) in audio.chunks(320).enumerate() {
            match gate.admit(frame, &mut out) {
                Verdict::Accept => saw_accept = true,
                Verdict::Reject if saw_accept && cut_at.is_none() => cut_at = Some(i * 320),
                _ => {}
            }
        }
        assert!(saw_accept, "the owner's start is accepted");
        let cut = cut_at.expect("the other voice cuts the stream");
        assert!(cut > a_len, "cut after the owner stopped");
        assert!(out.len() < audio.len(), "the impostor tail is not forwarded");
    }

    #[test]
    fn short_noises_are_not_verified() {
        let model = trained_a();
        let mut gate = SpeakerGate::new(model, Sensitivity::Relaxed);
        let click: Vec<f32> = (0..1_600).map(|i| if i % 400 < 40 { 0.5 } else { 0.0 }).collect();
        assert_eq!(gate.push(&click), Verdict::Pending);
        assert_eq!(gate.finish(), Verdict::Reject);
    }

    #[test]
    fn impostor_cohort_tightens_without_locking_the_owner_out() {
        let model = trained_a();
        let mut gate = SpeakerGate::new(model.clone(), Sensitivity::Normal);
        let base = gate.threshold();
        for seed in 0..6 {
            let b = synth(SPEAKER_B, &[seed % 5, 1, 2, 3, 4, 0, 2, 1], 400 + seed as u32);
            assert_eq!(gate.verify_utterance(&b), Verdict::Reject);
        }
        assert!(gate.cohort_size() >= 5);
        assert!(gate.threshold() >= base && gate.threshold() <= base + 0.5);
        let a = synth(SPEAKER_A, &[2, 0, 3, 3, 1, 4, 2, 0, 1], 101);
        assert_eq!(gate.verify_utterance(&a), Verdict::Accept);
    }

    #[test]
    fn take_quality_flags_bad_recordings() {
        assert_eq!(assess_take(&synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 5)), TakeQuality::Good);
        let quiet: Vec<f32> = synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 5).iter().map(|s| s * 0.01).collect();
        assert_eq!(assess_take(&quiet), TakeQuality::TooQuiet);
        assert_eq!(assess_take(&synth(SPEAKER_A, &[0, 1], 5)), TakeQuality::TooShort);
        let clipped: Vec<f32> = synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 5).iter().map(|s| (s * 20.0).clamp(-1.0, 1.0)).collect();
        assert_eq!(assess_take(&clipped), TakeQuality::Clipping);
        assert_eq!(assess_take(&[]), TakeQuality::TooQuiet);
    }

    #[test]
    fn per_frame_cost_is_tiny() {
        let model = trained_a();
        let audio = synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2, 3, 4, 0, 1, 2, 3, 4], 9);
        let frames = audio.len() / HOP;
        // the fastest of several runs: a pause by the scheduler is not the gate's cost
        let per_frame_ms = (0..5)
            .map(|_| {
                let mut gate = SpeakerGate::new(model.clone(), Sensitivity::Normal);
                let start = std::time::Instant::now();
                for chunk in audio.chunks(HOP) {
                    std::hint::black_box(gate.push(chunk));
                }
                start.elapsed().as_secs_f64() * 1_000.0 / frames as f64
            })
            .fold(f64::INFINITY, f64::min);
        // release-grade builds: well under 0.2 ms per 10 ms frame; debug builds are
        // ~20-40x slower, so only a generous bound is asserted there
        let bound = if cfg!(debug_assertions) { 5.0 } else { 0.2 };
        assert!(per_frame_ms < bound, "{per_frame_ms:.4} ms per frame");
    }

    #[test]
    fn sensitivity_names_parse() {
        for name in Sensitivity::NAMES {
            assert_eq!(Sensitivity::parse(name).unwrap().label(), name);
        }
        assert_eq!(Sensitivity::parse(" Strict "), Some(Sensitivity::Strict));
        assert!(Sensitivity::parse("paranoid").is_none());
        assert_eq!(Sensitivity::default(), Sensitivity::Normal);
    }
}
