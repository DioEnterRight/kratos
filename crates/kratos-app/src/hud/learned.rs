//! Settings › LEARNED (model): a Liquid Glass sheet over SETTINGS that lists
//! what KRATOS learned on its own (app navigation paths, how to talk to a
//! person), lets the owner edit a lesson, delete it or clear them all. The
//! lessons live in Cerebro (kratos-memory `learn`) and arrive with every
//! settings snapshot; edits go back as [`HudCommand::Learn`]. Drawing:
//! `learned_view.rs`.

use super::settings::PanelAction;
use super::state::Spring;
use crate::link::HudCommand;
use kratos_core::settings::{LearnRequest, LearningView};
use winit::keyboard::{Key, NamedKey};

/// Lessons per page.
pub const PAGE_ROWS: usize = 6;
/// Longest lesson the editor takes (matches the store).
pub const LESSON_CHARS: usize = 240;

/// Clickable parts of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LearnHit {
    /// The SETTINGS button that opens the sheet.
    Open,
    /// The sheet itself (absorbs clicks).
    Sheet,
    Close,
    /// A lesson row (index on the current page).
    Row(u8),
    /// The edit field.
    Field,
    Save,
    Delete,
    /// Forget everything (asks twice).
    Clear,
    /// Next (`true`) or previous page.
    Page(bool),
}

/// Sheet state.
pub struct LearnedSheet {
    pub open: bool,
    pub appear: Spring,
    pub items: Vec<LearningView>,
    pub selected: Option<i64>,
    /// The lesson text being edited.
    pub text: String,
    pub focus: bool,
    pub page: usize,
    /// CLEAR ALL was pressed once.
    pub clear_armed: bool,
    pub status: Option<(String, bool)>,
}

impl Default for LearnedSheet {
    fn default() -> Self {
        Self {
            open: false,
            appear: Spring::new(0.0, 0.26, 0.84),
            items: Vec::new(),
            selected: None,
            text: String::new(),
            focus: false,
            page: 0,
            clear_armed: false,
            status: None,
        }
    }
}

impl LearnedSheet {
    pub fn pages(&self) -> usize {
        self.items.len().div_ceil(PAGE_ROWS).max(1)
    }

    /// The rows of the current page.
    pub fn visible(&self) -> &[LearningView] {
        let start = (self.page * PAGE_ROWS).min(self.items.len());
        let end = (start + PAGE_ROWS).min(self.items.len());
        &self.items[start..end]
    }

    pub fn selected_item(&self) -> Option<&LearningView> {
        let id = self.selected?;
        self.items.iter().find(|e| e.id == id)
    }

    /// The edit field differs from the stored lesson.
    pub fn dirty(&self) -> bool {
        self.selected_item().is_some_and(|e| e.lesson.trim() != self.text.trim())
    }

    /// A fresh list from a settings snapshot. The selection and an edit in
    /// progress survive while the lesson still exists.
    pub fn sync(&mut self, items: &[LearningView]) {
        let was_dirty = self.dirty();
        self.items = items.to_vec();
        let pages = self.pages();
        self.page = self.page.min(pages - 1);
        match self.selected_item().map(|e| e.lesson.clone()) {
            Some(lesson) if !was_dirty => self.text = lesson,
            Some(_) => {}
            None => {
                self.selected = None;
                self.text.clear();
            }
        }
        self.clear_armed = false;
    }

    pub fn show(&mut self) {
        self.open = true;
        self.appear.set(1.0);
        self.focus = false;
        self.clear_armed = false;
        self.status = None;
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.appear.set(0.0);
        self.focus = false;
        self.clear_armed = false;
    }

    pub fn animating(&self) -> bool {
        !self.appear.settled() || (self.open && self.focus)
    }

    fn select(&mut self, id: i64) {
        if let Some(e) = self.items.iter().find(|e| e.id == id) {
            self.text = e.lesson.clone();
            self.selected = Some(id);
            self.status = None;
        }
    }

    /// Typed or pasted text into the editor (one line, capped).
    pub fn insert(&mut self, text: &str) {
        if self.selected.is_none() {
            return;
        }
        let room = LESSON_CHARS.saturating_sub(self.text.chars().count());
        self.text.extend(text.chars().filter(|c| !c.is_control()).take(room));
        self.focus = true;
        self.status = None;
    }

