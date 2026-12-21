//! The WAKE · STARTUP sheet (model): a Liquid Glass modal over SETTINGS for
//! everything about waking KRATOS up —
//!
//! * **Wake word** — on/off ("Wake word: KRATOS"), the phrase (custom phrases
//!   are fine: the owner records it), sensitivity, ENROLL / RE-ENROLL (opens the
//!   enrollment sheet in wake word mode) and DELETE. Free, offline, on-device:
//!   nothing is sent anywhere until the phrase is heard.
//! * **Speech to text** — Gemini Live (online, best) · Windows speech · a local
//!   Whisper server (advanced, your own URL).
//! * **Startup** — Start with Windows, briefing on startup, remember my
//!   activity (with the privacy wording), wake animation and reduce motion.
//!
//! Pure state, unit-tested; drawing lives in `wake_view.rs`, keyboard routing
//! in `input.rs` ([`WakeSheet::key`]).

use super::settings::PanelAction;
use super::state::Spring;
use super::voicelock::EnrollSheet;
use crate::link::HudCommand;
use kratos_core::voicelock::{EnrollPhase, VoiceLockView, SENSITIVITIES};
use kratos_core::wakeprefs::{WakePrefs, STT_ROUTES};

/// Longest text in a sheet field.
const FIELD_CAP: usize = 200;

/// Editable fields of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WakeField {
    Phrase,
    Whisper,
}

/// Clickable parts of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WakeHit {
    /// The sheet itself (absorbs clicks).
    Sheet,
    Close,
    Save,
    Field(WakeField),
    WakeWord,
    /// Sensitivity segment (index into [`SENSITIVITIES`]).
    Sensitivity(u8),
    Enroll,
    Delete,
    /// Speech-to-text route (index into [`STT_ROUTES`]).
    Stt(u8),
    StartWithWindows,
    Briefing,
    Activity,
    Animation,
    ReduceMotion,
}

/// What a key press did on the sheet.
#[derive(Clone, Debug, PartialEq)]
pub enum WakeKey {
    Typed(String),
    Backspace { word: bool },
    Tab { back: bool },
    Enter,
    Escape,
    Other,
}

/// Sheet state.
pub struct WakeSheet {
    pub open: bool,
    pub appear: Spring,
    /// Values being edited (copied from the snapshot when the sheet opens).
    pub prefs: WakePrefs,
    pub focus: Option<WakeField>,
    pub status: Option<(String, bool)>,
    pub saving: bool,
}

impl Default for WakeSheet {
    fn default() -> Self {
        Self { open: false, appear: Spring::new(0.0, 0.26, 0.86), prefs: WakePrefs::default(), focus: None, status: None, saving: false }
    }
}

impl WakeSheet {
    pub fn show(&mut self, current: &WakePrefs) -> Option<PanelAction> {
        self.open = true;
        self.appear.set(1.0);
        self.prefs = current.clone();
        self.focus = None;
        self.status = None;
        self.saving = false;
        None
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.focus = None;
        self.appear.set(0.0);
    }

    /// Keep redrawing while the sheet moves or is open.
    pub fn animating(&self) -> bool {
        self.open || !self.appear.settled()
    }

    /// A fresh snapshot: the read-only facts always follow; the edits follow
    /// while the sheet is closed or right after a save.
    pub fn sync(&mut self, snap: &WakePrefs) {
        if !self.open || self.saving {
            if self.saving {
                self.saving = false;
                self.status = Some(("Saved ✓".into(), true));
            }
            self.prefs = snap.clone();
        } else {
            self.prefs.enrolled = snap.enrolled;
            self.prefs.startup_registered = snap.startup_registered;
            if snap.enrolled && snap.wake_word {
                self.prefs.wake_word = true;
            }
        }
    }

    /// Wake word enrollment progress (the enrollment sheet shows the details).
    pub fn apply_enroll(&mut self, view: &VoiceLockView) {
        match view.phase {
            EnrollPhase::Done => {
                self.prefs.enrolled = true;
                self.prefs.wake_word = true;
                self.status = Some(("Wake word on ✓".into(), true));
            }
            EnrollPhase::Idle => {
                self.prefs.enrolled = false;
                self.prefs.wake_word = false;
            }
            _ => {}
        }
    }

    pub fn sensitivity_index(&self) -> usize {
        SENSITIVITIES.iter().position(|s| *s == self.prefs.sensitivity).unwrap_or(1)
    }

    /// The headline of the wake word switch: `Wake word: KRATOS`.
    pub fn wake_label(&self) -> String {
        let phrase = self.prefs.phrase.trim();
        format!("Wake word: {}", if phrase.is_empty() { "—".to_string() } else { phrase.to_uppercase() })
    }

