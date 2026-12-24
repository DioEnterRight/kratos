//! Did that click actually do anything? After every synthetic click, type,
//! key, hotkey, scroll or drag the engine re-observes and attaches evidence
//! to the outcome, in this order:
//!
//! 1. **UI Automation** — the foreground window switched or was retitled, or
//!    the target process fired focus / value / structure WinEvents.
//! 2. **Pixels** — a luma grid of the screen around the action point (or of
//!    the window that took the keys) changed.
//! 3. **OCR** — for typing into an app without UI Automation only: the typed
//!    text is on screen more often than before it was typed.
//!
//! When every available probe saw nothing, the result is *uncertain*: the
//! action ran, but nothing shows it worked. KRATOS then refuses to send the
//! very same input again until something has looked at the screen (a
//! capture, OCR or UI snapshot): repeating a side effect blind is how
//! "click Send" becomes two messages.

use crate::host::PlatformHooks;
use crate::uia::UiTarget;
use kratos_core::types::Action;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long the UI gets to react before the pixels are compared.
pub const SETTLE: Duration = Duration::from_millis(260);
/// Poll interval of the UIA counters while settling.
const POLL: Duration = Duration::from_millis(30);
/// A grid cell counts as changed when its mean luma moved this much.
pub const CELL_DELTA: u8 = 10;
/// How long an uncertain action stays blocked from a blind repeat.
pub const REPEAT_WINDOW: Duration = Duration::from_secs(90);

/// The evidence attached to an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence {
    /// Something visibly reacted.
    Observed { via: &'static str, detail: String },
    /// Every probe ran and nothing changed.
    Uncertain { detail: String },
    /// This backend cannot observe (no UIA, capture or OCR).
    Unavailable,
}

impl Evidence {
    pub fn to_json(&self) -> Value {
        match self {
            Evidence::Observed { via, detail } => json!({ "status": "observed", "via": via, "detail": detail }),
            Evidence::Uncertain { detail } => json!({ "status": "uncertain", "detail": detail }),
            Evidence::Unavailable => json!({ "status": "unavailable" }),
        }
    }

    /// The sentence appended to the outcome summary (empty when unavailable).
    pub fn sentence(&self) -> String {
        match self {
            Evidence::Observed { detail, .. } => format!(" Checked: {detail}."),
            Evidence::Uncertain { detail } => {
                format!(" Unverified: {detail}. I won't repeat it blind; look at the screen first (screen capture, OCR or UI snapshot).")
            }
            Evidence::Unavailable => String::new(),
        }
    }
}

/// Whether an action is input whose effect should be checked.
pub fn verifies(action: &Action) -> bool {
    matches!(
        action,
        Action::Click { .. }
            | Action::DoubleClick { .. }
            | Action::Type { .. }
            | Action::Key { .. }
            | Action::Hotkey { .. }
            | Action::Scroll { .. }
            | Action::Drag { .. }
    )
}

/// The screen rectangle (x, y, w, h) where the action should show.
fn region(action: &Action, window: Option<[i32; 4]>) -> Option<[i32; 4]> {
    let around = |x: i32, y: i32, r: i32| Some([x - r, y - r, 2 * r, 2 * r]);
    match action {
        Action::Click { x, y, .. } | Action::DoubleClick { x, y, .. } => around(*x, *y, 64),
        Action::Scroll { x, y, .. } if (*x, *y) != (0, 0) => around(*x, *y, 160),
        Action::Drag { to_x, to_y, .. } => around(*to_x, *to_y, 96),
        _ => window.filter(|r| r[2] > 0 && r[3] > 0),
    }
}

/// A luma grid of one rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub rect: [i32; 4],
    pub cells: Vec<u8>,
}

impl Grid {
    /// Cells whose mean luma moved by at least [`CELL_DELTA`].
    pub fn changed_cells(&self, other: &Grid) -> usize {
        if self.rect != other.rect || self.cells.len() != other.cells.len() {
            return self.cells.len().max(1);
        }
        self.cells.iter().zip(&other.cells).filter(|(a, b)| a.abs_diff(**b) >= CELL_DELTA).count()
    }
}

pub(crate) fn pixel_probe(hooks: &dyn PlatformHooks, rect: [i32; 4]) -> Option<Grid> {
    let v = hooks.system_control("pixel_probe", &json!({ "x": rect[0], "y": rect[1], "w": rect[2], "h": rect[3] })).ok()?;
    let rect = serde_json::from_value::<[i32; 4]>(v.get("rect")?.clone()).ok()?;
    let cells = serde_json::from_value::<Vec<u8>>(v.get("grid")?.clone()).ok()?;
    (!cells.is_empty()).then_some(Grid { rect, cells })
}

fn ui_target(hooks: &dyn PlatformHooks) -> Option<UiTarget> {
    hooks.ui_target().ok()
}

