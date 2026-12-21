//! Live audio spectra for the HUD's reactor rings.
//!
//! A [`SpectrumAnalyzer`] keeps the most recent [`FFT_SIZE`] samples of one
//! stream — the microphone as it is captured, or speech as the output device
//! plays it — and, on the voice worker thread (never inside an audio
//! callback), runs a Hann-windowed radix-2 FFT, folds the power spectrum into
//! [`SPECTRUM_BINS`] log-spaced bands from [`LOW_HZ`] to [`HIGH_HZ`], converts
//! every band to dBFS with a gentle +[`TILT_DB_PER_OCTAVE`] dB/octave tilt
//! (speech falls off above ~500 Hz; the tilt keeps the upper half of the ring
//! readable), maps [`FLOOR_DB`]..[`CEILING_DB`] onto 0..1 and smooths each band
//! with separate attack and release time constants. Silence decays smoothly to
//! exactly zero. All buffers are allocated once: an analysis does no heap work.

use kratos_core::SPECTRUM_BINS;

/// FFT length: 21 ms of audio at 48 kHz, 64 ms at 16 kHz.
pub const FFT_SIZE: usize = 1024;
/// Lower edge of the first band.
pub const LOW_HZ: f32 = 80.0;
/// Upper edge of the last band.
pub const HIGH_HZ: f32 = 8_000.0;
/// Band level (after tilt) shown as 0.
pub const FLOOR_DB: f32 = -80.0;
/// Band level (after tilt) shown as 1.
pub const CEILING_DB: f32 = -20.0;
/// Display tilt relative to 1 kHz.
pub const TILT_DB_PER_OCTAVE: f32 = 3.0;
/// Rise time constant of a band.
pub const ATTACK_SECS: f32 = 0.03;
/// Fall time constant of a band.
pub const RELEASE_SECS: f32 = 0.2;
/// Smoothed values below this snap to zero so idle rings are truly flat.
const ZERO_SNAP: f32 = 0.002;
/// Windows quieter than this (mean square, ≈ −100 dBFS) skip the FFT.
const SILENT_POWER: f32 = 1e-10;

/// Edge `i` (0..=`SPECTRUM_BINS`) of the band layout in Hz: band `i` spans
/// `band_edge_hz(i)..band_edge_hz(i + 1)`.
pub fn band_edge_hz(i: usize) -> f32 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf(i as f32 / SPECTRUM_BINS as f32)
}

/// The band a frequency falls into, or `None` outside 80 Hz..8 kHz.
pub fn band_of(hz: f32) -> Option<usize> {
    if !(LOW_HZ..HIGH_HZ).contains(&hz) {
        return None;
    }
    let position = (hz / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln() * SPECTRUM_BINS as f32;
    Some((position.floor().max(0.0) as usize).min(SPECTRUM_BINS - 1))
}

/// In-place iterative radix-2 decimation-in-time FFT with precomputed
/// twiddle factors and bit-reversal permutation.
#[derive(Debug, Clone)]
pub(crate) struct Fft {
    n: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
    reversed: Vec<usize>,
}

impl Fft {
    /// A transform of `n` points (rounded up to a power of two, minimum 2).
    pub(crate) fn new(n: usize) -> Self {
        let n = n.max(2).next_power_of_two();
        let bits = n.trailing_zeros();
        let reversed = (0..n).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect();
        let (cos, sin) = (0..n / 2)
            .map(|k| {
                let angle = std::f64::consts::TAU * k as f64 / n as f64;
                (angle.cos() as f32, angle.sin() as f32)
            })
            .unzip();
        Self { n, cos, sin, reversed }
    }

    pub(crate) fn size(&self) -> usize {
        self.n
    }

    /// Forward transform of `re + i·im`. Both slices must hold exactly
    /// `size()` values; anything else is left untouched.
    pub(crate) fn forward(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        if re.len() != n || im.len() != n {
            return;
        }
        for (i, &j) in self.reversed.iter().enumerate() {
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut size = 2;
        while size <= n {
            let half = size / 2;
            let stride = n / size;
            for start in (0..n).step_by(size) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * stride], -self.sin[k * stride]);
                    let a = start + k;
                    let b = a + half;
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            size *= 2;
        }
    }
}

