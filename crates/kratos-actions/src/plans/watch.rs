//! `watch_until`: cheap, model-free observation of the desktop.
//!
//! A watch reads, in this order, the target window's UI Automation text (one
//! cached walk), local OCR of the screen when UIA has nothing (only while the
//! watched window is in front, so another window's text never counts), a
//! 16×16 luma grid of a screen rectangle (`pixel_probe`) or the window list.
//! The baseline taken when the watch starts lives in [`WatchState`], which is
//! stored with the step, so a restart keeps comparing against the original
//! screen and an answer that arrived while KRATOS was closed still counts.
//!
//! Polls back off by half again per quiet check (up to the step's
//! `max_interval_secs`) and snap back to the base interval as soon as the
//! watched text or pixels move.

use super::Condition;
use crate::effect::{pixel_probe, Grid};
use crate::host::PlatformHooks;
use crate::uia::SnapshotRequest;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Elements read from one UI walk of a watched window.
const MAX_WALK: usize = 4000;

/// What a watch keeps between polls (and across restarts).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WatchState {
    /// When the watch started (unix ms).
    pub armed_ms: i64,
    /// Next poll (unix ms).
    pub next_ms: i64,
    pub interval_ms: i64,
    pub checks: u32,
    /// The watched window, once found (UI Automation handle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hwnd: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_hash: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hash: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_rect: Option<[i32; 4]>,
    /// The last thing a poll saw (for `plan_status`).
    #[serde(default)]
    pub note: String,
}