/// What the UI counters say changed between two readings.
pub fn ui_change(before: &UiTarget, after: &UiTarget) -> Option<String> {
    let (b, a) = (&before.events, &after.events);
    if a.foreground_hwnd != b.foreground_hwnd || after.window.hwnd != before.window.hwnd {
        let name = if after.window.title.is_empty() { after.window.process.clone() } else { after.window.title.clone() };
        return Some(format!("the foreground switched to \"{name}\""));
    }
    if after.window.title != before.window.title && !after.window.title.is_empty() {
        return Some(format!("the window title is now \"{}\"", after.window.title));
    }
    if a.hooked_pid == b.hooked_pid && a.hooked_pid != 0 {
        let app = if after.window.process.is_empty() { "the app".to_string() } else { after.window.process.clone() };
        if a.change_gen > b.change_gen {
            return Some(format!("{app} reported a focus, value or selection change"));
        }
        if a.structure_gen > b.structure_gen {
            return Some(format!("{app} changed what it shows"));
        }
    }
    None
}

/// Lower-case words of at least two characters, for comparing typed and read text.
fn words(text: &str) -> String {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 2).collect::<Vec<_>>().join(" ")
}

/// How often OCR text shows what was typed, in whole words (its last few
/// words, which are the ones still on screen after a long text scrolled).
fn ocr_count(typed: &str, ocr: &str) -> usize {
    let typed = words(typed);
    if typed.chars().count() < 3 {
        return 0;
    }
    let typed: Vec<&str> = typed.split(' ').collect();
    let tail = &typed[typed.len().saturating_sub(3)..];
    let ocr = words(ocr);
    let read: Vec<&str> = ocr.split(' ').collect();
    read.windows(tail.len()).filter(|w| *w == tail).count()
}

/// Whether OCR text shows what was typed.
pub fn ocr_shows(typed: &str, ocr: &str) -> bool {
    ocr_count(typed, ocr) > 0
}

fn ocr_text(hooks: &dyn PlatformHooks) -> Option<String> {
    let v = hooks.ocr_screen().ok()?;
    Some(v.get("text").and_then(Value::as_str).unwrap_or("").to_string())
}

/// State taken right before the input.
pub struct Before {
    ui: Option<UiTarget>,
    grid: Option<Grid>,
    /// How often the text to type was already readable. Read only for an app
    /// without UI Automation: reading the whole screen before every word
    /// typed would cost more than it proves.
    readable: Option<usize>,
}

/// Read the counters and the pixels of the region the action will touch.
pub fn before(hooks: &dyn PlatformHooks, action: &Action) -> Before {
    let ui = ui_target(hooks);
    let window = ui
        .as_ref()
        .map(|t| t.window.rect)
        .filter(|r| r[2] > 0 && r[3] > 0)
        .or_else(|| hooks.active_window().ok().flatten().map(|w| [w.rect.x, w.rect.y, w.rect.width as i32, w.rect.height as i32]));
    let grid = region(action, window).and_then(|r| pixel_probe(hooks, r));
    let readable = match action {
        Action::Type { text } if ui.is_none() && grid.is_some() => ocr_text(hooks).map(|seen| ocr_count(text, &seen)),
        _ => None,
    };
    Before { ui, grid, readable }
}

/// Look again after the input and say what changed. A backend that can
/// neither read UI counters nor pixels is not asked anything (and nothing
/// waits): OCR alone is only the last link of the chain, not a probe.
pub fn after(hooks: &dyn PlatformHooks, action: &Action, before: &Before) -> Evidence {
    if before.ui.is_none() && before.grid.is_none() {
        return Evidence::Unavailable;
    }
    let started = Instant::now();
    let mut probed = false;
    if let Some(b) = &before.ui {
        probed = true;
        loop {
            if let Some(change) = ui_target(hooks).and_then(|a| ui_change(b, &a)) {
                return Evidence::Observed { via: "uia", detail: change };
            }
            if started.elapsed() >= SETTLE {
                break;
            }
            std::thread::sleep(POLL);
        }
    } else {
        std::thread::sleep(SETTLE);
    }
    if let Some(b) = &before.grid {
        if let Some(a) = pixel_probe(hooks, b.rect) {
            probed = true;
            let changed = a.changed_cells(b);
            if changed > 0 {
                let detail = format!("the screen changed around the target ({changed} of {} areas)", a.cells.len());
                return Evidence::Observed { via: "pixels", detail };
            }
        }
    }
    if let Action::Type { text } = action {
        if let Some(seen) = ocr_text(hooks) {
            probed = true;
            let now = ocr_count(text, &seen);
            match before.readable {
                Some(already) if now > already => {
                    return Evidence::Observed { via: "ocr", detail: "the typed text is readable on screen".into() };
                }
                // no reading from before: it may have been there all along
                None if now > 0 => {
                    let detail = "nothing reacted, and the text on screen may have been there before".into();
                    return Evidence::Uncertain { detail };
                }
                _ => {}
            }
        }
    }
    if probed {
        Evidence::Uncertain { detail: "no visible change after it".into() }
    } else {
        Evidence::Unavailable
    }
}

