//! Wake word: free, offline, on-device keyword spotting in pure Rust.
//!
//! Nothing here touches the network or downloads a model. The owner records
//! the wake phrase ("KRATOS") a few times; every take becomes a *template* —
//! the same MFCC front end the voice lock uses ([`crate::speaker::FeatureExtractor`]:
//! 20 cepstra minus the enrollment mean + deltas, voiced frames only),
//! standardised per dimension with the enrollment spread.
//!
//! * **Spotting** ([`WakeSpotter`]): a cheap energy gate opens on speech (with
//!   200 ms of pre-roll); only then does the MFCC front end run. Every voiced
//!   10 ms frame advances a streaming *subsequence DTW* per template (free
//!   start, free end, symmetric steps, warp limited to ½×..2× the template
//!   length, cost normalised by path length). The decision statistic is the
//!   mean of the two best template costs; when it dips under the calibrated
//!   threshold the spotter waits for the local minimum (the word's end) and
//!   reports the hit with the audio of the word and everything said after it,
//!   so "KRATOS open YouTube" in one breath keeps "open YouTube".
//! * **Calibration** ([`WakeModel::train`]): leave-one-take-out scores give
//!   the owner's own distribution; reversed and block-shuffled takes (same
//!   sounds, wrong order — the hardest cheap impostors) give a floor for
//!   lookalikes. Strict / normal / relaxed pick a threshold between them.
//!
//! Cost: ~25 k multiply-adds for the front end plus `templates × frames × 40`
//! for the DTW per 10 ms of speech, nothing during silence — under 1 % of one
//! core in release builds (pinned by a test).

// The DTW and feature loops index several parallel fixed-size arrays by
// position; index loops read clearer there than zipped iterators.
#![allow(clippy::needless_range_loop)]

use crate::speaker::{FeatureExtractor, DIM, HOP, N_CEPS, RATE};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// Takes the enrollment asks for.
pub const WAKE_TAKES: usize = kratos_core::voicelock::WAKE_TAKES;
/// Fewest takes a model can be trained from.
pub const MIN_WAKE_TAKES: usize = 3;
/// Voiced frames a wake take needs (0.2 s) and may have (2.5 s).
pub const TAKE_MIN_FRAMES: usize = 20;
pub const TAKE_MAX_FRAMES: usize = 250;
/// Weight of the delta features in the DTW distance.
const DELTA_WEIGHT: f32 = 0.6;
/// Extra cost of a hold or skip step in the DTW (distance units; a matching frame costs ~0.4).
const WARP_PENALTY: f32 = 0.2;
/// Pre-roll kept before the energy gate opens (200 ms).
const PREROLL_SAMPLES: usize = RATE as usize / 5;
/// The gate stays open this many quiet hops after speech (350 ms).
const HANGOVER_HOPS: usize = 35;
/// Longest utterance buffered for one detection (6 s). Past it the oldest second
/// is dropped; the detector itself runs on, so a phrase across that moment counts.
const MAX_UTTERANCE: usize = RATE as usize * 6;
const DROP_STEP: usize = RATE as usize;
/// Highest noise floor (dB) the front end keeps in an utterance that long.
const LONG_UTTERANCE_FLOOR_DB: f32 = -45.0;
/// Voiced frames whose position is remembered (a template is at most 500 frames
/// and a path at most twice as long).
const POSITIONS_KEPT: usize = 1_024;
/// Audio kept in front of the wake word for the voice lock (100 ms).
const WORD_LEAD_IN: usize = RATE as usize / 10;
/// Fewest voiced frames handed to the voice lock, which rejects shorter audio unheard.
const WORD_MIN_FRAMES: usize = crate::speaker::MIN_VOICED + 5;
/// Rising frames after the minimum that confirm the word ended.
const RISE_FRAMES: usize = 5;
const MAGIC: &[u8; 4] = b"KWW1";

/// `[voice].wake_sensitivity` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WakeSensitivity {
    /// Fewer false wakes; say the phrase clearly.
    Strict,
    #[default]
    Normal,
    /// Wakes more easily (noisy rooms, distance), more false wakes.
    Relaxed,
}

impl WakeSensitivity {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "strict" | "low" => Some(Self::Strict),
            "normal" | "medium" => Some(Self::Normal),
            "relaxed" | "high" => Some(Self::Relaxed),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Normal => "normal",
            Self::Relaxed => "relaxed",
        }
    }

    /// (σ multiplier over the owner's scores, fraction of the way to the impostor floor).
    fn knobs(self) -> (f32, f32) {
        match self {
            Self::Strict => (1.5, 0.40),
            Self::Normal => (2.5, 0.55),
            Self::Relaxed => (3.5, 0.70),
        }
    }
}

/// Why a wake model could not be trained.
#[derive(Debug, Clone, PartialEq)]
pub enum WakeTrainError {
    TooFewTakes(usize),
    BadTake(usize, WakeTakeQuality),
    /// Some takes are more than twice as long as others: they cannot be matched.
    UnevenTakes,
}

impl fmt::Display for WakeTrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewTakes(n) => write!(f, "{n} good takes; at least {MIN_WAKE_TAKES} are needed"),
            Self::BadTake(i, q) => write!(f, "take {} is unusable: {}", i + 1, q.advice()),
            Self::UnevenTakes => write!(f, "the takes differ too much in length; say it at the same speed every time"),
        }
    }
}

