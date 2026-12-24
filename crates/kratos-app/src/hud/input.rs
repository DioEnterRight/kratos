//! Keyboard and pointer handling: the command-line editor with history,
//! HUD shortcuts, hit testing (screen space and through the projected wings),
//! hover, and the press-and-hold confirmation.
//!
//! Shortcuts: Enter send · Up/Down history · Esc cancel confirmation / clear /
//! dismiss (never quits) · Ctrl+Enter held 1 s authorize · Ctrl+M mic · Ctrl+V paste ·
//! Ctrl+C copy input (or the last reply) · Ctrl+L clear · PgUp/PgDn feed ·
//! F11 fullscreen · Ctrl+Q quit.

use super::connectors::opens_connectors;
use super::settings::{combo_label, opens_settings, PanelAction, SettingsHit};
use super::state::{Effect, Hit, HudState};
use super::ui::Rect;
use super::voicelock::EnrollHit;
use super::wake::WakeKey;
use crate::hud::ui::Density;
use crate::link::HudCommand;
use kratos_core::appearance::Change;
use kratos_core::{AssistantMode, SafetyMode};
use winit::keyboard::{Key, ModifiersState, NamedKey};

pub const HISTORY_CAP: usize = 100;
/// Longest directive accepted, in characters.
pub const LINE_CAP: usize = 2000;

/// Single-line editor state. `cursor` is a byte index on a char boundary.
#[derive(Clone, Debug, Default)]
pub struct CommandLine {
    pub text: String,
    pub cursor: usize,
    pub history: Vec<String>,
    pub hist_pos: Option<usize>,
    pub draft: String,
    pub focused: bool,
    /// State-clock time of the last edit (the caret stays solid after typing).
    pub last_edit: f64,
    /// IME composition in progress.
    pub preedit: String,
    /// Horizontal scroll of the field (physical px).
    pub scroll: f32,
}

impl CommandLine {
    pub fn insert(&mut self, s: &str, now: f64) {
        let room = LINE_CAP.saturating_sub(self.text.chars().count());
        let clean: String =
            s.chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).filter(|c| !c.is_control()).take(room).collect();
        if clean.is_empty() {
            return;
        }
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
        self.hist_pos = None;
        self.last_edit = now;
        kratos_actions::signature::pointing::command_typed(&self.text);
    }

    fn prev_boundary(&self, from: usize) -> usize {
        self.text[..from].char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    }

    fn next_boundary(&self, from: usize) -> usize {
        self.text[from..].chars().next().map(|c| from + c.len_utf8()).unwrap_or(self.text.len())
    }

    fn is_space_before(&self, at: usize) -> bool {
        self.text[..at].chars().next_back().is_some_and(char::is_whitespace)
    }

    fn is_space_after(&self, at: usize) -> bool {
        self.text[at..].chars().next().is_some_and(char::is_whitespace)
    }

    fn word_left(&self, from: usize) -> usize {
        let mut i = from;
        while i > 0 && self.is_space_before(i) {
            i = self.prev_boundary(i);
        }
        while i > 0 && !self.is_space_before(i) {
            i = self.prev_boundary(i);
        }
        i
    }

    fn word_right(&self, from: usize) -> usize {
        let mut i = from;
        while i < self.text.len() && !self.is_space_after(i) {
            i = self.next_boundary(i);
        }
        while i < self.text.len() && self.is_space_after(i) {
            i = self.next_boundary(i);
        }
        i
    }

    pub fn backspace(&mut self, word: bool, now: f64) {
        if self.cursor == 0 {
            return;
        }
        let start = if word { self.word_left(self.cursor) } else { self.prev_boundary(self.cursor) };
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.hist_pos = None;
        self.last_edit = now;
    }

    pub fn delete(&mut self, word: bool, now: f64) {
        if self.cursor >= self.text.len() {
            return;
        }
        let end = if word { self.word_right(self.cursor) } else { self.next_boundary(self.cursor) };
        self.text.replace_range(self.cursor..end, "");
        self.hist_pos = None;
        self.last_edit = now;
    }

    pub fn move_left(&mut self, word: bool) {
        self.cursor = if word { self.word_left(self.cursor) } else { self.prev_boundary(self.cursor) };
    }

    pub fn move_right(&mut self, word: bool) {
        self.cursor = if word { self.word_right(self.cursor) } else { self.next_boundary(self.cursor) };
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.len();
    }

    /// Move the caret to a byte offset, snapped to a char boundary.
    #[cfg(test)]
    pub fn set_cursor(&mut self, byte: usize) {
        let mut b = byte.min(self.text.len());
        while !self.text.is_char_boundary(b) {
            b -= 1;
        }
        self.cursor = b;
    }

    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let pos = match self.hist_pos {
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
            Some(p) => p.saturating_sub(1),
        };
        self.hist_pos = Some(pos);
        self.text = self.history[pos].clone();
        self.cursor = self.text.len();
    }

    pub fn history_next(&mut self) {
        match self.hist_pos {
            None => return,
            Some(p) if p + 1 < self.history.len() => {
                self.hist_pos = Some(p + 1);
                self.text = self.history[p + 1].clone();
            }
            Some(_) => {
                self.hist_pos = None;
                self.text = std::mem::take(&mut self.draft);
            }
        }
        self.cursor = self.text.len();
    }

    /// Take the directive (trimmed) and remember it; `None` when blank.
    pub fn submit(&mut self) -> Option<String> {
        let directive = self.text.trim().to_string();
        if directive.is_empty() {
            return None;
        }
        if self.history.last() != Some(&directive) {
            self.history.push(directive.clone());
            if self.history.len() > HISTORY_CAP {
                self.history.remove(0);
            }
        }
        kratos_actions::signature::pointing::command_sent(&directive);
        self.clear();
        Some(directive)
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.hist_pos = None;
        self.draft.clear();
        self.preedit.clear();
        self.scroll = 0.0;
    }
}