    /// The line under the wake word controls.
    pub fn wake_hint(&self) -> &'static str {
        match (self.prefs.wake_word, self.prefs.enrolled) {
            (true, true) => "Listening on this PC only · nothing is sent until it hears you",
            (_, false) => "Free · offline · say it 4 times to enroll",
            (false, true) => "Enrolled · switch on to use it",
        }
    }

    pub fn field_text(&self, f: WakeField) -> &str {
        match f {
            WakeField::Phrase => &self.prefs.phrase,
            WakeField::Whisper => &self.prefs.whisper_url,
        }
    }

    fn field_mut(&mut self, f: WakeField) -> &mut String {
        match f {
            WakeField::Phrase => &mut self.prefs.phrase,
            WakeField::Whisper => &mut self.prefs.whisper_url,
        }
    }

    pub fn insert(&mut self, text: &str) {
        let Some(f) = self.focus else { return };
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        let target = self.field_mut(f);
        let room = FIELD_CAP.saturating_sub(target.chars().count());
        target.extend(clean.chars().take(room));
        self.status = None;
    }

    /// Validated prefs for SAVE.
    pub fn build(&self) -> Result<WakePrefs, String> {
        let mut prefs = self.prefs.clone();
        prefs.validate()?;
        if prefs.wake_word && !prefs.enrolled {
            return Err("enroll the wake word first (ENROLL)".into());
        }
        Ok(prefs)
    }

    pub fn save(&mut self) -> Option<PanelAction> {
        match self.build() {
            Ok(prefs) => {
                self.saving = true;
                self.focus = None;
                self.status = Some(("Saving…".into(), true));
                Some(PanelAction::Command(HudCommand::SaveWake(Box::new(prefs))))
            }
            Err(e) => {
                self.status = Some((e, false));
                None
            }
        }
    }

    /// ENROLL: the phrase must be valid first (the enrollment sheet takes over).
    fn enroll_phrase(&mut self) -> Option<String> {
        let mut probe = self.prefs.clone();
        match probe.validate() {
            Ok(()) => {
                self.prefs.phrase = probe.phrase.clone();
                self.status = None;
                Some(probe.phrase)
            }
            Err(e) => {
                self.status = Some((e, false));
                None
            }
        }
    }

    pub fn click(&mut self, hit: WakeHit) -> Option<PanelAction> {
        if !matches!(hit, WakeHit::Field(_)) {
            self.focus = None;
        }
        let p = &mut self.prefs;
        match hit {
            WakeHit::Sheet => None,
            WakeHit::Close => {
                self.hide();
                None
            }
            WakeHit::Save => self.save(),
            WakeHit::Field(f) => {
                self.focus = Some(f);
                None
            }
            WakeHit::WakeWord => {
                if !p.wake_word && !p.enrolled {
                    self.status = Some(("Enroll first: press ENROLL and say it 4 times.".into(), false));
                    return None;
                }
                p.wake_word = !p.wake_word;
                None
            }
            WakeHit::Sensitivity(i) => {
                p.sensitivity = SENSITIVITIES[usize::from(i).min(SENSITIVITIES.len() - 1)].to_string();
                None
            }
            // ENROLL opens the enrollment sheet: see [`route`]
            WakeHit::Enroll => None,
            WakeHit::Delete => {
                p.wake_word = false;
                p.enrolled = false;
                self.status = Some(("Wake word deleted".into(), true));
                Some(PanelAction::Command(HudCommand::WakeReset))
            }
            WakeHit::Stt(i) => {
                p.stt_provider = STT_ROUTES[usize::from(i).min(STT_ROUTES.len() - 1)].to_string();
                if p.stt_provider == "whisper" {
                    self.focus = Some(WakeField::Whisper);
                }
                None
            }
            WakeHit::StartWithWindows => {
                p.start_with_windows = !p.start_with_windows;
                None
            }
            WakeHit::Briefing => {
                p.startup_briefing = !p.startup_briefing;
                None
            }
            WakeHit::Activity => {
                p.activity_log = !p.activity_log;
                None
            }
            WakeHit::Animation => {
                p.wake_animation = !p.wake_animation;
                None
            }
            WakeHit::ReduceMotion => {
                p.reduce_motion = !p.reduce_motion;
                None
            }
        }
    }

    /// A key while the sheet is open (it is modal over SETTINGS).
    pub fn key(&mut self, key: WakeKey) -> Option<PanelAction> {
        match key {
            WakeKey::Escape => {
                if self.focus.take().is_none() {
                    self.hide();
                }
                None
            }
            WakeKey::Enter => self.save(),
            WakeKey::Tab { back } => {
                self.focus = Some(match (self.focus, back) {
                    (Some(WakeField::Phrase), false) | (None, true) => WakeField::Whisper,
                    _ => WakeField::Phrase,
                });
                None
            }
            WakeKey::Backspace { word } => {
                if let Some(f) = self.focus {
                    let t = self.field_mut(f);
                    if word {
                        t.clear();
                    } else {
                        t.pop();
                    }
                }
                None
            }
            WakeKey::Typed(text) => {
                self.insert(&text);
                None
            }
            WakeKey::Other => None,
        }
    }
}