impl std::error::Error for WakeTrainError {}

/// Verdict on one recorded wake take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeTakeQuality {
    Good,
    TooQuiet,
    TooShort,
    TooLong,
    Clipping,
}

impl WakeTakeQuality {
    pub fn advice(self) -> &'static str {
        match self {
            Self::Good => "Got it.",
            Self::TooQuiet => "Too quiet — move closer to the mic and say it again.",
            Self::TooShort => "Too short — say the whole wake word.",
            Self::TooLong => "Too long — say only the wake word, then pause.",
            Self::Clipping => "Too loud (clipping) — move back a little.",
        }
    }
}

/// Check one wake take before training.
pub fn assess_wake_take(samples: &[f32]) -> WakeTakeQuality {
    if samples.is_empty() {
        return WakeTakeQuality::TooQuiet;
    }
    let clipped = samples.iter().filter(|s| s.abs() >= 0.985).count();
    if clipped * 1000 > samples.len() * 2 {
        return WakeTakeQuality::Clipping;
    }
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak < 0.03 {
        return WakeTakeQuality::TooQuiet;
    }
    let frames = raw_frames(samples, [0.0; N_CEPS]).len();
    if frames < TAKE_MIN_FRAMES {
        WakeTakeQuality::TooShort
    } else if frames > TAKE_MAX_FRAMES {
        WakeTakeQuality::TooLong
    } else {
        WakeTakeQuality::Good
    }
}

/// A voiced frame: CMN'd features (cepstra + deltas) and the raw cepstra.
type VoicedFrame = ([f32; DIM], [f32; N_CEPS]);

/// Voiced feature frames of one utterance (`vec`: CMN'd cepstra + deltas) and the raw cepstra.
fn raw_frames(samples: &[f32], prior: [f32; N_CEPS]) -> Vec<VoicedFrame> {
    let mut fx = FeatureExtractor::new(prior);
    let mut out = Vec::new();
    fx.push(samples, |f| out.push((f.vec, f.raw)));
    fx.flush(|f| out.push((f.vec, f.raw)));
    out
}

/// A trained wake phrase: templates, feature scaling and calibration.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeModel {
    /// The phrase as the owner typed it ("KRATOS").
    pub phrase: String,
    /// CMN prior: mean raw cepstra of the takes.
    prior: [f32; N_CEPS],
    /// Per-dimension scale (1/σ, deltas weighted).
    inv_scale: [f32; DIM],
    /// Standardised frames of every take.
    templates: Vec<Vec<[f32; DIM]>>,
    /// The owner's leave-one-out scores: mean and spread.
    pub owner_mean: f32,
    pub owner_std: f32,
    /// Lowest score of the reversed / shuffled lookalikes.
    pub impostor_floor: f32,
}

impl WakeModel {
    /// Build templates from `takes` (16 kHz mono, one wake phrase each).
    pub fn train(phrase: &str, takes: &[Vec<f32>]) -> Result<Self, WakeTrainError> {
        if takes.len() < MIN_WAKE_TAKES {
            return Err(WakeTrainError::TooFewTakes(takes.len()));
        }
        for (i, t) in takes.iter().enumerate() {
            let q = assess_wake_take(t);
            if q != WakeTakeQuality::Good {
                return Err(WakeTrainError::BadTake(i, q));
            }
        }
        // pass 1: the CMN prior is the mean raw cepstrum of every take
        let mut prior = [0.0f32; N_CEPS];
        let mut count = 0.0f32;
        for t in takes {
            for (_, raw) in raw_frames(t, [0.0; N_CEPS]) {
                for k in 0..N_CEPS {
                    prior[k] += raw[k];
                }
                count += 1.0;
            }
        }
        for p in prior.iter_mut() {
            *p /= count.max(1.0);
        }
        // pass 2: features normalised by that fixed mean, then per-dimension spread
        let feats: Vec<Vec<[f32; DIM]>> =
            takes.iter().map(|t| raw_frames(t, [0.0; N_CEPS]).into_iter().map(|(v, raw)| fixed_cmn(&v, &raw, &prior)).collect()).collect();
        let mut mean = [0.0f64; DIM];
        let mut sq = [0.0f64; DIM];
        let mut n = 0.0f64;
        for frame in feats.iter().flatten() {
            for d in 0..DIM {
                mean[d] += f64::from(frame[d]);
                sq[d] += f64::from(frame[d]) * f64::from(frame[d]);
            }
            n += 1.0;
        }
        let mut inv_scale = [1.0f32; DIM];
        let mut stds = [0.0f32; DIM];
        for d in 0..DIM {
            let m = mean[d] / n.max(1.0);
            stds[d] = ((sq[d] / n.max(1.0) - m * m).max(0.0)).sqrt() as f32;
        }
        let median = {
            let mut s = stds.to_vec();
            s.sort_by(f32::total_cmp);
            s[DIM / 2].max(1e-4)
        };
        for d in 0..DIM {
            let w = if d >= N_CEPS { DELTA_WEIGHT } else { 1.0 };
            inv_scale[d] = w / stds[d].max(median * 0.25) / (DIM as f32).sqrt();
        }
        let templates: Vec<Vec<[f32; DIM]>> = feats.iter().map(|f| f.iter().map(|v| scale(v, &inv_scale)).collect()).collect();
        let mut model =
            Self { phrase: phrase.trim().to_string(), prior, inv_scale, templates, owner_mean: 0.0, owner_std: 0.0, impostor_floor: 0.0 };
        // leave-one-take-out: each take as the stream against the other templates
        let mut owner = Vec::with_capacity(model.templates.len());
        let mut lookalikes = Vec::new();
        for (i, take) in model.templates.iter().enumerate() {
            let others: Vec<usize> = (0..model.templates.len()).filter(|j| *j != i).collect();
            owner.push(best_stream_score(&model.templates, &others, take));
            let reversed: Vec<[f32; DIM]> = take
                .iter()
                .rev()
                .map(|f| {
                    let mut r = *f;
                    for v in r[N_CEPS..].iter_mut() {
                        *v = -*v;
                    }
                    r
                })
                .collect();
            lookalikes.push(best_stream_score(&model.templates, &others, &reversed));
            lookalikes.push(best_stream_score(&model.templates, &others, &block_shuffle(take, 7)));
        }
        if owner.iter().any(|v| !v.is_finite()) {
            return Err(WakeTrainError::UnevenTakes);
        }
        let (m, s) = mean_std(&owner);
        model.owner_mean = m;
        model.owner_std = s.max(0.06 * m).max(1e-3);
        model.impostor_floor = lookalikes.iter().copied().filter(|v| v.is_finite()).fold(f32::INFINITY, f32::min);
        if !model.impostor_floor.is_finite() {
            model.impostor_floor = m * 2.5;
        }
        Ok(model)
    }