/// Handle a key event. Returns true when the HUD consumed it.
pub fn key(state: &mut HudState, key: &Key, text: Option<&str>, pressed: bool, repeat: bool, mods: ModifiersState) -> bool {
    let ctrl = mods.control_key();
    let alt = mods.alt_key();
    let now = state.now;

    // Ctrl+Enter held for HOLD_SECS authorizes the pending action.
    if matches!(key, Key::Named(NamedKey::Enter)) {
        if let Some(card) = state.confirm.as_mut() {
            if !pressed {
                let was = card.hold_key;
                card.hold_key = false;
                if was {
                    return true;
                }
            } else if ctrl && card.armed(now) {
                card.hold_key = true;
                return true;
            } else if ctrl && card.actionable() {
                // too soon after the card appeared: swallow, do not arm
                return true;
            }
        }
    }
    if pressed {
        state.note_activity();
        // the memory sheet is modal: typing searches, Enter runs it, Esc leaves the field / closes
        if state.settings.memory.open {
            if matches!(key, Key::Named(NamedKey::F11)) || (ctrl && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("q"))) {
                // fullscreen and quit still work
            } else {
                let action = state.settings.memory.key(key, text, ctrl && !alt);
                panel_action(state, action);
                return true;
            }
        }
        // the LEARNED sheet is modal: typing edits the chosen lesson, Enter saves, Delete removes, Esc leaves
        if state.settings.learned.open {
            if matches!(key, Key::Named(NamedKey::F11)) || (ctrl && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("q"))) {
                // fullscreen and quit still work
            } else {
                if ctrl && !alt && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("v")) {
                    if state.settings.learned.selected.is_some() {
                        state.settings.learned.focus = true;
                        state.push_effect(Effect::Paste);
                    }
                    return true;
                }
                if !repeat || !matches!(key, Key::Named(NamedKey::Escape)) {
                    let action = state.settings.learned.key(key, text, ctrl && !alt);
                    panel_action(state, action);
                }
                return true;
            }
        }
        // the INSTRUCTIONS sheet is modal: typing edits, Enter adds a line, Ctrl+Enter saves, Esc leaves
        if state.settings.instructions.open {
            if matches!(key, Key::Named(NamedKey::F11)) || (ctrl && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("q"))) {
                // fullscreen and quit still work
            } else {
                if ctrl && !alt && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("v")) {
                    state.settings.instructions.focus = true;
                    state.push_effect(Effect::Paste);
                    return true;
                }
                if !repeat || !matches!(key, Key::Named(NamedKey::Escape)) {
                    let action = state.settings.instructions.key(key, text, ctrl && !alt);
                    panel_action(state, action);
                }
                return true;
            }
        }
        // the voice lock enrollment sheet is modal: Enter/Space record or stop, Esc cancels
        if state.settings.enroll.open {
            let action = match key {
                Key::Named(NamedKey::Escape) if !repeat => state.settings.click(SettingsHit::Enroll(EnrollHit::Cancel)),
                Key::Named(NamedKey::Enter | NamedKey::Space) if !repeat => state.settings.click(SettingsHit::Enroll(EnrollHit::Primary)),
                _ => None,
            };
            panel_action(state, action);
            return true;
        }
        if state.connectors.open {
            if let Some(consumed) = connectors_key(state, key, text, repeat, mods) {
                return consumed;
            }
        }
        // the wake & startup sheet is modal over SETTINGS
        if state.settings.wake.open {
            let wk = match key {
                Key::Named(NamedKey::Escape) if !repeat => WakeKey::Escape,
                Key::Named(NamedKey::Enter) if !repeat => WakeKey::Enter,
                Key::Named(NamedKey::Tab) => WakeKey::Tab { back: mods.shift_key() },
                Key::Named(NamedKey::Backspace) => WakeKey::Backspace { word: mods.control_key() },
                Key::Character(c) if mods.control_key() && !mods.alt_key() && c.eq_ignore_ascii_case("v") => {
                    state.push_effect(Effect::Paste);
                    WakeKey::Other
                }
                _ if mods.control_key() && !mods.alt_key() => WakeKey::Other,
                _ => match text.map(|t| t.chars().filter(|c| !c.is_control()).collect::<String>()) {
                    Some(t) if !t.is_empty() => WakeKey::Typed(t),
                    _ => WakeKey::Other,
                },
            };
            let action = state.settings.wake.key(wk);
            panel_action(state, action);
            return true;
        }
        // the ROUTINES & ALERTS sheet is modal over SETTINGS: Esc closes it
        if state.settings.routines.open {
            if matches!(key, Key::Named(NamedKey::Escape)) && !repeat {
                state.settings.routines.hide();
            }
            return true;
        }
        if state.settings.open {
            if let Some(consumed) = settings_key(state, key, text, repeat, mods) {
                return consumed;
            }
        }
    }
    if !pressed {
        if matches!(key, Key::Named(NamedKey::Control)) {
            if let Some(card) = state.confirm.as_mut() {
                card.hold_key = false;
            }
        }
        return false;
    }

    if !ctrl && !alt && !matches!(key, Key::Named(NamedKey::Shift)) && navigate(state, key, repeat, mods) {
        return true;
    }

    match key {
        Key::Named(NamedKey::F11) => {
            if !repeat {
                state.push_effect(Effect::ToggleFullscreen);
            }
            return true;
        }
        Key::Named(NamedKey::Escape) => {
            if repeat {
                return true;
            }
            if state.cancel_confirm() {
                return true;
            }
            if state.mode == AssistantMode::Speaking && state.line.text.is_empty() && state.line.preedit.is_empty() {
                // Esc while KRATOS talks cuts the speech short (the double-Esc kill switch
                // still runs in the global keyboard hook regardless of focus).
                state.push_effect(Effect::Command(HudCommand::VoiceInterrupt));
                return true;
            }
            if !state.line.preedit.is_empty() {
                state.line.preedit.clear();
            } else if !state.line.text.is_empty() {
                state.line.clear();
                state.line.last_edit = now;
            } else {
                for i in 0..state.toasts.len() {
                    state.dismiss_toast(i);
                }
                state.line.focused = false;
            }
            return true;
        }
        _ => {}
    }

    if ctrl && !alt {
        if let Key::Character(c) = key {
            match c.to_ascii_lowercase().as_str() {
                "q" => {
                    state.push_effect(Effect::Quit);
                    return true;
                }
                "v" => {
                    state.line.focused = true;
                    state.push_effect(Effect::Paste);
                    return true;
                }
                "c" => {
                    let text = if state.line.text.is_empty() { state.captions.kratos.text.clone() } else { state.line.text.clone() };
                    if !text.is_empty() {
                        state.push_effect(Effect::Copy(text));
                    }
                    return true;
                }
                "m" => {
                    if !repeat {
                        state.push_effect(Effect::Command(HudCommand::VoiceToggle));
                    }
                    return true;
                }
                "l" => {
                    state.line.clear();
                    state.line.last_edit = now;
                    return true;
                }
                _ => {}
            }
        }
    }

    let line = &mut state.line;
    match key {
        Key::Named(NamedKey::Enter) => {
            if !repeat {
                submit(state);
            }
            return true;
        }
        Key::Named(NamedKey::Backspace) => {
            line.focused = true;
            line.backspace(ctrl, now);
            return true;
        }
        Key::Named(NamedKey::Delete) => {
            line.delete(ctrl, now);
            return true;
        }
        Key::Named(NamedKey::ArrowLeft) => {
            line.move_left(ctrl);
            line.last_edit = now;
            return true;
        }
        Key::Named(NamedKey::ArrowRight) => {
            line.move_right(ctrl);
            line.last_edit = now;
            return true;
        }
        Key::Named(NamedKey::Home) => {
            line.home();
            line.last_edit = now;
            return true;
        }
        Key::Named(NamedKey::End) => {
            line.end();
            line.last_edit = now;
            return true;
        }
        Key::Named(NamedKey::ArrowUp) => {
            line.focused = true;
            line.history_prev();
            line.last_edit = now;
            return true;
        }
        Key::Named(NamedKey::ArrowDown) => {
            line.history_next();
            line.last_edit = now;
            return true;
        }
        Key::Named(NamedKey::PageUp) => {
            state.feed_scroll = (state.feed_scroll - 3.0).max(0.0);
            return true;
        }
        Key::Named(NamedKey::PageDown) => {
            state.feed_scroll = (state.feed_scroll + 3.0).min(state.scroll_rows().saturating_sub(1) as f32);
            return true;
        }
        _ => {}
    }

    // Printable text (AltGr arrives as Ctrl+Alt with real text; Ctrl+letter
    // arrives as a control character and is filtered out).
    if let Some(t) = text {
        if !(ctrl && !alt) {
            let printable: String = t.chars().filter(|c| !c.is_control()).collect();
            if !printable.is_empty() {
                line.focused = true;
                line.insert(&printable, now);
                return true;
            }
        }
    }
    false
}