/// How FFT bins fold into the 48 display bands at one sample rate: every band
/// is the mean power density over its frequency span, with fractional
/// weights at the edges and linear interpolation for bands narrower than a
/// bin, so neighbouring low bands never collapse into identical steps.
#[derive(Debug, Clone)]
struct BandMap {
    taps: Vec<(usize, f32)>,
    ranges: [(usize, usize); SPECTRUM_BINS],
    tilt_db: [f32; SPECTRUM_BINS],
}

impl BandMap {
    fn new(rate: u32, n: usize) -> Self {
        let rate = rate.max(1) as f32;
        let bin_hz = rate / n as f32;
        let last_bin = n / 2;
        let nyquist = rate / 2.0;
        let mut taps = Vec::with_capacity(n / 2 + 2 * SPECTRUM_BINS);
        let mut ranges = [(0, 0); SPECTRUM_BINS];
        let mut tilt_db = [0.0; SPECTRUM_BINS];
        for (band, (range, tilt)) in ranges.iter_mut().zip(tilt_db.iter_mut()).enumerate() {
            let lo = band_edge_hz(band);
            let hi = band_edge_hz(band + 1).min(nyquist);
            *tilt = TILT_DB_PER_OCTAVE * ((lo * band_edge_hz(band + 1)).sqrt() / 1_000.0).log2();
            let start = taps.len();
            if hi > lo {
                let (a, b) = (lo / bin_hz, hi / bin_hz);
                if b - a < 1.0 {
                    let centre = 0.5 * (a + b);
                    let k0 = centre.floor();
                    let t = centre - k0;
                    let k0 = k0 as usize;
                    if k0 <= last_bin {
                        taps.push((k0, 1.0 - t));
                    }
                    if t > 0.0 && k0 < last_bin {
                        taps.push((k0 + 1, t));
                    }
                } else {
                    // Bin k covers [k - ½, k + ½) in bin units.
                    let first = (a + 0.5).floor() as usize;
                    let last = ((b + 0.5).floor() as usize).min(last_bin);
                    for k in first..=last {
                        let overlap = (b.min(k as f32 + 0.5) - a.max(k as f32 - 0.5)).max(0.0);
                        if overlap > 0.0 {
                            taps.push((k, overlap / (b - a)));
                        }
                    }
                }
            }
            *range = (start, taps.len());
        }
        Self { taps, ranges, tilt_db }
    }

    fn weights(&self, band: usize) -> &[(usize, f32)] {
        let (start, end) = self.ranges[band];
        &self.taps[start..end]
    }
}

/// One stream's live spectrum: sliding window, analysis and smoothing.
#[derive(Debug, Clone)]
pub struct SpectrumAnalyzer {
    rate: u32,
    fft: Fft,
    window: Vec<f32>,
    map: BandMap,
    ring: Vec<f32>,
    write: usize,
    fresh: usize,
    re: Vec<f32>,
    im: Vec<f32>,
    target: [f32; SPECTRUM_BINS],
    smooth: [f32; SPECTRUM_BINS],
    /// The last published frame was all zeros (nothing more to publish).
    rested: bool,
}

