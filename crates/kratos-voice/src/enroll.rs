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
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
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
/// A hop this far above the noise floor is speech.
const SPEECH_OVER_FLOOR_DB: f32 = 12.0;
/// Sound that moves less than this over a whole second is the room, not a
/// voice: even a hurried sentence swings more than 20 dB in a second.
const STEADY_SPREAD_DB: f32 = 8.0;

/// What a recorder push decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeEvent {
    Recording,
    /// The take is over (silence after speech, too long, or nobody spoke).
    Finished,
}

/// Records one enrollment take from 16 kHz audio. The recorded voice is
/// overwritten when the recorder goes away, however the enrollment ends.
#[derive(Debug, Clone)]
pub struct TakeRecorder {
    samples: Vec<f32>,
    pending: Vec<f32>,
    floor_db: f32,
    /// Levels of the last second and the loudest hop so far (dB).
    recent_db: VecDeque<f32>,
    peak_db: f32,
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

impl Drop for TakeRecorder {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl TakeRecorder {
    pub fn new() -> Self {
        Self {
            // the whole take fits: a buffer that grows leaves copies of the voice behind
            samples: Vec::with_capacity(MAX_TAKE_HOPS * HOP),
            pending: Vec::with_capacity(8_192 + HOP),
            floor_db: -70.0,
            recent_db: VecDeque::with_capacity(SILENCE_STOP_HOPS),
            peak_db: -100.0,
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

    /// Overwrite everything recorded, spare capacity included.
    fn wipe(&mut self) {
        for buffer in [&mut self.samples, &mut self.pending] {
            buffer.clear();
            buffer.resize(buffer.capacity(), 0.0);
            std::hint::black_box(&buffer[..]);
        }
    }

    /// A second of steady sound is the room's noise floor, however loud it is:
    /// without this a fan counts as speech and the take never stops by itself.
    fn learn_steady_noise(&mut self, db: f32) {
        self.peak_db = self.peak_db.max(db);
        if self.recent_db.len() >= SILENCE_STOP_HOPS {
            self.recent_db.pop_front();
        }
        self.recent_db.push_back(db);
        if self.recent_db.len() < SILENCE_STOP_HOPS {
            return;
        }
        let quietest = self.recent_db.iter().copied().fold(f32::INFINITY, f32::min);
        let loudest = self.recent_db.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        if loudest - quietest > STEADY_SPREAD_DB || quietest <= self.floor_db {
            return;
        }
        self.floor_db = quietest;
        self.loud_run = 0;
        // what stood out of this noise earlier was the sentence, and it is over;
        // otherwise nobody has spoken yet
        self.started = self.started && self.peak_db > quietest + SPEECH_OVER_FLOOR_DB;
        self.quiet_run = if self.started { SILENCE_STOP_HOPS } else { 0 };
    }

    /// Feed captured audio.
    pub fn push(&mut self, input: &[f32]) -> TakeEvent {
        self.pending.extend_from_slice(input);
        let mut event = TakeEvent::Recording;
        while self.pending.len() >= HOP && event == TakeEvent::Recording {
            let mut hop = [0.0f32; HOP];
            hop.copy_from_slice(&self.pending[..HOP]);
            self.pending.drain(..HOP);
            self.samples.extend_from_slice(&hop);
            self.hops += 1;
            let rms = dsp::rms(&hop);
            self.level = audio::meter(&hop);
            let db = dsp::to_db(rms);
            let loud = db > -45.0 && db > self.floor_db + SPEECH_OVER_FLOOR_DB;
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
            self.learn_steady_noise(db);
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
        self.samples[keep..].fill(0.0);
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
    /// Set together with [`EnrollStep::Cancel`]: training does not read the channel.
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl EnrollmentSession {
    /// Open `input_device` (substring; `None` = default) and show the first sentence.
    pub fn start(input_device: Option<String>, sink: EnrollSink) -> Result<Self, String> {
        let (tx, rx) = channel::<EnrollStep>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flow = EnrollFlow { cancelled: cancelled.clone(), ..EnrollFlow::new() };
        let thread = std::thread::Builder::new()
            .name("kratos-voicelock-enroll".into())
            .spawn(move || {
                Self::run(flow, input_device.as_deref(), &rx, &sink);
                // the microphone is closed: the meter must not keep its last value
                sink(EnrollUpdate::Level(0.0));
            })
            .map_err(|e| format!("cannot start the enrollment thread: {e}"))?;
        Ok(Self { tx, cancelled, thread: Some(thread) })
    }

    fn run(mut flow: EnrollFlow, input_device: Option<&str>, rx: &Receiver<EnrollStep>, sink: &EnrollSink) {
        let capture = match audio::open_capture(input_device, false) {
            Ok(c) => c,
            Err(e) => {
                sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Failed, 0, format!("Microphone unavailable: {e}"), false)));
                return;
            }
        };
        sink(EnrollUpdate::View(VoiceLockView::ready(0, capture.stand_in_note().unwrap_or_default(), true)));
        let mut downsampler = Downsampler::new(capture.sample_rate, RATE);
        loop {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(step) => {
                    if !flow.command(step, sink) {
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
                if !flow.audio(&pcm, sink) {
                    return;
                }
            }
        }
    }

    pub fn send(&self, step: EnrollStep) {
        if matches!(step, EnrollStep::Cancel) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
        let _ = self.tx.send(step);
    }

    /// The enrollment thread has ended (finished, failed or cancelled).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for EnrollmentSession {
    fn drop(&mut self) {
        self.send(EnrollStep::Cancel);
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
    cancelled: Arc<AtomicBool>,
}

impl Default for EnrollFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl EnrollFlow {
    pub fn new() -> Self {
        Self { index: 0, takes: Vec::with_capacity(ENROLL_PHRASES.len()), recorder: None, cancelled: Arc::default() }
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
        // the recorder overwrites its audio when it is dropped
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
            EnrollStep::Cancel => self.cancel(sink),
        }
    }

    fn cancel(&mut self, sink: &EnrollSink) -> bool {
        self.discard();
        sink(EnrollUpdate::View(VoiceLockView::at(EnrollPhase::Cancelled, self.index, "Voice lock not set up.", false)));
        false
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
        if self.cancelled.load(Ordering::SeqCst) {
            return self.cancel(sink);
        }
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

    fn hum(secs: f32, amp: f32) -> Vec<f32> {
        let mut s = 77u32;
        (0..(secs * RATE as f32) as usize)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * amp
            })
            .collect()
    }

    #[test]
    fn a_noisy_room_does_not_count_as_speech() {
        // steady noise at about -42 dBFS
        const FAN: f32 = 0.0275;
        assert!((dsp::to_db(dsp::rms(&hum(1.0, FAN))) + 42.0).abs() < 1.0);
        let mut rec = TakeRecorder::new();
        assert_eq!(rec.push(&hum(3.0, FAN)), TakeEvent::Recording);
        assert!(!rec.started(), "nobody has spoken");
        // the sentence still starts the take, and a pause still ends it
        assert_eq!(rec.push(&synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 3)), TakeEvent::Recording);
        assert!(rec.started());
        assert_eq!(rec.push(&hum(2.0, FAN)), TakeEvent::Finished);
        // speaking at once, before the noise was learned, ends with the pause too
        let speech = synth(SPEAKER_A, &[0, 1, 2, 3, 4, 0, 1, 2], 3);
        let mut rec = TakeRecorder::new();
        assert_eq!(rec.push(&speech[4_800..speech.len() - 4_800]), TakeEvent::Recording);
        assert_eq!(rec.push(&hum(2.0, FAN)), TakeEvent::Finished);
        assert!(rec.started());
        // nobody speaks at all: the take gives up
        assert_eq!(TakeRecorder::new().push(&hum(9.0, FAN)), TakeEvent::Finished);
    }

    #[test]
    fn a_wiped_recorder_holds_no_audio() {
        let mut rec = TakeRecorder::new();
        rec.push(&hum(0.505, 0.5));
        assert!(!rec.pending.is_empty() && rec.samples.iter().any(|s| *s != 0.0));
        rec.wipe();
        assert!(rec.samples.len() >= RATE as usize / 2 && rec.pending.len() >= HOP);
        assert!(rec.samples.iter().chain(&rec.pending).all(|s| *s == 0.0));
    }

    const ORDERS: [&[usize]; 6] = [
        &[0, 1, 2, 3, 4, 0, 2, 1, 3, 4, 1, 0],
        &[3, 0, 4, 1, 2, 4, 0, 3, 2, 1, 4, 3],
        &[1, 4, 0, 2, 3, 1, 3, 0, 4, 2, 0, 1],
        &[2, 3, 1, 0, 4, 2, 1, 4, 3, 0, 2, 4],
        &[4, 2, 3, 1, 0, 3, 4, 2, 0, 1, 3, 2],
        &[0, 4, 1, 3, 2, 0, 3, 1, 4, 2, 1, 3],
    ];

    #[test]
    fn cancel_during_training_stores_nothing() {
        let (sink, seen) = collector();
        let mut flow = EnrollFlow::new();
        for (i, order) in ORDERS.iter().enumerate().take(ENROLL_PHRASES.len()) {
            if i + 1 == ENROLL_PHRASES.len() {
                // CANCEL pressed while the last take is being trained
                flow.cancelled.store(true, Ordering::SeqCst);
            }
            flow.command(EnrollStep::Record, &sink);
            flow.audio(&synth(SPEAKER_A, order, 20 + i as u32), &sink);
            flow.command(EnrollStep::Stop, &sink);
        }
        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|u| matches!(u, EnrollUpdate::View(v) if v.phase == EnrollPhase::Training)));
        assert!(!seen.iter().any(|u| matches!(u, EnrollUpdate::Trained(_))));
        assert!(matches!(seen.last(), Some(EnrollUpdate::View(v)) if v.phase == EnrollPhase::Cancelled));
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
        let mut alive = true;
        for (i, order) in ORDERS.iter().enumerate().take(ENROLL_PHRASES.len()) {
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
