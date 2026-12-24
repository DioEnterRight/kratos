//! "While you were away": one summary of real events since you left.

use crate::engine::CapabilityEngine;
use crate::plans::status;
use crate::routines::SystemEvent;
use kratos_core::sense::away::{AwayReport, AwayTracker};
use kratos_core::sense::pause::{Notice, Urgency};
use kratos_core::sense::SenseNote;
use kratos_core::{unix_secs, FeedKind, KratosEvent};

/// Alerts kept for the card.
const NOTICED: usize = 12;
/// Plans looked at.
const PLANS: usize = 40;

#[derive(Default)]
pub(super) struct Away {
    tracker: AwayTracker,
    locked: bool,
    noticed: Vec<String>,
    last: Option<AwayReport>,
}

impl super::Sense {
    fn away_secs(&self) -> i64 {
        i64::from(self.config().away_after_mins) * 60
    }

    /// Is nobody at the machine (locked, or long without input)?
    pub(super) fn nobody_there(&self, idle_ms: u64) -> bool {
        super::lock(&self.away).locked || i64::try_from(idle_ms / 1000).unwrap_or(i64::MAX) >= self.away_secs()
    }

    pub(super) fn noticed_while_away(&self, text: &str) {
        let mut a = super::lock(&self.away);
        if a.noticed.len() < NOTICED && !a.noticed.iter().any(|t| t == text) {
            a.noticed.push(text.to_string());
        }
    }

    /// Lock, unlock and return events from the platform.
    pub fn observe_presence(&self, e: &CapabilityEngine, event: &SystemEvent) {
        let now = unix_secs();
        // Windows often locks by itself: the owner left when the input stopped, not when it locked
        let idle_ms = matches!(event, SystemEvent::Lock).then(|| Self::input_idle_ms(e)).flatten().unwrap_or(0);
        let (since, held) = {
            let mut a = super::lock(&self.away);
            let since = match event {
                SystemEvent::Lock => {
                    a.locked = true;
                    a.tracker.locked(now.saturating_sub(i64::try_from(idle_ms / 1000).unwrap_or(0)));
                    None
                }
                SystemEvent::Unlock => {
                    a.locked = false;
                    a.tracker.unlocked(now, self.away_secs())
                }
                SystemEvent::Returned { idle_secs } => {
                    a.tracker.returned(i64::try_from(*idle_secs).unwrap_or(i64::MAX), now, self.away_secs())
                }
                _ => None,
            };
            // too short an absence for a card: what was held back is still news
            let here = since.is_none() && !a.locked && matches!(event, SystemEvent::Unlock | SystemEvent::Returned { .. });
            let held = if here { std::mem::take(&mut a.noticed) } else { Vec::new() };
            (since, held)
        };
        if let Some(since) = since {
            self.back(e, since, now);
        } else if !held.is_empty() {
            self.notify(e, Notice { text: held.join(" "), urgency: Urgency::Normal, speak: true });
        }
    }

    /// Gather what happened since `since` and hand it to the owner once.
    fn back(&self, e: &CapabilityEngine, since: i64, now: i64) {
        let mut report = AwayReport { away_secs: u64::try_from(now - since).unwrap_or(0), ..AwayReport::default() };
        report.noticed = std::mem::take(&mut super::lock(&self.away).noticed);
        for plan in e.plans.list(PLANS).unwrap_or_default() {
            let ended = plan.finished_at.is_some_and(|t| t >= since);
            match plan.status.as_str() {
                status::DONE if ended => report.finished.push(plan.goal),
                status::FAILED if ended => report.failed.push(plan.goal),
                _ if plan.is_active() => {
                    let asks = e
                        .plans
                        .get(plan.id)
                        .ok()
                        .flatten()
                        .is_some_and(|(_, steps)| steps.iter().any(|s| s.status == status::CONFIRM || s.status == status::UNCERTAIN));
                    if asks {
                        report.waiting.push(plan.goal);
                    }
                }
                _ => {}
            }
        }
        for (name, ok) in e.proactive.runs_since(since) {
            if ok {
                report.finished.push(name);
            } else {
                report.failed.push(name);
            }
        }
        if let Some(pending) = e.ctx.gate.pending_view() {
            report.waiting.push(format!("Approval: {}", pending.summary));
        }
        // kept either way: "what did I miss" answers with the card switched off too
        super::lock(&self.away).last = Some(report.clone());
        if !self.config().away_card {
            return;
        }
        let Some(headline) = report.headline() else { return };
        e.ctx.bus.feed(FeedKind::Proactive, "While you were away", report.detail(), None, None);
        e.ctx.bus.emit(KratosEvent::Sense { note: SenseNote::AwayCard { report } });
        self.notify(e, Notice { text: headline, urgency: Urgency::Normal, speak: true });
    }

