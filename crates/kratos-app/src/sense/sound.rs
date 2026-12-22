//! Plays the cues of [`kratos_core::sense::cue`].
//!
//! One `kratos-sounds` thread, blocked until an event deserves a sound. The
//! output stream is opened for the first cue, kept a few seconds so a burst
//! shares it, then closed: nothing runs while KRATOS is quiet.

use crate::runtime::KratosRuntime;
use kratos_core::sense::cue::{render, Cue, CueMapper, Heard, SAMPLE_RATE};
use kratos_voice::{start_streaming_player, StreamingPlayer};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How long the output stays open after the last cue.
const LINGER: Duration = Duration::from_secs(4);

/// The same cue is not repeated within this.
fn min_gap(cue: Cue) -> Duration {
    // a back-and-forth conversation reopens the microphone often
    Duration::from_millis(if cue == Cue::Listen { 5_000 } else { 700 })
}

pub fn start(rt: &Arc<KratosRuntime>) {
    let (tx, rx) = channel::<Heard>();
    let weak = Arc::downgrade(rt);
    let spawned = std::thread::Builder::new().name("kratos-sounds".into()).spawn(move || run(&rx, &weak));
    if let Err(e) = spawned {
        tracing::warn!("sounds unavailable: {e}");
        return;
    }
    let mapper = Mutex::new(CueMapper::default());
    rt.bus.set_tap(Arc::new(move |event| {
        let heard = mapper.lock().unwrap_or_else(|p| p.into_inner()).observe(event);
        if let Some(heard) = heard {
            let _ = tx.send(heard);
        }
    }));
}

fn run(rx: &Receiver<Heard>, rt: &Weak<KratosRuntime>) {
    let mut player: Option<StreamingPlayer> = None;
    let mut waiting: Option<(Cue, Instant)> = None;
    let mut last: HashMap<Cue, Instant> = HashMap::new();
    loop {
        let timeout = waiting.map(|(_, at)| at.saturating_duration_since(Instant::now())).or_else(|| player.is_some().then_some(LINGER));
        let next = match timeout {
            Some(t) => rx.recv_timeout(t),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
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
        if last.get(&cue).is_some_and(|t| t.elapsed() < min_gap(cue)) {
            continue;
        }
        let cfg = rt.engine.sense.config();
        // never over KRATOS's own voice, never where silence was asked for
        if !cfg.sounds || rt.speaking() || !rt.engine.proactive.may_sound(&rt.engine) {
            continue;
        }
        let samples = render(cue, cfg.sound_volume);
        if samples.is_empty() {
            continue;
        }
        if player.as_ref().is_none_or(|p| p.has_failed()) {
            match start_streaming_player(rt.live_config().voice.output_device.as_deref()) {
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