    pub fn backspace(&mut self, word: bool) {
        if word {
            let kept = self.text.trim_end().len();
            let start = self.text[..kept].rfind(' ').map(|i| i + 1).unwrap_or(0);
            self.text.truncate(start);
        } else {
            self.text.pop();
        }
        self.status = None;
    }

    /// SAVE the edit.
    pub fn save(&mut self) -> Option<PanelAction> {
        let id = self.selected?;
        let lesson = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if lesson.is_empty() {
            self.status = Some(("A lesson cannot be empty; use DELETE to remove it".into(), false));
            return None;
        }
        self.status = Some(("Saving…".into(), true));
        Some(PanelAction::Command(HudCommand::Learn(LearnRequest::Edit { id, lesson })))
    }

    fn delete(&mut self) -> Option<PanelAction> {
        let id = self.selected.take()?;
        self.text.clear();
        self.focus = false;
        Some(PanelAction::Command(HudCommand::Learn(LearnRequest::Delete(id))))
    }

    /// CLEAR ALL: the first press arms it, the second forgets everything.
    fn clear(&mut self) -> Option<PanelAction> {
        if self.items.is_empty() {
            return None;
        }
        if !self.clear_armed {
            self.clear_armed = true;
            self.status = Some(("Press CLEAR ALL again to forget every lesson".into(), false));
            return None;
        }
        self.clear_armed = false;
        self.selected = None;
        self.text.clear();
        self.focus = false;
        Some(PanelAction::Command(HudCommand::Learn(LearnRequest::Clear)))
    }

    pub fn click(&mut self, hit: LearnHit) -> Option<PanelAction> {
        if hit != LearnHit::Clear {
            self.clear_armed = false;
        }
        match hit {
            LearnHit::Open => {
                self.show();
                None
            }
            LearnHit::Sheet => {
                self.focus = false;
                None
            }
            LearnHit::Close => {
                self.hide();
                None
            }
            LearnHit::Row(i) => {
                let id = self.visible().get(i as usize).map(|e| e.id);
                if let Some(id) = id {
                    self.select(id);
                }
                self.focus = false;
                None
            }
            LearnHit::Field => {
                self.focus = self.selected.is_some();
                None
            }
            LearnHit::Save => self.save(),
            LearnHit::Delete => self.delete(),
            LearnHit::Clear => self.clear(),
            LearnHit::Page(next) => {
                let pages = self.pages();
                self.page = if next { (self.page + 1).min(pages - 1) } else { self.page.saturating_sub(1) };
                None
            }
        }
    }

    fn step(&mut self, down: bool) {
        if self.items.is_empty() {
            return;
        }
        let at = self.selected.and_then(|id| self.items.iter().position(|e| e.id == id));
        let next = match (at, down) {
            (None, _) => 0,
            (Some(i), true) => (i + 1).min(self.items.len() - 1),
            (Some(i), false) => i.saturating_sub(1),
        };
        let id = self.items[next].id;
        self.select(id);
        self.page = next / PAGE_ROWS;
    }

    /// Keyboard while the sheet is open (every key is consumed). `Ctrl+V` is
    /// handled by the caller (it needs the clipboard).
    pub fn key(&mut self, key: &Key, text: Option<&str>, ctrl: bool) -> Option<PanelAction> {
        match key {
            Key::Named(NamedKey::Escape) => {
                if self.clear_armed {
                    self.clear_armed = false;
                } else if self.focus {
                    self.focus = false;
                } else {
                    self.hide();
                }
                None
            }
            Key::Named(NamedKey::Enter) => {
                if self.selected.is_some() {
                    self.save()
                } else {
                    None
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if self.selected.is_some() {
                    self.backspace(ctrl);
                    self.focus = true;
                }
                None
            }
            Key::Named(NamedKey::ArrowDown) if !self.focus => {
                self.step(true);
                None
            }
            Key::Named(NamedKey::ArrowUp) if !self.focus => {
                self.step(false);
                None
            }
            Key::Named(NamedKey::Delete) if !self.focus => self.delete(),
            _ => {
                if let Some(t) = text.filter(|_| !ctrl) {
                    self.insert(t);
                }
                None
            }
        }
    }
}

/// Typed directives that open the sheet instead of going to the brain.
pub fn opens_learned(directive: &str) -> bool {
    let d = directive.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    matches!(d.as_str(), "learned" | "what have you learned" | "what did you learn" | "learnings" | "lessons" | "self learn" | "self-learn")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, subject: &str, lesson: &str) -> LearningView {
        LearningView { id, subject: subject.into(), lesson: lesson.into(), source: "model".into(), uses: 0, updated_at: id }
    }