/// The last input whose effect could not be seen, kept until the screen is
/// observed again.
#[derive(Default)]
pub struct EffectState {
    uncertain: Mutex<Option<(String, Instant)>>,
}

fn signature(action: &Action, target: Option<&str>) -> String {
    format!("{}|{}", serde_json::to_string(action).unwrap_or_default(), target.unwrap_or(""))
}

impl EffectState {
    /// Refuse a blind repeat of the input that showed no effect.
    pub fn check_repeat(&self, action: &Action, target: Option<&str>) -> kratos_core::Result<()> {
        let sig = signature(action, target);
        let guard = self.uncertain.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((last, at)) = guard.as_ref() {
            if *last == sig && at.elapsed() < REPEAT_WINDOW {
                return Err(kratos_core::KratosError::Denied(format!(
                    "I already sent exactly that ({}) and saw no effect; I won't repeat it blind. Look at the screen first \
                     (screen_processor capture/ocr or desktop_control ui_snapshot), then act on what is there",
                    action.summary()
                )));
            }
        }
        Ok(())
    }

    /// Remember the outcome of one checked input.
    pub fn record(&self, action: &Action, target: Option<&str>, evidence: &Evidence) {
        let mut guard = self.uncertain.lock().unwrap_or_else(|p| p.into_inner());
        *guard = match evidence {
            Evidence::Uncertain { .. } => Some((signature(action, target), Instant::now())),
            _ => None,
        };
    }

