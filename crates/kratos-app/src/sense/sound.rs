//! Plays the cues of [`kratos_core::sense::cue`].
//!
//! One `kratos-sounds` thread, blocked until an event deserves a sound. The
//! output stream is opened for the first cue, kept a few seconds so a burst
//! shares it, then closed: nothing runs while KRATOS is quiet.

use crate::runtime::KratosRuntime;
use kratos_core::sense::cue::{render, Cue, CueMapper, Heard, SAMPLE_RATE};
use kratos_core::KratosEvent;
use kratos_voice::audio::open_player;
use kratos_voice::StreamingPlayer;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How long the output stays open after the last cue.
const LINGER: Duration = Duration::from_secs(4);

/// The same cue is not repeated within this.
const MIN_GAP: Duration = Duration::from_millis(700);

enum Msg {
    Event(Heard),
    Quit,
}

/// The sound thread; dropping it ends the thread and closes the output.
pub struct Sounds {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Sounds {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(rt: &Arc<KratosRuntime>) -> Option<Sounds> {
    let (tx, rx) = channel::<Msg>();
    let weak = Arc::downgrade(rt);
    let spawned = std::thread::Builder::new().name("kratos-sounds".into()).spawn(move || run(&rx, &weak));
    let thread = match spawned {
        Ok(thread) => thread,
        Err(e) => {
            tracing::warn!("sounds unavailable: {e}");
            return None;
        }
    };
    let mapper = Mutex::new(CueMapper::default());
    let (weak, events) = (Arc::downgrade(rt), tx.clone());
    let watch = Arc::new(move |event: &KratosEvent| {
        if let (KratosEvent::Mode { mode }, Some(rt)) = (event, weak.upgrade()) {
            rt.engine.sense.observe_mode(*mode);
        }
        let heard = mapper.lock().unwrap_or_else(|p| p.into_inner()).observe(event);
        if let Some(heard) = heard {
            let _ = events.send(Msg::Event(heard));
        }
    });
    rt.bus.set_tap("sounds", Some(watch));
    Some(Sounds { tx, thread: Some(thread) })
}

fn run(rx: &Receiver<Msg>, rt: &Weak<KratosRuntime>) {
    let mut player: Option<StreamingPlayer> = None;
    let mut waiting: Option<(Cue, Instant)> = None;
    let mut last: HashMap<Cue, Instant> = HashMap::new();
    loop {
        let timeout = waiting.map(|(_, at)| at.saturating_duration_since(Instant::now())).or_else(|| player.is_some().then_some(LINGER));
        let next = match timeout {
            Some(t) => rx.recv_timeout(t),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let next = match next {
            Ok(Msg::Event(heard)) => Ok(heard),
            Ok(Msg::Quit) => return,
            Err(e) => Err(e),
        };
        let due = match next {
            Ok(Heard::Play { cue, after_ms: 0 }) => {
                waiting = None;
                Some(cue)
            }
            Ok(Heard::Play { cue, after_ms }) => {
                waiting = Some((cue, Instant::now() + Duration::from_millis(after_ms)));
                None
            }
            Ok(Heard::Hush) => {
                waiting = None;
                None
            }
            Err(RecvTimeoutError::Timeout) => match waiting.take() {
                Some((cue, _)) => Some(cue),
                None => {
                    player = None;
                    None
                }
            },
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(cue) = due else { continue };
        let Some(rt) = rt.upgrade() else { return };
        if last.get(&cue).is_some_and(|t| t.elapsed() < MIN_GAP) {
            continue;
        }
        let cfg = rt.engine.sense.config();
        // Never over KRATOS's own voice, never where silence was asked for, and
        // never into an open microphone: the voice engine cannot yet be told
        // that a cue is its own sound and not speech. `Cue::Listen` arrives with
        // the microphone already open, so it is not heard.
        if !cfg.sounds || rt.speaking() || rt.mic_open() || !rt.engine.proactive.may_sound(&rt.engine) {
            continue;
        }
        let samples = render(cue, cfg.sound_volume);
        if samples.is_empty() {
            continue;
        }
        if player.as_ref().is_none_or(|p| p.has_failed()) {
            // like KRATOS's own voice: a configured speaker that is not connected falls back to the default one
            match open_player(rt.live_config().voice.output_device.as_deref(), false) {
                Ok(p) => player = Some(p),
                Err(e) => {
                    tracing::debug!("cue not played: {e}");
                    player = None;
                }
            }
        }
        if let Some(p) = &player {
            p.push(&samples, SAMPLE_RATE);
            last.insert(cue, Instant::now());
        }
    }
}