/// Route a panel interaction's result to the shell.
pub fn panel_action(state: &mut HudState, action: Option<PanelAction>) {
    match action {
        Some(PanelAction::Command(HudCommand::OpenConnectors)) => {
            state.open_connectors();
            state.push_effect(Effect::Command(HudCommand::OpenConnectors));
        }
        Some(PanelAction::Command(command)) => state.push_effect(Effect::Command(command)),
        Some(PanelAction::OrbColor(hex)) => state.push_effect(Effect::OrbColor(hex)),
        Some(PanelAction::Close) | None => {}
    }
}

/// Display name of a key for the hold-to-talk capture (`Space`, `K`, `F5`).
fn key_name(key: &Key) -> Option<String> {
    match key {
        Key::Character(c) => {
            let c = c.trim();
            (!c.is_empty()).then(|| c.to_uppercase())
        }
        Key::Named(NamedKey::Space) => Some("Space".into()),
        Key::Named(NamedKey::Control | NamedKey::Alt | NamedKey::Shift | NamedKey::Super | NamedKey::Meta) => None,
        Key::Named(named) => {
            let name = format!("{named:?}");
            let fkey = name.strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok());
            (fkey
                || matches!(
                    named,
                    NamedKey::Pause | NamedKey::Insert | NamedKey::Home | NamedKey::End | NamedKey::PageUp | NamedKey::PageDown
                ))
            .then_some(name)
        }
        _ => None,
    }
}

/// Keys while the CONNECTORS sheet is open (same contract as [`settings_key`]).
fn connectors_key(state: &mut HudState, key: &Key, text: Option<&str>, repeat: bool, mods: ModifiersState) -> Option<bool> {
    let ctrl = mods.control_key();
    let alt = mods.alt_key();
    let panel = &mut state.connectors;
    match key {
        Key::Named(NamedKey::Escape) => {
            if !repeat {
                panel.escape();
            }
            return Some(true);
        }
        Key::Named(NamedKey::F11) => return None,
        Key::Named(NamedKey::Enter) => {
            if !repeat {
                if let Some(command) = panel.enter() {
                    state.push_effect(Effect::Command(command));
                }
            }
            return Some(true);
        }
        Key::Named(NamedKey::Tab) => {
            panel.tab(mods.shift_key());
            return Some(true);
        }
        Key::Named(NamedKey::Backspace) => {
            panel.backspace(ctrl);
            return Some(true);
        }
        _ => {}
    }
    if ctrl && !alt {
        if let Key::Character(c) = key {
            return match c.to_ascii_lowercase().as_str() {
                "q" => None,
                "v" => {
                    state.push_effect(Effect::Paste);
                    Some(true)
                }
                _ => Some(true),
            };
        }
    }
    if let Some(t) = text {
        let printable: String = t.chars().filter(|c| !c.is_control()).collect();
        if !printable.is_empty() {
            state.connectors.insert(&printable);
        }
    }
    Some(true)
}

