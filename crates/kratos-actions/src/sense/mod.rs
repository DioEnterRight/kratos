//! The engine's side of the sense features ([`kratos_core::sense`]).
//!
//! [`Sense`] lives on the [`CapabilityEngine`]. It holds the live `[sense]`
//! switches and the small bits of state each feature needs. Nothing here has a
//! thread or a timer: the proactive worker's existing one second tick pumps it,
//! and only looks at the machine while something is actually waiting.

mod away;
pub mod clip;
mod eta;
mod habit;
pub use habit::{Calls, Turn};
mod phrases;
mod settings;
mod throw;

use crate::engine::CapabilityEngine;
use crate::routines::SystemEvent;
use kratos_core::sense::pause::{merge, Notice, PauseGate, Signals, Urgency, PAUSE_MS};
use kratos_core::sense::{SenseConfig, SenseNote};
use kratos_core::{AssistantMode, CapabilityOutcome, FeedKind, KratosEvent, ToastLevel};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, RwLock};
use std::time::Instant;

pub(crate) use phrases::intent as phrase;
/// The fast path for the sense features' phrases.
pub use phrases::is_fast;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub struct Sense {
    config: RwLock<SenseConfig>,
    /// Set while a worker is pumping; without one, notices go out at once.
    gating: AtomicBool,
    focus_seq: AtomicU64,
    /// The voice engine is hearing the owner right now.
    hearing: AtomicBool,
    gate: Mutex<PauseGate>,
    timings: Mutex<std::collections::HashMap<String, Vec<u64>>>,
    habits: Mutex<habit::Habits>,
    away: Mutex<away::Away>,
    clip: Mutex<clip::ClipGuard>,
    started: Instant,
}

impl Sense {
    pub fn new(config: SenseConfig) -> Self {
        Self {
            config: RwLock::new(config),
            gating: AtomicBool::new(false),
            focus_seq: AtomicU64::new(0),
            hearing: AtomicBool::new(false),
            gate: Mutex::new(PauseGate::default()),
            timings: Mutex::default(),
            habits: Mutex::default(),
            away: Mutex::default(),
            clip: Mutex::default(),
            started: Instant::now(),
        }
    }