    /// Number of templates.
    pub fn takes(&self) -> usize {
        self.templates.len()
    }

    /// Decision threshold on the spotter's score for `s`.
    pub fn threshold(&self, s: WakeSensitivity) -> f32 {
        let (k, f) = s.knobs();
        let base = self.owner_mean + k * self.owner_std;
        if self.impostor_floor > self.owner_mean {
            base.min(self.owner_mean + f * (self.impostor_floor - self.owner_mean))
        } else {
            // lookalikes score as well as the owner (a very short phrase): stay near the owner
            self.owner_mean + 0.5 * self.owner_std
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.templates.iter().map(|t| t.len() * DIM * 4).sum::<usize>());
        out.extend_from_slice(MAGIC);
        let phrase = self.phrase.as_bytes();
        out.extend_from_slice(&(phrase.len().min(255) as u8).to_le_bytes());
        out.extend_from_slice(&phrase[..phrase.len().min(255)]);
        let mut put = |v: f32| out.extend_from_slice(&v.to_le_bytes());
        for v in self.prior {
            put(v);
        }
        for v in self.inv_scale {
            put(v);
        }
        put(self.owner_mean);
        put(self.owner_std);
        put(self.impostor_floor);
        out.push(self.templates.len() as u8);
        for t in &self.templates {
            out.extend_from_slice(&(t.len() as u16).to_le_bytes());
            for frame in t {
                for v in frame {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let bad = || "the wake word file is damaged; enroll the wake word again".to_string();
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8], String> {
            let s = bytes.get(at..at + n).ok_or_else(bad)?;
            at += n;
            Ok(s)
        };
        if take(4)? != MAGIC {
            return Err("not a KRATOS wake word file".into());
        }
        let plen = take(1)?[0] as usize;
        let phrase = String::from_utf8(take(plen)?.to_vec()).map_err(|_| bad())?;
        let mut f32s = |n: usize| -> Result<Vec<f32>, String> {
            let raw = take(n * 4)?;
            Ok(raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
        };
        let prior_v = f32s(N_CEPS)?;
        let scale_v = f32s(DIM)?;
        let cal = f32s(3)?;
        let mut prior = [0.0; N_CEPS];
        prior.copy_from_slice(&prior_v);
        let mut inv_scale = [0.0; DIM];
        inv_scale.copy_from_slice(&scale_v);
        let count = take(1)?[0] as usize;
        let mut templates = Vec::with_capacity(count);
        for _ in 0..count {
            let len_b = take(2)?;
            let len = u16::from_le_bytes([len_b[0], len_b[1]]) as usize;
            if !(1..=TAKE_MAX_FRAMES * 2).contains(&len) {
                return Err(bad());
            }
            let raw = take(len * DIM * 4)?;
            let mut t = Vec::with_capacity(len);
            for chunk in raw.chunks_exact(DIM * 4) {
                let mut frame = [0.0f32; DIM];
                for (d, c) in chunk.chunks_exact(4).enumerate() {
                    frame[d] = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                }
                t.push(frame);
            }
            templates.push(t);
        }
        if templates.len() < 2 || at != bytes.len() || cal.iter().chain(&scale_v).any(|v| !v.is_finite()) {
            return Err(bad());
        }
        Ok(Self { phrase, prior, inv_scale, templates, owner_mean: cal[0], owner_std: cal[1], impostor_floor: cal[2] })
    }
}

/// Cepstra minus the enrollment mean (a fixed channel normalisation: unlike a
/// running mean it is not dragged around by a TV or a tone that preceded the
/// phrase in the same breath), followed by the front end's deltas.
fn fixed_cmn(vec: &[f32; DIM], raw: &[f32; N_CEPS], prior: &[f32; N_CEPS]) -> [f32; DIM] {
    let mut out = *vec;
    for k in 0..N_CEPS {
        out[k] = raw[k] - prior[k];
    }
    out
}

fn scale(v: &[f32; DIM], inv: &[f32; DIM]) -> [f32; DIM] {
    let mut out = [0.0f32; DIM];
    for d in 0..DIM {
        out[d] = v[d] * inv[d];
    }
    out
}

fn mean_std(values: &[f32]) -> (f32, f32) {
    let n = values.len().max(1) as f32;
    let m = values.iter().sum::<f32>() / n;
    let v = values.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / n;
    (m, v.sqrt())
}

/// Blocks of `block` frames in a fixed scrambled order (a lookalike with the same sounds).
fn block_shuffle(frames: &[[f32; DIM]], block: usize) -> Vec<[f32; DIM]> {
    let chunks: Vec<&[[f32; DIM]]> = frames.chunks(block.max(1)).collect();
    let n = chunks.len();
    let mut order: Vec<usize> = (0..n).collect();
    // deterministic derangement-ish: odd blocks first, reversed, then even ones
    order.sort_by_key(|i| (i % 2 == 0, usize::MAX - i));
    order.iter().flat_map(|&i| chunks[i].iter().copied()).collect()
}

/// Lowest decision score of `stream` against `templates[which]` (whole stream, offline).
fn best_stream_score(templates: &[Vec<[f32; DIM]>], which: &[usize], stream: &[[f32; DIM]]) -> f32 {
    let mut dtws: Vec<Sdtw> = which.iter().map(|&i| Sdtw::new(templates[i].len())).collect();
    let mut best = f32::INFINITY;
    for (t, frame) in stream.iter().enumerate() {
        let mut scores: Vec<f32> = which.iter().zip(dtws.iter_mut()).map(|(&i, d)| d.step(&templates[i], frame, t)).collect();
        best = best.min(combine(&mut scores));
    }
    best
}

/// Mean of the two best template scores (the single best with one template).
fn combine(scores: &mut [f32]) -> f32 {
    scores.sort_by(f32::total_cmp);
    match scores {
        [] => f32::INFINITY,
        [a] => *a,
        [a, b, ..] => 0.5 * (*a + *b),
    }
}

fn distance(a: &[f32; DIM], b: &[f32; DIM]) -> f32 {
    let mut s = 0.0f32;
    for d in 0..DIM {
        let x = a[d] - b[d];
        s += x * x;
    }
    s.sqrt()
}

/// Streaming subsequence DTW of one template over a frame stream.
///
/// Besides the path cost every cell carries where its path crossed the
/// template's midpoint, so the final score can be the *worse* of the two
/// halves: a word that shares only the start or the end of the phrase matches
/// one half well and the other badly, while the phrase itself — even spoken
/// faster or slower — matches both.
#[derive(Debug, Clone)]
struct Sdtw {
    cost: Vec<f32>,
    start: Vec<u32>,
    /// Accumulated cost when the path entered the second half, and that frame.
    mid: Vec<(f32, u32)>,
    next_cost: Vec<f32>,
    next_start: Vec<u32>,
    next_mid: Vec<(f32, u32)>,
}

impl Sdtw {
    fn new(len: usize) -> Self {
        Self {
            cost: vec![f32::INFINITY; len],
            start: vec![0; len],
            mid: vec![(0.0, 0); len],
            next_cost: vec![f32::INFINITY; len],
            next_start: vec![0; len],
            next_mid: vec![(0.0, 0); len],
        }
    }

    fn reset(&mut self) {
        self.cost.fill(f32::INFINITY);
        self.next_cost.fill(f32::INFINITY);
    }

    /// Stream frame at which the best path that ends the template now began.
    fn path_start(&self) -> usize {
        self.start.last().copied().unwrap_or(0) as usize
    }

    /// Advance by one stream frame (index `t`); returns the score of the best
    /// path that ends the template at this frame (cost per stream frame of its
    /// worse half). Every step consumes one stream frame and moves 0, 1 or 2
    /// template frames, so no path can skip through the template for free.
    fn step(&mut self, template: &[[f32; DIM]], frame: &[f32; DIM], t: usize) -> f32 {
        let m = template.len();
        let half = (m / 2).max(1);
        let t32 = t as u32;
        for j in 0..m {
            let d = distance(frame, &template[j]);
            if j == 0 {
                // free start: a path may begin at any stream frame
                self.next_cost[0] = d;
                self.next_start[0] = t32;
                continue;
            }
            // warping (holding or skipping a template frame) costs extra, so the
            // path follows the template's own timing unless the speech truly differs
            let mut from = j - 1;
            let mut best = self.cost[j - 1];
            if self.cost[j] + WARP_PENALTY < best {
                best = self.cost[j] + WARP_PENALTY;
                from = j;
            }
            if j >= 2 && self.cost[j - 2] + WARP_PENALTY < best {
                best = self.cost[j - 2] + WARP_PENALTY;
                from = j - 2;
            }
            self.next_cost[j] = best + d;
            self.next_start[j] = self.start[from];
            self.next_mid[j] = if j >= half && from < half { (best, t32) } else { self.mid[from] };
        }
        std::mem::swap(&mut self.cost, &mut self.next_cost);
        std::mem::swap(&mut self.start, &mut self.next_start);
        std::mem::swap(&mut self.mid, &mut self.next_mid);
        let end = self.cost[m - 1];
        if !end.is_finite() {
            return f32::INFINITY;
        }
        let start = self.start[m - 1];
        let span = (t32 - start + 1) as usize;
        if span * 2 < m || span > m * 2 {
            return f32::INFINITY;
        }
        let (mid_cost, mid_t) = self.mid[m - 1];
        let first = mid_cost / (mid_t.saturating_sub(start)).max(1) as f32;
        let second = (end - mid_cost) / (t32 + 1).saturating_sub(mid_t).max(1) as f32;
        first.max(second)
    }
}

/// A detected wake word.
#[derive(Debug, Clone)]
pub struct WakeHit {
    /// Decision score (lower = closer to the owner's takes).
    pub score: f32,
    pub threshold: f32,
    /// Audio of the wake word itself, without what was said before it (for the voice lock).
    pub word: Vec<f32>,
    /// Audio after the wake word already heard (the start of the command).
    pub tail: Vec<f32>,
}

/// Running counters (CPU budget checks, doctor).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpotterStats {
    /// 10 ms hops seen.
    pub hops: u64,
    /// Hops the energy gate let through to the MFCC front end.
    pub gated_hops: u64,
    /// Voiced frames scored by the DTW.
    pub scored_frames: u64,
    pub detections: u64,
}

/// The best match so far below the threshold; positions count from the utterance's start.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    score: f32,
    start: usize,
    end: usize,
}

/// Streaming wake word detector.
#[derive(Debug, Clone)]
pub struct WakeSpotter {
    model: Arc<WakeModel>,
    threshold: f32,
    fx: FeatureExtractor,
    dtws: Vec<Sdtw>,
    /// Pending samples not yet a whole hop.
    pending: Vec<f32>,
    preroll: VecDeque<f32>,
    /// Samples of the open utterance (pre-roll included), without the oldest `dropped`.
    utterance: Vec<f32>,
    dropped: usize,
    /// Voiced frames scored in this utterance, and where the latest of them begin.
    frames: usize,
    positions: VecDeque<usize>,
    floor_db: f32,
    loud_run: usize,
    quiet_run: usize,
    open: bool,
    candidate: Option<Candidate>,
    /// Frames since the candidate's score, all of them worse.
    rising: usize,
    pub stats: SpotterStats,
}

impl WakeSpotter {
    pub fn new(model: Arc<WakeModel>, sensitivity: WakeSensitivity) -> Self {
        let threshold = model.threshold(sensitivity);
        let dtws = model.templates.iter().map(|t| Sdtw::new(t.len())).collect();
        let fx = FeatureExtractor::new([0.0; N_CEPS]);
        Self {
            model,
            threshold,
            fx,
            dtws,
            pending: Vec::with_capacity(HOP * 2),
            preroll: VecDeque::with_capacity(PREROLL_SAMPLES + HOP),
            utterance: Vec::with_capacity(RATE as usize * 2),
            dropped: 0,
            frames: 0,
            positions: VecDeque::new(),
            floor_db: -70.0,
            loud_run: 0,
            quiet_run: 0,
            open: false,
            candidate: None,
            rising: 0,
            stats: SpotterStats::default(),
        }
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }

    pub fn phrase(&self) -> &str {
        &self.model.phrase
    }

    /// The gate is open (speech in progress).
    pub fn in_speech(&self) -> bool {
        self.open
    }

    /// Forget the utterance in progress (the microphone reopened, KRATOS spoke).
    pub fn reset(&mut self) {
        self.close_utterance();
        self.pending.clear();
        self.preroll.clear();
    }

    fn close_utterance(&mut self) {
        self.open = false;
        self.utterance.clear();
        self.dropped = 0;
        self.positions.clear();
        self.fx.reset();
        for d in self.dtws.iter_mut() {
            d.reset();
        }
        self.frames = 0;
        self.candidate = None;
        self.rising = 0;
        self.loud_run = 0;
        self.quiet_run = 0;
    }

    /// Feed 16 kHz mono audio; returns a hit when the wake word was just heard.
    pub fn push(&mut self, samples: &[f32]) -> Option<WakeHit> {
        self.pending.extend_from_slice(samples);
        let mut hit = None;
        let mut off = 0usize;
        while self.pending.len() - off >= HOP {
            let hop: [f32; HOP] = match self.pending[off..off + HOP].try_into() {
                Ok(h) => h,
                Err(_) => break,
            };
            off += HOP;
            if let Some(h) = self.hop(&hop) {
                hit = Some(h);
                // the rest of what was pushed belongs to the command
                if let Some(h) = hit.as_mut() {
                    h.tail.extend_from_slice(&self.pending[off..]);
                }
                off = self.pending.len();
                self.close_utterance();
                self.preroll.clear();
                break;
            }
        }
        self.pending.drain(..off);
        hit
    }