/// A click on the sheet; ENROLL hands over to the enrollment sheet in wake word mode.
pub fn route(sheet: &mut WakeSheet, enroll: &mut EnrollSheet, hit: WakeHit) -> Option<PanelAction> {
    if hit == WakeHit::Enroll {
        sheet.focus = None;
        let phrase = sheet.enroll_phrase()?;
        return enroll.begin_wake(&phrase);
    }
    sheet.click(hit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(enrolled: bool) -> WakePrefs {
        WakePrefs { enrolled, ..WakePrefs::default() }
    }

    #[test]
    fn opens_with_the_snapshot_and_saves_validated_prefs() {
        let mut s = WakeSheet::default();
        s.show(&snapshot(true));
        assert!(s.open && s.animating());
        assert_eq!(s.wake_label(), "Wake word: KRATOS");
        s.click(WakeHit::WakeWord);
        assert!(s.prefs.wake_word);
        s.click(WakeHit::Sensitivity(2));
        assert_eq!(s.prefs.sensitivity, "relaxed");
        s.click(WakeHit::Stt(1));
        s.click(WakeHit::StartWithWindows);
        s.click(WakeHit::Activity);
        s.click(WakeHit::ReduceMotion);
        match s.click(WakeHit::Save) {
            Some(PanelAction::Command(HudCommand::SaveWake(p))) => {
                assert!(p.wake_word && p.start_with_windows && !p.activity_log && p.reduce_motion);
                assert_eq!(p.stt_provider, "windows_speech");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(s.saving);
        s.sync(&WakePrefs { wake_word: true, enrolled: true, ..WakePrefs::default() });
        assert_eq!(s.status, Some(("Saved ✓".into(), true)));
    }

    #[test]
    fn wake_word_needs_enrollment_and_whisper_needs_a_url() {
        let mut s = WakeSheet::default();
        s.show(&snapshot(false));
        assert_eq!(s.click(WakeHit::WakeWord), None);
        assert!(!s.prefs.wake_word, "cannot switch on without templates");
        assert!(s.status.as_ref().is_some_and(|(m, ok)| !ok && m.contains("Enroll")));
        s.click(WakeHit::Stt(2));
        assert_eq!(s.focus, Some(WakeField::Whisper));
        s.key(WakeKey::Backspace { word: true });
        assert!(s.save().is_none());
        assert!(s.status.as_ref().is_some_and(|(m, _)| m.contains("Whisper server URL")));
        s.key(WakeKey::Typed("http://127.0.0.1:8080/v1/audio/transcriptions".into()));
        assert!(matches!(s.save(), Some(PanelAction::Command(HudCommand::SaveWake(_)))));
    }

    #[test]
    fn phrase_editing_enroll_delete_and_keys() {
        let mut s = WakeSheet::default();
        s.show(&snapshot(false));
        s.click(WakeHit::Field(WakeField::Phrase));
        s.key(WakeKey::Backspace { word: true });
        s.key(WakeKey::Typed("hey  jarvis".into()));
        let mut sheet = EnrollSheet::default();
        let action = route(&mut s, &mut sheet, WakeHit::Enroll);
        assert_eq!(
            action,
            Some(PanelAction::Command(HudCommand::WakeEnroll {
                step: kratos_core::voicelock::EnrollStep::Begin,
                phrase: "hey jarvis".into()
            }))
        );
        assert!(sheet.open && sheet.view.kind == kratos_core::voicelock::EnrollKind::WakeWord);
        assert_eq!(sheet.view.sentence, "hey jarvis");
        let mut other = EnrollSheet::default();
        s.click(WakeHit::Field(WakeField::Phrase));
        s.key(WakeKey::Backspace { word: true });
        s.key(WakeKey::Typed("x".into()));
        assert_eq!(route(&mut s, &mut other, WakeHit::Enroll), None, "an invalid phrase is refused before recording");
        assert!(!other.open);
        s.apply_enroll(&VoiceLockView::wake_at(EnrollPhase::Done, 4, "KRATOS", "", true));
        assert!(s.prefs.enrolled && s.prefs.wake_word);
        assert_eq!(s.click(WakeHit::Delete), Some(PanelAction::Command(HudCommand::WakeReset)));
        assert!(!s.prefs.enrolled);
        s.key(WakeKey::Tab { back: false });
        assert!(s.focus.is_some());
        s.key(WakeKey::Escape);
        assert!(s.open && s.focus.is_none(), "Esc leaves the field first");
        s.key(WakeKey::Escape);
        assert!(!s.open);
    }
}
