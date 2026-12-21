//! Voice lock enrollment: records the owner reading the enrollment sentences
//! on this PC, checks every take, trains the [`SpeakerModel`] and discards the
//! audio. Nothing here opens a network connection.
//!
//! [`TakeRecorder`] is the pure part (auto-stop after one second of silence,
//! level meter); [`EnrollmentSession`] owns a microphone stream on its own
//! thread and drives the sheet through [`EnrollUpdate`]s.

use crate::audio;
use crate::dsp::{self, Downsampler};
use crate::speaker::{self, SpeakerModel, TakeQuality, HOP, RATE};
use kratos_core::voicelock::{EnrollPhase, EnrollStep, VoiceLockView, ENROLL_PHRASES};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// One second of 10 ms hops.
const SILENCE_STOP_HOPS: usize = 100;
/// A take never runs longer than this (12 s).
const MAX_TAKE_HOPS: usize = 1_200;
/// Without any speech the take gives up after 8 s.
const NO_SPEECH_HOPS: usize = 800;
/// Speech needs this many loud hops in a row to count as started.
const START_HOPS: usize = 3;

/// What a recorder push decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeEvent {
    Recording,
    /// The take is over (silence after speech, too long, or nobody spoke).
    Finished,
}

/// Records one enrollment take from 16 kHz audio.
#[derive(Debug, Clone)]
pub struct TakeRecorder {
    samples: Vec<f32>,
    pending: Vec<f32>,
    floor_db: f32,
    loud_run: usize,
    quiet_run: usize,
    hops: usize,
    started: bool,
    /// Meter value of the last hop (0..1).
    pub level: f32,
}

impl Default for TakeRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl TakeRecorder {
    pub fn new() -> Self {
        Self {
            samples: Vec::with_capacity(RATE as usize * 6),
            pending: Vec::with_capacity(HOP * 2),
            floor_db: -70.0,
            loud_run: 0,
            quiet_run: 0,
            hops: 0,
            started: false,
            level: 0.0,
        }
    }

    /// Speech has been heard in this take.
    pub fn started(&self) -> bool {
        self.started
    }

    /// Feed captured audio.
    pub fn push(&mut self, input: &[f32]) -> TakeEvent {
        self.pending.extend_from_slice(input);
        let mut event = TakeEvent::Recording;
        while self.pending.len() >= HOP && event == TakeEvent::Recording {
            let hop: Vec<f32> = self.pending.drain(..HOP).collect();
            self.samples.extend_from_slice(&hop);
            self.hops += 1;
            let rms = dsp::rms(&hop);
            self.level = audio::meter(&hop);
            let db = dsp::to_db(rms);
            let loud = db > -45.0 && db > self.floor_db + 12.0;
            if !loud {
                self.floor_db = if db < self.floor_db { 0.7 * self.floor_db + 0.3 * db.max(-100.0) } else { self.floor_db + 0.02 };
            }
            if loud {
                self.loud_run += 1;
                self.quiet_run = 0;
                if self.loud_run >= START_HOPS {
                    self.started = true;
                }
            } else {
                self.loud_run = 0;
                self.quiet_run += 1;
            }
            let silence_after_speech = self.started && self.quiet_run >= SILENCE_STOP_HOPS;
            let nobody = !self.started && self.hops >= NO_SPEECH_HOPS;
            if silence_after_speech || nobody || self.hops >= MAX_TAKE_HOPS {
                event = TakeEvent::Finished;
            }
        }
        event
    }

    /// The recorded take (trailing silence trimmed to 300 ms).
    pub fn finish(mut self) -> Vec<f32> {
        let keep = self.samples.len().saturating_sub(self.quiet_run.saturating_sub(30) * HOP);
        self.samples.truncate(keep);
        std::mem::take(&mut self.samples)
    }
}

/// Progress reported by an [`EnrollmentSession`].
#[derive(Debug, Clone)]
pub enum EnrollUpdate {
    /// New sheet state.
    View(VoiceLockView),
    /// Live input level (0..1) while the microphone is open.
    Level(f32),
    /// Training finished: persist the model, then report `Done` or `Failed`.
    Trained(Box<SpeakerModel>),
}

/// Callback receiving [`EnrollUpdate`]s (called on the enrollment thread).
pub type EnrollSink = Arc<dyn Fn(EnrollUpdate) + Send + Sync>;

/// A running enrollment: a microphone stream and the sentence sequence on a
/// dedicated thread. Dropping it cancels the enrollment and releases the mic.
pub struct EnrollmentSession {
    tx: Sender<EnrollStep>,
    thread: Option<JoinHandle<()>>,
}

