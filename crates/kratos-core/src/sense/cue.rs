//! The sound of KRATOS: a few short cues, synthesised here.
//!
//! One key (D major pentatonic), a soft raised-cosine attack, a bell-like
//! decay, nothing longer than 400 ms. No samples, no files. [`CueMapper`]
//! decides which cue an event deserves; the app decides whether it may be
//! heard right now.

use crate::events::{FeedKind, KratosEvent};
use crate::sense::SenseNote;
use crate::types::AssistantMode;
use std::f32::consts::TAU;

pub const SAMPLE_RATE: u32 = 48_000;
/// Peak amplitude at full volume (about -4 dBFS).
pub const FULL_PEAK: f32 = 0.6;
const ATTACK_MS: f32 = 12.0;
const RELEASE_MS: f32 = 30.0;

const D4: f32 = 293.665;
const A4: f32 = 440.0;
const D5: f32 = 587.330;
const E5: f32 = 659.255;
const FS5: f32 = 739.989;
const A5: f32 = 880.0;
const B5: f32 = 987.767;
const D6: f32 = 1174.659;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cue {
    /// The microphone opened.
    Listen,
    /// What you said was heard.
    Understood,
    /// A task is taking a moment.
    Working,
    Done,
    /// Waiting for your approval.
    NeedsYou,
    Stopped,
    /// A phone or device paired.
    Linked,
}

/// `(start ms, frequency Hz, length ms)`.
type Note = (f32, f32, f32);

impl Cue {
    pub const ALL: [Cue; 7] = [Cue::Listen, Cue::Understood, Cue::Working, Cue::Done, Cue::NeedsYou, Cue::Stopped, Cue::Linked];

    pub fn name(self) -> &'static str {
        match self {
            Self::Listen => "listen",
            Self::Understood => "understood",
            Self::Working => "working",
            Self::Done => "done",
            Self::NeedsYou => "needs-you",
            Self::Stopped => "stopped",
            Self::Linked => "linked",
        }
    }

    pub fn notes(self) -> &'static [Note] {
        match self {
            Self::Listen => &[(0.0, A4, 130.0), (75.0, D5, 190.0)],
            Self::Understood => &[(0.0, FS5, 90.0), (55.0, A5, 140.0)],
            Self::Working => &[(0.0, D5, 220.0)],
            Self::Done => &[(0.0, D5, 130.0), (70.0, FS5, 150.0), (140.0, A5, 250.0)],
            Self::NeedsYou => &[(0.0, E5, 160.0), (130.0, B5, 260.0)],
            Self::Stopped => &[(0.0, A4, 140.0), (80.0, D4, 260.0)],
            Self::Linked => &[(0.0, D5, 140.0), (80.0, A5, 160.0), (160.0, D6, 230.0)],
        }
    }

    /// Relative loudness: routine cues sit further back than ones that need you.
    fn weight(self) -> f32 {
        match self {
            Self::NeedsYou | Self::Stopped => 1.0,
            Self::Listen | Self::Done | Self::Linked => 0.8,
            Self::Understood => 0.6,
            Self::Working => 0.45,
        }
    }

    pub fn length_ms(self) -> f32 {
        self.notes().iter().map(|(start, _, len)| start + len).fold(0.0, f32::max)
    }
}

