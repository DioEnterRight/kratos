//! Wake word enrollment: the owner says the wake phrase [`WAKE_TAKES`] times
//! on this PC; every take is checked, the [`WakeModel`] is built and the audio
//! is overwritten. Nothing here opens a network connection. Drives the same
//! HUD sheet as the voice lock ([`VoiceLockView`] with [`EnrollKind::WakeWord`]).

use crate::audio;
use crate::dsp::Downsampler;
use crate::enroll::{TakeEvent, TakeRecorder};
use crate::speaker::RATE;
use crate::wake::{assess_wake_take, WakeModel, WakeTakeQuality, WAKE_TAKES};
use kratos_core::voicelock::{EnrollPhase, EnrollStep, VoiceLockView};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Progress reported by a [`WakeEnrollmentSession`].
#[derive(Debug, Clone)]
pub enum WakeEnrollUpdate {
    View(VoiceLockView),
    /// Live input level (0..1).
    Level(f32),
    /// Templates built: persist them, then report `Done` or `Failed`.
    Trained(Box<WakeModel>),
}

/// Callback receiving [`WakeEnrollUpdate`]s (on the enrollment thread).
pub type WakeEnrollSink = Arc<dyn Fn(WakeEnrollUpdate) + Send + Sync>;

/// The take sequence (pure; driven by the session thread and by tests).
pub struct WakeEnrollFlow {
    pub phrase: String,
    pub index: usize,
    takes: Vec<Vec<f32>>,
    recorder: Option<TakeRecorder>,
    cancelled: Arc<AtomicBool>,
}

impl WakeEnrollFlow {
    pub fn new(phrase: &str) -> Self {
        Self {
            phrase: phrase.trim().to_string(),
            index: 0,
            takes: Vec::with_capacity(WAKE_TAKES),
            recorder: None,
            cancelled: Arc::default(),
        }
    }

    pub fn recording(&self) -> bool {
        self.recorder.is_some()
    }

    fn view(&self, phase: EnrollPhase, message: impl Into<String>, ok: bool) -> VoiceLockView {
        VoiceLockView::wake_at(phase, self.index, &self.phrase, message, ok)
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
    pub fn command(&mut self, step: EnrollStep, sink: &WakeEnrollSink) -> bool {
        match step {
            EnrollStep::Begin => {
                sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Ready, "", true)));
                true
            }
            EnrollStep::Record => {
                if self.recorder.is_none() && self.index < WAKE_TAKES {
                    self.recorder = Some(TakeRecorder::new());
                    sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Recording, "Listening… say it once, then pause.", true)));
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

    fn cancel(&mut self, sink: &WakeEnrollSink) -> bool {
        self.discard();
        sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Cancelled, "Wake word not set up.", false)));
        false
    }

    /// Captured 16 kHz audio. Returns false when the enrollment is over.
    pub fn audio(&mut self, pcm: &[f32], sink: &WakeEnrollSink) -> bool {
        let Some(rec) = self.recorder.as_mut() else { return true };
        if rec.push(pcm) == TakeEvent::Finished {
            if let Some(rec) = self.recorder.take() {
                return self.take_done(rec, sink);
            }
        }
        true
    }

    fn take_done(&mut self, rec: TakeRecorder, sink: &WakeEnrollSink) -> bool {
        let mut take = rec.finish();
        let quality = assess_wake_take(&take);
        if quality != WakeTakeQuality::Good {
            take.fill(0.0);
            sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Ready, quality.advice(), false)));
            return true;
        }
        self.takes.push(take);
        self.index += 1;
        if self.index < WAKE_TAKES {
            sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Ready, "Got it. Again, the same way.", true)));
            return true;
        }
        sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Training, "Building your wake word… (stays on this PC)", true)));
        let result = WakeModel::train(&self.phrase, &self.takes);
        self.discard();
        if self.cancelled.load(Ordering::SeqCst) {
            return self.cancel(sink);
        }
        match result {
            Ok(model) => sink(WakeEnrollUpdate::Trained(Box::new(model))),
            Err(e) => {
                self.index = 0;
                sink(WakeEnrollUpdate::View(self.view(EnrollPhase::Failed, format!("Could not build it: {e}"), false)));
            }
        }
        false
    }
}

