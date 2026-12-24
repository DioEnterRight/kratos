//! Watching the screen between the turns.
//!
//! A model that says "I am watching" and ends its turn sees nothing any more.
//! So the watching is done here: while the host has something to watch, a
//! thread waits for the next change, and the change wakes the model with a new
//! picture, in a new session if the old one is gone. After that turn the watch
//! goes on, until the owner or the model ends it.

use super::*;
use kratos_core::vigil;

/// Without anything worth a step for this long the watch ends.
const LIMIT: Duration = Duration::from_secs(60 * 60);
const LIMIT_LINE: &str = "I stopped watching the screen. Nothing happened there for an hour.";
const WATCHING_LINE: &str = "Watching your screen. Say \"stop watching\" to end it.";
/// The longest rest after changes that led to nothing (a counter, an advert).
const MAX_REST: u64 = 30;

#[derive(Default)]
pub(super) struct Vigil {
    /// The look that runs now and what ends it.
    run: Option<(u64, Arc<AtomicBool>)>,
    next: u64,
    on: bool,
    /// Changes in a row that led to nothing.
    idle: u32,
    rest_until: Option<Instant>,
    /// The owner's last word or the last change that led to a step.
    useful: Option<Instant>,
}

impl Vigil {
    #[cfg(test)]
    pub(super) fn looks(&self) -> bool {
        self.run.is_some()
    }

    fn end_look(&mut self) {
        if let Some((_, over)) = self.run.take() {
            over.store(true, Ordering::SeqCst);
        }
    }
}

impl Drop for Vigil {
    fn drop(&mut self) {
        self.end_look();
    }
}

impl Worker {
    /// The owner is being heard right now.
    fn hears_owner(&self) -> bool {
        self.listen.as_ref().is_some_and(|l| l.one_turn || l.vad.is_active())
    }

    fn occupied(&self) -> bool {
        self.turn.in_progress() || self.audio_active() || self.tts_inflight > 0 || self.hears_owner()
    }

    /// Start the next look when nothing else is going on.
    pub(super) fn keep_watch(&mut self, now: Instant) {
        let what = self.host.watching().filter(|_| self.gate.mode() != SafetyMode::Stopped);
        let Some(what) = what else {
            if std::mem::take(&mut self.vigil).on {
                self.host.watch(None);
                self.bus.feed(FeedKind::Voice, "STOPPED WATCHING", "", Some(true), None);
                tracing::info!("screen watch: over");
            }
            return;
        };
        if !std::mem::replace(&mut self.vigil.on, true) {
            self.bus.feed(FeedKind::Voice, "WATCHING THE SCREEN", truncate(&what, 200), None, None);
            tracing::info!("screen watch: on");
        }
        let useful = *self.vigil.useful.get_or_insert(now);
        if self.vigil.run.is_some() || self.occupied() || self.vigil.rest_until.is_some_and(|t| now < t) {
            return;
        }
        if now.saturating_duration_since(useful) > LIMIT {
            self.host.watch(None);
            self.bus.caption(Speaker::Kratos, LIMIT_LINE, false);
            self.enqueue_speech(LIMIT_LINE.into());
            return;
        }
        self.vigil.next += 1;
        let (id, over) = (self.vigil.next, Arc::new(AtomicBool::new(false)));
        let (host, tx, ended) = (self.host.clone(), self.tx.clone(), over.clone());
        let look = std::thread::Builder::new().name("kratos-vigil".into()).spawn(move || {
            let change = host.next_change(&|| ended.load(Ordering::SeqCst));
            let _ = tx.send(Msg::Change { id, change });
        });
        match look {
            Ok(_) => self.vigil.run = Some((id, over)),
            Err(e) => {
                tracing::warn!("screen watch: {e}");
                self.vigil.rest_until = Some(now + Duration::from_secs(MAX_REST));
            }
        }
    }

    /// The look `id` ended, with something new on the screen or without.
    pub(super) fn on_change(&mut self, id: u64, change: Option<(String, Vec<u8>)>) {
        if self.vigil.run.as_ref().is_none_or(|(run, _)| *run != id) {
            return;
        }
        self.vigil.run = None;
        let Some((text, jpeg)) = change else { return };
        if self.host.watching().is_none() {
            return;
        }
        if self.occupied() {
            // it is shown again, as it is then, when the turn is over
            self.host.missed_change();
            return;
        }
        if self.live.is_none() || self.listens_only {
            if self.live.is_some() {
                self.resume = None;
                self.close_live();
            }
            self.text_next = true;
            self.open_live();
        }
        let now = Instant::now();
        let Some(link) = &self.live else {
            self.host.missed_change();
            self.vigil.rest_until = Some(now + Duration::from_secs(MAX_REST));
            return;
        };
        let _ = link.tx.send(LinkIn::Shown(text, jpeg));
        self.warm_until = Some(now + WARM_SESSION);
        self.turn.woken = true;
        self.expect_reply();
        self.voice_event("the screen changed".into());
        tracing::info!("screen watch: something changed, the model takes a look");
    }

    /// The turn that woke the model was lost: show the screen again.
    pub(super) fn wake_lost(&mut self) {
        if self.turn.woken {
            self.host.missed_change();
        }
    }

    /// A turn ended: did it begin or end a watch? A reply that only claims to
    /// be watching starts one.
    pub(super) fn mind_watch(&mut self, user: &str, reply: &str, cut: bool) {
        let now = Instant::now();
        if vigil::ends(user) {
            self.host.watch(None);
            return;
        }
        if self.turn.woken && user.is_empty() {
            if self.turn.acted {
                (self.vigil.idle, self.vigil.rest_until, self.vigil.useful) = (0, None, Some(now));
            } else {
                let rest = (1u64 << self.vigil.idle.min(5)).min(MAX_REST);
                self.vigil.idle += 1;
                self.vigil.rest_until = Some(now + Duration::from_secs(rest));
            }
            return;
        }
        (self.vigil.idle, self.vigil.rest_until, self.vigil.useful) = (0, None, Some(now));
        let what = if user.is_empty() { self.request.clone() } else { user.to_string() };
        if self.host.watching().is_none() && vigil::begins(&what, if cut { "" } else { reply }) {
            if self.host.watch(Some(&what)) {
                self.bus.caption(Speaker::Kratos, WATCHING_LINE, false);
                tracing::info!("screen watch: the model only spoke of it, KRATOS does it");
            }
        }
    }
}