/// Mono samples at [`SAMPLE_RATE`]; `volume` 0..1. Silent volume renders nothing.
pub fn render(cue: Cue, volume: f32) -> Vec<f32> {
    let volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 0.0 };
    if volume <= 0.0 {
        return Vec::new();
    }
    let per_ms = SAMPLE_RATE as f32 / 1000.0;
    let mut out = vec![0.0f32; (cue.length_ms() * per_ms).ceil() as usize];
    for &(start_ms, freq, len_ms) in cue.notes() {
        let start = (start_ms * per_ms) as usize;
        let len = (len_ms * per_ms) as usize;
        let tau = len_ms / 3.5;
        for i in 0..len.min(out.len().saturating_sub(start)) {
            let ms = i as f32 / per_ms;
            let t = i as f32 / SAMPLE_RATE as f32;
            let raised = |x: f32| 0.5 - 0.5 * (std::f32::consts::PI * x.clamp(0.0, 1.0)).cos();
            let env = raised(ms / ATTACK_MS) * raised((len - 1 - i) as f32 / per_ms / RELEASE_MS) * (-ms / tau).exp();
            // two quiet, faster-fading harmonics give it a glassy edge
            let tone = (TAU * freq * t).sin()
                + 0.16 * (TAU * 2.0 * freq * t).sin() * (-ms / (tau * 0.5)).exp()
                + 0.05 * (TAU * 3.0 * freq * t).sin() * (-ms / (tau * 0.35)).exp();
            out[start + i] += env * tone;
        }
    }
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.0 {
        let gain = FULL_PEAK * volume * cue.weight() / peak;
        out.iter_mut().for_each(|s| *s *= gain);
    }
    out
}

/// A cue and how long to wait before playing it. A later cue, or
/// [`Heard::Hush`], cancels one that is still waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Play {
        cue: Cue,
        after_ms: u64,
    },
    /// KRATOS is about to speak (or the turn failed): drop what is waiting.
    Hush,
}

/// "Working" is only worth a sound when the task is not instant.
pub const WORKING_AFTER_MS: u64 = 900;
/// "Done" waits this long so a spoken reply can cancel it.
pub const DONE_AFTER_MS: u64 = 350;

/// Feed titles of a turn that was called off: it ends in Idle too, but nothing is done.
const CALLED_OFF: [&str; 4] = ["Cancelled", "Confirmation unavailable", "STOP", "Stop"];

/// Turns the event stream into cues.
#[derive(Debug, Default)]
pub struct CueMapper {
    mode: Option<AssistantMode>,
    executed: bool,
    failed: bool,
    confirm: Option<String>,
}

