//! The voice lock enrollment sheet (model): a Liquid Glass modal over the HUD
//! that walks the owner through the enrollment sentences — "Press Record and
//! say:", one sentence at a time, a live input meter, record/stop (one second
//! of silence stops on its own), progress dots, quality feedback, then
//! "Training…" and "Voice lock on ✓". The runtime records and trains; this
//! only mirrors [`VoiceLockView`] and turns clicks into [`EnrollStep`]s.
//! Drawing: `voicelock_view.rs`. Also holds the "locked" flicker shown when
//! the voice lock refuses someone.

use super::settings::PanelAction;
use super::state::Spring;
use crate::link::HudCommand;
use kratos_core::voicelock::{EnrollKind, EnrollPhase, EnrollStep, VoiceLockView};

/// How long the "locked" flicker shows after a refusal (seconds).
pub const DENIED_FLASH_SECS: f64 = 1.4;

/// Clickable parts of the enrollment sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnrollHit {
    /// The sheet itself (absorbs clicks).
    Sheet,
    /// RECORD / STOP / DONE / CLOSE, by phase.
    Primary,
    /// CANCEL and the close cross.
    Cancel,
}

/// Enrollment sheet state.
pub struct EnrollSheet {
    pub open: bool,
    pub appear: Spring,
    pub view: VoiceLockView,
    /// When the voice lock last refused an utterance (HUD clock), for the flicker.
    pub denied_at: Option<f64>,
}

impl Default for EnrollSheet {
    fn default() -> Self {
        Self { open: false, appear: Spring::new(0.0, 0.26, 0.84), view: VoiceLockView::default(), denied_at: None }
    }
}

impl EnrollSheet {
    /// Open the sheet (before the runtime answers) and ask the runtime to begin.
    pub fn begin(&mut self) -> Option<PanelAction> {
        self.open = true;
        self.appear.set(1.0);
        self.view = VoiceLockView::ready(0, "Opening your microphone", true);
        Some(PanelAction::Command(HudCommand::VoiceLockEnroll(EnrollStep::Begin)))
    }

    /// Open the sheet for wake word enrollment of `phrase` and ask the runtime to begin.
    pub fn begin_wake(&mut self, phrase: &str) -> Option<PanelAction> {
        self.open = true;
        self.appear.set(1.0);
        self.view = VoiceLockView::wake_ready(0, phrase, "Opening your microphone", true);
        Some(PanelAction::Command(HudCommand::WakeEnroll { step: EnrollStep::Begin, phrase: phrase.to_string() }))
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.appear.set(0.0);
    }

    /// A view from the runtime. Returns true when the sheet just opened (bring the HUD forward).
    pub fn apply(&mut self, view: VoiceLockView) -> bool {
        let was_open = self.open;
        match view.phase {
            EnrollPhase::Idle | EnrollPhase::Cancelled => self.hide(),
            _ if view.active() => {
                self.open = true;
                self.appear.set(1.0);
            }
            // Done / Failed show only on a sheet that is already open
            _ => {}
        }
        let opened = view.active() && !was_open;
        self.view = view;
        opened
    }