    fn hop(&mut self, hop: &[f32; HOP]) -> Option<WakeHit> {
        self.stats.hops += 1;
        let ms = hop.iter().map(|s| s * s).sum::<f32>() / HOP as f32;
        let db = 10.0 * (ms + 1e-12).log10();
        let loud = db > -48.0 && db > self.floor_db + 10.0;
        if !loud {
            // the floor follows quiet audio fast downward, slowly upward
            self.floor_db = if db < self.floor_db { 0.8 * self.floor_db + 0.2 * db.max(-100.0) } else { self.floor_db + 0.03 };
        }
        if loud {
            self.loud_run += 1;
            self.quiet_run = 0;
        } else {
            self.loud_run = 0;
            self.quiet_run += 1;
        }
        if !self.open {
            self.preroll.extend(hop.iter().copied());
            let excess = self.preroll.len().saturating_sub(PREROLL_SAMPLES);
            self.preroll.drain(..excess);
            if self.loud_run >= 2 {
                self.open = true;
                let pre: Vec<f32> = self.preroll.drain(..).collect();
                return self.feed(&pre);
            }
            return None;
        }
        let hit = self.feed(hop);
        if hit.is_some() {
            return hit;
        }
        if self.utterance.len() >= MAX_UTTERANCE {
            self.utterance.drain(..DROP_STEP);
            self.dropped += DROP_STEP;
            self.fx.cap_noise_floor(LONG_UTTERANCE_FLOOR_DB);
        }
        if self.quiet_run >= HANGOVER_HOPS {
            // the utterance ended: settle a pending candidate, else forget it
            let settled = self.flush_candidate();
            self.close_utterance();
            return settled;
        }
        None
    }

