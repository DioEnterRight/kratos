//! The voice lock as the voice engine uses it: one [`UplinkLock`] per engine
//! wraps the [`VoiceLockGate`] and decides, per route, whether captured audio
//! (Gemini Live), a finished utterance (local STT) or a recognized phrase
//! (Windows speech) may go on. Refusals are announced at most once per
//! [`DENIED_NOTICE_SECS`] with a "Not owner." caption and a HUD flicker.

use crate::dsp::{VadEvent, VoiceActivityDetector};
use crate::speaker::{Sensitivity, SpeakerModel, Verdict, VoiceLockGate};
use kratos_core::voicelock::DENIED_NOTICE_SECS;
use kratos_core::{EventBus, KratosEvent, Speaker};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Voice lock settings resolved by the host (the voiceprint is read and
/// decrypted there; the engine never touches the file).
#[derive(Clone)]
pub struct VoiceLockConfig {
    pub model: Arc<SpeakerModel>,
    pub sensitivity: Sensitivity,
    /// Also verify push-to-talk turns.
    pub push_to_talk: bool,
}

impl std::fmt::Debug for VoiceLockConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceLockConfig").field("sensitivity", &self.sensitivity).field("push_to_talk", &self.push_to_talk).finish()
    }
}

/// How long a verdict covers a phrase the platform recognizer reports afterwards.
const RECOGNIZER_GRACE: Duration = Duration::from_secs(4);

/// Per-engine voice lock state.
pub struct UplinkLock {
    gate: VoiceLockGate,
    push_to_talk: bool,
    last_notice: Option<Instant>,
    /// Platform recognizer route: VAD that frames utterances for the gate,
    /// and the last settled verdict.
    vad: VoiceActivityDetector,
    in_speech: bool,
    settled: Option<(Verdict, Instant)>,
}

impl UplinkLock {
    pub fn new(cfg: &VoiceLockConfig) -> Self {
        Self {
            gate: VoiceLockGate::new(cfg.model.clone(), cfg.sensitivity),
            push_to_talk: cfg.push_to_talk,
            last_notice: None,
            vad: VoiceActivityDetector::new(),
            in_speech: false,
            settled: None,
        }
    }

    /// The lock applies to this listening session (`one_turn` = push-to-talk).
    pub fn applies(&self, one_turn: bool) -> bool {
        !one_turn || self.push_to_talk
    }

    /// Microphone (re)opened: forget any half utterance.
    pub fn reset(&mut self) {
        self.gate.reset();
        self.vad.reset();
        self.in_speech = false;
        self.settled = None;
    }

    /// Streaming uplink: route `frame`; accepted audio (held pre-roll first) is appended to `out`.
    pub fn admit(&mut self, frame: &[f32], out: &mut Vec<f32>) -> Verdict {
        self.gate.admit(frame, out)
    }

    /// Streaming uplink: the utterance ended; settles a pending verdict.
    pub fn end(&mut self, out: &mut Vec<f32>) -> Verdict {
        self.gate.end_utterance(out)
    }

    /// A finished utterance (local STT): verify it whole.
    pub fn verify(&mut self, samples: &[f32]) -> Verdict {
        self.gate.gate.verify_utterance(samples)
    }

    /// Platform recognizer route: follow the captured audio so a phrase the
    /// recognizer reports can be checked against who was speaking.
    pub fn observe(&mut self, frame: &[f32], now: Instant) {
        match self.vad.push(frame) {
            VadEvent::SpeechStart => {
                self.gate.reset();
                self.in_speech = true;
                self.gate.gate.push(frame);
            }
            VadEvent::Speech if self.in_speech => {
                self.gate.gate.push(frame);
            }
            VadEvent::SpeechEnd if self.in_speech => {
                self.gate.gate.push(frame);
                let v = self.gate.gate.finish();
                self.settled = Some((v, now));
                self.in_speech = false;
                self.gate.reset();
            }
            _ => {}
        }
    }

    /// Platform recognizer route: the microphone is closing, so the utterance
    /// in progress is judged on what was heard of it.
    pub fn settle(&mut self, now: Instant) {
        if self.in_speech {
            self.settled = Some((self.gate.gate.finish(), now));
            self.in_speech = false;
            self.gate.reset();
        }
    }

