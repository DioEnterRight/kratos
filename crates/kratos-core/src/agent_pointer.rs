//! The KRATOS ghost cursor's contract between the action engine and the HUD.
//!
//! Before KRATOS injects any pointer or keyboard input it emits
//! [`crate::KratosEvent::AgentPointer`] with a sequence number, the target in
//! physical virtual-desktop pixels, what is about to happen and a caveman
//! label ("click Search", "type 'chrome'"). The HUD's ghost-cursor overlay
//! glides there and reports arrival on the process-wide [`ArrivalBoard`]; the
//! engine waits for that report (at most [`LEAD_MAX`]) so the ghost visibly
//! leads the real input. With no overlay registered nothing waits.
//!
//! Everything here is pure and tested on every OS.

use serde::{Deserialize, Serialize};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Longest the engine holds input back for the ghost to arrive.
pub const LEAD_MAX: Duration = Duration::from_millis(250);
/// Longest caveman label (characters, ellipsis included).
pub const LABEL_MAX: usize = 30;
/// Longest typed text quoted in a label (characters, ellipsis included).
const TYPED_MAX: usize = 16;

/// What the ghost cursor is about to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PointerKind {
    Move,
    Click,
    DoubleClick,
    RightClick,
    /// Text about to be typed, already masked by [`mask_typed`] when it looks secret.
    Type {
        text: String,
    },
    /// A key or chord ("enter", "ctrl+s").
    Key {
        combo: String,
    },
    /// Wheel delta (positive = away from the user / up).
    Scroll {
        dy: i32,
    },
    DragStart,
    DragEnd,
}

impl PointerKind {
    /// Keyboard kinds keep the ghost where it is (they carry no target of their own).
    pub fn is_keyboard(&self) -> bool {
        matches!(self, PointerKind::Type { .. } | PointerKind::Key { .. })
    }
}

/// `true` when `text` looks like a password, key or token rather than words.
///
/// Heuristic, tuned to never leak: a single run without spaces of at least 8
/// characters that mixes three character classes (lower, upper, digit,
/// symbol), any 20+ character run of letters and digits mixed, or a run with
/// a well-known credential prefix.
pub fn looks_secret(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    const PREFIXES: [&str; 8] = ["sk-", "sk_", "ghp_", "gho_", "xoxb-", "xoxp-", "aiza", "bearer "];
    if PREFIXES.iter().any(|p| lower.starts_with(p)) && t.len() >= 12 {
        return true;
    }
    if t.chars().any(char::is_whitespace) {
        return false;
    }
    let n = t.chars().count();
    let has_lower = t.chars().any(|c| c.is_lowercase());
    let has_upper = t.chars().any(|c| c.is_uppercase());
    let has_digit = t.chars().any(|c| c.is_ascii_digit());
    let has_symbol = t.chars().any(|c| !c.is_alphanumeric());
    let classes = [has_lower, has_upper, has_digit, has_symbol].iter().filter(|b| **b).count();
    let plain_word = (t.contains('.') && t.contains('/')) || t.contains('@');
    (n >= 8 && classes >= 3 && !plain_word) || (n >= 20 && has_digit && (has_lower || has_upper) && !has_symbol)
}

/// What the ghost shows for typed text: the text itself, or bullets (at most 8)
/// when it [`looks_secret`].
pub fn mask_typed(text: &str) -> String {
    if looks_secret(text) {
        "•".repeat(text.trim().chars().count().clamp(4, 8))
    } else {
        text.to_string()
    }
}

/// `text` cut to `max` characters with a trailing ellipsis.
fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