/// Keys while the SETTINGS panel is open. `Some(consumed)` = handled here;
/// `None` = fall through to the HUD shortcuts (F11, Ctrl+Q).
fn settings_key(state: &mut HudState, key: &Key, text: Option<&str>, repeat: bool, mods: ModifiersState) -> Option<bool> {
    let ctrl = mods.control_key();
    let alt = mods.alt_key();
    let panel = &mut state.settings;
    if panel.capturing_ptt && !matches!(key, Key::Named(NamedKey::Escape)) {
        if !repeat {
            let combo = key_name(key).and_then(|k| combo_label(ctrl, alt, mods.shift_key(), mods.super_key(), &k));
            panel.capture_ptt(combo);
        }
        return Some(true);
    }
    match key {
        Key::Named(NamedKey::Escape) => {
            if !repeat {
                panel.escape();
            }
            return Some(true);
        }
        Key::Named(NamedKey::F11) => return None,
        Key::Named(NamedKey::Enter) => {
            if !repeat {
                let action = state.settings.save();
                panel_action(state, action);
            }
            return Some(true);
        }
        Key::Named(NamedKey::Tab) => {
            panel.tab(mods.shift_key());
            return Some(true);
        }
        Key::Named(NamedKey::Backspace) => {
            panel.backspace(ctrl);
            return Some(true);
        }
        _ => {}
    }
    if ctrl && !alt {
        if let Key::Character(c) = key {
            match c.to_ascii_lowercase().as_str() {
                "q" => return None,
                "v" => {
                    state.push_effect(Effect::Paste);
                    return Some(true);
                }
                _ => return Some(true),
            }
        }
    }
    if let Some(t) = text {
        if !(ctrl && !alt) {
            let printable: String = t.chars().filter(|c| !c.is_control()).collect();
            if !printable.is_empty() {
                state.settings.insert(&printable);
            }
        }
    }
    Some(true)
}

/// Coordinate space of a hit region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// Window pixels.
    Screen,
    /// Wing-local pixels of holographic wing 0 (left) or 1 (right).
    Wing(usize),
}

/// One interactive region reported by the layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub hit: Hit,
    pub rect: Rect,
    pub space: Space,
    /// Hit-test the circle inscribed in `rect` (glyph buttons, the core) instead of the rect.
    pub round: bool,
}

impl Region {
    pub fn screen(hit: Hit, rect: Rect) -> Self {
        Self { hit, rect, space: Space::Screen, round: false }
    }

    pub fn round(hit: Hit, rect: Rect) -> Self {
        Self { hit, rect, space: Space::Screen, round: true }
    }

    pub fn wing(wing: usize, hit: Hit, rect: Rect) -> Self {
        Self { hit, rect, space: Space::Wing(wing), round: false }
    }

    fn contains(&self, p: [f32; 2]) -> bool {
        if self.round {
            let r = self.rect.w.min(self.rect.h) * 0.5;
            let (dx, dy) = (p[0] - self.rect.cx(), p[1] - self.rect.cy());
            dx * dx + dy * dy <= r * r
        } else {
            self.rect.contains(p[0], p[1])
        }
    }
}

/// Screen → wing mapping of one projected wing (from the frame contract).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WingMap {
    /// `WingFx::inv_h` rows: screen px → wing uv.
    pub inv_h: [[f32; 4]; 3],
    /// Wing texture size (px) the uv is scaled by.
    pub size: [f32; 2],
}

impl WingMap {
    /// Wing-local pixel under a screen point, `None` outside the wing or when it is hidden.
    pub fn to_wing(self, x: f32, y: f32) -> Option<[f32; 2]> {
        let uv = super::frame::screen_to_wing_uv(&self.inv_h, [x, y])?;
        let inside = (0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1]);
        inside.then(|| [uv[0] * self.size[0], uv[1] * self.size[1]])
    }
}

/// Topmost region under the pointer (later regions are drawn on top).
pub fn hit_at(regions: &[Region], wings: &[WingMap; 2], x: f32, y: f32) -> Option<Hit> {
    regions
        .iter()
        .rev()
        .find(|r| match r.space {
            Space::Screen => r.contains([x, y]),
            Space::Wing(i) => wings.get(i).and_then(|w| w.to_wing(x, y)).is_some_and(|p| r.contains(p)),
        })
        .map(|r| r.hit)
}

/// Mouse button pressed. STOP fires on press: a kill switch must not wait.
pub fn pointer_down(state: &mut HudState, hit: Option<Hit>) {
    state.pressed = hit.filter(|h| h.clickable());
    state.note_activity();
    // a press anywhere but the menu closes it
    if state.menu_open && !hit.is_some_and(|h| h == Hit::More || menu_rows(state).iter().any(|(row, _)| *row == h)) {
        state.menu_open = false;
    }
    match hit {
        Some(Hit::Stop) => state.push_effect(Effect::Command(HudCommand::HardStop)),
        // a click on the sealed core wakes KRATOS
        Some(Hit::Core) => state.unlock(),
        Some(Hit::ConfirmHold) => {
            let now = state.now;
            if let Some(card) = state.confirm.as_mut() {
                if card.armed(now) {
                    card.hold_mouse = true;
                }
            }
        }
        Some(Hit::Settings(SettingsHit::Memory(super::memory::MemHit::Wipe))) => {
            let now = state.now;
            state.settings.memory.hold_start(now);
        }
        Some(Hit::Field) | Some(Hit::Feed) => {
            state.line.focused = true;
            if state.settings.open {
                state.settings.focus = None;
            }
            if state.connectors.open {
                state.connectors.focus = None;
            }
        }
        None => state.line.focused = !state.settings.open && !state.connectors.open,
        _ => {}
    }
}

