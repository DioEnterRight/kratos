//! Hold-to-confirm on the overlay orb: a pending safety-gate confirmation can
//! be approved by pressing and holding the orb itself, without opening the HUD.
//!
//! This is the pure state machine; the overlay feeds it physical pointer
//! events and the HUD turns its verdicts into the same local approval the HUD
//! card uses (`HudState::authorize_confirm` → `HudCommand::Confirm` →
//! `SafetyGate::confirm_local`). Nothing here is reachable from MCP, the relay
//! or the agent: only the orb window's own mouse events drive it, and an
//! injected (`SendInput`) press is refused outright.
//!
//! * press on the orb (once the card is armed) starts the hold;
//! * holding [`ORB_HOLD_SECS`] approves exactly the id that was pending at the press;
//! * releasing early, or sliding off the orb, cancels the hold (not the request);
//! * right-click, Esc or a quick flick off the orb denies the request;
//! * a withdrawn / expired / replaced card drops any hold in progress.

/// Hold time that approves the pending action from the orb.
/// The same full second as the HUD card: a safety invariant (`AGENTS.md`).
pub const ORB_HOLD_SECS: f64 = 1.0;
/// A press-move-release faster than this (and far enough) is a flick: deny.
pub const FLICK_SECS: f64 = 0.35;
/// Fade rate of the pending ring (per second, both ways).
const WEIGHT_RATE: f32 = 5.0;

/// The confirmation the HUD has waiting for the local user, as the orb sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrbPending {
    /// The gate's pending id (approval is only ever sent for this id).
    pub id: String,
    /// The action's one-line summary (shown as a short "Hold: …" label).
    pub summary: String,
    /// The card has been visible long enough to accept a hold (`ARM_SECS`).
    pub armed: bool,
}

/// What the orb asks the HUD to do with the pending confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmVerdict {
    /// A full physical hold: approve exactly this id.
    Approve(String),
    /// Right-click, Esc or a flick: deny (cancel) exactly this id.
    Deny(String),
    /// The press was injected (`SendInput`): refused, no hold started.
    Refused,
}

/// Pixel distances, scaled with the monitor DPI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConfirmConfig {
    /// Moving farther than this from the press point cancels the hold.
    pub slide_off: f32,
    /// A quick release at least this far from the press point is a flick (deny).
    pub flick: f32,
}