    fn feed(&mut self, samples: &[f32]) -> Option<WakeHit> {
        self.stats.gated_hops += (samples.len() / HOP).max(1) as u64;
        self.utterance.extend_from_slice(samples);
        let mut frames: Vec<(VoicedFrame, usize)> = Vec::new();
        // one hop analyses at most one frame; the voiced frame emitted is the
        // one two frames back (delta context), i.e. analysis frame `frames - 3`
        for chunk in samples.chunks(HOP) {
            let mut got = Vec::new();
            self.fx.push(chunk, |f| got.push((f.vec, f.raw)));
            let center = self.fx.frames.saturating_sub(3);
            frames.extend(got.into_iter().map(|v| (v, center)));
        }
        for ((v, raw), center) in frames {
            let f = scale(&fixed_cmn(&v, &raw, &self.model.prior), &self.model.inv_scale);
            let t = self.frames;
            self.frames += 1;
            self.stats.scored_frames += 1;
            let mut scores: Vec<f32> = self.model.templates.iter().zip(self.dtws.iter_mut()).map(|(tpl, d)| d.step(tpl, &f, t)).collect();
            // the word begins where the best template's path does
            let best = (0..scores.len()).min_by(|a, b| scores[*a].total_cmp(&scores[*b]));
            let began = best.map_or(t, |i| self.dtws[i].path_start()).min((t + 1).saturating_sub(WORD_MIN_FRAMES));
            let score = combine(&mut scores);
            if self.positions.len() >= POSITIONS_KEPT {
                self.positions.pop_front();
            }
            self.positions.push_back(center * HOP);
            let oldest = self.frames - self.positions.len();
            let start = self.positions[began.saturating_sub(oldest)].saturating_sub(WORD_LEAD_IN);
            // end of the analysis frame centred here
            let end = center * HOP + crate::speaker::FRAME_LEN;
            if let Some(h) = self.track(Candidate { score, start, end }) {
                return Some(h);
            }
        }
        None
    }

    fn track(&mut self, now: Candidate) -> Option<WakeHit> {
        match self.candidate {
            None if now.score >= self.threshold => return None,
            Some(best) if now.score >= best.score => {
                self.rising += 1;
                if self.rising >= RISE_FRAMES {
                    return self.flush_candidate();
                }
            }
            _ => {
                self.candidate = Some(now);
                self.rising = 0;
            }
        }
        None
    }