    pub fn config(&self) -> SenseConfig {
        self.config.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn set_config(&self, config: SenseConfig) {
        if let Ok(mut c) = self.config.write() {
            *c = config;
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// A worker started (or stopped) pumping.
    pub fn set_gating(&self, on: bool) {
        self.gating.store(on, Ordering::SeqCst);
    }

    /// The assistant's mode changed. In a continuous conversation the
    /// microphone is always open: only LISTENING means someone is speaking.
    pub fn observe_mode(&self, mode: AssistantMode) {
        self.hearing.store(mode == AssistantMode::Listening, Ordering::SeqCst);
    }

    /// Platform events the features listen to.
    pub fn observe_event(&self, event: &SystemEvent) {
        if matches!(event, SystemEvent::AppFocused { .. }) {
            self.focus_seq.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Notices waiting for a break.
    pub fn waiting(&self) -> usize {
        lock(&self.gate).len()
    }

    /// Time since the last input, when the platform can tell.
    pub(crate) fn input_idle_ms(e: &CapabilityEngine) -> Option<u64> {
        e.ctx.hooks.system_control("input_idle", &Value::Null).ok()?.get("ms")?.as_u64()
    }

    fn screen_busy(e: &CapabilityEngine) -> bool {
        e.ctx.hooks.system_control("notification_state", &Value::Null).ok().and_then(|v| v.get("busy").and_then(Value::as_bool))
            == Some(true)
    }

    /// What the features do around one capability call.
    pub(crate) fn around(
        &self,
        e: &CapabilityEngine,
        id: &str,
        args: &Value,
        confirmed: bool,
        run: impl FnOnce() -> CapabilityOutcome,
    ) -> CapabilityOutcome {
        // only what the request asked for, not the steps inside it
        let top = crate::engine::depth() == 0 && !crate::engine::probing();
        let out = self.timed(e, id, args, confirmed, run);
        if top && !confirmed {
            self.saw_call(id, args, out.ok && !out.needs_confirmation);
        }
        out
    }

    /// The clipboard changed; `idle_ms` is the time since the last input and
    /// `own` marks a write KRATOS made itself.
    pub fn clipboard_changed(&self, e: &CapabilityEngine, text: &str, idle_ms: u64, own: bool) {
        let swap = {
            let on = self.config().clipboard_guard;
            let mut guard = lock(&self.clip);
            if own || !on {
                guard.forget();
            }
            on.then(|| guard.observe(text, self.now_ms(), idle_ms)).flatten()
        };
        let Some(swap) = swap else { return };
        let what = swap.kind.noun();
        let line = format!("The {what} you copied has been replaced. Do not paste it. Copy it again and check for unwanted software.");
        let detail = format!("You copied {}. The clipboard now holds {}.", swap.was, swap.now);
        e.ctx.bus.feed(FeedKind::Safety, "Clipboard changed by itself", detail, Some(false), None);
        e.ctx.bus.emit(KratosEvent::Sense { note: SenseNote::ClipboardSwap { what: what.to_string(), was: swap.was, now: swap.now } });
        self.notify(e, Notice { text: line, urgency: Urgency::Critical, speak: true });
    }

    /// Say and toast a notice now, or hold it for a natural break.
    pub fn notify(&self, e: &CapabilityEngine, notice: Notice) {
        let routine = self.gating.load(Ordering::SeqCst) && notice.urgency != Urgency::Critical;
        let idle = routine.then(|| Self::input_idle_ms(e)).flatten();
        if idle.is_some_and(|ms| self.nobody_there(ms)) {
            // no talking to an empty room: show it, and keep it for the card
            self.noticed_while_away(&notice.text);
            e.ctx.bus.emit(KratosEvent::Attention { text: notice.text.clone() });
            e.ctx.bus.toast(ToastLevel::Warning, notice.text);
            return;
        }
        match idle.filter(|_| self.config().natural_pause) {
            // the next tick decides: it also knows whether a voice exchange is on
            Some(_) => lock(&self.gate).push(notice, self.now_ms(), self.focus_seq.load(Ordering::Relaxed)),
            None => self.deliver(e, &notice),
        }
    }

    /// Release what is waiting if this is a good moment. Cheap when nothing is.
    pub fn pump(&self, e: &CapabilityEngine, voice_busy: bool) {
        if self.waiting() == 0 {
            return;
        }
        let released = if self.config().natural_pause {
            let signals = Signals {
                // an unreadable idle clock must not trap notices forever
                idle_ms: Self::input_idle_ms(e).unwrap_or(PAUSE_MS),
                focus_seq: self.focus_seq.load(Ordering::Relaxed),
                screen_busy: Self::screen_busy(e),
                voice_busy: voice_busy || self.hearing.load(Ordering::SeqCst),
            };
            lock(&self.gate).poll(self.now_ms(), signals).map(|(n, _)| n)
        } else {
            Some(lock(&self.gate).drain())
        };
        if let Some(one) = released.as_deref().and_then(merge) {
            self.deliver(e, &one);
        }
    }

    /// Silence rules are judged now, not when the notice was raised.
    fn deliver(&self, e: &CapabilityEngine, notice: &Notice) {
        let level = if notice.urgency == Urgency::Critical { ToastLevel::Critical } else { ToastLevel::Warning };
        e.ctx.bus.toast(level, notice.text.clone());
        // speech and a toast in a hidden HUD both miss an owner who cannot hear or look there
        e.ctx.bus.emit(KratosEvent::Attention { text: notice.text.clone() });
        self.offer_delivered(&notice.text);
        if notice.speak && e.proactive.may_speak(e) {
            if let Err(err) = e.say(&notice.text) {
                tracing::debug!("notice speech failed: {err}");
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks;

#[cfg(test)]
mod tests {
    use super::test_hooks::{engine, SenseHooks};
    use super::*;
    use crate::sentinel::Alert;
    use kratos_core::proactive::AlertKind;
    use std::sync::Arc;

    fn alert(e: &CapabilityEngine, kind: AlertKind, key: &str, text: &str) {
        e.proactive.alert(e, Alert::new(kind, key, text), false);
    }

    fn day(c: &mut kratos_core::KratosConfig) {
        c.proactive.quiet_hours = String::new();
    }

    #[test]
    fn alerts_wait_for_a_break_and_leave_as_one() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), day);
        e.sense.set_gating(true);
        hooks.set_idle(Some(50));
        alert(&e, AlertKind::Disk, "disk:C", "Disk C: 6% free.");
        alert(&e, AlertKind::Meeting, "meet:1", "Standup in 10 minutes.");
        assert_eq!(e.sense.waiting(), 2);
        e.sense.pump(&e, false);
        assert!(hooks.spoken().is_empty(), "the owner is typing");
        hooks.set_idle(Some(PAUSE_MS + 1));
        e.sense.pump(&e, false);
        assert_eq!(hooks.spoken(), vec!["Standup in 10 minutes. Also: Disk C: 6% free.".to_string()]);
        assert_eq!(e.sense.waiting(), 0);
    }

    #[test]
    fn nothing_is_said_while_the_owner_is_speaking() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), day);
        e.sense.set_gating(true);
        hooks.set_idle(Some(PAUSE_MS + 1));
        e.sense.observe_mode(AssistantMode::Listening);
        alert(&e, AlertKind::Disk, "disk:C", "Disk C: 6% free.");
        e.sense.pump(&e, false);
        assert!(hooks.spoken().is_empty());
        e.sense.observe_mode(AssistantMode::Idle);
        e.sense.pump(&e, false);
        assert_eq!(hooks.spoken().len(), 1);
    }

    #[test]
    fn critical_alerts_and_engines_without_a_worker_do_not_wait() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), day);
        hooks.set_idle(Some(0));
        alert(&e, AlertKind::Disk, "disk:D", "Disk D: full.");
        assert_eq!(hooks.spoken().len(), 1, "no worker: at once");
        e.sense.set_gating(true);
        e.proactive.alert(&e, Alert::new(AlertKind::Battery, "battery:critical", "Battery 8%. Plug in now.").critical(), false);
        assert_eq!(hooks.spoken().len(), 2);
        assert_eq!(e.sense.waiting(), 0);
    }

    #[test]
    fn switched_off_or_no_idle_clock_means_at_once() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), |c| {
            day(c);
            c.sense.natural_pause = false;
        });
        e.sense.set_gating(true);
        hooks.set_idle(Some(0));
        alert(&e, AlertKind::Disk, "disk:C", "Disk C: 6% free.");
        assert_eq!(hooks.spoken().len(), 1);
        e.sense.set_config(SenseConfig::default());
        hooks.set_idle(None);
        alert(&e, AlertKind::Headset, "headset", "Headset 10%.");
        assert_eq!(hooks.spoken().len(), 2);
    }

    #[test]
    fn do_not_disturb_is_judged_when_the_notice_leaves() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), day);
        e.sense.set_gating(true);
        hooks.set_idle(Some(0));
        alert(&e, AlertKind::Disk, "disk:C", "Disk C: 6% free.");
        e.proactive.set_dnd(true);
        hooks.set_idle(Some(PAUSE_MS));
        e.sense.pump(&e, false);
        assert!(hooks.spoken().is_empty());
        assert_eq!(e.sense.waiting(), 0, "it still left, as a silent toast");
    }
}