    /// Something looked at the screen: a repeat is a decision now, not a reflex.
    pub fn observed(&self) {
        *self.uncertain.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::{UiEvents, UiWindow};
    use kratos_core::types::Button;
    use kratos_core::KratosError;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// Hooks whose UI counters, pixels and OCR text the test scripts.
    #[derive(Default)]
    struct Scripted {
        ui: bool,
        change_after_act: AtomicU64,
        pixel_shift: AtomicUsize,
        probes: AtomicUsize,
        ocr: Mutex<Option<String>>,
        /// What OCR reads until something was done.
        ocr_before: Mutex<Option<String>>,
        acted: AtomicUsize,
    }

    impl PlatformHooks for Scripted {
        fn system_control(&self, op: &str, arg: &Value) -> kratos_core::Result<Value> {
            match op {
                "ui_target" if self.ui => {
                    let change = if self.acted.load(Ordering::SeqCst) > 0 { self.change_after_act.load(Ordering::SeqCst) } else { 0 };
                    let t = UiTarget {
                        window: UiWindow {
                            hwnd: 5,
                            pid: 7,
                            process: "notepad.exe".into(),
                            title: "notes".into(),
                            rect: [0, 0, 800, 600],
                            ..Default::default()
                        },
                        events: UiEvents {
                            hooked_pid: 7,
                            change_gen: 10 + change,
                            structure_gen: 3,
                            foreground_gen: 1,
                            foreground_hwnd: 5,
                        },
                    };
                    Ok(serde_json::to_value(t).unwrap())
                }
                "pixel_probe" => {
                    let n = self.probes.fetch_add(1, Ordering::SeqCst);
                    let mut grid = vec![200u8; 256];
                    if n > 0 {
                        for cell in grid.iter_mut().take(self.pixel_shift.load(Ordering::SeqCst)) {
                            *cell = 40;
                        }
                    }
                    Ok(json!({ "rect": [arg["x"], arg["y"], arg["w"], arg["h"]], "grid": grid }))
                }
                "ocr" if self.acted.load(Ordering::SeqCst) == 0 && self.ocr_before.lock().unwrap().is_some() => {
                    Ok(json!({ "text": self.ocr_before.lock().unwrap().clone() }))
                }
                "ocr" => match self.ocr.lock().unwrap().clone() {
                    Some(text) => Ok(json!({ "text": text })),
                    None => Err(KratosError::NotConfigured("no ocr".into())),
                },
                "list_windows" => Ok(json!([
                    { "title": "notes", "app": "notepad.exe", "focused": true, "rect": { "x": 0, "y": 0, "width": 800, "height": 600 } }
                ])),
                _ => Err(KratosError::NotConfigured(format!("no {op}"))),
            }
        }
    }

    fn click() -> Action {
        Action::Click { x: 300, y: 200, button: Button::Left }
    }

    fn run(h: &Scripted, action: &Action) -> Evidence {
        let b = before(h, action);
        h.acted.fetch_add(1, Ordering::SeqCst);
        after(h, action, &b)
    }

    #[test]
    fn a_ui_event_is_the_first_proof() {
        let h = Scripted { ui: true, ..Default::default() };
        h.change_after_act.store(1, Ordering::SeqCst);
        let started = Instant::now();
        let ev = run(&h, &click());
        assert!(matches!(&ev, Evidence::Observed { via: "uia", detail } if detail.contains("notepad.exe")), "{ev:?}");
        assert!(started.elapsed() < SETTLE, "a UIA change answers without waiting the settle time out");
    }

    #[test]
    fn pixels_prove_what_uia_did_not_see() {
        let h = Scripted { ui: true, ..Default::default() };
        h.pixel_shift.store(3, Ordering::SeqCst);
        let ev = run(&h, &click());
        assert!(matches!(&ev, Evidence::Observed { via: "pixels", detail } if detail.contains("3 of 256")), "{ev:?}");
    }

    #[test]
    fn ocr_proves_typing_when_nothing_else_does() {
        let h = Scripted::default();
        *h.ocr_before.lock().unwrap() = Some("To: Pepper  Subject:".into());
        *h.ocr.lock().unwrap() = Some("To: Pepper  Subject: Dinner at eight tonight?".into());
        let ev = run(&h, &Action::Type { text: "dinner at eight tonight?".into() });
        assert!(matches!(ev, Evidence::Observed { via: "ocr", .. }), "{ev:?}");
    }

    #[test]
    fn text_that_was_already_on_screen_proves_nothing() {
        let typed = Action::Type { text: "dinner at eight tonight?".into() };
        for ui in [true, false] {
            let h = Scripted { ui, ..Default::default() };
            *h.ocr.lock().unwrap() = Some("Pepper: dinner at eight tonight?".into());
            let ev = run(&h, &typed);
            assert!(matches!(ev, Evidence::Uncertain { .. }), "ui {ui}: {ev:?}");
        }
    }

    #[test]
    fn nothing_changed_is_uncertain_and_blocks_a_blind_repeat() {
        let h = Scripted { ui: true, ..Default::default() };
        let ev = run(&h, &click());
        assert!(matches!(ev, Evidence::Uncertain { .. }), "{ev:?}");
        assert!(ev.sentence().contains("won't repeat it blind"));
        let state = EffectState::default();
        state.record(&click(), Some("Send"), &ev);
        let err = state.check_repeat(&click(), Some("Send")).unwrap_err();
        assert!(err.to_string().contains("saw no effect"), "{err}");
        assert!(state.check_repeat(&click(), Some("Cancel")).is_ok(), "a different target is a different action");
        assert!(state.check_repeat(&Action::Click { x: 301, y: 200, button: Button::Left }, Some("Send")).is_ok());
        state.observed();
        assert!(state.check_repeat(&click(), Some("Send")).is_ok(), "after a look the repeat is allowed");
        state.record(&click(), Some("Send"), &ev);
        state.record(&click(), Some("Send"), &Evidence::Observed { via: "uia", detail: "x".into() });
        assert!(state.check_repeat(&click(), Some("Send")).is_ok(), "a seen effect clears the block");
    }

    #[test]
    fn a_backend_that_cannot_look_claims_nothing() {
        struct Blind;
        impl PlatformHooks for Blind {
            fn system_control(&self, op: &str, _arg: &Value) -> kratos_core::Result<Value> {
                Err(KratosError::NotConfigured(format!("no {op}")))
            }
        }
        let b = before(&Blind, &click());
        assert_eq!(after(&Blind, &click(), &b), Evidence::Unavailable);
        assert_eq!(Evidence::Unavailable.sentence(), "");
        assert!(!verifies(&Action::Move { x: 1, y: 1 }) && verifies(&click()));
    }

    #[test]
    fn ocr_matching_uses_the_last_words_and_ignores_case_and_punctuation() {
        assert!(ocr_shows("Hello, World!", "hello world"));
        assert!(ocr_shows("a long message whose start scrolled away and the end shows", "...the end shows"));
        assert!(!ocr_shows("ok", "ok"), "too short to prove anything");
        assert!(!ocr_shows("send the report", "nothing here"));
        assert!(!ocr_shows("port", "contact support"), "part of a longer word is not the word");
    }

    #[test]
    fn grids_compare_cell_by_cell() {
        let a = Grid { rect: [0, 0, 10, 10], cells: vec![100; 4] };
        let mut b = a.clone();
        b.cells[2] = 100 + CELL_DELTA - 1;
        assert_eq!(a.changed_cells(&b), 0, "noise below the threshold is ignored");
        b.cells[2] = 100 + CELL_DELTA;
        assert_eq!(a.changed_cells(&b), 1);
        let moved = Grid { rect: [1, 0, 10, 10], cells: vec![100; 4] };
        assert!(a.changed_cells(&moved) > 0, "a different rectangle is never 'unchanged'");
    }
}