    fn flush_candidate(&mut self) -> Option<WakeHit> {
        let Candidate { score, start, end } = self.candidate.take()?;
        let end = end.saturating_sub(self.dropped).min(self.utterance.len());
        let start = start.saturating_sub(self.dropped).min(end);
        self.stats.detections += 1;
        Some(WakeHit { score, threshold: self.threshold, word: self.utterance[start..end].to_vec(), tail: self.utterance[end..].to_vec() })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::speaker::tests::{synth, Voice, SPEAKER_A};

    /// The keyword ("kra-tos": /a/ glide to /o/-ish) and other words as vowel sequences.
    pub(crate) const KEYWORD: [usize; 4] = [3, 0, 4, 2];
    const OTHERS: [[usize; 4]; 5] = [[1, 2, 3, 1], [2, 1, 0, 3], [4, 3, 1, 0], [0, 1, 1, 4], [2, 4, 3, 3]];

    /// Linear-interpolation time stretch (speaking rate variation).
    fn stretch(x: &[f32], factor: f32) -> Vec<f32> {
        let n = ((x.len() as f32) * factor) as usize;
        (0..n)
            .map(|i| {
                let p = i as f32 / factor;
                let k = p.floor() as usize;
                let f = p - k as f32;
                let a = x.get(k).copied().unwrap_or(0.0);
                let b = x.get(k + 1).copied().unwrap_or(a);
                a + (b - a) * f
            })
            .collect()
    }

    pub(crate) fn say(voice: Voice, vowels: &[usize], seed: u32, rate: f32) -> Vec<f32> {
        stretch(&synth(voice, vowels, seed), rate)
    }

    pub(crate) fn keyword_takes() -> Vec<Vec<f32>> {
        [(1u32, 1.0f32), (2, 0.92), (3, 1.08), (4, 0.97)].iter().map(|&(s, r)| say(SPEAKER_A, &KEYWORD, s, r)).collect()
    }

    pub(crate) fn trained() -> Arc<WakeModel> {
        use std::sync::OnceLock;
        static MODEL: OnceLock<Arc<WakeModel>> = OnceLock::new();
        MODEL.get_or_init(|| Arc::new(WakeModel::train("KRATOS", &keyword_takes()).expect("wake model trains"))).clone()
    }

    fn white(secs: f32, seed: u32, amp: f32) -> Vec<f32> {
        let mut s = seed.max(1);
        (0..(secs * RATE as f32) as usize)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * amp
            })
            .collect()
    }

    fn spot(audio: &[f32]) -> Option<WakeHit> {
        let mut sp = WakeSpotter::new(trained(), WakeSensitivity::Normal);
        let mut hit = None;
        for chunk in audio.chunks(320) {
            if let Some(h) = sp.push(chunk) {
                hit = Some(h);
                break;
            }
        }
        // trailing silence settles a candidate at the end of the stream
        if hit.is_none() {
            hit = sp.push(&vec![0.0; RATE as usize]);
        }
        hit
    }

    #[test]
    fn trains_and_calibrates_between_owner_and_lookalikes() {
        let m = trained();
        assert_eq!(m.takes(), 4);
        assert!(m.owner_mean.is_finite() && m.owner_mean > 0.0);
        assert!(m.impostor_floor > m.owner_mean, "lookalikes {} vs owner {}", m.impostor_floor, m.owner_mean);
        let (s, n, r) = (m.threshold(WakeSensitivity::Strict), m.threshold(WakeSensitivity::Normal), m.threshold(WakeSensitivity::Relaxed));
        assert!(s <= n && n <= r, "{s} {n} {r}");
        assert!(r < m.impostor_floor, "even relaxed stays under the lookalike floor");
        assert_eq!(WakeModel::train("KRATOS", &keyword_takes()[..2]).unwrap_err(), WakeTrainError::TooFewTakes(2));
        let mut bad = keyword_takes();
        bad[1] = vec![0.0; 16_000];
        assert!(matches!(WakeModel::train("KRATOS", &bad), Err(WakeTrainError::BadTake(1, WakeTakeQuality::TooQuiet))));
    }

    #[test]
    fn takes_of_very_different_length_are_refused() {
        let mut takes = keyword_takes();
        // under half as long as the others, but long enough to pass on its own
        takes[1] = say(SPEAKER_A, &KEYWORD[..2], 5, 0.75);
        assert_eq!(assess_wake_take(&takes[1]), WakeTakeQuality::Good);
        assert_eq!(WakeModel::train("KRATOS", &takes), Err(WakeTrainError::UnevenTakes), "an unusable file must not replace a good one");
    }

    #[test]
    fn a_phrase_across_the_buffer_limit_is_heard_and_cut_out() {
        // 5.2 s of another sound, a gap too short to close the gate, then the phrase across the 6 s mark
        let other = synth(SPEAKER_A, &[1; 29], 7);
        let mut audio = other[..other.len() - 4_800].to_vec();
        audio.extend_from_slice(&say(SPEAKER_A, &KEYWORD, 21, 1.0)[1_600..]);
        let hit = spot(&audio).expect("the phrase is heard");
        // 0.72 s of phrase, the lead-in and the last frame; none of the 5 s before it
        assert!((6_400..=20_000).contains(&hit.word.len()), "{} samples", hit.word.len());
    }