impl SpectrumAnalyzer {
    /// An analyzer for audio sampled at `rate` Hz.
    pub fn new(rate: u32) -> Self {
        let fft = Fft::new(FFT_SIZE);
        let n = fft.size();
        // Periodic Hann: its coherent gain is exactly ½.
        let window = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        Self {
            rate: rate.max(1),
            map: BandMap::new(rate, n),
            fft,
            window,
            ring: vec![0.0; n],
            write: 0,
            fresh: 0,
            re: vec![0.0; n],
            im: vec![0.0; n],
            target: [0.0; SPECTRUM_BINS],
            smooth: [0.0; SPECTRUM_BINS],
            rested: true,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Follow a stream that changed sample rate (another device): the band
    /// map is rebuilt and the old window discarded. No-op for the same rate.
    pub fn set_rate(&mut self, rate: u32) {
        let rate = rate.max(1);
        if rate == self.rate {
            return;
        }
        self.rate = rate;
        self.map = BandMap::new(rate, self.fft.size());
        self.ring.fill(0.0);
        self.write = 0;
        self.fresh = 0;
    }

    /// Append samples to the sliding window; non-finite values count as silence.
    pub fn push(&mut self, samples: &[f32]) {
        let n = self.ring.len();
        let tail = &samples[samples.len().saturating_sub(n)..];
        for &s in tail {
            self.ring[self.write] = if s.is_finite() { s } else { 0.0 };
            self.write = (self.write + 1) % n;
        }
        self.fresh = self.fresh.saturating_add(samples.len());
    }

    /// Samples pushed since the last [`analyze`](Self::analyze).
    pub fn fresh(&self) -> usize {
        self.fresh
    }

    /// Analyse the current window into normalised band levels (unsmoothed).
    pub fn analyze(&mut self) -> [f32; SPECTRUM_BINS] {
        self.fresh = 0;
        let n = self.ring.len();
        let mut mean = 0.0f32;
        let mut power = 0.0f32;
        for i in 0..n {
            let s = self.ring[(self.write + i) % n];
            self.re[i] = s;
            mean += s;
            power += s * s;
        }
        mean /= n as f32;
        let mut bands = [0.0; SPECTRUM_BINS];
        if power / n as f32 - mean * mean <= SILENT_POWER {
            return bands;
        }
        // Remove DC (a mic offset would otherwise leak into the lowest band).
        for ((re, im), w) in self.re.iter_mut().zip(self.im.iter_mut()).zip(&self.window) {
            *re = (*re - mean) * w;
            *im = 0.0;
        }
        self.fft.forward(&mut self.re, &mut self.im);
        // |X| / (N/4) is the amplitude of a sine centred on the bin.
        let scale = 4.0 / n as f32;
        for (band, out) in bands.iter_mut().enumerate() {
            let mut sum = 0.0f32;
            for &(bin, weight) in self.map.weights(band) {
                let (re, im) = (self.re[bin] * scale, self.im[bin] * scale);
                sum += weight * (re * re + im * im);
            }
            let db = 10.0 * sum.max(1e-14).log10() + self.map.tilt_db[band];
            let level = (db - FLOOR_DB) / (CEILING_DB - FLOOR_DB);
            *out = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        }
        bands
    }

    /// One display frame: analyse fresh audio while `active`, hold the last
    /// analysis while active but between deliveries, release toward silence
    /// otherwise. Returns the bands to publish, or `None` once they rest at
    /// zero (and were already published as zero).
    pub fn frame(&mut self, active: bool, dt: f32) -> Option<&[f32; SPECTRUM_BINS]> {
        if active {
            if self.fresh > 0 {
                self.target = self.analyze();
            }
        } else {
            self.target = [0.0; SPECTRUM_BINS];
            self.fresh = 0;
        }
        let silent_target = self.target.iter().all(|v| *v == 0.0);
        if silent_target && self.rested {
            return None;
        }
        self.advance(dt);
        self.rested = self.smooth.iter().all(|v| *v == 0.0);
        Some(&self.smooth)
    }

    /// Attack/release smoothing of the published bands toward the target.
    fn advance(&mut self, dt: f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.5) } else { 0.0 };
        let rise = 1.0 - (-dt / ATTACK_SECS).exp();
        let fall = 1.0 - (-dt / RELEASE_SECS).exp();
        for (current, target) in self.smooth.iter_mut().zip(&self.target) {
            let k = if *target > *current { rise } else { fall };
            *current += (*target - *current) * k;
            if *current < ZERO_SNAP && *target == 0.0 {
                *current = 0.0;
            }
        }
    }

    /// The bands as last published.
    pub fn bands(&self) -> &[f32; SPECTRUM_BINS] {
        &self.smooth
    }

    /// True once the published bands rest at zero.
    pub fn is_resting(&self) -> bool {
        self.rested
    }

    /// Drop all history and rest at zero immediately.
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write = 0;
        self.fresh = 0;
        self.target = [0.0; SPECTRUM_BINS];
        self.smooth = [0.0; SPECTRUM_BINS];
        self.rested = true;
    }
}

