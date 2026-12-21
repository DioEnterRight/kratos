//! The MEMORY sheet (model): Settings › Memory, a Liquid Glass modal with
//! the three-way mode selector (long-term / short-term / no memory, each
//! with a one-line explanation), counts, a searchable memory viewer with
//! pin/unpin and delete (a second click confirms), and FORGET EVERYTHING
//! behind a one-second physical hold (injected input is refused by the HUD
//! shell, exactly like the confirmation card). The runtime owns the data
//! and answers every request with a fresh [`MemoryView`]. Drawing:
//! `memory_view.rs`.

use super::settings::PanelAction;
use super::state::Spring;
use crate::link::HudCommand;
use kratos_core::memview::{MemoryRequest, MemoryView, MEMORY_MODES};
use winit::keyboard::{Key, NamedKey};

/// Hold time for FORGET EVERYTHING (seconds).
pub const WIPE_HOLD_SECS: f64 = 1.0;
/// Rows per page in the viewer.
pub const PAGE_ROWS: usize = 7;
/// Longest search accepted.
const QUERY_CAP: usize = 120;

/// Clickable parts of the memory sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemHit {
    /// The sheet itself (absorbs clicks, drops the search focus).
    Sheet,
    Close,
    /// Mode segment (index into [`MEMORY_MODES`]).
    Mode(u8),
    /// The search field.
    Search,
    /// Toggle the pin of a memory.
    Pin(i64),
    /// Delete a memory (first click arms, second deletes).
    Delete(i64),
    /// Page through the list: `true` = next.
    Page(bool),
    /// FORGET EVERYTHING (press and hold).
    Wipe,
}

/// Memory sheet state.
pub struct MemorySheet {
    pub open: bool,
    pub appear: Spring,
    pub view: MemoryView,
    /// The search being typed.
    pub query: String,
    pub search_focus: bool,
    /// The delete button armed for this memory (click again to delete).
    pub armed_delete: Option<i64>,
    pub page: usize,
    /// HUD clock when the FORGET EVERYTHING hold began.
    pub hold_since: Option<f64>,
    /// Waiting for the runtime's answer to a request.
    pub busy: bool,
}

impl Default for MemorySheet {
    fn default() -> Self {
        Self {
            open: false,
            appear: Spring::new(0.0, 0.26, 0.84),
            view: MemoryView::default(),
            query: String::new(),
            search_focus: false,
            armed_delete: None,
            page: 0,
            hold_since: None,
            busy: false,
        }
    }
}

fn request(req: MemoryRequest) -> Option<PanelAction> {
    Some(PanelAction::Command(HudCommand::Memory(req)))
}

impl MemorySheet {
    /// Show the sheet and ask the runtime for a fresh view.
    pub fn show(&mut self) -> Option<PanelAction> {
        self.open = true;
        self.appear.set(1.0);
        self.armed_delete = None;
        self.busy = true;
        request(MemoryRequest::Open)
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.appear.set(0.0);
        self.search_focus = false;
        self.armed_delete = None;
        self.hold_since = None;
    }

    /// A view from the runtime. Returns true when it asks to bring the sheet up.
    pub fn apply(&mut self, view: MemoryView) -> bool {
        let opened = view.open && !self.open;
        if view.open {
            self.open = true;
            self.appear.set(1.0);
        }
        if view.query != self.view.query {
            self.page = 0;
        }
        self.busy = false;
        self.view = view;
        self.page = self.page.min(self.pages().saturating_sub(1));
        if self.armed_delete.is_some_and(|id| !self.view.items.iter().any(|m| m.id == id)) {
            self.armed_delete = None;
        }
        opened
    }

    pub fn mode_index(&self) -> usize {
        self.view.mode_index()
    }

    pub fn pages(&self) -> usize {
        self.view.items.len().div_ceil(PAGE_ROWS).max(1)
    }

    /// The rows of the current page.
    pub fn rows(&self) -> &[kratos_core::memview::MemoryItem] {
        let start = (self.page * PAGE_ROWS).min(self.view.items.len());
        let end = (start + PAGE_ROWS).min(self.view.items.len());
        &self.view.items[start..end]
    }