impl ConfirmConfig {
    pub fn for_scale(scale: f32) -> Self {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        Self { slide_off: 16.0 * s, flick: 44.0 * s }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Hold {
    id: String,
    since: f64,
    start: [f32; 2],
    /// Farthest distance from `start` so far.
    reach: f32,
    /// Slid off: no longer filling, only waiting to see whether it was a flick.
    broken: bool,
}

/// The orb's hold-to-confirm state.
#[derive(Clone, Debug)]
pub struct OrbConfirm {
    pub config: ConfirmConfig,
    pending: Option<OrbPending>,
    hold: Option<Hold>,
    /// A verdict was already sent for the pending id (no second one).
    settled: bool,
    /// Eased 0..1 visibility of the pending ring and label.
    weight: f32,
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// The owner's finger is really on a mouse button. Another window or desktop
/// (a UAC prompt, Win+L) can take the mouse mid-hold, and then the orb window
/// never hears about the release. Only Windows can tell; tests drive the hold
/// by hand through [`OrbConfirm::tick_with`].
fn button_down() -> bool {
    cfg!(test) || !cfg!(target_os = "windows") || crate::platform::mouse_button_down()
}

impl OrbConfirm {
    pub fn new(config: ConfirmConfig) -> Self {
        Self { config, pending: None, hold: None, settled: false, weight: 0.0 }
    }

    /// Mirror the HUD's pending confirmation (every frame). A different id, or
    /// none, drops any hold in progress: approval can never land on a card
    /// other than the one that was pending when the press began.
    pub fn sync(&mut self, pending: Option<OrbPending>) {
        let same = match (&self.pending, &pending) {
            (Some(a), Some(b)) => a.id == b.id,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.hold = None;
            self.settled = false;
        }
        self.pending = pending;
    }

    /// A confirmation is waiting and the orb still owns a decision on it.
    pub fn active(&self) -> bool {
        self.pending.is_some() && !self.settled
    }

    /// A hold is filling.
    pub fn holding(&self) -> bool {
        self.active() && self.hold.as_ref().is_some_and(|h| !h.broken)
    }

    /// The press belongs to the confirm gesture (filling or deciding on a flick).
    pub fn tracking(&self) -> bool {
        self.active() && self.hold.is_some()
    }

    /// Short caveman label of the pending action ("Hold: delete 3 files").
    pub fn label(&self) -> Option<String> {
        self.pending.as_ref().filter(|_| self.active()).map(|p| hold_label(&p.summary))
    }

    /// Left press on the orb at `now` (seconds). `injected`: the press came
    /// from `SendInput` rather than the physical device.
    pub fn press(&mut self, pos: [f32; 2], now: f64, injected: bool) -> Option<ConfirmVerdict> {
        let pending = self.pending.as_ref().filter(|_| !self.settled)?;
        if injected {
            self.hold = None;
            return Some(ConfirmVerdict::Refused);
        }
        // like the HUD card: a press before the card is armed does nothing
        self.hold = pending.armed.then(|| Hold { id: pending.id.clone(), since: now, start: pos, reach: 0.0, broken: false });
        None
    }

    /// The pointer moved while pressed.
    pub fn moved(&mut self, pos: [f32; 2]) {
        let slide_off = self.config.slide_off;
        if let Some(h) = self.hold.as_mut() {
            h.reach = h.reach.max(distance(h.start, pos));
            if h.reach > slide_off {
                h.broken = true;
            }
        }
    }

    /// Left release: a quick far release is a flick (deny); anything else just
    /// ends the hold, leaving the request pending.
    pub fn release(&mut self, pos: [f32; 2], now: f64) -> Option<ConfirmVerdict> {
        self.moved(pos);
        let h = self.hold.take()?;
        if !self.active() {
            return None;
        }
        let quick = now - h.since <= FLICK_SECS;
        if quick && h.reach >= self.config.flick {
            self.settled = true;
            return Some(ConfirmVerdict::Deny(h.id));
        }
        None
    }

    /// Drop the hold in progress without a verdict (injected input seen
    /// mid-hold, the button no longer down, the orb hidden or rescaled).
    pub fn abort_hold(&mut self) {
        self.hold = None;
    }

    /// Right-click or Esc: deny the pending request.
    pub fn deny(&mut self) -> Option<ConfirmVerdict> {
        let id = self.pending.as_ref().filter(|_| !self.settled)?.id.clone();
        self.hold = None;
        self.settled = true;
        Some(ConfirmVerdict::Deny(id))
    }

    /// Advance to `now`: a hold that reached [`ORB_HOLD_SECS`] approves its id.
    /// A hold whose button is no longer physically down is dropped first.
    pub fn tick(&mut self, now: f64, dt: f32) -> Option<ConfirmVerdict> {
        let down = !self.holding() || button_down();
        self.tick_with(now, dt, down)
    }

    fn tick_with(&mut self, now: f64, dt: f32, button_down: bool) -> Option<ConfirmVerdict> {
        if self.holding() && !button_down {
            self.abort_hold();
        }
        let target = if self.active() { 1.0 } else { 0.0 };
        let step = if dt.is_finite() { dt.max(0.0) * WEIGHT_RATE } else { 0.0 };
        self.weight = if target > self.weight { (self.weight + step).min(1.0) } else { (self.weight - step).max(0.0) };
        let done = self.holding() && self.hold.as_ref().is_some_and(|h| now - h.since >= ORB_HOLD_SECS);
        if !done {
            return None;
        }
        let h = self.hold.take()?;
        // the id captured at the press must still be the pending one (sync drops it otherwise)
        if self.pending.as_ref().is_none_or(|p| p.id != h.id) {
            return None;
        }
        self.settled = true;
        Some(ConfirmVerdict::Approve(h.id))
    }

    /// Hold progress 0..1 at `now`.
    pub fn progress(&self, now: f64) -> f32 {
        match &self.hold {
            Some(h) if self.holding() => ((now - h.since) / ORB_HOLD_SECS).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        }
    }

    /// Eased 0..1 weight of the pending ring.
    pub fn weight(&self) -> f32 {
        self.weight
    }

    /// The ring is still visible or fading (the host keeps drawing it).
    pub fn showing(&self) -> bool {
        self.active() || self.weight > 0.0
    }
}

/// "Hold: delete 3 files": the action's first clause, caveman-short.
pub fn hold_label(summary: &str) -> String {
    let short = super::panel::caveman_summary(summary);
    if short.is_empty() {
        return "Hold to confirm".into();
    }
    let mut chars = short.chars();
    let first = chars.next().unwrap_or_default();
    let rest: String = chars.collect();
    // keep acronyms ("QA check", "PDF export") as written
    let body = if rest.chars().next().is_some_and(char::is_uppercase) { short } else { format!("{}{rest}", first.to_lowercase()) };
    format!("Hold: {body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(id: &str, armed: bool) -> Option<OrbPending> {
        Some(OrbPending { id: id.into(), summary: "Delete 3 files".into(), armed })
    }

    fn armed(id: &str) -> OrbConfirm {
        let mut c = OrbConfirm::new(ConfirmConfig::for_scale(1.0));
        c.sync(pending(id, true));
        c
    }

    #[test]
    fn a_full_hold_approves_once_after_one_second() {
        let mut c = armed("c1");
        assert_eq!(c.press([50.0, 50.0], 10.0, false), None);
        assert!(c.holding());
        assert_eq!(c.tick(10.5, 0.016), None, "half way");
        assert!((c.progress(10.5) - 0.5).abs() < 1e-3);
        assert_eq!(c.tick(10.0 + ORB_HOLD_SECS - 0.01, 0.016), None);
        assert_eq!(c.tick(10.0 + ORB_HOLD_SECS, 0.016), Some(ConfirmVerdict::Approve("c1".into())));
        assert!(!c.active(), "settled: the orb sends nothing more for c1");
        assert_eq!(c.tick(12.0, 0.016), None);
        assert_eq!(c.press([50.0, 50.0], 12.1, false), None);
        assert!(!c.holding());
        assert_eq!(c.release([50.0, 50.0], 12.2), None);
    }

    #[test]
    fn early_release_cancels_the_hold_not_the_request() {
        let mut c = armed("c1");
        c.press([50.0, 50.0], 1.0, false);
        assert_eq!(c.release([51.0, 50.0], 1.6), None, "no verdict");
        assert!(c.active(), "still pending");
        assert_eq!(c.progress(1.7), 0.0);
        assert_eq!(c.tick(5.0, 0.016), None, "the released hold never completes");
        // a fresh hold starts from zero
        c.press([50.0, 50.0], 6.0, false);
        assert_eq!(c.tick(6.5, 0.016), None);
        assert_eq!(c.tick(7.0, 0.016), Some(ConfirmVerdict::Approve("c1".into())));
    }

    #[test]
    fn right_click_or_esc_denies_once() {
        let mut c = armed("c1");
        c.press([50.0, 50.0], 1.0, false);
        assert_eq!(c.deny(), Some(ConfirmVerdict::Deny("c1".into())));
        assert!(!c.holding() && !c.active());
        assert_eq!(c.deny(), None, "one verdict per request");
        assert_eq!(c.tick(3.0, 0.016), None, "the dropped hold cannot approve");
        let mut idle = OrbConfirm::new(ConfirmConfig::for_scale(1.0));
        assert_eq!(idle.deny(), None, "nothing pending, nothing to deny");
    }

    #[test]
    fn a_quick_flick_denies_but_a_slow_slide_only_cancels() {
        let mut c = armed("c1");
        c.press([50.0, 50.0], 1.0, false);
        c.moved([80.0, 50.0]);
        assert!(!c.holding(), "slid off: the fill stops");
        assert_eq!(c.tick(2.5, 0.016), None, "a broken hold never approves");
        assert_eq!(c.release([110.0, 50.0], 1.2), Some(ConfirmVerdict::Deny("c1".into())));

        let mut c = armed("c2");
        c.press([50.0, 50.0], 1.0, false);
        c.moved([110.0, 50.0]);
        assert_eq!(c.release([110.0, 50.0], 1.0 + FLICK_SECS + 0.2), None, "too slow for a flick");
        assert!(c.active(), "the request stays pending");

        let mut c = armed("c3");
        c.press([50.0, 50.0], 1.0, false);
        assert_eq!(c.release([60.0, 50.0], 1.1), None, "a quick tap is not a flick");
        assert!(c.active());
    }

    #[test]
    fn an_injected_press_is_refused_and_starts_nothing() {
        let mut c = armed("c1");
        assert_eq!(c.press([50.0, 50.0], 1.0, true), Some(ConfirmVerdict::Refused));
        assert!(!c.holding());
        assert_eq!(c.tick(5.0, 0.016), None);
        assert!(c.active(), "still waiting for a physical press");
        // a physical hold in progress is dropped when an injected press follows
        c.press([50.0, 50.0], 6.0, false);
        assert_eq!(c.press([50.0, 50.0], 6.3, true), Some(ConfirmVerdict::Refused));
        assert_eq!(c.tick(7.5, 0.016), None);
        // and abort_hold (injected input seen mid-hold by the host) drops it too
        c.press([50.0, 50.0], 8.0, false);
        c.abort_hold();
        assert_eq!(c.tick(9.5, 0.016), None);
    }

    #[test]
    fn a_release_nobody_reported_drops_the_hold() {
        let mut c = armed("c1");
        c.press([50.0, 50.0], 1.0, false);
        assert_eq!(c.tick_with(1.4, 0.016, true), None);
        assert!(c.holding());
        // a UAC prompt took the mouse and the owner let go there
        assert_eq!(c.tick_with(1.5, 0.016, false), None);
        assert!(!c.holding() && c.active(), "the request stays, the hold does not");
        assert_eq!(c.tick_with(3.0, 0.016, true), None, "it never completes");
        // even when the first frame after the release comes late
        c.press([50.0, 50.0], 4.0, false);
        assert_eq!(c.tick_with(6.0, 0.016, false), None);
        assert!(c.active());
    }

    #[test]
    fn an_unarmed_card_ignores_the_press() {
        let mut c = OrbConfirm::new(ConfirmConfig::for_scale(1.0));
        c.sync(pending("c1", false));
        assert!(c.active());
        assert_eq!(c.press([50.0, 50.0], 1.0, false), None);
        assert!(!c.holding() && !c.tracking());
        assert_eq!(c.tick(3.0, 0.016), None);
        c.sync(pending("c1", true));
        c.press([50.0, 50.0], 3.0, false);
        assert_eq!(c.tick(3.95, 0.016), None, "not a full second yet");
        assert_eq!(c.tick(4.0, 0.016), Some(ConfirmVerdict::Approve("c1".into())));
    }

    #[test]
    fn a_card_withdrawn_mid_hold_drops_the_hold() {
        let mut c = armed("c1");
        c.press([50.0, 50.0], 1.0, false);
        c.sync(None);
        assert!(!c.active() && !c.holding());
        assert_eq!(c.tick(2.5, 0.016), None);
        assert_eq!(c.release([50.0, 50.0], 2.6), None);
        assert_eq!(c.label(), None);
    }

    #[test]
    fn approval_only_ever_names_the_id_pending_at_the_press() {
        let mut c = armed("c1");
        c.press([50.0, 50.0], 1.0, false);
        // the card is replaced by another one mid-hold
        c.sync(pending("c2", true));
        assert!(!c.holding(), "the hold for c1 does not carry over");
        assert_eq!(c.tick(2.5, 0.016), None, "c2 is never approved by c1's hold");
        c.press([50.0, 50.0], 3.0, false);
        assert_eq!(c.tick(4.0, 0.016), Some(ConfirmVerdict::Approve("c2".into())));
        // a settled request re-opens only for a new id
        c.sync(pending("c2", true));
        assert!(!c.active());
        c.sync(pending("c3", true));
        assert!(c.active());
    }

    #[test]
    fn the_ring_fades_in_while_pending_and_out_after() {
        let mut c = OrbConfirm::new(ConfirmConfig::for_scale(1.0));
        assert!(!c.showing());
        assert_eq!(c.tick(0.0, 0.1), None);
        assert_eq!(c.weight(), 0.0, "idle: nothing to draw");
        c.sync(pending("c1", false));
        c.tick(0.1, 0.1);
        assert!(c.weight() > 0.0 && c.weight() < 1.0);
        c.tick(0.5, 1.0);
        assert_eq!(c.weight(), 1.0);
        c.sync(None);
        assert!(c.showing(), "still fading out");
        c.tick(1.0, 1.0);
        assert_eq!(c.weight(), 0.0);
        assert!(!c.showing());
        c.tick(1.1, f32::NAN);
        assert_eq!(c.weight(), 0.0);
    }

    #[test]
    fn labels_are_short_and_caveman() {
        let c = armed("c1");
        assert_eq!(c.label().as_deref(), Some("Hold: delete 3 files"));
        assert_eq!(hold_label("Shut down the PC. It will close every app."), "Hold: shut down the PC");
        assert_eq!(hold_label("QA render check"), "Hold: QA render check");
        assert_eq!(hold_label("   "), "Hold to confirm");
        assert!(hold_label("Move forty two very large files from downloads into the archive folder").chars().count() <= 6 + 34);
    }

    #[test]
    fn distances_follow_the_dpi_scale() {
        assert_eq!(ConfirmConfig::for_scale(1.5), ConfirmConfig { slide_off: 24.0, flick: 66.0 });
        assert_eq!(ConfirmConfig::for_scale(f32::NAN), ConfirmConfig::for_scale(1.0));
    }
}
