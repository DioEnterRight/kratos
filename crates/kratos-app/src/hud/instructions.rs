//! Settings › INSTRUCTIONS (model): a Liquid Glass sheet over SETTINGS with one
//! multi-line text field for the owner instructions KRATOS always follows
//! (`[persona].instructions`, at most [`MAX_INSTRUCTIONS_CHARS`] characters, not
//! a secret). Typing, pasting, Enter for a new line, a live character counter,
//! SAVE (Ctrl+Enter), REVERT and CLEAR. The text is always edited at its end:
//! the caret sits after the last character. The runtime saves it to kratos.toml
//! and hot-reloads, so the next turn and the next voice session follow it.
//! Drawing: `instructions_view.rs`.

use super::settings::PanelAction;
use super::state::Spring;
use crate::link::HudCommand;
use kratos_core::config::MAX_INSTRUCTIONS_CHARS;
use winit::keyboard::{Key, NamedKey};

/// Clickable parts of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InstrHit {
    /// The SETTINGS button that opens the sheet.
    Open,
    /// The sheet itself (absorbs clicks, drops the field focus).
    Sheet,
    Close,
    /// The text field.
    Field,
    Save,
    /// Back to the last saved text.
    Revert,
    Clear,
}

/// Sheet state.
pub struct InstructionsSheet {
    pub open: bool,
    pub appear: Spring,
    /// The text being edited.
    pub text: String,
    /// The text on disk (what the last snapshot said).
    pub saved: String,
    pub focus: bool,
    /// Shown in the footer: a validation error or the last save result.
    pub status: Option<(String, bool)>,
    pub saving: bool,
}

impl Default for InstructionsSheet {
    fn default() -> Self {
        Self {
            open: false,
            appear: Spring::new(0.0, 0.26, 0.84),
            text: String::new(),
            saved: String::new(),
            focus: false,
            status: None,
            saving: false,
        }
    }
}

impl InstructionsSheet {
    /// Characters typed so far.
    pub fn chars(&self) -> usize {
        self.text.chars().count()
    }

    /// Characters still free.
    pub fn remaining(&self) -> usize {
        MAX_INSTRUCTIONS_CHARS.saturating_sub(self.chars())
    }

    /// Edited since the last save.
    pub fn dirty(&self) -> bool {
        self.text.trim() != self.saved.trim()
    }

    /// The instructions in force from a settings snapshot. While the sheet is
    /// closed (or right after a save) the field follows it; an open, edited
    /// field is never overwritten.
    pub fn sync(&mut self, instructions: &str) {
        if self.saving {
            self.saving = false;
            self.status = Some(("Saved ✓ · applies to the next turn and voice session".into(), true));
            self.text = instructions.to_string();
        } else if !self.open || !self.dirty() {
            self.text = instructions.to_string();
        }
        self.saved = instructions.to_string();
    }

    pub fn show(&mut self) {
        self.open = true;
        self.appear.set(1.0);
        self.focus = true;
        self.status = None;
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.appear.set(0.0);
        self.focus = false;
    }

    pub fn animating(&self) -> bool {
        !self.appear.settled() || (self.open && self.focus)
    }

    /// Typed or pasted text at the end of the field. Newlines are kept (and
    /// `\r\n` unified), other control characters dropped, the cap enforced.
    pub fn insert(&mut self, text: &str) {
        let unified = text.replace("\r\n", "\n").replace('\r', "\n");
        let room = self.remaining();
        self.text.extend(unified.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).take(room));
        self.focus = true;
        self.status = None;
    }

    pub fn backspace(&mut self, word: bool) {
        if word {
            let kept = self.text.trim_end_matches([' ', '\t', '\n']).len();
            let start = self.text[..kept].rfind([' ', '\t', '\n']).map(|i| i + 1).unwrap_or(0);
            self.text.truncate(start);
        } else {
            self.text.pop();
        }
        self.status = None;
    }

    /// SAVE: the validated text goes to the runtime.
    pub fn save(&mut self) -> Option<PanelAction> {
        match kratos_core::settings::validate_instructions(&self.text) {
            Ok(clean) => {
                self.text = clean.clone();
                self.saving = true;
                self.status = Some(("Saving…".into(), true));
                Some(PanelAction::Command(HudCommand::SaveInstructions(clean)))
            }
            Err(e) => {
                self.status = Some((e, false));
                None
            }
        }
    }

    pub fn click(&mut self, hit: InstrHit) -> Option<PanelAction> {
        if hit != InstrHit::Field {
            self.focus = false;
        }
        match hit {
            InstrHit::Open => {
                self.show();
                None
            }
            InstrHit::Sheet => None,
            InstrHit::Close => {
                self.hide();
                None
            }
            InstrHit::Field => {
                self.focus = true;
                None
            }
            InstrHit::Save => self.save(),
            InstrHit::Revert => {
                self.text = self.saved.clone();
                self.status = None;
                None
            }
            InstrHit::Clear => {
                self.text.clear();
                self.status = Some(("Cleared · SAVE to apply".into(), true));
                None
            }
        }
    }

    /// Keyboard while the sheet is open (every key is consumed). `Ctrl+V` is
    /// handled by the caller (it needs the clipboard).
    pub fn key(&mut self, key: &Key, text: Option<&str>, ctrl: bool) -> Option<PanelAction> {
        match key {
            Key::Named(NamedKey::Escape) => {
                if self.focus {
                    self.focus = false;
                } else {
                    self.hide();
                }
                None
            }
            Key::Named(NamedKey::Enter) if ctrl => self.save(),
            Key::Named(NamedKey::Enter) => {
                self.insert("\n");
                None
            }
            Key::Named(NamedKey::Backspace) => {
                self.backspace(ctrl);
                self.focus = true;
                None
            }
            Key::Named(NamedKey::Tab) => {
                self.insert("\t");
                None
            }
            _ => {
                if let Some(t) = text.filter(|_| !ctrl) {
                    let printable: String = t.chars().filter(|c| !c.is_control()).collect();
                    if !printable.is_empty() {
                        self.insert(&printable);
                    }
                }
                None
            }
        }
    }
}

