//! Wake word mode for the voice worker (`[voice] voice_mode = "wake_word"`).
//!
//! While KRATOS is idle the microphone feeds only the on-device
//! [`WakeSpotter`]: no audio, transcript or text reaches Gemini, Whisper or
//! the Windows recognizer, and no session is opened. When the owner's wake
//! phrase is heard (and, with the voice lock on, the speaker is verified as
//! the owner) the worker emits [`KratosEvent::Wake`], opens one listening
//! turn and hands it the audio said right after the phrase, so "KRATOS, open
//! YouTube" works in one breath (the Windows recognizer opens its own
//! microphone, so on that route KRATOS says "Go ahead." when it is ready).
//! With `barge_in` on the spotter also listens while KRATOS thinks, acts and
//! speaks, so "KRATOS, stop" works hands-free; without it, it re-arms after
//! the reply.

use super::{is_test_mic, Worker};
use crate::realtime::VoiceRoute;
use crate::speaker::Verdict;
use crate::wake::{WakeHit, WakeModel, WakeSensitivity, WakeSpotter};
use kratos_core::{KratosEvent, SafetyMode, Speaker, WakeSource};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// After the microphone could not open for the spotter, wait this long before trying again.
const ARM_RETRY: Duration = Duration::from_secs(5);

/// Wake word settings resolved by the host (it owns the template file).
#[derive(Clone)]
pub struct WakeConfig {
    pub model: Arc<WakeModel>,
    pub sensitivity: WakeSensitivity,
}

impl std::fmt::Debug for WakeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakeConfig")
            .field("phrase", &self.model.phrase)
            .field("takes", &self.model.takes())
            .field("sensitivity", &self.sensitivity)
            .finish()
    }
}

/// Per-worker wake word state.
pub(super) struct WakeArm {
    spotter: WakeSpotter,
    /// The microphone is open for the spotter (and nothing else).
    pub(super) armed: bool,
    retry_at: Option<Instant>,
    announced: bool,
    /// Paused by the host (wake word enrollment).
    held: bool,
}

impl WakeArm {
    pub(super) fn new(cfg: &WakeConfig) -> Self {
        Self { spotter: WakeSpotter::new(cfg.model.clone(), cfg.sensitivity), armed: false, retry_at: None, announced: false, held: false }
    }
}

impl Worker {
    /// The spotter should listen now: wake mode on, the microphone free, no
    /// hard stop, and KRATOS idle (or `barge_in` allows talking over it).
    fn wake_wanted(&self) -> bool {
        self.wake.as_ref().is_some_and(|w| !w.held)
            && self.listen.is_none()
            && self.gate.mode() != SafetyMode::Stopped
            && !matches!(self.route, VoiceRoute::Unavailable { .. })
            && (self.s.barge_in || self.wake_idle())
    }

    fn wake_idle(&self) -> bool {
        !self.audio_active()
            && self.tts_inflight == 0
            && !self.turn.in_progress()
            && self.utterance.is_none()
            && self.utterance_queue.is_empty()
            && self.transcript_queue.is_empty()
            && self.side_transcripts.is_empty()
            && self.system_drain.is_none()
            && self.typed_inflight == 0
    }

    /// The microphone is feeding the wake spotter (and only the spotter).
    pub(super) fn wake_listening(&self) -> bool {
        self.listen.is_none() && self.wake.as_ref().is_some_and(|w| w.armed)
    }

    /// Pause or resume the spotter (takes effect on the next pump).
    pub(super) fn wake_hold(&mut self, on: bool) {
        if let Some(arm) = self.wake.as_mut() {
            arm.held = on;
        }
    }