impl WatchState {
    pub fn from_json(v: &Value) -> Self {
        serde_json::from_value(v.clone()).unwrap_or_default()
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Text seen on screen and how it was read.
struct Seen {
    text: String,
    via: &'static str,
}

/// FNV-1a: a hash that stays the same across builds (stored baselines).
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn norm(text: &str) -> String {
    text.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn occurrences(hay: &str, needle: &str) -> usize {
    let needle = norm(needle);
    if needle.is_empty() {
        return 0;
    }
    norm(hay).matches(&needle).count()
}

fn title_matches(title: &str, process: &str, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    !f.is_empty() && (title.to_lowercase().contains(&f) || process.to_lowercase().contains(&f))
}

fn tree_text(tree: &crate::uia::RawTree) -> String {
    let mut out = vec![tree.window.title.clone()];
    for el in &tree.elements {
        if !el.name.trim().is_empty() {
            out.push(el.name.trim().to_string());
        }
        if let Some(v) = el.value.as_deref().filter(|v| !v.trim().is_empty() && !el.password) {
            out.push(v.trim().to_string());
        }
    }
    out.join("\n")
}

/// Read the watched window's text: UI Automation first, OCR as fallback.
fn read_text(hooks: &dyn PlatformHooks, window: Option<&str>, hwnd: &mut Option<i64>) -> Option<Seen> {
    if let Some(h) = *hwnd {
        match hooks.ui_snapshot(&SnapshotRequest { hwnd: Some(h), max_raw: MAX_WALK }) {
            // The handle outlives its page (a browser tab switch, a handle reused after a restart).
            Ok(tree) if window.is_none_or(|w| title_matches(&tree.window.title, &tree.window.process, w)) => {
                return Some(Seen { text: tree_text(&tree), via: "uia" });
            }
            // It shows something else now: kept for when the watched page is back, never read.
            Ok(_) => {}
            // closed or replaced: find it again below
            Err(_) => *hwnd = None,
        }
    }
    if let Ok(target) = hooks.ui_target() {
        let wanted = window.is_none_or(|w| title_matches(&target.window.title, &target.window.process, w));
        if wanted && target.window.hwnd != 0 {
            if let Ok(tree) = hooks.ui_snapshot(&SnapshotRequest { hwnd: Some(target.window.hwnd), max_raw: MAX_WALK }) {
                if window.is_some() {
                    *hwnd = Some(target.window.hwnd);
                }
                return Some(Seen { text: tree_text(&tree), via: "uia" });
            }
        }
    }
    // OCR reads the whole screen: only trust it while the watched window is in front.
    let in_front = match window {
        None => true,
        Some(w) => hooks.active_window().ok().flatten().is_some_and(|a| title_matches(&a.title, &a.app, w)),
    };
    if !in_front {
        return None;
    }
    let v = hooks.ocr_screen().ok()?;
    Some(Seen { text: v.get("text").and_then(Value::as_str).unwrap_or("").to_string(), via: "ocr" })
}

fn window_exists(hooks: &dyn PlatformHooks, contains: &str) -> Option<String> {
    let windows = hooks.list_windows().ok()?;
    windows.into_iter().find(|w| title_matches(&w.title, "", contains)).map(|w| w.title)
}

fn grid_of(hooks: &dyn PlatformHooks, rect: [i32; 4]) -> Option<Grid> {
    pixel_probe(hooks, rect)
}

/// Start a watch: record the baseline the condition compares against.
pub fn arm(hooks: &dyn PlatformHooks, cond: &Condition, interval_secs: u64, now_ms: i64) -> WatchState {
    let interval_ms = (interval_secs.max(1) * 1000) as i64;
    let mut st = WatchState { armed_ms: now_ms, next_ms: now_ms + interval_ms, interval_ms, ..WatchState::default() };
    match cond {
        Condition::TextAppears { text, window, .. } | Condition::TextGone { text, window } => {
            let seen = read_text(hooks, window.as_deref(), &mut st.hwnd);
            // A window that is not readable yet has shown the text zero times.
            st.baseline_count = Some(seen.as_ref().map(|s| occurrences(&s.text, text)).unwrap_or(0));
            st.last_hash = seen.as_ref().map(|s| fnv(&norm(&s.text)));
            st.note = match &seen {
                Some(s) => format!("started; {} on screen (via {})", st.baseline_count.unwrap_or(0), s.via),
                None => "started; the window is not readable yet".into(),
            };
        }
        Condition::TextChanges { window } => {
            let seen = read_text(hooks, window.as_deref(), &mut st.hwnd);
            st.baseline_hash = seen.as_ref().map(|s| fnv(&norm(&s.text)));
            st.last_hash = st.baseline_hash;
            st.note = if seen.is_some() { "started; baseline taken".into() } else { "started; the window is not readable yet".into() };
        }
        Condition::RegionChanged { x, y, w, h, .. } => {
            if let Some(g) = grid_of(hooks, [*x, *y, *w, *h]) {
                st.grid_rect = Some(g.rect);
                st.grid = Some(g.cells);
                st.note = "started; pixel baseline taken".into();
            } else {
                st.note = "started; the screen cannot be probed yet".into();
            }
        }
        Condition::WindowTitle { .. } | Condition::Wait { .. } => st.note = "started".into(),
    }
    st
}

/// One poll. `Some(evidence)` once the condition holds. Updates the state
/// (baseline taken late, the note) but not the schedule: see [`reschedule`].
/// Returns whether anything moved since the last poll as the second value.
pub fn check(hooks: &dyn PlatformHooks, cond: &Condition, st: &mut WatchState, now_ms: i64) -> (Option<String>, bool) {
    st.checks += 1;
    match cond {
        Condition::TextAppears { text, window, new_only } => {
            let Some(seen) = read_text(hooks, window.as_deref(), &mut st.hwnd) else {
                st.note = "the window is not readable right now".into();
                return (None, false);
            };
            let moved = st.last_hash.replace(fnv(&norm(&seen.text))) != Some(fnv(&norm(&seen.text)));
            let count = occurrences(&seen.text, text);
            let base = if *new_only { st.baseline_count.unwrap_or(0) } else { 0 };
            if count > base {
                return (Some(format!("\"{text}\" appeared (read via {})", seen.via)), true);
            }
            // Scrolled away: a later reappearance is new again.
            if *new_only {
                st.baseline_count = Some(base.min(count));
            }
            st.note = format!("\"{text}\" not there yet (check {}, via {})", st.checks, seen.via);
            (None, moved)
        }
        Condition::TextGone { text, window } => {
            let Some(seen) = read_text(hooks, window.as_deref(), &mut st.hwnd) else {
                st.note = "the window is not readable right now".into();
                return (None, false);
            };
            let moved = st.last_hash.replace(fnv(&norm(&seen.text))) != Some(fnv(&norm(&seen.text)));
            if occurrences(&seen.text, text) == 0 {
                return (Some(format!("\"{text}\" is no longer shown (read via {})", seen.via)), true);
            }
            st.note = format!("\"{text}\" still shown (check {})", st.checks);
            (None, moved)
        }
        Condition::TextChanges { window } => {
            let Some(seen) = read_text(hooks, window.as_deref(), &mut st.hwnd) else {
                st.note = "the window is not readable right now".into();
                return (None, false);
            };
            let hash = fnv(&norm(&seen.text));
            let Some(base) = st.baseline_hash else {
                st.baseline_hash = Some(hash);
                st.last_hash = Some(hash);
                st.note = "baseline taken".into();
                return (None, false);
            };
            if hash != base {
                return (Some(format!("the text changed (read via {})", seen.via)), true);
            }
            st.note = format!("no change yet (check {})", st.checks);
            (None, false)
        }
        Condition::RegionChanged { x, y, w, h, min_cells } => {
            let Some(now) = grid_of(hooks, [*x, *y, *w, *h]) else {
                st.note = "the screen cannot be probed right now".into();
                return (None, false);
            };
            let (Some(cells), Some(rect)) = (st.grid.clone(), st.grid_rect) else {
                st.grid_rect = Some(now.rect);
                st.grid = Some(now.cells);
                st.note = "pixel baseline taken".into();
                return (None, false);
            };
            let changed = Grid { rect, cells }.changed_cells(&now);
            if changed >= *min_cells {
                return (Some(format!("the screen changed in {changed} of {} areas", now.cells.len())), true);
            }
            st.note = format!("{changed} area(s) moved, waiting for {min_cells} (check {})", st.checks);
            (None, changed > 0)
        }
        Condition::WindowTitle { contains } => match window_exists(hooks, contains) {
            Some(title) => (Some(format!("the window \"{title}\" is open")), true),
            None => {
                st.note = format!("no window titled \"{contains}\" yet (check {})", st.checks);
                (None, false)
            }
        },
        Condition::Wait { secs } => {
            let waited = now_ms - st.armed_ms;
            if waited >= (*secs as i64) * 1000 {
                return (Some(format!("{} passed", super::human_secs(*secs))), true);
            }
            st.note = format!("{} s left", ((*secs as i64) * 1000 - waited) / 1000);
            (None, false)
        }
    }
}

/// Plan the next poll: back to the base interval after movement, otherwise
/// half again as long, capped at `max_secs`.
pub fn reschedule(st: &mut WatchState, moved: bool, base_secs: u64, max_secs: u64, now_ms: i64) {
    let base = (base_secs.max(1) * 1000) as i64;
    let max = (max_secs.max(base_secs).max(1) * 1000) as i64;
    st.interval_ms = if moved { base } else { (st.interval_ms.max(base) * 3 / 2).min(max) };
    st.next_ms = now_ms + st.interval_ms;
}

/// A one-shot look (re-checking an uncertain step): `Some(true)` when the
/// condition's state is visible now, `Some(false)` when it is not, `None`
/// when this condition cannot be judged from a single look or nothing is
/// readable.
pub fn holds_now(hooks: &dyn PlatformHooks, cond: &Condition) -> Option<bool> {
    let mut hwnd = None;
    match cond {
        Condition::TextAppears { text, window, .. } => {
            read_text(hooks, window.as_deref(), &mut hwnd).map(|s| occurrences(&s.text, text) > 0)
        }
        Condition::TextGone { text, window } => read_text(hooks, window.as_deref(), &mut hwnd).map(|s| occurrences(&s.text, text) == 0),
        Condition::WindowTitle { contains } => hooks.list_windows().ok().map(|_| window_exists(hooks, contains).is_some()),
        Condition::TextChanges { .. } | Condition::RegionChanged { .. } | Condition::Wait { .. } => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::uia::{RawElement, RawTree, UiEvents, UiTarget, UiWindow};
    use kratos_core::{KratosError, Rect, Result, WindowInfo};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// A desktop whose chat window text, OCR text, pixels and windows the test scripts.
    #[derive(Default)]
    pub(crate) struct Desk {
        pub uia: Mutex<Option<String>>,
        pub ocr: Mutex<Option<String>>,
        pub title: Mutex<String>,
        pub shade: Mutex<u8>,
        pub shaded_cells: AtomicUsize,
        pub snapshots: AtomicUsize,
        pub clipboard: Mutex<Vec<String>>,
        pub said: Mutex<Vec<String>>,
        pub shells: Mutex<Vec<String>>,
    }

    impl Desk {
        pub fn chat(text: &str) -> Self {
            let d = Desk::default();
            *d.uia.lock().unwrap() = Some(text.to_string());
            *d.title.lock().unwrap() = "WhatsApp - Google Chrome".into();
            d
        }

        pub fn set_chat(&self, text: &str) {
            *self.uia.lock().unwrap() = Some(text.to_string());
        }
    }

    impl PlatformHooks for Desk {
        fn run_shell_timeout(&self, command: &str, _cwd: Option<&str>, _timeout: std::time::Duration) -> Result<String> {
            self.shells.lock().unwrap().push(command.to_string());
            Ok(format!("ran {command}"))
        }

        fn speak(&self, text: &str) -> Result<String> {
            self.said.lock().unwrap().push(text.to_string());
            Ok("spoken".into())
        }

        fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
            let title = self.title.lock().unwrap().clone();
            match op {
                "ui_target" if self.uia.lock().unwrap().is_some() => Ok(serde_json::to_value(UiTarget {
                    window: UiWindow {
                        hwnd: 77,
                        pid: 9,
                        process: "chrome.exe".into(),
                        title,
                        rect: [0, 0, 800, 600],
                        ..Default::default()
                    },
                    events: UiEvents::default(),
                })?),
                "ui_snapshot" => {
                    let text = self.uia.lock().unwrap().clone().ok_or_else(|| KratosError::NotConfigured("no uia".into()))?;
                    self.snapshots.fetch_add(1, Ordering::SeqCst);
                    let elements = text
                        .lines()
                        .enumerate()
                        .map(|(i, l)| RawElement { index: i as u32, role: "text".into(), name: l.into(), ..Default::default() })
                        .collect();
                    Ok(serde_json::to_value(RawTree {
                        seq: 1,
                        window: UiWindow { hwnd: 77, title, ..Default::default() },
                        elements,
                        ..Default::default()
                    })?)
                }
                "ocr" => match self.ocr.lock().unwrap().clone() {
                    Some(t) => Ok(json!({ "text": t })),
                    None => Err(KratosError::NotConfigured("no ocr".into())),
                },
                "list_windows" => Ok(serde_json::to_value(vec![WindowInfo {
                    title,
                    app: "chrome.exe".into(),
                    rect: Rect { x: 0, y: 0, width: 800, height: 600 },
                    focused: true,
                }])?),
                "pixel_probe" => {
                    let shade = *self.shade.lock().unwrap();
                    let n = self.shaded_cells.load(Ordering::SeqCst);
                    let grid: Vec<u8> = (0..256).map(|i| if i < n { shade } else { 200 }).collect();
                    Ok(json!({ "rect": [arg["x"], arg["y"], arg["w"], arg["h"]], "grid": grid }))
                }
                "clipboard" => {
                    if arg["op"] == "set" {
                        self.clipboard.lock().unwrap().push(arg["text"].as_str().unwrap_or("").to_string());
                    }
                    Ok(json!({ "summary": "clipboard set" }))
                }
                "speak" => self.speak(arg["text"].as_str().unwrap_or("")).map(|s| json!({ "summary": s })),
                _ => Err(KratosError::NotConfigured(format!("no {op}"))),
            }
        }
    }

    fn appears(text: &str) -> Condition {
        Condition::TextAppears { text: text.into(), window: Some("whatsapp".into()), new_only: true }
    }

    #[test]
    fn new_text_must_appear_after_the_watch_started() {
        let d = Desk::chat("Pepper: are you coming?\nMe: on my way");
        let cond = appears("on my way");
        let mut st = arm(&d, &cond, 5, 0);
        assert_eq!(st.baseline_count, Some(1));
        assert_eq!(st.hwnd, Some(77), "the matching window is remembered");
        assert_eq!(check(&d, &cond, &mut st, 5_000).0, None, "the old line does not count");
        d.set_chat("Pepper: are you coming?\nMe: on my way\nPepper: great, on my way too? no, ON MY WAY");
        let (met, moved) = check(&d, &cond, &mut st, 10_000);
        assert!(met.unwrap().contains("via uia") && moved);
        // a state that went through JSON (a restart) keeps comparing to the original baseline
        let mut restored = WatchState::from_json(&arm(&Desk::chat("Me: on my way"), &cond, 5, 0).to_json());
        assert_eq!(restored.baseline_count, Some(1));
        assert!(check(&d, &cond, &mut restored, 1).0.is_some());
    }

    #[test]
    fn another_tab_in_the_watched_window_is_not_an_answer() {
        let d = Desk::chat("Pepper: ok");
        let gone = Condition::TextGone { text: "Pepper".into(), window: Some("whatsapp".into()) };
        let changes = Condition::TextChanges { window: Some("whatsapp".into()) };
        let conds = [appears("ok"), gone, changes];
        let mut states: Vec<WatchState> = conds.iter().map(|c| arm(&d, c, 5, 0)).collect();
        *d.title.lock().unwrap() = "Cats - YouTube - Google Chrome".into();
        d.set_chat("funny cats");
        for (c, st) in conds.iter().zip(&mut states) {
            assert_eq!(check(&d, c, st, 1), (None, false), "{c:?}");
            assert!(st.note.contains("not readable"), "{}", st.note);
        }
        // the chat is back, unchanged: nobody answered
        *d.title.lock().unwrap() = "WhatsApp - Google Chrome".into();
        d.set_chat("Pepper: ok");
        for (c, st) in conds.iter().zip(&mut states) {
            assert_eq!(check(&d, c, st, 2).0, None, "{c:?}");
        }
        d.set_chat("Pepper: ok\nPepper: ok, coming");
        assert!(check(&d, &conds[0], &mut states[0], 3).0.is_some());
    }

    #[test]
    fn ocr_is_only_trusted_while_the_watched_window_is_in_front() {
        let d = Desk::default();
        *d.ocr.lock().unwrap() = Some("Pepper: yes!".into());
        *d.title.lock().unwrap() = "Inbox - Outlook".into();
        let cond = Condition::TextAppears { text: "yes".into(), window: Some("WhatsApp".into()), new_only: false };
        let mut st = arm(&d, &cond, 5, 0);
        assert_eq!(check(&d, &cond, &mut st, 1).0, None, "another window's text never counts");
        *d.title.lock().unwrap() = "WhatsApp - Google Chrome".into();
        assert!(check(&d, &cond, &mut st, 2).0.unwrap().contains("via ocr"));
        assert_eq!(holds_now(&d, &cond), Some(true));
    }

    #[test]
    fn text_changes_gone_window_and_wait_conditions() {
        let d = Desk::chat("Me: ping");
        let changes = Condition::TextChanges { window: Some("WhatsApp".into()) };
        let mut st = arm(&d, &changes, 5, 0);
        assert_eq!(check(&d, &changes, &mut st, 1).0, None);
        d.set_chat("Me: ping\nPepper: pong");
        assert!(check(&d, &changes, &mut st, 2).0.is_some());

        let gone = Condition::TextGone { text: "typing…".into(), window: None };
        d.set_chat("Pepper is typing…");
        let mut st = arm(&d, &gone, 5, 0);
        assert_eq!(check(&d, &gone, &mut st, 1).0, None);
        d.set_chat("Pepper: done");
        assert!(check(&d, &gone, &mut st, 2).0.is_some());

        let title = Condition::WindowTitle { contains: "whatsapp".into() };
        assert!(check(&d, &title, &mut arm(&d, &title, 5, 0), 1).0.is_some());
        assert_eq!(holds_now(&d, &Condition::WindowTitle { contains: "slack".into() }), Some(false));

        let wait = Condition::Wait { secs: 10 };
        let mut st = arm(&d, &wait, 5, 1_000);
        assert_eq!(check(&d, &wait, &mut st, 10_999).0, None);
        assert!(check(&d, &wait, &mut st, 11_000).0.is_some());
        assert_eq!(holds_now(&d, &wait), None, "time cannot be judged from one look");
    }

    #[test]
    fn region_changes_need_enough_cells() {
        let d = Desk::default();
        let cond = Condition::RegionChanged { x: 10, y: 20, w: 300, h: 100, min_cells: 3 };
        let mut st = arm(&d, &cond, 5, 0);
        assert_eq!(st.grid.as_ref().map(Vec::len), Some(256));
        *d.shade.lock().unwrap() = 40;
        d.shaded_cells.store(2, Ordering::SeqCst);
        let (met, moved) = check(&d, &cond, &mut st, 1);
        assert!(met.is_none() && moved, "movement below the threshold resets the backoff but does not satisfy");
        d.shaded_cells.store(5, Ordering::SeqCst);
        assert!(check(&d, &cond, &mut st, 2).0.unwrap().contains("5 of 256"));
    }

    #[test]
    fn polling_backs_off_while_quiet_and_snaps_back_on_movement() {
        let mut st = WatchState { interval_ms: 5_000, ..Default::default() };
        reschedule(&mut st, false, 5, 60, 0);
        assert_eq!((st.interval_ms, st.next_ms), (7_500, 7_500));
        for _ in 0..20 {
            reschedule(&mut st, false, 5, 60, 0);
        }
        assert_eq!(st.interval_ms, 60_000, "capped");
        reschedule(&mut st, true, 5, 60, 100);
        assert_eq!((st.interval_ms, st.next_ms), (5_000, 5_100));
    }

    #[test]
    fn a_blind_backend_never_satisfies_a_text_watch() {
        let d = Desk::default();
        let cond = appears("hello");
        let mut st = arm(&d, &cond, 5, 0);
        assert!(st.note.contains("not readable"));
        assert_eq!(check(&d, &cond, &mut st, 1), (None, false));
        assert_eq!(holds_now(&d, &cond), None);
    }
}