    #[test]
    fn model_bytes_round_trip_and_reject_damage() {
        let m = trained();
        let bytes = m.to_bytes();
        let back = WakeModel::from_bytes(&bytes).unwrap();
        assert_eq!(&back, m.as_ref());
        assert!(WakeModel::from_bytes(&bytes[..bytes.len() - 3]).is_err());
        assert!(WakeModel::from_bytes(b"nope").is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(WakeModel::from_bytes(&extra).is_err());
    }

    #[test]
    fn spots_new_takes_of_the_keyword() {
        for (seed, rate) in [(21u32, 1.0f32), (22, 0.9), (23, 1.1)] {
            let audio = say(SPEAKER_A, &KEYWORD, seed, rate);
            let hit = spot(&audio).unwrap_or_else(|| panic!("keyword seed {seed} rate {rate} not spotted"));
            assert!(hit.score < hit.threshold);
        }
    }

    #[test]
    fn ignores_other_words_noise_and_tones() {
        for (i, word) in OTHERS.iter().enumerate() {
            let audio = say(SPEAKER_A, word, 40 + i as u32, 1.0);
            assert!(spot(&audio).is_none(), "word {word:?} woke KRATOS");
        }
        // words sharing half or more of the phrase's sounds ("kra-…", "…tos")
        for (i, word) in [[3usize, 0, 1, 2], [0, 4, 2, 1]].iter().enumerate() {
            let audio = say(SPEAKER_A, word, 50 + i as u32, 1.0);
            assert!(spot(&audio).is_none(), "partial lookalike {word:?} woke KRATOS");
        }
        assert!(spot(&white(2.0, 9, 0.3)).is_none(), "white noise woke KRATOS");
        let tone: Vec<f32> = (0..32_000).map(|i| 0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / RATE as f32).sin()).collect();
        assert!(spot(&tone).is_none(), "a tone woke KRATOS");
        assert!(spot(&vec![0.0; 48_000]).is_none());
    }

    #[test]
    fn keeps_the_command_said_in_the_same_breath() {
        // "KRATOS <other word>" without a pause: the hit carries the command audio
        let kw = say(SPEAKER_A, &KEYWORD, 31, 1.0);
        let cmd = say(SPEAKER_A, &OTHERS[0], 32, 1.0);
        // trim the synth's silence so the two run together
        let kw_end = kw.len() - 4_000;
        let mut audio = kw[..kw_end].to_vec();
        audio.extend_from_slice(&cmd[4_000..]);
        let mut sp = WakeSpotter::new(trained(), WakeSensitivity::Normal);
        let mut hit = None;
        let mut pushed = 0usize;
        for chunk in audio.chunks(320) {
            pushed += chunk.len();
            if let Some(h) = sp.push(chunk) {
                hit = Some(h);
                break;
            }
        }
        let hit = hit.expect("keyword spotted mid-utterance");
        assert!(pushed < audio.len(), "detected before the utterance ended");
        // the word part ends near the keyword's end (within ~250 ms), the tail is the command
        let word_end_in_audio = pushed - hit.tail.len();
        let kw_speech_end = kw_end - 800;
        assert!(
            (word_end_in_audio as i64 - kw_speech_end as i64).abs() < 4_000,
            "word ends at {word_end_in_audio}, keyword speech ends near {kw_speech_end}"
        );
        assert!(!hit.word.is_empty());
    }

    #[test]
    fn take_quality_checks() {
        assert_eq!(assess_wake_take(&keyword_takes()[0]), WakeTakeQuality::Good);
        assert_eq!(assess_wake_take(&[]), WakeTakeQuality::TooQuiet);
        assert_eq!(assess_wake_take(&vec![0.001; 16_000]), WakeTakeQuality::TooQuiet);
        assert_eq!(assess_wake_take(&vec![1.0; 16_000]), WakeTakeQuality::Clipping);
        let long: Vec<f32> = (0..6).flat_map(|i| say(SPEAKER_A, &[0, 1, 2, 3, 4, 0], 60 + i, 1.0)).collect();
        assert_eq!(assess_wake_take(&long), WakeTakeQuality::TooLong);
        assert_eq!(WakeSensitivity::parse("RELAXED"), Some(WakeSensitivity::Relaxed));
        assert_eq!(WakeSensitivity::parse("paranoid"), None);
    }

    #[test]
    fn stays_within_the_cpu_budget() {
        // 12 s of continuous speech-like audio (the worst case: the gate never closes)
        let mut audio = Vec::new();
        let mut i = 0u32;
        while audio.len() < RATE as usize * 12 {
            audio.extend(say(SPEAKER_A, &OTHERS[(i % 5) as usize], 100 + i, 1.0));
            i += 1;
        }
        let secs = audio.len() as f64 / f64::from(RATE);
        // release builds: < 1 % of one core; unoptimised test builds get a looser bound
        let budget = if cfg!(debug_assertions) { 0.25 } else { 0.01 };
        // the fastest of several runs: a pause by the scheduler is not the spotter's cost
        let mut share = f64::INFINITY;
        for _ in 0..5 {
            let mut sp = WakeSpotter::new(trained(), WakeSensitivity::Normal);
            let t0 = std::time::Instant::now();
            for chunk in audio.chunks(320) {
                let _ = sp.push(chunk);
            }
            share = share.min(t0.elapsed().as_secs_f64() / secs);
            assert!(sp.stats.scored_frames > 500, "the DTW ran: {:?}", sp.stats);
            assert!(sp.stats.scored_frames <= sp.stats.hops, "every frame is scored once: {:?}", sp.stats);
            if share < budget {
                break;
            }
        }
        assert!(share < budget, "wake spotting used {:.2} % of a core", share * 100.0);
        // silence never reaches the MFCC front end
        let mut quiet = WakeSpotter::new(trained(), WakeSensitivity::Normal);
        let _ = quiet.push(&white(5.0, 3, 0.0005));
        assert_eq!(quiet.stats.scored_frames, 0);
        assert!(quiet.stats.gated_hops < 10, "{:?}", quiet.stats);
    }
}