    /// Arm or disarm the spotter (called every pump).
    pub(super) fn wake_pump(&mut self, now: Instant) {
        let want = self.wake_wanted();
        let test_mic = is_test_mic(self.s.input_device.as_deref());
        let Some(arm) = self.wake.as_mut() else { return };
        if arm.armed && self.capture.is_none() && !test_mic && self.listen.is_none() {
            // the microphone went away underneath the spotter (device lost / silent)
            arm.armed = false;
            arm.retry_at = Some(now + ARM_RETRY);
        }
        if want && !arm.armed {
            if arm.retry_at.is_some_and(|t| now < t) {
                return;
            }
            match self.open_capture() {
                Ok(()) => {
                    let Some(arm) = self.wake.as_mut() else { return };
                    arm.armed = true;
                    arm.retry_at = None;
                    arm.spotter.reset();
                    let first = !arm.announced;
                    arm.announced = true;
                    let phrase = arm.spotter.phrase().to_string();
                    if first {
                        tracing::info!(threshold = arm.spotter.threshold(), "wake word armed: say \"{phrase}\"");
                        self.voice_event(format!("say \"{phrase}\" to wake me · nothing is sent until then"));
                    }
                }
                Err(e) => {
                    if let Some(arm) = self.wake.as_mut() {
                        arm.retry_at = Some(now + ARM_RETRY);
                    }
                    self.report_error("Wake word paused", e);
                }
            }
        } else if !want && arm.armed {
            arm.armed = false;
            arm.spotter.reset();
            if self.listen.is_none() {
                self.stop_capture();
            }
        }
    }

    /// Captured 16 kHz audio while armed: the spotter only.
    pub(super) fn wake_feed(&mut self) {
        if self.frame_buf.is_empty() {
            return;
        }
        let audio = std::mem::take(&mut self.frame_buf);
        let hit = match self.wake.as_mut() {
            Some(arm) if arm.armed => arm.spotter.push(&audio),
            _ => None,
        };
        if let Some(hit) = hit {
            self.on_wake(hit);
        }
    }

    fn on_wake(&mut self, hit: WakeHit) {
        tracing::info!(score = hit.score, threshold = hit.threshold, tail_ms = hit.tail.len() / 16, "wake word heard");
        // KRATOS's own voice is in the room: only a clear match counts
        let strict = self.s.wake.as_ref().map(|w| w.model.threshold(WakeSensitivity::Strict));
        if self.audio_active() && strict.is_some_and(|bar| hit.score >= bar) {
            if let Some(arm) = self.wake.as_mut() {
                arm.spotter.reset();
            }
            return;
        }
        if let Some(lock) = self.voice_lock.as_mut() {
            // voice lock: the phrase itself must come from the owner
            if lock.verify(&hit.word) != Verdict::Accept {
                lock.notice(&self.bus);
                if let Some(arm) = self.wake.as_mut() {
                    arm.spotter.reset();
                }
                return;
            }
        }
        if let Some(arm) = self.wake.as_mut() {
            arm.armed = false;
            arm.spotter.reset();
        }
        self.bus.emit(KratosEvent::Wake { source: WakeSource::WakeWord });
        // the Windows recognizer is not listening yet: "Go ahead." follows when it is
        let system = matches!(self.route, VoiceRoute::SystemStt { .. });
        self.bus.caption(Speaker::System, if system { "One moment…" } else { "Listening…" }, true);
        self.listen_start();
        match self.listen.as_mut() {
            Some(l) => {
                l.wake = true;
                // the command said in the same breath goes first
                let mut audio = hit.tail;
                audio.append(&mut self.frame_buf);
                self.frame_buf = audio;
                self.process_frames();
            }
            None => {
                // listening could not start (route unavailable): re-arm on the next pump
                if self.capture.is_some() {
                    self.stop_capture();
                }
            }
        }
    }
}

/// The voice activity detector says the user stopped once their patience
/// (`[voice].patience_ms`) has passed in silence. The service normally ends the
/// turn itself then; it gets this much longer before the turn is closed here.
const WAKE_END_SILENCE: Duration = Duration::from_millis(800);

impl Worker {
    /// Live route: a wake-word turn has no key to release; close it once the
    /// user has spoken and been quiet for their patience plus
    /// [`WAKE_END_SILENCE`] (the model then answers).
    pub(super) fn wake_check_turn(&mut self, now: Instant) {
        if !matches!(self.route, VoiceRoute::GeminiLive { .. }) {
            return;
        }
        let Some(l) = self.listen.as_ref() else { return };
        let quiet = l.last_speech.is_some_and(|t| now.duration_since(t) >= WAKE_END_SILENCE);
        if l.wake && l.heard_speech && quiet && !l.vad.is_active() {
            self.listen_stop();
        }
    }
}