    fn command(a: Option<PanelAction>) -> Option<LearnRequest> {
        match a {
            Some(PanelAction::Command(HudCommand::Learn(r))) => Some(r),
            _ => None,
        }
    }

    fn sheet() -> LearnedSheet {
        let mut s = LearnedSheet::default();
        s.sync(&(1..=8).map(|i| item(i, "App", &format!("lesson {i}"))).collect::<Vec<_>>());
        s.show();
        s
    }

    #[test]
    fn rows_page_and_select() {
        let mut s = sheet();
        assert_eq!(s.pages(), 2);
        assert_eq!(s.visible().len(), PAGE_ROWS);
        s.click(LearnHit::Page(true));
        assert_eq!(s.visible().iter().map(|e| e.id).collect::<Vec<_>>(), vec![7, 8]);
        s.click(LearnHit::Page(true));
        assert_eq!(s.page, 1, "clamped");
        s.click(LearnHit::Row(1));
        assert_eq!((s.selected, s.text.as_str()), (Some(8), "lesson 8"));
        s.click(LearnHit::Page(false));
        s.click(LearnHit::Row(0));
        assert_eq!(s.selected, Some(1));
        s.key(&Key::Named(NamedKey::ArrowDown), None, false);
        assert_eq!(s.selected, Some(2));
        for _ in 0..10 {
            s.key(&Key::Named(NamedKey::ArrowDown), None, false);
        }
        assert_eq!((s.selected, s.page), (Some(8), 1), "the page follows the selection");
    }

    #[test]
    fn edit_save_delete_and_clear_need_a_selection_or_two_presses() {
        let mut s = sheet();
        assert!(command(s.click(LearnHit::Save)).is_none() && command(s.click(LearnHit::Delete)).is_none(), "nothing selected");
        s.insert("ignored");
        assert!(s.text.is_empty(), "typing needs a selected lesson");
        s.click(LearnHit::Row(2));
        s.click(LearnHit::Field);
        assert!(s.focus);
        s.insert(" and more\u{7}");
        assert_eq!(s.text, "lesson 3 and more");
        assert!(s.dirty());
        assert_eq!(command(s.click(LearnHit::Save)), Some(LearnRequest::Edit { id: 3, lesson: "lesson 3 and more".into() }));
        // a refreshed list keeps the edit in progress
        let mut changed: Vec<LearningView> = s.items.clone();
        changed[0].lesson = "other".into();
        s.sync(&changed);
        assert_eq!(s.text, "lesson 3 and more");
        // the saved lesson arrives: the field follows it
        changed[2].lesson = "lesson 3 and more".into();
        s.sync(&changed);
        assert!(!s.dirty());
        s.text.clear();
        assert!(command(s.save()).is_none() && s.status.as_ref().is_some_and(|(_, ok)| !ok), "empty lessons are refused");
        s.insert(&"x".repeat(LESSON_CHARS * 2));
        assert_eq!(s.text.chars().count(), LESSON_CHARS);
        assert_eq!(command(s.click(LearnHit::Delete)), Some(LearnRequest::Delete(3)));
        assert!(s.selected.is_none() && s.text.is_empty());
        // clear needs two presses, and anything else disarms it
        assert!(command(s.click(LearnHit::Clear)).is_none() && s.clear_armed);
        s.click(LearnHit::Page(false));
        assert!(!s.clear_armed);
        s.click(LearnHit::Clear);
        assert_eq!(command(s.click(LearnHit::Clear)), Some(LearnRequest::Clear));
        let mut empty = LearnedSheet::default();
        assert!(command(empty.click(LearnHit::Clear)).is_none() && !empty.clear_armed, "nothing to clear");
    }

    #[test]
    fn sync_drops_a_deleted_selection_and_escape_unwinds() {
        let mut s = sheet();
        s.click(LearnHit::Row(0));
        let rest: Vec<LearningView> = s.items.iter().filter(|e| e.id != 1).cloned().collect();
        s.sync(&rest);
        assert!(s.selected.is_none() && s.text.is_empty());
        s.click(LearnHit::Row(0));
        s.click(LearnHit::Field);
        s.click(LearnHit::Clear);
        assert!(s.clear_armed);
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(!s.clear_armed && s.focus && s.open);
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(!s.focus && s.open);
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(!s.open);
    }
}