/// The caveman step label: two or three words, lower case, no fluff.
/// `target` is the UI element's name when the caller knows it.
pub fn caveman_label(kind: &PointerKind, target: Option<&str>) -> String {
    let target = target.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty());
    let with = |verb: &str| match &target {
        Some(t) => format!("{verb} {t}"),
        None => verb.to_string(),
    };
    let label = match kind {
        PointerKind::Move => match &target {
            Some(t) => format!("go {t}"),
            None => "move here".into(),
        },
        PointerKind::Click => with("click"),
        PointerKind::DoubleClick => with("double-click"),
        PointerKind::RightClick => with("right-click"),
        PointerKind::Type { text } => {
            let shown = clip(&text.replace(['\r', '\n'], " "), TYPED_MAX);
            if shown.is_empty() {
                "type".into()
            } else {
                format!("type '{shown}'")
            }
        }
        PointerKind::Key { combo } => format!("press {}", combo.trim().to_ascii_lowercase()),
        PointerKind::Scroll { dy } => with(if *dy > 0 { "scroll up" } else { "scroll down" }),
        PointerKind::DragStart => with("drag"),
        PointerKind::DragEnd => with("drop"),
    };
    clip(&label, LABEL_MAX)
}

#[derive(Debug, Default)]
struct BoardState {
    next: u64,
    arrived: u64,
    presenters: u32,
}

/// Process-wide hand-shake between the engine (waits) and the ghost overlay (arrives).
pub struct ArrivalBoard {
    state: Mutex<BoardState>,
    cv: Condvar,
    /// Leads the input did not wait out: the ghost was too slow.
    late: std::sync::atomic::AtomicU64,
}

impl Default for ArrivalBoard {
    fn default() -> Self {
        Self::new()
    }
}