    /// Platform recognizer route: whether a phrase recognized now came from the owner.
    pub fn recognized_ok(&self, now: Instant) -> bool {
        if self.in_speech {
            match self.gate.verdict() {
                Verdict::Accept => return true,
                // someone else is speaking: the owner's last phrase does not cover them
                Verdict::Reject => return false,
                Verdict::Pending => {}
            }
        }
        matches!(self.settled, Some((Verdict::Accept, at)) if now.duration_since(at) <= RECOGNIZER_GRACE)
    }

    /// Platform recognizer route: partial captions show only once the speaker is verified.
    pub fn partial_ok(&self) -> bool {
        self.in_speech && self.gate.verdict() == Verdict::Accept
    }

    /// Tell the user (rate-limited): caption "Not owner." and a "locked" flicker.
    pub fn notice(&mut self, bus: &EventBus) {
        let now = Instant::now();
        if self.last_notice.is_some_and(|t| now.duration_since(t) < Duration::from_secs(DENIED_NOTICE_SECS)) {
            return;
        }
        self.last_notice = Some(now);
        bus.emit(KratosEvent::VoiceLockDenied);
        bus.caption(Speaker::System, "Not owner.", false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speaker::tests::{synth, trained_a, SPEAKER_A, SPEAKER_B};

    fn lock(ptt: bool) -> UplinkLock {
        UplinkLock::new(&VoiceLockConfig { model: trained_a(), sensitivity: Sensitivity::Normal, push_to_talk: ptt })
    }

    #[test]
    fn push_to_talk_is_exempt_unless_asked() {
        assert!(lock(false).applies(false));
        assert!(!lock(false).applies(true));
        assert!(lock(true).applies(true));
    }

    #[test]
    fn notices_are_rate_limited() {
        let (bus, rx) = EventBus::channel();
        let mut l = lock(false);
        l.notice(&bus);
        l.notice(&bus);
        let events: Vec<KratosEvent> = rx.try_iter().collect();
        assert_eq!(events.iter().filter(|e| matches!(e, KratosEvent::VoiceLockDenied)).count(), 1);
        assert!(events.iter().any(|e| matches!(e, KratosEvent::Caption { text, .. } if text == "Not owner.")));
    }

    #[test]
    fn recognizer_phrases_follow_the_verdict() {
        let mut l = lock(false);
        let now = Instant::now();
        for frame in synth(SPEAKER_A, &[1, 3, 0, 2, 4, 1, 0, 3], 31).chunks(320) {
            l.observe(frame, now);
        }
        for frame in vec![0.0f32; 16_000].chunks(320) {
            l.observe(frame, now);
        }
        assert!(l.recognized_ok(now));
        assert!(!l.recognized_ok(now + Duration::from_secs(10)), "a stale verdict covers nothing");
        let mut l = lock(false);
        for frame in synth(SPEAKER_B, &[1, 3, 0, 2, 4, 1, 0, 3], 31).chunks(320) {
            l.observe(frame, now);
        }
        for frame in vec![0.0f32; 16_000].chunks(320) {
            l.observe(frame, now);
        }
        assert!(!l.recognized_ok(now));
        assert!(!l.partial_ok());
    }

    #[test]
    fn the_owners_last_phrase_does_not_cover_a_guest_still_speaking() {
        let mut l = lock(false);
        let now = Instant::now();
        for frame in synth(SPEAKER_A, &[1, 3, 0, 2, 4, 1, 0, 3], 31).chunks(320) {
            l.observe(frame, now);
        }
        for frame in vec![0.0f32; 16_000].chunks(320) {
            l.observe(frame, now);
        }
        assert!(l.recognized_ok(now));
        let guest = synth(SPEAKER_B, &[1, 3, 0, 2, 4, 1, 0, 3], 31);
        // without the silence that ends the phrase
        for frame in guest[..guest.len() - 4_800].chunks(320) {
            l.observe(frame, now);
        }
        assert!(l.in_speech, "the guest is still speaking");
        assert!(!l.recognized_ok(now));
    }

    #[test]
    fn whole_utterances_are_verified() {
        let mut l = lock(false);
        assert_eq!(l.verify(&synth(SPEAKER_A, &[2, 0, 3, 3, 1, 4, 2, 0, 1], 101)), Verdict::Accept);
        assert_eq!(l.verify(&synth(SPEAKER_B, &[2, 0, 3, 3, 1, 4, 2, 0, 1], 101)), Verdict::Reject);
    }
}