/// Send what is in the field (Enter, or the send button).
fn submit(state: &mut HudState) {
    let now = state.now;
    let Some(directive) = state.line.submit() else { return };
    state.line.last_edit = now;
    if opens_connectors(&directive) {
        state.open_connectors();
        state.push_effect(Effect::Command(HudCommand::OpenConnectors));
    } else if super::memory::opens_memory(&directive) {
        // "memory" opens the memory sheet here; it never goes to the brain
        state.open_settings();
        let action = state.settings.memory.show();
        panel_action(state, action);
    } else if super::learned::opens_learned(&directive) {
        state.open_settings();
        state.settings.learned.show();
    } else if super::instructions::opens_instructions(&directive) {
        // "instructions" opens the owner-instructions sheet; it never goes to the brain
        state.open_settings();
        state.settings.instructions.show();
    } else if opens_settings(&directive) {
        // "settings" opens the panel here; it never goes to the brain
        state.open_settings();
        state.push_effect(Effect::Command(HudCommand::OpenSettings));
    } else {
        state.line.focused = true;
        state.push_effect(Effect::Command(HudCommand::Directive(directive)));
        // any directive wakes the vault
        state.unlock();
        state.trigger_shockwave();
    }
}

/// Stop or Resume, when there is something to stop or resume.
pub fn running_control(state: &HudState) -> Option<Hit> {
    if state.halted() || matches!(state.gate_mode, SafetyMode::Stopped | SafetyMode::PausedPhysical) {
        return Some(Hit::Resume);
    }
    let working = state.presence.focus(state.now).is_some_and(|t| !t.state.over());
    (working || state.mode != AssistantMode::Idle || state.gate_mode != SafetyMode::Idle).then_some(Hit::Stop)
}

/// The bar menu, top to bottom.
pub fn menu_rows(state: &HudState) -> Vec<(Hit, &'static str)> {
    vec![
        (Hit::Speak, if state.speak_replies { "Spoken replies: on" } else { "Spoken replies: off" }),
        (Hit::Brief, "Briefing"),
        (Hit::Detail, if state.density() == Density::Full { "Calm view" } else { "Show full detail" }),
        (Hit::Lock, "Lock"),
        (Hit::Gear, "Settings"),
    ]
}

/// What Tab walks through, in order. Holding to approve has its own keys
/// (Ctrl + Enter), so only Cancel is a stop on the card.
pub fn focus_order(state: &HudState) -> Vec<Hit> {
    if state.menu_open {
        return menu_rows(state).into_iter().map(|(hit, _)| hit).chain([Hit::More]).collect();
    }
    let mut order = vec![Hit::Field, Hit::Mic];
    if !state.line.text.trim().is_empty() {
        order.push(Hit::Send);
    }
    order.push(Hit::More);
    order.extend(running_control(state));
    if state.confirm.as_ref().is_some_and(|c| c.actionable()) {
        order.push(Hit::ConfirmCancel);
    }
    order
}

/// Tab, Enter, Space and Esc over the bar; `true` when the key was used.
fn navigate(state: &mut HudState, key: &Key, repeat: bool, mods: ModifiersState) -> bool {
    match key {
        Key::Named(NamedKey::Tab) => {
            let order = focus_order(state);
            let last = order.len() - 1;
            let at = state.kb_focus.and_then(|f| order.iter().position(|h| *h == f));
            let next = match (at, mods.shift_key()) {
                (None, false) => 0,
                (None, true) => last,
                (Some(i), false) => (i + 1) % order.len(),
                (Some(i), true) => i.checked_sub(1).unwrap_or(last),
            };
            state.kb_focus = Some(order[next]);
            state.line.focused = order[next] == Hit::Field;
            true
        }
        Key::Named(NamedKey::Escape) if state.menu_open => {
            state.menu_open = false;
            state.kb_focus = None;
            true
        }
        Key::Named(NamedKey::Enter | NamedKey::Space) => match state.kb_focus {
            Some(hit) if hit != Hit::Field => {
                if !repeat {
                    pointer_down(state, Some(hit));
                    pointer_up(state, Some(hit));
                }
                true
            }
            _ => false,
        },
        _ => {
            state.kb_focus = None;
            false
        }
    }
}

/// Mouse button released: a click is press + release on the same control.
pub fn pointer_up(state: &mut HudState, hit: Option<Hit>) {
    if let Some(card) = state.confirm.as_mut() {
        card.hold_mouse = false;
    }
    state.settings.memory.hold_release();
    let pressed = state.pressed.take();
    let Some(h) = hit.filter(|h| Some(*h) == pressed) else {
        return;
    };
    if h != Hit::More && state.menu_open {
        state.menu_open = false;
    }
    match h {
        Hit::Mic => state.push_effect(Effect::Command(HudCommand::VoiceToggle)),
        Hit::Resume => state.push_effect(Effect::Command(HudCommand::Resume)),
        Hit::Speak => {
            state.speak_replies = !state.speak_replies;
            let on = state.speak_replies;
            state.push_effect(Effect::Command(HudCommand::SpeakReplies(on)));
        }
        Hit::Brief => state.push_effect(Effect::Command(HudCommand::Briefing)),
        Hit::Send => submit(state),
        Hit::More => state.menu_open = !state.menu_open,
        Hit::Lock => state.lock(),
        Hit::Detail => {
            let full = state.density() == Density::Full;
            state.presence.appearance.apply(Change::FullDetail(!full));
        }
        Hit::ConfirmCancel => {
            state.cancel_confirm();
        }
        Hit::Toast(i) => state.dismiss_toast(i),
        Hit::Minimize => state.push_effect(Effect::Minimize),
        Hit::Close => state.push_effect(Effect::Close),
        Hit::Gear => {
            if state.settings.open {
                state.settings.hide();
            } else {
                state.open_settings();
                state.push_effect(Effect::Command(HudCommand::OpenSettings));
            }
        }
        Hit::Settings(h) => {
            let action = state.settings.click(h);
            panel_action(state, action);
        }
        Hit::Connectors(h) => {
            if let Some(command) = state.connectors.click(h) {
                state.push_effect(Effect::Command(command));
            }
        }
        Hit::Stop | Hit::Field | Hit::ConfirmHold | Hit::Feed | Hit::Core => {}
    }
}