/// One-shot spectrum of a buffer (its last [`FFT_SIZE`] samples), unsmoothed.
pub fn analyze_once(samples: &[f32], rate: u32) -> [f32; SPECTRUM_BINS] {
    let mut analyzer = SpectrumAnalyzer::new(rate);
    analyzer.push(samples);
    analyzer.analyze()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, rate: u32, amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f32::consts::TAU * freq * i as f32 / rate as f32).sin() * amp).collect()
    }

    fn argmax(bands: &[f32]) -> usize {
        bands.iter().enumerate().fold(0, |best, (i, v)| if *v > bands[best] { i } else { best })
    }

    /// Deterministic pseudo-random samples (xorshift) in -1..1.
    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut x = seed.max(1);
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn fft_matches_a_naive_dft() {
        let n = 64;
        let fft = Fft::new(n);
        let input = noise(n, 7);
        let mut re = input.clone();
        let mut im = vec![0.0; n];
        fft.forward(&mut re, &mut im);
        for k in 0..n {
            let (mut sr, mut si) = (0.0f64, 0.0f64);
            for (t, x) in input.iter().enumerate() {
                let angle = -std::f64::consts::TAU * (k * t) as f64 / n as f64;
                sr += f64::from(*x) * angle.cos();
                si += f64::from(*x) * angle.sin();
            }
            assert!((f64::from(re[k]) - sr).abs() < 1e-3, "re[{k}] {} vs {sr}", re[k]);
            assert!((f64::from(im[k]) - si).abs() < 1e-3, "im[{k}] {} vs {si}", im[k]);
        }
        // Mismatched buffers are refused rather than indexed out of bounds.
        let mut short = vec![1.0; 10];
        let mut short_im = vec![0.0; 10];
        fft.forward(&mut short, &mut short_im);
        assert_eq!(short, vec![1.0; 10]);
        assert_eq!(Fft::new(1000).size(), 1024);
    }

    #[test]
    fn band_layout_is_log_spaced_from_80_hz_to_8_khz() {
        assert!((band_edge_hz(0) - LOW_HZ).abs() < 1e-3);
        assert!((band_edge_hz(SPECTRUM_BINS) - HIGH_HZ).abs() < 0.5);
        let ratio = band_edge_hz(1) / band_edge_hz(0);
        for i in 0..SPECTRUM_BINS {
            assert!((band_edge_hz(i + 1) / band_edge_hz(i) - ratio).abs() < 1e-4, "constant ratio at {i}");
        }
        assert_eq!(band_of(80.0), Some(0));
        assert_eq!(band_of(7_999.0), Some(SPECTRUM_BINS - 1));
        assert_eq!(band_of(79.0), None);
        assert_eq!(band_of(8_000.0), None);
        // 1 kHz sits just past the middle of a 100:1 log span.
        assert_eq!(band_of(1_000.0), Some(26));
    }

    #[test]
    fn band_weights_cover_each_band_once() {
        for rate in [16_000u32, 24_000, 44_100, 48_000] {
            let map = BandMap::new(rate, FFT_SIZE);
            for band in 0..SPECTRUM_BINS {
                let w = map.weights(band);
                assert!(!w.is_empty(), "band {band} at {rate} Hz has no bins");
                let sum: f32 = w.iter().map(|(_, x)| x).sum();
                assert!((sum - 1.0).abs() < 1e-3, "band {band} at {rate} Hz weighs {sum}");
                assert!(w.iter().all(|(bin, x)| *bin <= FFT_SIZE / 2 && *x > 0.0));
            }
        }
        // Below 16 kHz the top bands lie above Nyquist and stay empty.
        let low = BandMap::new(8_000, FFT_SIZE);
        assert!(low.weights(SPECTRUM_BINS - 1).is_empty());
        assert!(!low.weights(0).is_empty());
    }

    #[test]
    fn pure_tones_land_in_their_band() {
        for rate in [16_000u32, 48_000] {
            for freq in [100.0f32, 250.0, 440.0, 1_000.0, 2_500.0, 6_000.0] {
                // −26 dBFS: loud enough to read clearly, quiet enough not to clip the display.
                let bands = analyze_once(&tone(freq, rate, 0.05, FFT_SIZE), rate);
                let expected = band_of(freq).unwrap();
                let peak = argmax(&bands);
                assert!(peak.abs_diff(expected) <= 1, "{freq} Hz at {rate} Hz peaked in band {peak}, expected {expected}: {bands:?}");
                assert!(bands[peak] > 0.5 && bands[peak] < 1.0, "a −26 dBFS tone reads clearly: {}", bands[peak]);
                // Bands two octaves or more away stay near the floor (Hann sidelobes fall fast).
                for (i, v) in bands.iter().enumerate() {
                    let centre = (band_edge_hz(i) * band_edge_hz(i + 1)).sqrt();
                    if (centre / freq).log2().abs() > 2.0 {
                        assert!(*v < 0.35, "{freq} Hz at {rate} Hz leaked {v} into band {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn levels_follow_loudness() {
        let rate = 16_000;
        let loud = analyze_once(&tone(500.0, rate, 0.05, FFT_SIZE), rate);
        let quiet = analyze_once(&tone(500.0, rate, 0.0005, FFT_SIZE), rate);
        let b = band_of(500.0).unwrap();
        // 40 dB quieter = 40/60 of the display range lower.
        let drop = loud[b] - quiet[b];
        assert!((drop - 40.0 / 60.0).abs() < 0.05, "drop {drop}");
    }

    #[test]
    fn silence_dc_and_garbage_read_as_zero() {
        let rate = 48_000;
        assert_eq!(analyze_once(&vec![0.0; FFT_SIZE], rate), [0.0; SPECTRUM_BINS]);
        assert_eq!(analyze_once(&vec![0.25; FFT_SIZE], rate), [0.0; SPECTRUM_BINS], "a pure DC offset is not sound");
        assert_eq!(analyze_once(&[], rate), [0.0; SPECTRUM_BINS]);
        let mut garbage = tone(300.0, rate, 0.4, FFT_SIZE);
        garbage[10] = f32::NAN;
        garbage[20] = f32::INFINITY;
        let bands = analyze_once(&garbage, rate);
        assert!(bands.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{bands:?}");
        let loud = analyze_once(&vec![1.0e6; FFT_SIZE], rate);
        assert!(loud.iter().all(|v| v.is_finite()));
        let hot = analyze_once(&noise(FFT_SIZE, 3).iter().map(|x| x * 50.0).collect::<Vec<_>>(), rate);
        assert!(hot.iter().all(|v| v.is_finite() && *v <= 1.0));
    }

    #[test]
    fn smoothing_attacks_fast_releases_slow_and_rests_at_zero() {
        let rate = 16_000;
        let mut a = SpectrumAnalyzer::new(rate);
        assert!(a.frame(false, 0.016).is_none(), "an idle analyzer publishes nothing");
        a.push(&tone(1_000.0, rate, 0.5, FFT_SIZE));
        let b = band_of(1_000.0).unwrap();
        let first = a.frame(true, 0.016).map(|x| x[b]).unwrap();
        let target = analyze_once(&tone(1_000.0, rate, 0.5, FFT_SIZE), rate)[b];
        assert!(first > 0.3 * target && first < target, "attack is fast but not instant: {first} of {target}");
        // Held between deliveries: no fresh samples while active keeps rising toward the last analysis.
        let held = a.frame(true, 0.016).map(|x| x[b]).unwrap();
        assert!(held > first);
        // Release: falls, more slowly than it rose.
        let before = a.bands()[b];
        let after = a.frame(false, 0.016).map(|x| x[b]).unwrap();
        assert!(after < before && before - after < first, "release {before} → {after} is slower than the attack {first}");
        let mut frames = 0;
        while a.frame(false, 0.016).is_some() {
            frames += 1;
            assert!(frames < 200, "the release must reach zero");
        }
        assert!(a.is_resting());
        assert_eq!(a.bands(), &[0.0; SPECTRUM_BINS]);
        assert!(a.frame(false, 0.016).is_none(), "zero is published once, then nothing");
        // Active but silent input also comes to rest.
        a.push(&vec![0.0; FFT_SIZE]);
        assert!(a.frame(true, 0.016).is_none());
    }

    #[test]
    fn rate_changes_rebuild_the_map_and_reset_clears() {
        let mut a = SpectrumAnalyzer::new(16_000);
        a.push(&tone(440.0, 16_000, 0.5, FFT_SIZE));
        assert!(a.fresh() > 0);
        a.set_rate(48_000);
        assert_eq!(a.rate(), 48_000);
        assert_eq!(a.fresh(), 0);
        a.push(&tone(3_000.0, 48_000, 0.5, FFT_SIZE));
        let bands = a.analyze();
        assert!(argmax(&bands).abs_diff(band_of(3_000.0).unwrap()) <= 1);
        assert!(a.frame(true, 0.05).is_none(), "nothing fresh since that analysis and nothing shown yet");
        a.push(&tone(3_000.0, 48_000, 0.5, FFT_SIZE));
        assert!(a.frame(true, 0.05).is_some());
        assert!(!a.is_resting());
        a.reset();
        assert!(a.is_resting() && a.bands().iter().all(|v| *v == 0.0));
        // Pushing more than a window keeps only the newest samples.
        let mut long = tone(200.0, 48_000, 0.5, FFT_SIZE * 3);
        long.extend(tone(5_000.0, 48_000, 0.5, FFT_SIZE));
        a.push(&long);
        assert!(argmax(&a.analyze()).abs_diff(band_of(5_000.0).unwrap()) <= 1);
    }
}