/// Typed directives that open the sheet instead of going to the brain.
pub fn opens_instructions(directive: &str) -> bool {
    let d = directive.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    matches!(d.as_str(), "instructions" | "my instructions" | "custom instructions" | "owner instructions" | "edit instructions")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_text(a: Option<PanelAction>) -> Option<String> {
        match a {
            Some(PanelAction::Command(HudCommand::SaveInstructions(t))) => Some(t),
            _ => None,
        }
    }

    #[test]
    fn typing_lines_counter_and_cap() {
        let mut s = InstructionsSheet::default();
        s.show();
        s.insert("Call me Boss");
        s.key(&Key::Named(NamedKey::Enter), None, false);
        s.insert("Answer in Hindi\r\nBe brief\u{7}");
        assert_eq!(s.text, "Call me Boss\nAnswer in Hindi\nBe brief");
        assert_eq!(s.chars(), 12 + 1 + 15 + 1 + 8);
        assert_eq!(s.remaining(), MAX_INSTRUCTIONS_CHARS - s.chars());
        s.insert(&"x".repeat(MAX_INSTRUCTIONS_CHARS * 2));
        assert_eq!(s.chars(), MAX_INSTRUCTIONS_CHARS, "the cap holds");
        s.insert("more");
        assert_eq!(s.chars(), MAX_INSTRUCTIONS_CHARS);
        s.backspace(false);
        assert_eq!(s.remaining(), 1);
        s.text = "one two\nthree".into();
        s.backspace(true);
        assert_eq!(s.text, "one two\n", "ctrl+backspace takes a word");
        s.backspace(true);
        assert_eq!(s.text, "one ");
    }

    #[test]
    fn save_revert_clear_and_sync() {
        let mut s = InstructionsSheet::default();
        s.sync("Be terse");
        assert_eq!(s.text, "Be terse", "closed: follows the snapshot");
        s.show();
        s.insert(" and exact");
        assert!(s.dirty());
        s.sync("Be terse");
        assert_eq!(s.text, "Be terse and exact", "an edited field is never overwritten");
        assert_eq!(saved_text(s.click(InstrHit::Save)).as_deref(), Some("Be terse and exact"));
        assert!(s.saving);
        s.sync("Be terse and exact");
        assert!(!s.saving && !s.dirty());
        assert!(s.status.as_ref().is_some_and(|(m, ok)| *ok && m.starts_with("Saved")));
        s.insert("!!");
        s.click(InstrHit::Revert);
        assert_eq!(s.text, "Be terse and exact");
        s.click(InstrHit::Clear);
        assert!(s.text.is_empty() && s.dirty());
        assert_eq!(saved_text(s.save()).as_deref(), Some(""), "an empty text clears the instructions");
        // Ctrl+Enter saves, plain Enter adds a line
        let mut k = InstructionsSheet::default();
        k.show();
        k.insert("a");
        assert!(k.key(&Key::Named(NamedKey::Enter), None, true).is_some());
        assert!(k.key(&Key::Named(NamedKey::Enter), None, false).is_none());
        assert_eq!(k.text, "a\n");
    }

    #[test]
    fn escape_and_clicks_manage_focus() {
        let mut s = InstructionsSheet::default();
        s.show();
        assert!(s.focus && s.open);
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(s.open && !s.focus, "Esc leaves the field first");
        s.click(InstrHit::Field);
        assert!(s.focus);
        s.click(InstrHit::Sheet);
        assert!(!s.focus);
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(!s.open);
        assert!(
            opens_instructions("Instructions.")
                && opens_instructions("custom instructions")
                && !opens_instructions("instructions for the build")
        );
        s.show();
        s.key(&Key::Character("h".into()), Some("h"), false);
        s.key(&Key::Character("v".into()), Some("v"), true);
        assert_eq!(s.text, "h", "ctrl chords type nothing");
    }
}
