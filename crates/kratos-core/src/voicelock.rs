//! Voice lock: the shared vocabulary between the runtime, the voice engine
//! and the HUD's enrollment sheet. The verification itself lives in
//! `kratos_voice::speaker`; nothing here touches audio.

use serde::{Deserialize, Serialize};

/// `[voice].voice_lock_sensitivity` values.
pub const SENSITIVITIES: [&str; 3] = ["strict", "normal", "relaxed"];

/// Sentences read aloud at enrollment, one at a time: phonetically rich
/// English plus one Hinglish line (the owner switches languages).
pub const ENROLL_PHRASES: [&str; 6] = [
    "KRATOS, open Chrome and check the weather in Mumbai.",
    "The quick brown fox jumps over the lazy dog beside the riverbank.",
    "Schedule a meeting with the design team on Thursday at four thirty.",
    "Show me yesterday's system report, then play some relaxing jazz.",
    "She measured the shiny violet beads with a very thin ruler.",
    "KRATOS, aaj ka schedule dikhao aur mere emails check karo.",
];

/// Takes of the wake phrase recorded at wake word enrollment.
pub const WAKE_TAKES: usize = 4;

/// Which enrollment the sheet runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollKind {
    /// Voice lock: read the enrollment sentences (speaker verification).
    #[default]
    VoiceLock,
    /// Wake word: say the wake phrase a few times (keyword templates).
    WakeWord,
}

/// The voice lock never refuses the owner more than once per this many seconds on screen.
pub const DENIED_NOTICE_SECS: u64 = 10;

/// What the enrollment sheet asks the runtime to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollStep {
    /// Open the microphone for enrollment and show the first sentence.
    Begin,
    /// Start recording the sentence on screen.
    Record,
    /// Stop recording now (otherwise one second of silence stops it).
    Stop,
    /// Close the sheet; nothing is trained, any recorded audio is discarded.
    Cancel,
}

/// Where enrollment stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollPhase {
    /// No enrollment running.
    #[default]
    Idle,
    /// Waiting for RECORD on sentence `index`.
    Ready,
    /// Recording sentence `index`.
    Recording,
    /// Building the voiceprint.
    Training,
    /// Voice lock is on.
    Done,
    /// Enrollment stopped with an error (`message`).
    Failed,
    /// The user closed the sheet.
    Cancelled,
}

/// The enrollment sheet's state, sent by the runtime as [`crate::KratosEvent::VoiceLock`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct VoiceLockView {
    pub phase: EnrollPhase,
    /// Sentence being recorded (0-based); equals `total` once all are in.
    pub index: usize,
    pub total: usize,
    pub sentence: String,
    /// Feedback under the sentence (quality advice, errors, "Voice lock on ✓").
    pub message: String,
    /// `message` is good news (false = redo / error).
    pub ok: bool,
    /// Voice lock or wake word enrollment.
    #[serde(default)]
    pub kind: EnrollKind,
}

impl VoiceLockView {
    /// The sheet waiting on sentence `index` with optional feedback.
    pub fn ready(index: usize, message: impl Into<String>, ok: bool) -> Self {
        Self {
            phase: EnrollPhase::Ready,
            index,
            total: ENROLL_PHRASES.len(),
            sentence: ENROLL_PHRASES.get(index).copied().unwrap_or_default().to_string(),
            message: message.into(),
            ok,
            kind: EnrollKind::VoiceLock,
        }
    }

    /// Wake word enrollment waiting on take `index` of `phrase`.
    pub fn wake_ready(index: usize, phrase: &str, message: impl Into<String>, ok: bool) -> Self {
        Self::wake_at(EnrollPhase::Ready, index, phrase, message, ok)
    }

    /// Wake word enrollment in any phase.
    pub fn wake_at(phase: EnrollPhase, index: usize, phrase: &str, message: impl Into<String>, ok: bool) -> Self {
        Self {
            phase,
            index,
            total: WAKE_TAKES,
            sentence: if index < WAKE_TAKES { phrase.to_string() } else { String::new() },
            message: message.into(),
            ok,
            kind: EnrollKind::WakeWord,
        }
    }

    /// Any other phase, keeping the progress at `index`.
    pub fn at(phase: EnrollPhase, index: usize, message: impl Into<String>, ok: bool) -> Self {
        Self { phase, ..Self::ready(index, message, ok) }
    }

    /// The enrollment is still running (the sheet stays open).
    pub fn active(&self) -> bool {
        matches!(self.phase, EnrollPhase::Ready | EnrollPhase::Recording | EnrollPhase::Training)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_carry_the_sentence_and_progress() {
        let v = VoiceLockView::ready(0, "", true);
        assert_eq!(v.sentence, ENROLL_PHRASES[0]);
        assert_eq!(v.total, ENROLL_PHRASES.len());
        assert!(v.active());
        let done = VoiceLockView::at(EnrollPhase::Done, ENROLL_PHRASES.len(), "Voice lock on ✓", true);
        assert!(!done.active());
        assert!(done.sentence.is_empty());
        assert!(ENROLL_PHRASES.iter().any(|p| p.contains("aaj")), "one Hinglish sentence");
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"phase\":\"ready\""));
        let wake = VoiceLockView::wake_ready(1, "KRATOS", "Got it.", true);
        assert_eq!((wake.kind, wake.total, wake.sentence.as_str()), (EnrollKind::WakeWord, WAKE_TAKES, "KRATOS"));
        assert!(wake.active());
        let old: VoiceLockView = serde_json::from_str(&json.replace(",\"kind\":\"voice_lock\"", "")).unwrap();
        assert_eq!(old.kind, EnrollKind::VoiceLock, "views without a kind are voice lock views");
    }
}