impl EnrollmentSession {
    /// Open `input_device` (substring; `None` = default) and show the first sentence.
    pub fn start(input_device: Option<String>, sink: EnrollSink) -> Result<Self, String> {
        let (tx, rx) = channel::<EnrollStep>();
        let thread = std::thread::Builder::new()
            .name("kratos-voicelock-enroll".into())
            .spawn(move || {
                let capture = match audio::start_capture(input_device.as_deref()) {
                    Ok(c) => c,
                    Err(e) => {
                        sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Failed, 0, format!("Microphone unavailable: {e}"), false)));
                        return;
                    }
                };
                let mut flow = EnrollFlow::new();
                sink(EnrollUpdate::View(VoiceLockView::ready(0, "", true)));
                let mut downsampler = Downsampler::new(capture.sample_rate, RATE);
                loop {
                    match rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(step) => {
                            if !flow.command(step, &sink) {
                                return;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => {
                            flow.discard();
                            return;
                        }
                    }
                    if capture.has_failed() {
                        flow.discard();
                        sink(EnrollUpdate::View(VoiceLockView::at(
                            EnrollPhase::Failed,
                            flow.index,
                            format!("Microphone lost: {}", capture.failure()),
                            false,
                        )));
                        return;
                    }
                    while let Some((rate, data)) = capture.try_next_chunk() {
                        if downsampler.from_rate() != rate {
                            downsampler = Downsampler::new(rate, RATE);
                        }
                        let pcm = downsampler.process(&data);
                        sink(EnrollUpdate::Level(audio::meter(&data)));
                        if !flow.audio(&pcm, &sink) {
                            return;
                        }
                    }
                }
            })
            .map_err(|e| format!("cannot start the enrollment thread: {e}"))?;
        Ok(Self { tx, thread: Some(thread) })
    }

    pub fn send(&self, step: EnrollStep) {
        let _ = self.tx.send(step);
    }

    /// The enrollment thread has ended (finished, failed or cancelled).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for EnrollmentSession {
    fn drop(&mut self) {
        let _ = self.tx.send(EnrollStep::Cancel);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The sentence sequence (pure; driven by the session thread and by tests).
pub struct EnrollFlow {
    pub index: usize,
    takes: Vec<Vec<f32>>,
    recorder: Option<TakeRecorder>,
}

impl Default for EnrollFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl EnrollFlow {
    pub fn new() -> Self {
        Self { index: 0, takes: Vec::with_capacity(ENROLL_PHRASES.len()), recorder: None }
    }

    pub fn recording(&self) -> bool {
        self.recorder.is_some()
    }

    /// Overwrite and drop every recorded sample.
    pub fn discard(&mut self) {
        for t in self.takes.iter_mut() {
            t.fill(0.0);
        }
        self.takes.clear();
        self.recorder = None;
    }

    /// A sheet command. Returns false when the enrollment is over.
    pub fn command(&mut self, step: EnrollStep, sink: &EnrollSink) -> bool {
        match step {
            EnrollStep::Begin => {
                sink(EnrollUpdate::View(VoiceLockView::ready(self.index, "", true)));
                true
            }
            EnrollStep::Record => {
                if self.recorder.is_none() && self.index < ENROLL_PHRASES.len() {
                    self.recorder = Some(TakeRecorder::new());
                    sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Recording, self.index, "Listening… pause when done.", true)));
                }
                true
            }
            EnrollStep::Stop => match self.recorder.take() {
                Some(rec) => self.take_done(rec, sink),
                None => true,
            },
            EnrollStep::Cancel => {
                self.discard();
                sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Cancelled, self.index, "Voice lock not set up.", false)));
                false
            }
        }
    }

    /// Captured 16 kHz audio. Returns false when the enrollment is over.
    pub fn audio(&mut self, pcm: &[f32], sink: &EnrollSink) -> bool {
        let Some(rec) = self.recorder.as_mut() else { return true };
        if rec.push(pcm) == TakeEvent::Finished {
            if let Some(rec) = self.recorder.take() {
                return self.take_done(rec, sink);
            }
        }
        true
    }

    fn take_done(&mut self, rec: TakeRecorder, sink: &EnrollSink) -> bool {
        let mut take = rec.finish();
        let quality = speaker::assess_take(&take);
        if quality != TakeQuality::Good {
            take.fill(0.0);
            sink(EnrollUpdate::View(VoiceLockView::ready(self.index, quality.advice(), false)));
            return true;
        }
        self.takes.push(take);
        self.index += 1;
        if self.index < ENROLL_PHRASES.len() {
            sink(EnrollUpdate::View(VoiceLockView::ready(self.index, "Got it.", true)));
            return true;
        }
        sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Training, self.index, "Training… (stays on this PC)", true)));
        let result = SpeakerModel::train(&self.takes);
        self.discard();
        match result {
            Ok(model) => sink(EnrollUpdate::Trained(Box::new(model))),
            Err(e) => sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Failed, 0, format!("Could not train: {e}"), false))),
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speaker::tests::{synth, SPEAKER_A};
    use std::sync::Mutex;

    fn collector() -> (EnrollSink, Arc<Mutex<Vec<EnrollUpdate>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        (Arc::new(move |u| s.lock().unwrap().push(u)), seen)
    }

    #[test]
    fn recorder_stops_after_a_second_of_silence() {
        let speech = synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 3);
        let mut rec = TakeRecorder::new();
        assert_eq!(rec.push(&speech), TakeEvent::Recording);
        assert!(rec.started());
        // the synthetic phrase already ends in 300 ms of silence
        let silence = vec![0.0f32; RATE as usize / 10];
        let mut pushed = 0;
        while rec.push(&silence) == TakeEvent::Recording {
            pushed += 1;
            assert!(pushed < 20, "never stopped");
        }
        assert!((6..=8).contains(&pushed), "stopped after {pushed}00 ms of extra silence");
        let take = rec.finish();
        assert!(
            take.len() + RATE as usize / 5 >= speech.len() && take.len() < speech.len() + RATE as usize / 2,
            "trailing silence trimmed: {} vs {}",
            take.len(),
            speech.len()
        );
        let mut idle = TakeRecorder::new();
        assert_eq!(idle.push(&vec![0.0; RATE as usize * 9]), TakeEvent::Finished);
        assert!(!idle.started());
    }

    #[test]
    fn flow_checks_takes_trains_and_discards_audio() {
        let (sink, seen) = collector();
        let mut flow = EnrollFlow::new();
        // a too-quiet take is refused and the sentence stays
        assert!(flow.command(EnrollStep::Record, &sink));
        assert!(flow.audio(&vec![0.0; RATE as usize * 9], &sink));
        assert_eq!(flow.index, 0);
        assert!(matches!(seen.lock().unwrap().last(), Some(EnrollUpdate::View(v)) if !v.ok && v.phase == EnrollPhase::Ready));
        let orders: [&[usize]; 6] = [
            &[0, 1, 2, 3, 4, 0, 2, 1, 3, 4, 1, 0],
            &[3, 0, 4, 1, 2, 4, 0, 3, 2, 1, 4, 3],
            &[1, 4, 0, 2, 3, 1, 3, 0, 4, 2, 0, 1],
            &[2, 3, 1, 0, 4, 2, 1, 4, 3, 0, 2, 4],
            &[4, 2, 3, 1, 0, 3, 4, 2, 0, 1, 3, 2],
            &[0, 4, 1, 3, 2, 0, 3, 1, 4, 2, 1, 3],
        ];
        let mut alive = true;
        for (i, order) in orders.iter().enumerate().take(ENROLL_PHRASES.len()) {
            assert!(flow.command(EnrollStep::Record, &sink));
            assert!(flow.recording());
            alive = flow.audio(&synth(SPEAKER_A, order, 20 + i as u32), &sink);
            if alive {
                alive = flow.audio(&vec![0.0; RATE as usize * 2], &sink);
            }
        }
        assert!(!alive, "the last take ends the enrollment");
        assert!(flow.takes.is_empty(), "audio is discarded after training");
        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|u| matches!(u, EnrollUpdate::View(v) if v.phase == EnrollPhase::Training)));
        let Some(EnrollUpdate::Trained(model)) = seen.last() else { panic!("trained") };
        assert!(model.trained_frames > 500);
    }

    #[test]
    fn cancel_discards_everything() {
        let (sink, seen) = collector();
        let mut flow = EnrollFlow::new();
        flow.command(EnrollStep::Record, &sink);
        flow.audio(&synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 3), &sink);
        flow.command(EnrollStep::Stop, &sink);
        assert_eq!(flow.index, 1);
        assert!(!flow.command(EnrollStep::Cancel, &sink));
        assert!(flow.takes.is_empty());
        assert!(matches!(seen.lock().unwrap().last(), Some(EnrollUpdate::View(v)) if v.phase == EnrollPhase::Cancelled));
    }
}