    /// What the primary button says.
    pub fn primary_label(&self) -> &'static str {
        match self.view.phase {
            EnrollPhase::Ready if !self.view.ok && !self.view.message.is_empty() => "Try again",
            EnrollPhase::Ready | EnrollPhase::Idle => "Record",
            EnrollPhase::Recording => "Stop",
            EnrollPhase::Training => "Learning your voice",
            EnrollPhase::Done => "Done",
            EnrollPhase::Failed | EnrollPhase::Cancelled => "Close",
        }
    }

    pub fn click(&mut self, hit: EnrollHit) -> Option<PanelAction> {
        let (kind, phrase) = (self.view.kind, self.view.sentence.clone());
        let step = |s| {
            Some(PanelAction::Command(match kind {
                EnrollKind::VoiceLock => HudCommand::VoiceLockEnroll(s),
                EnrollKind::WakeWord => HudCommand::WakeEnroll { step: s, phrase: phrase.clone() },
            }))
        };
        match hit {
            EnrollHit::Sheet => None,
            EnrollHit::Primary => match self.view.phase {
                EnrollPhase::Ready | EnrollPhase::Idle => step(EnrollStep::Record),
                EnrollPhase::Recording => step(EnrollStep::Stop),
                EnrollPhase::Training => None,
                EnrollPhase::Done | EnrollPhase::Failed | EnrollPhase::Cancelled => {
                    self.hide();
                    None
                }
            },
            EnrollHit::Cancel => {
                let running = self.view.active();
                self.hide();
                if running {
                    step(EnrollStep::Cancel)
                } else {
                    None
                }
            }
        }
    }

    /// The voice lock refused someone just now.
    pub fn denied(&mut self, now: f64) {
        self.denied_at = Some(now);
    }

    /// 0..1 strength of the "locked" flicker at `now`.
    pub fn denied_flash(&self, now: f64) -> f32 {
        match self.denied_at {
            Some(at) if now >= at && now - at < DENIED_FLASH_SECS => {
                let t = ((now - at) / DENIED_FLASH_SECS) as f32;
                // three quick flickers fading out
                let flicker = 0.55 + 0.45 * (t * std::f32::consts::TAU * 3.0).cos();
                (1.0 - t).powf(1.5) * flicker
            }
            _ => 0.0,
        }
    }

    /// Keep redrawing: the sheet is moving or open (live meter) or the flicker runs.
    pub fn animating(&self, now: f64) -> bool {
        self.open || !self.appear.settled() || self.denied_flash(now) > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::voicelock::ENROLL_PHRASES;

    fn command(action: Option<PanelAction>) -> Option<EnrollStep> {
        match action {
            Some(PanelAction::Command(HudCommand::VoiceLockEnroll(s))) => Some(s),
            _ => None,
        }
    }

    #[test]
    fn walks_through_record_stop_and_done() {
        let mut sheet = EnrollSheet::default();
        assert_eq!(command(sheet.begin()), Some(EnrollStep::Begin));
        assert!(sheet.open);
        assert!(!sheet.apply(VoiceLockView::ready(0, "", true)), "already open from the panel");
        let mut remote = EnrollSheet::default();
        assert!(remote.apply(VoiceLockView::ready(0, "", true)), "an enrollment started elsewhere brings the HUD forward");
        assert_eq!(sheet.primary_label(), "Record");
        assert_eq!(command(sheet.click(EnrollHit::Primary)), Some(EnrollStep::Record));
        sheet.apply(VoiceLockView::at(EnrollPhase::Recording, 0, "", true));
        assert_eq!(sheet.primary_label(), "Stop");
        assert_eq!(command(sheet.click(EnrollHit::Primary)), Some(EnrollStep::Stop));
        sheet.apply(VoiceLockView::ready(0, "Too quiet — move closer to the mic and try again.", false));
        assert_eq!(sheet.primary_label(), "Try again");
        sheet.apply(VoiceLockView::at(EnrollPhase::Training, ENROLL_PHRASES.len(), "Training…", true));
        assert_eq!(command(sheet.click(EnrollHit::Primary)), None);
        sheet.apply(VoiceLockView::at(EnrollPhase::Done, ENROLL_PHRASES.len(), "Voice lock on ✓", true));
        assert!(sheet.open, "the success state stays until dismissed");
        assert_eq!(sheet.primary_label(), "Done");
        assert_eq!(command(sheet.click(EnrollHit::Primary)), None);
        assert!(!sheet.open);
    }

    #[test]
    fn cancel_tells_the_runtime_only_while_running() {
        let mut sheet = EnrollSheet::default();
        sheet.begin();
        sheet.apply(VoiceLockView::ready(1, "", true));
        assert_eq!(command(sheet.click(EnrollHit::Cancel)), Some(EnrollStep::Cancel));
        assert!(!sheet.open);
        sheet.apply(VoiceLockView::at(EnrollPhase::Cancelled, 1, "", false));
        assert!(!sheet.open);
        let mut done = EnrollSheet::default();
        done.apply(VoiceLockView::at(EnrollPhase::Failed, 0, "Microphone unavailable", false));
        assert!(!done.open, "a stray failure for a closed sheet does not pop it up");
        assert_eq!(command(done.click(EnrollHit::Cancel)), None);
    }

    #[test]
    fn denied_flash_fades() {
        let mut sheet = EnrollSheet::default();
        assert_eq!(sheet.denied_flash(5.0), 0.0);
        sheet.denied(5.0);
        assert!(sheet.denied_flash(5.0) > 0.9);
        assert!(sheet.animating(5.5));
        assert_eq!(sheet.denied_flash(5.0 + DENIED_FLASH_SECS + 0.01), 0.0);
    }
}