    pub fn click(&mut self, hit: MemHit) -> Option<PanelAction> {
        if !matches!(hit, MemHit::Delete(_)) {
            self.armed_delete = None;
        }
        if hit != MemHit::Search {
            self.search_focus = false;
        }
        match hit {
            MemHit::Sheet | MemHit::Wipe => None,
            MemHit::Close => {
                self.hide();
                None
            }
            MemHit::Mode(i) => {
                let i = usize::from(i).min(MEMORY_MODES.len() - 1);
                if i == self.mode_index() {
                    return None;
                }
                // shown at once; the runtime confirms with a fresh view
                self.view.mode = MEMORY_MODES[i].to_string();
                self.busy = true;
                request(MemoryRequest::SetMode(MEMORY_MODES[i].to_string()))
            }
            MemHit::Search => {
                self.search_focus = true;
                None
            }
            MemHit::Pin(id) => {
                let pinned = !self.view.items.iter().find(|m| m.id == id).is_some_and(|m| m.pinned);
                if let Some(m) = self.view.items.iter_mut().find(|m| m.id == id) {
                    m.pinned = pinned;
                }
                request(MemoryRequest::Pin { id, pinned })
            }
            MemHit::Delete(id) => {
                if self.armed_delete == Some(id) {
                    self.armed_delete = None;
                    self.busy = true;
                    request(MemoryRequest::Delete(id))
                } else {
                    self.armed_delete = Some(id);
                    None
                }
            }
            MemHit::Page(next) => {
                let n = self.pages();
                self.page = if next { (self.page + 1).min(n - 1) } else { self.page.saturating_sub(1) };
                None
            }
        }
    }

    /// Physical press on FORGET EVERYTHING (the shell refuses injected presses first).
    pub fn hold_start(&mut self, now: f64) {
        if self.open && self.view.mode_index() != 2 {
            self.hold_since = Some(now);
        }
    }

    pub fn hold_release(&mut self) {
        self.hold_since = None;
    }

    pub fn holding(&self) -> bool {
        self.hold_since.is_some()
    }

    /// 0..1 progress of the hold.
    pub fn hold_progress(&self, now: f64) -> f32 {
        self.hold_since.map(|t| ((now - t) / WIPE_HOLD_SECS).clamp(0.0, 1.0) as f32).unwrap_or(0.0)
    }

    /// Per frame: a completed hold sends FORGET EVERYTHING once.
    pub fn tick(&mut self, now: f64) -> Option<HudCommand> {
        if self.hold_progress(now) >= 1.0 {
            self.hold_since = None;
            self.busy = true;
            return Some(HudCommand::Memory(MemoryRequest::ForgetEverything));
        }
        None
    }

    /// Keyboard while the sheet is open. Returns the action to run; every key is consumed.
    pub fn key(&mut self, key: &Key, text: Option<&str>, ctrl: bool) -> Option<PanelAction> {
        match key {
            Key::Named(NamedKey::Escape) => {
                if self.search_focus {
                    self.search_focus = false;
                } else {
                    self.hide();
                }
                None
            }
            Key::Named(NamedKey::Enter) => {
                self.busy = true;
                request(MemoryRequest::Search(self.query.trim().to_string()))
            }
            Key::Named(NamedKey::Backspace) => {
                let had = !self.query.is_empty();
                if ctrl {
                    let keep = self.query.trim_end().rfind(' ').map(|i| i + 1).unwrap_or(0);
                    self.query.truncate(keep);
                } else {
                    self.query.pop();
                }
                self.search_focus = true;
                if had && self.query.is_empty() && !self.view.query.is_empty() {
                    self.busy = true;
                    return request(MemoryRequest::Search(String::new()));
                }
                None
            }
            Key::Named(NamedKey::PageDown | NamedKey::ArrowDown) => self.click(MemHit::Page(true)),
            Key::Named(NamedKey::PageUp | NamedKey::ArrowUp) => self.click(MemHit::Page(false)),
            _ => {
                if let Some(t) = text.filter(|_| !ctrl) {
                    let printable: String = t.chars().filter(|c| !c.is_control()).collect();
                    if !printable.is_empty() && self.query.chars().count() + printable.chars().count() <= QUERY_CAP {
                        self.query.push_str(&printable);
                        self.search_focus = true;
                    }
                }
                None
            }
        }
    }

    /// Keep redrawing while moving, holding or waiting.
    pub fn animating(&self) -> bool {
        !self.appear.settled() || self.holding() || (self.open && (self.busy || self.search_focus))
    }
}