/// A running wake word enrollment: a microphone stream on its own thread.
/// Dropping it cancels the enrollment and releases the microphone.
pub struct WakeEnrollmentSession {
    tx: Sender<EnrollStep>,
    /// Set together with [`EnrollStep::Cancel`]: training does not read the channel.
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WakeEnrollmentSession {
    /// Open `input_device` (substring; `None` = default) and ask for the first take of `phrase`.
    pub fn start(input_device: Option<String>, phrase: &str, sink: WakeEnrollSink) -> Result<Self, String> {
        let (tx, rx) = channel::<EnrollStep>();
        let flow = WakeEnrollFlow::new(phrase);
        let cancelled = flow.cancelled.clone();
        let thread = std::thread::Builder::new()
            .name("kratos-wake-enroll".into())
            .spawn(move || {
                Self::run(flow, input_device.as_deref(), &rx, &sink);
                // the microphone is closed: the meter must not keep its last value
                sink(WakeEnrollUpdate::Level(0.0));
            })
            .map_err(|e| format!("cannot start the wake word enrollment thread: {e}"))?;
        Ok(Self { tx, cancelled, thread: Some(thread) })
    }

    fn run(mut flow: WakeEnrollFlow, input_device: Option<&str>, rx: &Receiver<EnrollStep>, sink: &WakeEnrollSink) {
        let capture = match audio::open_capture(input_device, false) {
            Ok(c) => c,
            Err(e) => {
                sink(WakeEnrollUpdate::View(flow.view(EnrollPhase::Failed, format!("Microphone unavailable: {e}"), false)));
                return;
            }
        };
        sink(WakeEnrollUpdate::View(flow.view(EnrollPhase::Ready, capture.stand_in_note().unwrap_or_default(), true)));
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
                sink(WakeEnrollUpdate::View(flow.view(EnrollPhase::Failed, format!("Microphone lost: {}", capture.failure()), false)));
                return;
            }
            while let Some((rate, data)) = capture.try_next_chunk() {
                if downsampler.from_rate() != rate {
                    downsampler = Downsampler::new(rate, RATE);
                }
                let pcm = downsampler.process(&data);
                sink(WakeEnrollUpdate::Level(audio::meter(&data)));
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

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for WakeEnrollmentSession {
    fn drop(&mut self) {
        self.send(EnrollStep::Cancel);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wake::tests::keyword_takes;
    use kratos_core::voicelock::EnrollKind;
    use std::sync::Mutex;

    fn collector() -> (WakeEnrollSink, Arc<Mutex<Vec<WakeEnrollUpdate>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        (Arc::new(move |u| l.lock().unwrap().push(u)), log)
    }

    fn feed(flow: &mut WakeEnrollFlow, sink: &WakeEnrollSink, take: &[f32]) -> bool {
        let mut audio = take.to_vec();
        audio.extend(std::iter::repeat_n(0.0f32, RATE as usize * 3 / 2));
        for chunk in audio.chunks(480) {
            if !flow.audio(chunk, sink) {
                return false;
            }
            if !flow.recording() {
                break;
            }
        }
        true
    }

    #[test]
    fn records_four_takes_retries_bad_ones_and_trains() {
        let (sink, log) = collector();
        let mut flow = WakeEnrollFlow::new(" KRATOS ");
        assert!(flow.command(EnrollStep::Begin, &sink));
        // a silent take is refused with advice and the same index
        assert!(flow.command(EnrollStep::Record, &sink));
        assert!(flow.command(EnrollStep::Stop, &sink));
        assert_eq!(flow.index, 0);
        let takes = keyword_takes();
        let mut alive = true;
        for take in &takes {
            assert!(flow.command(EnrollStep::Record, &sink));
            alive = feed(&mut flow, &sink, take);
        }
        assert!(!alive, "the fourth take ends the enrollment");
        let log = log.lock().unwrap();
        let views: Vec<&VoiceLockView> =
            log.iter().filter_map(|u| if let WakeEnrollUpdate::View(v) = u { Some(v) } else { None }).collect();
        assert!(views.iter().all(|v| v.kind == EnrollKind::WakeWord && v.total == WAKE_TAKES));
        assert!(views.iter().any(|v| !v.ok && v.message.contains("Too quiet")), "bad take advice shown");
        assert!(views.iter().any(|v| v.phase == EnrollPhase::Training));
        let model = log.iter().find_map(|u| if let WakeEnrollUpdate::Trained(m) = u { Some(m) } else { None }).expect("trained");
        assert_eq!(model.phrase, "KRATOS");
        assert_eq!(model.takes(), WAKE_TAKES);
    }

    #[test]
    fn cancel_during_training_stores_nothing() {
        let (sink, log) = collector();
        let mut flow = WakeEnrollFlow::new("KRATOS");
        for (i, take) in keyword_takes().iter().enumerate() {
            if i + 1 == WAKE_TAKES {
                // CANCEL pressed while the last take is being trained
                flow.cancelled.store(true, Ordering::SeqCst);
            }
            flow.command(EnrollStep::Record, &sink);
            feed(&mut flow, &sink, take);
        }
        let log = log.lock().unwrap();
        assert!(log.iter().any(|u| matches!(u, WakeEnrollUpdate::View(v) if v.phase == EnrollPhase::Training)));
        assert!(!log.iter().any(|u| matches!(u, WakeEnrollUpdate::Trained(_))));
        assert!(matches!(log.last(), Some(WakeEnrollUpdate::View(v)) if v.phase == EnrollPhase::Cancelled));
    }

    #[test]
    fn cancel_discards_everything() {
        let (sink, log) = collector();
        let mut flow = WakeEnrollFlow::new("KRATOS");
        flow.command(EnrollStep::Record, &sink);
        feed(&mut flow, &sink, &keyword_takes()[0]);
        assert_eq!(flow.index, 1);
        assert!(!flow.command(EnrollStep::Cancel, &sink));
        assert!(matches!(log.lock().unwrap().last(), Some(WakeEnrollUpdate::View(v)) if v.phase == EnrollPhase::Cancelled));
        assert!(flow.takes.is_empty());
    }
}