impl ArrivalBoard {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(BoardState { next: 0, arrived: 0, presenters: 0 }),
            cv: Condvar::new(),
            late: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Record a lead that timed out; returns how many there have been.
    pub fn note_late(&self) -> u64 {
        self.late.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// Leads that timed out since start.
    pub fn late_count(&self) -> u64 {
        self.late.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The board the engine and the HUD share.
    pub fn global() -> &'static ArrivalBoard {
        static BOARD: ArrivalBoard = ArrivalBoard::new();
        &BOARD
    }

    /// A fresh sequence number for the next pointer event.
    pub fn next_seq(&self) -> u64 {
        let Ok(mut s) = self.state.lock() else { return 0 };
        s.next += 1;
        s.next
    }

    /// A ghost overlay is on screen and will report arrivals.
    pub fn presenter_active(&self) -> bool {
        self.state.lock().map(|s| s.presenters > 0).unwrap_or(false)
    }

    /// Registers a presenter for as long as the returned guard lives.
    pub fn register(&'static self) -> PresenterGuard {
        if let Ok(mut s) = self.state.lock() {
            s.presenters += 1;
        }
        PresenterGuard { board: self }
    }

    /// The ghost reached the target of `seq` (and of every earlier event).
    pub fn mark_arrived(&self, seq: u64) {
        if let Ok(mut s) = self.state.lock() {
            if seq > s.arrived {
                s.arrived = seq;
                self.cv.notify_all();
            }
        }
    }

    /// Blocks until `seq` arrived, at most `max`. Returns at once (`true`) when
    /// no presenter is registered. `false` = timed out.
    pub fn wait_arrival(&self, seq: u64, max: Duration) -> bool {
        let deadline = Instant::now() + max;
        let Ok(mut s) = self.state.lock() else { return true };
        loop {
            if s.presenters == 0 || s.arrived >= seq {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            match self.cv.wait_timeout(s, deadline - now) {
                Ok((next, _)) => s = next,
                Err(_) => return true,
            }
        }
    }
}

/// Keeps a ghost overlay registered on its [`ArrivalBoard`]; dropping it
/// unregisters (and releases any waiting engine thread).
pub struct PresenterGuard {
    board: &'static ArrivalBoard,
}

impl Drop for PresenterGuard {
    fn drop(&mut self) {
        if let Ok(mut s) = self.board.state.lock() {
            s.presenters = s.presenters.saturating_sub(1);
            self.board.cv.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn labels_are_caveman_short() {
        assert_eq!(caveman_label(&PointerKind::Click, Some("Search")), "click Search");
        assert_eq!(caveman_label(&PointerKind::Click, None), "click");
        assert_eq!(caveman_label(&PointerKind::Type { text: "chrome".into() }, None), "type 'chrome'");
        assert_eq!(caveman_label(&PointerKind::Key { combo: "Ctrl+S".into() }, None), "press ctrl+s");
        assert_eq!(caveman_label(&PointerKind::Scroll { dy: 240 }, None), "scroll up");
        assert_eq!(caveman_label(&PointerKind::Scroll { dy: -120 }, Some("results")), "scroll down results");
        assert_eq!(caveman_label(&PointerKind::Move, None), "move here");
        assert_eq!(caveman_label(&PointerKind::DragEnd, None), "drop");
        assert_eq!(caveman_label(&PointerKind::DoubleClick, Some("  My \n Folder ")), "double-click My Folder");
        let long = caveman_label(&PointerKind::Type { text: "the quick brown fox jumps over the lazy dog".into() }, None);
        assert!(long.chars().count() <= LABEL_MAX && long.ends_with("…'"), "{long}");
        let huge = caveman_label(&PointerKind::Click, Some(&"Button ".repeat(20)));
        assert_eq!(huge.chars().count(), LABEL_MAX);
        assert!(huge.ends_with('…'));
    }

    #[test]
    fn secrets_are_masked_and_words_are_not() {
        // built at run time: no credential-shaped literals in the source
        let password: String = ["Tr", "ee", "-H", "ou", "se", "42"].concat();
        let keyish = format!("{}{}", "sk", "-") + &"a1B2".repeat(6);
        let long_token: String = "x7".repeat(12);
        for secret in [&password, &keyish, &long_token] {
            assert!(looks_secret(secret), "{secret}");
            let masked = mask_typed(secret);
            assert!(masked.chars().all(|c| c == '•') && (4..=8).contains(&masked.chars().count()));
            let label = caveman_label(&PointerKind::Type { text: masked }, None);
            assert!(!label.contains(secret.as_str()));
        }
        for plain in ["chrome", "hello world", "notepad.exe", "Meeting at 5pm", "C:/Users/me/file.txt", "someone@example.com", "2026"] {
            assert!(!looks_secret(plain), "{plain}");
            assert_eq!(mask_typed(plain), plain);
        }
    }

    #[test]
    fn keyboard_kinds_have_no_target() {
        assert!(PointerKind::Type { text: String::new() }.is_keyboard());
        assert!(PointerKind::Key { combo: "enter".into() }.is_keyboard());
        assert!(!PointerKind::Click.is_keyboard());
    }

    #[test]
    fn the_board_waits_only_for_a_registered_presenter() {
        static BOARD: ArrivalBoard = ArrivalBoard::new();
        let seq = BOARD.next_seq();
        let t = Instant::now();
        assert!(BOARD.wait_arrival(seq, Duration::from_secs(5)), "no presenter → no wait");
        assert!(t.elapsed() < Duration::from_millis(100));

        let guard = BOARD.register();
        assert!(BOARD.presenter_active());
        let seq = BOARD.next_seq();
        let t = Instant::now();
        assert!(!BOARD.wait_arrival(seq, Duration::from_millis(60)), "nobody arrived → timeout");
        assert!(t.elapsed() >= Duration::from_millis(55));

        let seq = BOARD.next_seq();
        let arrived = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = arrived.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            BOARD.mark_arrived(seq);
        });
        assert!(BOARD.wait_arrival(seq, Duration::from_secs(5)));
        assert!(arrived.load(std::sync::atomic::Ordering::SeqCst));
        worker.join().expect("worker");
        // a later arrival covers earlier events too
        assert!(BOARD.wait_arrival(seq - 1, Duration::from_millis(1)));
        drop(guard);
        assert!(!BOARD.presenter_active());
    }
}