    /// "What did I miss?"
    pub fn away_answer(&self) -> String {
        match &super::lock(&self.away).last {
            Some(r) => r.detail(),
            None => AwayReport::default().detail(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sense::test_hooks::{engine, SenseHooks};
    use crate::sentinel::Alert;
    use kratos_core::proactive::AlertKind;
    use std::sync::Arc;

    fn cards(events: &std::sync::mpsc::Receiver<KratosEvent>) -> Vec<AwayReport> {
        events
            .try_iter()
            .filter_map(|ev| match ev {
                KratosEvent::Sense { note: SenseNote::AwayCard { report } } => Some(report),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_alert_during_a_short_lock_is_told_at_the_unlock_and_not_hours_later() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, mut e) = engine(hooks.clone(), |c| {
            c.proactive.quiet_hours = String::new();
            c.sense.away_after_mins = 10;
        });
        let (bus, events) = kratos_core::EventBus::channel();
        e.ctx.bus = bus;
        e.sense.set_gating(true);
        hooks.set_idle(Some(0));
        e.sense.observe_presence(&e, &SystemEvent::Lock);
        e.proactive.alert(&e, Alert::new(AlertKind::Disk, "disk:C", "Disk C: 6% free."), false);
        assert_eq!((e.sense.waiting(), hooks.spoken().len()), (0, 0), "nobody is there");
        e.sense.observe_presence(&e, &SystemEvent::Unlock);
        assert_eq!(e.sense.waiting(), 1, "told at the next break");
        assert!(cards(&events).is_empty());
        e.sense.observe_presence(&e, &SystemEvent::Returned { idle_secs: 6_000 });
        assert!(cards(&events).is_empty(), "not again as news of a later absence");
    }

    #[test]
    fn an_absence_begins_when_the_input_stopped_not_when_windows_locked() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, mut e) = engine(hooks.clone(), |c| {
            c.proactive.quiet_hours = String::new();
            c.sense.away_after_mins = 10;
        });
        let (bus, events) = kratos_core::EventBus::channel();
        e.ctx.bus = bus;
        // eleven minutes without input, then Windows locks by itself
        hooks.set_idle(Some(11 * 60_000));
        e.sense.observe_presence(&e, &SystemEvent::Lock);
        e.sense.noticed_while_away("Headset 10%.");
        e.sense.observe_presence(&e, &SystemEvent::Unlock);
        let got = cards(&events);
        assert_eq!(got.len(), 1);
        assert!(got[0].away_secs >= 11 * 60, "{}", got[0].away_secs);
    }

    #[test]
    fn one_card_on_return_with_what_happened_and_silence_otherwise() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, mut e) = engine(hooks.clone(), |c| {
            c.proactive.quiet_hours = String::new();
            c.sense.away_after_mins = 2;
        });
        let (bus, events) = kratos_core::EventBus::channel();
        e.ctx.bus = bus;
        e.sense.set_gating(true);
        // gone for a long while, nothing happened: not a word
        e.sense.observe_presence(&e, &SystemEvent::Returned { idle_secs: 600 });
        assert!(cards(&events).is_empty() && hooks.spoken().is_empty());
        assert_eq!(e.sense.away_answer(), "Nothing happened while you were away.");

        e.sense = super::super::Sense::new(e.sense.config());
        e.sense.set_gating(true);
        hooks.set_idle(Some(600_000));
        e.proactive.alert(&e, Alert::new(AlertKind::Disk, "disk:C", "Disk C: 6% free."), false);
        assert!(hooks.spoken().is_empty(), "nobody is there to hear it");
        hooks.set_idle(Some(0));
        e.sense.observe_presence(&e, &SystemEvent::Returned { idle_secs: 600 });
        e.sense.observe_presence(&e, &SystemEvent::Unlock);
        let got = cards(&events);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].noticed, vec!["Disk C: 6% free.".to_string()]);
        assert!(e.invoke("proactive", &serde_json::json!({"op": "away"})).summary.contains("Disk C"));

        // card switched off: nothing is pushed, but the question still has an answer
        e.sense = super::super::Sense::new(kratos_core::sense::SenseConfig { away_card: false, away_after_mins: 2, ..Default::default() });
        e.sense.noticed_while_away("Headset 10%.");
        e.sense.observe_presence(&e, &SystemEvent::Returned { idle_secs: 600 });
        assert!(cards(&events).is_empty());
        assert!(e.sense.away_answer().contains("Headset"));
    }
}