/// Typed directives that open the memory sheet instead of going to the brain.
pub fn opens_memory(directive: &str) -> bool {
    let d = directive.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    matches!(d.as_str(), "memory" | "memories" | "open memory" | "show memory" | "show memories" | "memory settings" | "cerebro")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::memview::MemoryItem;

    fn cmd(a: Option<PanelAction>) -> Option<MemoryRequest> {
        match a {
            Some(PanelAction::Command(HudCommand::Memory(r))) => Some(r),
            _ => None,
        }
    }

    fn item(id: i64, pinned: bool) -> MemoryItem {
        MemoryItem { id, content: format!("memory {id}"), kind: "fact".into(), pinned, importance: 0.6, created_at: 0 }
    }

    fn view(n: i64) -> MemoryView {
        MemoryView {
            mode: "long_term".into(),
            items: (1..=n).map(|i| item(i, i == 1)).collect(),
            memories: n as u64,
            ..MemoryView::default()
        }
    }

    #[test]
    fn open_mode_pin_delete_and_pages() {
        let mut s = MemorySheet::default();
        assert_eq!(cmd(s.show()), Some(MemoryRequest::Open));
        assert!(!s.apply(view(10)), "already open");
        assert_eq!(s.pages(), 2);
        assert_eq!(s.rows().len(), PAGE_ROWS);
        s.click(MemHit::Page(true));
        assert_eq!(s.rows().len(), 3);
        assert_eq!(cmd(s.click(MemHit::Mode(1))), Some(MemoryRequest::SetMode("short_term".into())));
        assert_eq!(s.mode_index(), 1);
        assert_eq!(cmd(s.click(MemHit::Mode(1))), None, "same mode: nothing to do");
        assert_eq!(cmd(s.click(MemHit::Pin(1))), Some(MemoryRequest::Pin { id: 1, pinned: false }));
        assert_eq!(cmd(s.click(MemHit::Delete(3))), None, "first click arms");
        assert_eq!(s.armed_delete, Some(3));
        assert_eq!(cmd(s.click(MemHit::Delete(3))), Some(MemoryRequest::Delete(3)));
        s.click(MemHit::Delete(4));
        s.click(MemHit::Sheet);
        assert_eq!(s.armed_delete, None, "clicking elsewhere disarms");
        let mut remote = MemorySheet::default();
        assert!(remote.apply(MemoryView { open: true, ..view(1) }), "a view that asks to open brings the sheet up");
    }

    #[test]
    fn wipe_needs_a_full_hold() {
        let mut s = MemorySheet::default();
        s.show();
        s.apply(view(3));
        s.hold_start(10.0);
        assert!(s.tick(10.5).is_none());
        s.hold_release();
        assert!(s.tick(11.2).is_none(), "released early: nothing happens");
        s.hold_start(20.0);
        assert!((s.hold_progress(20.5) - 0.5).abs() < 1e-3);
        assert_eq!(s.tick(21.0), Some(HudCommand::Memory(MemoryRequest::ForgetEverything)));
        assert!(s.tick(21.5).is_none(), "fires once");
        s.apply(MemoryView { mode: "off".into(), ..view(0) });
        s.hold_start(30.0);
        assert!(!s.holding(), "nothing to wipe while memory is off");
    }

    #[test]
    fn search_typing_and_escape() {
        let mut s = MemorySheet::default();
        s.show();
        s.apply(view(2));
        for ch in ["r", "u", "s", "t"] {
            s.key(&Key::Character(ch.into()), Some(ch), false);
        }
        assert_eq!(s.query, "rust");
        assert_eq!(cmd(s.key(&Key::Named(NamedKey::Enter), None, false)), Some(MemoryRequest::Search("rust".into())));
        s.apply(MemoryView { query: "rust".into(), ..view(1) });
        assert_eq!(
            cmd(s.key(&Key::Named(NamedKey::Backspace), None, true)),
            Some(MemoryRequest::Search(String::new())),
            "cleared: list everything"
        );
        assert_eq!(cmd(s.key(&Key::Named(NamedKey::Backspace), None, false)), None);
        assert!(s.query.is_empty());
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(s.open && !s.search_focus, "Esc first leaves the field");
        s.key(&Key::Named(NamedKey::Escape), None, false);
        assert!(!s.open);
        assert!(opens_memory("Memory.") && !opens_memory("memory usage"));
    }
}