/// Mouse wheel (`lines` > 0 scrolls up/back to newer entries).
pub fn wheel(state: &mut HudState, hit: Option<Hit>, lines: f32) {
    if hit == Some(Hit::Feed) {
        let max = state.scroll_rows().saturating_sub(1) as f32;
        state.feed_scroll = (state.feed_scroll - lines).clamp(0.0, max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::theme::Theme;
    use crate::link::HudInfo;
    use kratos_core::{ConfirmView, KratosEvent};

    fn state() -> HudState {
        HudState::new(HudInfo::default(), Theme::ion(), true, AssistantMode::Idle)
    }

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    fn type_text(state: &mut HudState, s: &str) {
        for c in s.chars() {
            let t = c.to_string();
            key(state, &ch(&t), Some(&t), true, false, ModifiersState::empty());
        }
    }

    fn press(state: &mut HudState, named: NamedKey, mods: ModifiersState) -> bool {
        key(state, &Key::Named(named), None, true, false, mods)
    }

    #[test]
    fn tab_walks_the_bar_and_enter_presses_it() {
        let mut s = state();
        s.configure(crate::hud::state::Prefs { lock_on_start: false, ..Default::default() });
        let mods = ModifiersState::empty();
        let press = |s: &mut HudState, k: NamedKey| key(s, &Key::Named(k), None, true, false, mods);
        assert_eq!(focus_order(&s), [Hit::Field, Hit::Mic, Hit::More]);
        press(&mut s, NamedKey::Tab);
        assert_eq!((s.kb_focus, s.line.focused), (Some(Hit::Field), true));
        press(&mut s, NamedKey::Tab);
        press(&mut s, NamedKey::Tab);
        assert_eq!((s.kb_focus, s.line.focused), (Some(Hit::More), false));
        press(&mut s, NamedKey::Enter);
        assert!(s.menu_open);
        assert_eq!(focus_order(&s)[0], Hit::Speak);
        press(&mut s, NamedKey::Escape);
        assert!(!s.menu_open && s.kb_focus.is_none());
        // Stop appears only while something runs
        assert_eq!(running_control(&s), None);
        s.apply(kratos_core::KratosEvent::Mode { mode: AssistantMode::Thinking });
        assert_eq!(running_control(&s), Some(Hit::Stop));
        s.apply(kratos_core::KratosEvent::Halted { reason: String::new() });
        assert_eq!(running_control(&s), Some(Hit::Resume));
    }

    #[test]
    fn a_click_away_closes_the_menu_and_a_row_acts() {
        let mut s = state();
        s.menu_open = true;
        pointer_down(&mut s, None);
        assert!(!s.menu_open);
        s.menu_open = true;
        pointer_down(&mut s, Some(Hit::Detail));
        pointer_up(&mut s, Some(Hit::Detail));
        assert!(!s.menu_open);
        assert_eq!(s.density(), Density::Full);
    }

    #[test]
    fn editing_and_word_motion() {
        let mut l = CommandLine::default();
        l.insert("open the  coding workspace", 0.0);
        assert_eq!(l.cursor, l.text.len());
        l.backspace(true, 0.0);
        assert_eq!(l.text, "open the  coding ");
        l.move_left(true);
        assert_eq!(&l.text[l.cursor..], "coding ");
        l.move_left(true);
        assert_eq!(&l.text[l.cursor..], "the  coding ");
        l.delete(true, 0.0);
        assert_eq!(l.text, "open coding ");
        l.home();
        l.delete(false, 0.0);
        assert_eq!(l.text, "pen coding ");
        l.end();
        l.backspace(false, 0.0);
        assert_eq!(l.text, "pen coding");
        l.set_cursor(2);
        l.insert("\n\tx", 0.0);
        assert_eq!(l.text, "pe  xn coding");
    }

    #[test]
    fn unicode_editing_respects_char_boundaries() {
        let mut l = CommandLine::default();
        l.insert("café ☕ ok", 0.0);
        l.move_left(false);
        l.move_left(false);
        l.move_left(false);
        l.backspace(false, 0.0);
        assert_eq!(l.text, "café  ok");
        l.set_cursor(4);
        assert_eq!(l.cursor, 3, "byte 4 is inside 'é' and snaps back");
        assert!(l.text.is_char_boundary(l.cursor));
    }

    #[test]
    fn history_walks_and_restores_the_draft() {
        let mut s = state();
        type_text(&mut s, "status report");
        press(&mut s, NamedKey::Enter, ModifiersState::empty());
        type_text(&mut s, "volume up");
        press(&mut s, NamedKey::Enter, ModifiersState::empty());
        assert_eq!(
            s.take_effects(),
            vec![
                Effect::Command(HudCommand::Directive("status report".into())),
                Effect::Command(HudCommand::Directive("volume up".into()))
            ]
        );
        assert_eq!(s.shock(), Some(0.0), "sending a directive fires the shockwave");
        type_text(&mut s, "half typed");
        press(&mut s, NamedKey::ArrowUp, ModifiersState::empty());
        assert_eq!(s.line.text, "volume up");
        press(&mut s, NamedKey::ArrowUp, ModifiersState::empty());
        assert_eq!(s.line.text, "status report");
        press(&mut s, NamedKey::ArrowUp, ModifiersState::empty());
        assert_eq!(s.line.text, "status report");
        press(&mut s, NamedKey::ArrowDown, ModifiersState::empty());
        press(&mut s, NamedKey::ArrowDown, ModifiersState::empty());
        assert_eq!(s.line.text, "half typed");
        // blank lines are never sent, duplicates are not re-recorded
        s.line.clear();
        type_text(&mut s, "   ");
        press(&mut s, NamedKey::Enter, ModifiersState::empty());
        assert!(s.take_effects().is_empty());
        s.line.clear();
        type_text(&mut s, "volume up");
        press(&mut s, NamedKey::Enter, ModifiersState::empty());
        assert_eq!(s.line.history, vec!["status report", "volume up"]);
    }

    #[test]
    fn escape_never_quits() {
        let mut s = state();
        type_text(&mut s, "abc");
        assert!(press(&mut s, NamedKey::Escape, ModifiersState::empty()));
        assert!(s.line.text.is_empty());
        assert!(press(&mut s, NamedKey::Escape, ModifiersState::empty()));
        assert!(!s.take_effects().contains(&Effect::Quit));
        assert!(press(&mut s, NamedKey::F11, ModifiersState::empty()));
        assert!(key(&mut s, &ch("q"), Some("\u{11}"), true, false, ModifiersState::CONTROL));
        assert_eq!(s.take_effects(), vec![Effect::ToggleFullscreen, Effect::Quit]);
    }

    #[test]
    fn escape_cancels_a_pending_card_first() {
        let mut s = state();
        s.apply(KratosEvent::Confirm { pending: Some(ConfirmView { id: "x1".into(), summary: "Delete".into(), reason: "files".into() }) });
        type_text(&mut s, "draft");
        press(&mut s, NamedKey::Escape, ModifiersState::empty());
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::Cancel(Some("x1".into())))]);
        assert_eq!(s.line.text, "draft", "the draft survives cancelling the card");
    }

    #[test]
    fn ctrl_enter_hold_and_release() {
        let mut s = state();
        s.apply(KratosEvent::Confirm {
            pending: Some(ConfirmView { id: "x2".into(), summary: "Shut down".into(), reason: "power".into() }),
        });
        type_text(&mut s, "keep me");
        assert!(press(&mut s, NamedKey::Enter, ModifiersState::CONTROL), "swallowed while the card arms");
        assert!(!s.confirm.as_ref().unwrap().hold_key, "a card cannot be held before it has been visible for ARM_SECS");
        key(&mut s, &Key::Named(NamedKey::Enter), None, false, false, ModifiersState::CONTROL);
        s.now += crate::hud::state::ARM_SECS + 0.05;
        assert!(press(&mut s, NamedKey::Enter, ModifiersState::CONTROL));
        assert!(s.confirm.as_ref().unwrap().hold_key);
        assert_eq!(s.line.text, "keep me", "Ctrl+Enter does not submit while a card is pending");
        key(&mut s, &Key::Named(NamedKey::Control), None, false, false, ModifiersState::empty());
        assert!(!s.confirm.as_ref().unwrap().hold_key);
        assert!(press(&mut s, NamedKey::Enter, ModifiersState::CONTROL));
        assert!(key(&mut s, &Key::Named(NamedKey::Enter), None, false, false, ModifiersState::CONTROL));
        assert!(!s.confirm.as_ref().unwrap().hold_key);
    }

    #[test]
    fn shortcuts_and_altgr_text() {
        let mut s = state();
        assert!(key(&mut s, &ch("m"), Some("\r"), true, false, ModifiersState::CONTROL));
        assert!(key(&mut s, &ch("v"), None, true, false, ModifiersState::CONTROL));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::VoiceToggle), Effect::Paste]);
        // AltGr+Q on a German layout = Ctrl+Alt with text "@"
        assert!(key(&mut s, &ch("@"), Some("@"), true, false, ModifiersState::CONTROL | ModifiersState::ALT));
        assert_eq!(s.line.text, "@");
        assert!(s.line.focused, "typing anywhere focuses the command bar");
        // copy falls back to the last reply
        s.line.clear();
        s.captions.kratos.text = "All systems nominal.".into();
        key(&mut s, &ch("c"), None, true, false, ModifiersState::CONTROL);
        assert_eq!(s.take_effects(), vec![Effect::Copy("All systems nominal.".into())]);
    }

    #[test]
    fn clicks_need_press_and_release_on_the_same_control() {
        let mut s = state();
        pointer_down(&mut s, Some(Hit::Brief));
        pointer_up(&mut s, Some(Hit::Mic));
        assert!(s.take_effects().is_empty());
        pointer_down(&mut s, Some(Hit::Speak));
        pointer_up(&mut s, Some(Hit::Speak));
        assert!(s.speak_replies);
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::SpeakReplies(true))]);
        pointer_down(&mut s, Some(Hit::Stop));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::HardStop)], "STOP fires on press");
        pointer_up(&mut s, Some(Hit::Stop));
        assert!(s.take_effects().is_empty());
        pointer_down(&mut s, None);
        assert!(s.line.focused, "clicking anywhere focuses the command bar");
    }

    #[test]
    fn mouse_hold_on_the_confirm_button() {
        let mut s = state();
        s.apply(KratosEvent::Confirm { pending: Some(ConfirmView { id: "x3".into(), summary: "Delete".into(), reason: "files".into() }) });
        pointer_down(&mut s, Some(Hit::ConfirmHold));
        assert!(!s.confirm.as_ref().unwrap().hold_mouse, "a click already in flight cannot arm a brand-new card");
        pointer_up(&mut s, None);
        s.now += crate::hud::state::ARM_SECS + 0.05;
        pointer_down(&mut s, Some(Hit::ConfirmHold));
        assert!(s.confirm.as_ref().unwrap().hold_mouse);
        pointer_up(&mut s, None);
        assert!(!s.confirm.as_ref().unwrap().hold_mouse, "releasing anywhere stops the hold");
    }

    #[test]
    fn hit_testing_prefers_the_topmost_region() {
        let none = [WingMap::default(); 2];
        let hits = vec![
            Region::screen(Hit::Feed, Rect::new(0.0, 0.0, 100.0, 100.0)),
            Region::screen(Hit::Toast(0), Rect::new(10.0, 10.0, 20.0, 20.0)),
        ];
        assert_eq!(hit_at(&hits, &none, 15.0, 15.0), Some(Hit::Toast(0)));
        assert_eq!(hit_at(&hits, &none, 50.0, 50.0), Some(Hit::Feed));
        assert_eq!(hit_at(&hits, &none, 500.0, 50.0), None);
        // glyph buttons are round: the corner of their box is not the button
        let round = vec![Region::round(Hit::Close, Rect::new(0.0, 0.0, 20.0, 20.0))];
        assert_eq!(hit_at(&round, &none, 10.0, 10.0), Some(Hit::Close));
        assert_eq!(hit_at(&round, &none, 1.0, 1.0), None);
        // the wheel scrolls whichever list is on screen: Activity, or the feed in full detail
        for full in [false, true] {
            let mut s = state();
            s.presence.appearance.apply(Change::FullDetail(full));
            for i in 0..10 {
                if full {
                    s.apply(KratosEvent::Feed {
                        entry: kratos_core::FeedEntry {
                            kind: kratos_core::FeedKind::Info,
                            title: i.to_string(),
                            detail: String::new(),
                            ok: None,
                            elapsed_ms: None,
                            at_unix_ms: 0,
                        },
                    });
                } else {
                    s.apply(KratosEvent::Activity {
                        item: kratos_core::presence::Activity {
                            at_unix_ms: 0,
                            sentence: format!("Opened file {i}"),
                            asked: String::new(),
                            outcome: kratos_core::presence::Outcome::Done,
                        },
                    });
                }
            }
            wheel(&mut s, Some(Hit::Feed), -4.0);
            assert_eq!(s.feed_scroll, 4.0, "full detail: {full}");
            wheel(&mut s, Some(Hit::Feed), 10.0);
            assert_eq!(s.feed_scroll, 0.0);
        }
    }

    #[test]
    fn wing_regions_hit_test_through_the_projection() {
        use crate::hud::frame::{wing_corners, wing_fx_matrix, Hinge, WingCamera};
        let cam = WingCamera { view_center: [800.0, 450.0], focal: 1125.0 };
        let rect = [1168.0, 135.0, 384.0, 612.0];
        let corners = wing_corners(rect, Hinge::Left, 0.33, 0.05, &cam);
        let map = WingMap { inv_h: wing_fx_matrix(corners), size: [480.0, 765.0] };
        let wings = [WingMap::default(), map];
        // a region covering the lower half of the right wing's texture
        let regions = vec![Region::wing(1, Hit::Feed, Rect::new(0.0, 382.5, 480.0, 382.5))];
        let mid_bottom = [(corners[2][0] + corners[3][0]) * 0.5, (corners[2][1] + corners[3][1]) * 0.5 - 20.0];
        assert_eq!(hit_at(&regions, &wings, mid_bottom[0], mid_bottom[1]), Some(Hit::Feed));
        let mid_top = [(corners[0][0] + corners[1][0]) * 0.5, (corners[0][1] + corners[1][1]) * 0.5 + 20.0];
        assert_eq!(hit_at(&regions, &wings, mid_top[0], mid_top[1]), None, "upper half is outside the region");
        assert_eq!(hit_at(&regions, &wings, 20.0, 450.0), None, "outside the wing entirely");
        // the projected corner maps back to the texture corner
        let back = map.to_wing(corners[2][0] - 0.01, corners[2][1] - 0.01).expect("inside");
        assert!((back[0] - 480.0).abs() < 1.0 && (back[1] - 765.0).abs() < 1.0, "{back:?}");
        assert_eq!(WingMap::default().to_wing(10.0, 10.0), None, "a hidden wing has no hits");
    }

    #[test]
    fn clicking_the_sealed_core_or_sending_a_directive_unlocks() {
        let mut s = state();
        s.configure(crate::hud::state::Prefs { lock_on_start: true, ..Default::default() });
        assert!(s.sealed);
        pointer_down(&mut s, Some(Hit::Core));
        assert!(!s.sealed, "a click on the core unlocks on press");
        s.lock();
        type_text(&mut s, "status");
        assert!(s.sealed, "typing alone keeps the vault sealed");
        press(&mut s, NamedKey::Enter, ModifiersState::empty());
        assert!(!s.sealed, "sending a directive unlocks");
    }

    #[test]
    fn window_control_glyphs_click_on_release() {
        let mut s = state();
        pointer_down(&mut s, Some(Hit::Close));
        assert!(s.take_effects().is_empty());
        pointer_up(&mut s, Some(Hit::Close));
        assert_eq!(s.take_effects(), vec![Effect::Close]);
        pointer_down(&mut s, Some(Hit::Minimize));
        pointer_up(&mut s, Some(Hit::Minimize));
        assert_eq!(s.take_effects(), vec![Effect::Minimize]);
    }

    #[test]
    fn escape_while_speaking_interrupts_the_voice() {
        let mut s = state();
        s.mode = AssistantMode::Speaking;
        assert!(press(&mut s, NamedKey::Escape, ModifiersState::empty()));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::VoiceInterrupt)]);
    }
}