impl CueMapper {
    pub fn observe(&mut self, event: &KratosEvent) -> Option<Heard> {
        let play = |cue, after_ms| Some(Heard::Play { cue, after_ms });
        match event {
            KratosEvent::Mode { mode } => {
                let before = self.mode.replace(*mode);
                if before == Some(*mode) {
                    return None;
                }
                match mode {
                    AssistantMode::Listening => {
                        (self.executed, self.failed) = (false, false);
                        // only when the owner starts: not at every turn of a conversation
                        if matches!(before, None | Some(AssistantMode::Idle)) {
                            play(Cue::Listen, 0)
                        } else {
                            Some(Heard::Hush)
                        }
                    }
                    AssistantMode::Thinking => {
                        (before == Some(AssistantMode::Listening)).then_some(Heard::Play { cue: Cue::Understood, after_ms: 0 })
                    }
                    AssistantMode::Executing => {
                        if self.confirm.is_some() {
                            return None;
                        }
                        self.executed = true;
                        play(Cue::Working, WORKING_AFTER_MS)
                    }
                    AssistantMode::Idle => {
                        let (executed, failed) = (std::mem::take(&mut self.executed), std::mem::take(&mut self.failed));
                        if executed && !failed {
                            play(Cue::Done, DONE_AFTER_MS)
                        } else {
                            Some(Heard::Hush)
                        }
                    }
                    AssistantMode::Speaking => {
                        self.executed = false;
                        Some(Heard::Hush)
                    }
                    _ => None,
                }
            }
            KratosEvent::Feed { entry } => {
                match entry.kind {
                    FeedKind::Error => self.failed = true,
                    FeedKind::Result => self.failed = false,
                    FeedKind::Safety if CALLED_OFF.contains(&entry.title.as_str()) => self.executed = false,
                    _ => {}
                }
                None
            }
            KratosEvent::Confirm { pending } => {
                let id = pending.as_ref().map(|p| p.id.clone());
                let fresh = id.is_some() && id != self.confirm;
                self.confirm = id;
                fresh.then_some(Heard::Play { cue: Cue::NeedsYou, after_ms: 0 })
            }
            KratosEvent::Sense { note: SenseNote::Linked { .. } } => play(Cue::Linked, 0),
            KratosEvent::Sense { note: SenseNote::ClipboardSwap { .. } } => play(Cue::NeedsYou, 0),
            KratosEvent::Halted { .. } => {
                self.executed = false;
                play(Cue::Stopped, 0)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Power of `freq` in `samples` (Goertzel).
    fn power(samples: &[f32], freq: f32) -> f32 {
        let coeff = 2.0 * (TAU * freq / SAMPLE_RATE as f32).cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &x in samples {
            let s0 = x + coeff * s1 - s2;
            (s2, s1) = (s1, s0);
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2) / samples.len() as f32
    }

    #[test]
    fn every_cue_is_short_soft_unclipped_and_in_key() {
        let key = [D4, A4, D5, E5, FS5, A5, B5, D6];
        for cue in Cue::ALL {
            let s = render(cue, 1.0);
            let ms = s.len() as f32 / 48.0;
            assert!(ms < 400.0, "{} is {ms} ms", cue.name());
            let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak <= FULL_PEAK + 1e-4 && peak > 0.2, "{} peak {peak}", cue.name());
            assert!(s[0].abs() < 1e-3 && s[s.len() - 1].abs() < 1e-3, "{} clicks at an end", cue.name());
            // soft attack: the first millisecond stays well under the peak
            assert!(s[..48].iter().all(|v| v.abs() < peak * 0.1), "{} attack", cue.name());
            let dc = s.iter().sum::<f32>() / s.len() as f32;
            assert!(dc.abs() < 2e-3, "{} dc {dc}", cue.name());
            for (_, freq, _) in cue.notes() {
                assert!(key.contains(freq), "{} leaves the key", cue.name());
                assert!(power(&s, *freq) > 8.0 * power(&s, 3_300.0), "{} lacks {freq} Hz", cue.name());
            }
        }
    }

    #[test]
    fn volume_scales_and_zero_is_silence() {
        let loud = render(Cue::Done, 1.0);
        let soft = render(Cue::Done, 0.35);
        assert_eq!(loud.len(), soft.len());
        assert!((soft[2_000] - loud[2_000] * 0.35).abs() < 1e-4);
        assert!(render(Cue::Done, 0.0).is_empty());
        assert!(render(Cue::Done, f32::NAN).is_empty());
    }

    fn mode(m: &mut CueMapper, to: AssistantMode) -> Option<Heard> {
        m.observe(&KratosEvent::Mode { mode: to })
    }

    #[test]
    fn a_spoken_task_sounds_listen_understood_working_done() {
        let mut m = CueMapper::default();
        assert_eq!(mode(&mut m, AssistantMode::Listening), Some(Heard::Play { cue: Cue::Listen, after_ms: 0 }));
        assert_eq!(mode(&mut m, AssistantMode::Listening), None, "not twice");
        assert_eq!(mode(&mut m, AssistantMode::Thinking), Some(Heard::Play { cue: Cue::Understood, after_ms: 0 }));
        assert_eq!(mode(&mut m, AssistantMode::Executing), Some(Heard::Play { cue: Cue::Working, after_ms: WORKING_AFTER_MS }));
        assert_eq!(mode(&mut m, AssistantMode::Idle), Some(Heard::Play { cue: Cue::Done, after_ms: DONE_AFTER_MS }));
    }

    #[test]
    fn typed_chat_and_failures_stay_quiet_and_speech_hushes() {
        let mut m = CueMapper::default();
        assert_eq!(mode(&mut m, AssistantMode::Thinking), None, "typed: you can see it");
        assert_eq!(mode(&mut m, AssistantMode::Idle), Some(Heard::Hush));
        let _ = mode(&mut m, AssistantMode::Executing);
        m.observe(&KratosEvent::Feed {
            entry: crate::events::FeedEntry {
                kind: FeedKind::Error,
                title: "open_app".into(),
                detail: "no".into(),
                ok: Some(false),
                elapsed_ms: None,
                at_unix_ms: 0,
            },
        });
        assert_eq!(mode(&mut m, AssistantMode::Idle), Some(Heard::Hush), "a failure is not done");
        let _ = mode(&mut m, AssistantMode::Executing);
        assert_eq!(mode(&mut m, AssistantMode::Speaking), Some(Heard::Hush));
        assert_eq!(mode(&mut m, AssistantMode::Idle), Some(Heard::Hush));
    }

    #[test]
    fn a_declined_card_and_a_stopped_task_are_not_done() {
        let safety = |title: &str| KratosEvent::Feed {
            entry: crate::events::FeedEntry {
                kind: FeedKind::Safety,
                title: title.into(),
                detail: String::new(),
                ok: Some(true),
                elapsed_ms: None,
                at_unix_ms: 0,
            },
        };
        for title in ["Cancelled", "STOP", "Stop"] {
            let mut m = CueMapper::default();
            let _ = mode(&mut m, AssistantMode::Executing);
            m.observe(&safety(title));
            assert_eq!(mode(&mut m, AssistantMode::Idle), Some(Heard::Hush), "{title}");
        }
        // an approved card goes on and is done
        let mut m = CueMapper::default();
        let _ = mode(&mut m, AssistantMode::Executing);
        m.observe(&KratosEvent::Confirm { pending: None });
        m.observe(&safety("CONFIRMED"));
        assert_eq!(mode(&mut m, AssistantMode::Idle), Some(Heard::Play { cue: Cue::Done, after_ms: DONE_AFTER_MS }));
    }

    #[test]
    fn hard_stop_sounds_stopped() {
        let mut m = CueMapper::default();
        assert_eq!(m.observe(&KratosEvent::Halted { reason: "x".into() }), Some(Heard::Play { cue: Cue::Stopped, after_ms: 0 }));
    }

    /// Writes every cue as a WAV for a listen or a look:
    /// `KRATOS_SOUNDS_DIR=... cargo test -p kratos-core sense::cue -- --ignored`
    #[test]
    #[ignore = "writes files"]
    fn write_wavs() {
        let dir = std::env::var_os("KRATOS_SOUNDS_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("kratos-sounds"));
        std::fs::create_dir_all(&dir).unwrap();
        for cue in Cue::ALL {
            let samples = render(cue, 1.0);
            let data = samples.len() as u32 * 2;
            let mut wav = Vec::with_capacity(44 + data as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
            wav.extend_from_slice(&1u16.to_le_bytes()); // mono
            wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
            wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
            wav.extend_from_slice(&2u16.to_le_bytes());
            wav.extend_from_slice(&16u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data.to_le_bytes());
            for s in &samples {
                wav.extend_from_slice(&((s * f32::from(i16::MAX)) as i16).to_le_bytes());
            }
            std::fs::write(dir.join(format!("{}.wav", cue.name())), wav).unwrap();
            let peak = samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
            let clipped = samples.iter().filter(|v| v.abs() >= 0.999).count();
            let notes: Vec<String> =
                cue.notes().iter().map(|(_, f, _)| format!("{f:.0}Hz:{:.1}dB", 10.0 * power(&samples, *f).log10())).collect();
            println!(
                "{:<11} {:>5.0} ms  peak {:.1} dBFS  rms {:.1} dBFS  clipped {clipped}  {}  off-key(3300Hz) {:.1}dB",
                cue.name(),
                samples.len() as f32 / 48.0,
                20.0 * peak.log10(),
                20.0 * rms.log10(),
                notes.join(" "),
                10.0 * power(&samples, 3_300.0).log10()
            );
        }
    }
}
