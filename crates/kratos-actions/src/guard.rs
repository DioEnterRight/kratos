//! Action-layer brakes that hold whatever the model asks for.
//!
//! The model is never trusted to stop itself. Every capability call passes
//! through [`ActionGuard`] in the engine, so the same limits hold for the
//! typed agent loop, Gemini Live tool calls, macros and MCP:
//!
//! - **Launch rate limiter:** one launch of the same app per
//!   [`APP_COOLDOWN`], at most [`LAUNCH_BURST`] launches per
//!   [`LAUNCH_WINDOW`] — unless the user's own utterance asked for N copies.
//! - **Runaway detector:** more than [`RUNAWAY_MAX`] identical calls (same
//!   capability and arguments) inside [`RUNAWAY_WINDOW`] trips a halt. Looking
//!   and input are told apart from launches and other effects: a look never
//!   halts, and input counts only while nothing else happens in between. Both
//!   are refused first, so the model can take another route.
//! - **Stop generation:** a counter bumped by every soft or hard stop, so
//!   work queued before a stop can tell it is stale.

use kratos_core::tool_lane::{capability_lane, Lane};
use kratos_core::{KratosError, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The same app may launch once per this window.
pub const APP_COOLDOWN: Duration = Duration::from_secs(10);
/// Window of the global launch budget.
pub const LAUNCH_WINDOW: Duration = Duration::from_secs(30);
/// Launches allowed inside [`LAUNCH_WINDOW`].
pub const LAUNCH_BURST: usize = 3;
/// Window of the runaway detector.
pub const RUNAWAY_WINDOW: Duration = Duration::from_secs(60);
/// Identical calls allowed inside [`RUNAWAY_WINDOW`]; one more halts.
pub const RUNAWAY_MAX: usize = 3;
/// The same input (Tab, scroll, one click) in a row with nothing in between
/// before it is refused; [`INPUT_PATIENCE`] refusals later everything halts.
pub const INPUT_STREAK: usize = 10;
pub const INPUT_PATIENCE: usize = 5;
/// The same look inside [`RUNAWAY_WINDOW`] before it is refused.
pub const LOOKS_MAX: usize = 30;

/// What the guard decided about one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// A repeat launch was refused; the text goes back to the model.
    BlockedLaunch(String),
    /// The same look or input once too often: not run, the model is told.
    Repeat(String),
    /// The same call keeps coming: halt everything.
    Runaway(String),
}

#[derive(Default)]
struct State {
    /// Launches reserved or made: when, which app, and whether it used the allowance.
    launches: VecDeque<(Instant, String, bool)>,
    calls: VecDeque<(Instant, String)>,
    /// Extra launches the current utterance explicitly asked for.
    allowance: u32,
    /// The owner asked to be shown: no input until then (or "do it").
    guide_until: Option<Instant>,
}

/// A "show me" lasts this long without a "do it".
const GUIDE_TTL: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct ActionGuard {
    state: Mutex<State>,
    stops: std::sync::Arc<AtomicU64>,
}

const NUMBER_WORDS: &[(&str, u32)] =
    &[("two", 2), ("three", 3), ("four", 4), ("five", 5), ("six", 6), ("seven", 7), ("eight", 8), ("nine", 9), ("ten", 10)];

/// How many copies the user explicitly asked for in `utterance` ("open
/// chrome twice", "three notepad windows", "open 2 copies of calc").
pub fn requested_copies(utterance: &str) -> u32 {
    let lower = utterance.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let mut best = 1u32;
    for (i, w) in words.iter().enumerate() {
        let n = match *w {
            "twice" => Some(2),
            "thrice" => Some(3),
            _ => w.parse::<u32>().ok().or_else(|| NUMBER_WORDS.iter().find(|(k, _)| k == w).map(|(_, v)| *v)),
        };
        let Some(n) = n else { continue };
        let keyword = |x: &&str| matches!(*x, "times" | "copies" | "copy" | "windows" | "instances" | "instance");
        let plural = |x: &&str| x.len() > 3 && x.ends_with('s') && !matches!(*x, "seconds" | "minutes" | "hours" | "days");
        let explicit = matches!(*w, "twice" | "thrice")
            || words.iter().skip(i + 1).take(4).any(keyword)
            || words.iter().skip(i + 1).take(2).any(plural);
        if explicit {
            best = best.max(n.min(10));
        }
    }
    best
}

/// The app a call launches, if it is a launch.
fn launched_app(id: &str, args: &Value) -> Option<String> {
    let (name, op) = match id {
        "open_app" => (
            ["app", "name", "target", "path", "query"].iter().find_map(|k| args.get(*k).and_then(Value::as_str)).map(str::to_string),
            args.get("op").and_then(Value::as_str).unwrap_or("open").to_ascii_lowercase(),
        ),
        "desktop_control" => {
            let action = args.get("action")?;
            if action.get("type").and_then(Value::as_str) != Some("open_app") {
                return None;
            }
            (action.get("app").and_then(Value::as_str).map(str::to_string), "open".to_string())
        }
        _ => return None,
    };
    if !matches!(op.as_str(), "open" | "launch" | "start" | "run") {
        return None;
    }
    let name = name?;
    Some(crate::apps::alias_for(&name).map(str::to_string).unwrap_or_else(|| crate::apps::normalize(&name)))
}

impl ActionGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// The user's own words for the turn now running; sets the explicit
    /// copy allowance ("open chrome twice" allows one extra launch).
    pub fn set_utterance(&self, utterance: &str) {
        if let Ok(mut s) = self.state.lock() {
            s.allowance = requested_copies(utterance).saturating_sub(1);
        }
    }

    /// The owner's own words (voice or HUD, never a model, a phone or MCP):
    /// "show me how" holds input until "do it" or a plain command.
    pub fn owner_said(&self, utterance: &str) {
        if let Ok(mut s) = self.state.lock() {
            if crate::intent::is_guide_request(utterance) {
                s.guide_until = Some(Instant::now() + GUIDE_TTL);
            } else if crate::intent::ends_guide(utterance) {
                s.guide_until = None;
            }
        }
    }

    /// Refuses synthetic input while the owner only wants to be shown.
    pub fn check_guide(&self) -> Result<()> {
        let held = self.state.lock().map(|s| s.guide_until.is_some_and(|t| Instant::now() < t)).unwrap_or(false);
        if held {
            return Err(KratosError::Denied(
                "you asked to be shown, so nothing is clicked or typed until you say \"do it\" (point with desktop_control ui_show or draw, one step at a time)".into(),
            ));
        }
        Ok(())
    }

    /// Bump the stop generation and forget the call history (a stop is a
    /// fresh start). Returns the new generation.
    pub fn stopped(&self) -> u64 {
        if let Ok(mut s) = self.state.lock() {
            s.calls.clear();
            s.allowance = 0;
            s.guide_until = None;
        }
        self.stops.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Stops so far (compare before and after queued work).
    pub fn stop_generation(&self) -> u64 {
        self.stops.load(Ordering::SeqCst)
    }

    /// The counter itself, for work that outlives a borrow of the guard.
    pub(crate) fn stop_counter(&self) -> std::sync::Arc<AtomicU64> {
        self.stops.clone()
    }

    /// Runaway detector for model-issued calls (a typed "volume up" four
    /// times is the user, not a loop, so direct commands skip this).
    pub fn check_runaway(&self, id: &str, args: &Value, now: Instant) -> Verdict {
        // A poisoned lock means a thread panicked mid-update: the history can
        // no longer be trusted, so the brake fails closed (halt), never open.
        let Ok(mut s) = self.state.lock() else {
            return Verdict::Runaway(format!("the action guard is unavailable (poisoned state); {id} was halted to stay safe"));
        };
        let key = format!("{id}|{args}");
        while s.calls.front().is_some_and(|(t, _)| now.duration_since(*t) > RUNAWAY_WINDOW) {
            s.calls.pop_front();
        }
        s.calls.push_back((now, key.clone()));
        if capability_lane(id, args) == Lane::Read {
            drop(s);
            return self.check_look(&key);
        }
        if id == "media_controller" || crate::repeat::input_kind(id, args).is_some() {
            let streak = s.calls.iter().rev().take_while(|(_, k)| *k == key).count();
            if streak > INPUT_STREAK + INPUT_PATIENCE {
                s.calls.clear();
                return Verdict::Runaway(format!("the same {id} input came {streak} times in a row"));
            }
            if streak > INPUT_STREAK {
                return Verdict::Repeat(format!(
                    "Not run: the same input came {streak} times in a row. Look at the screen, then take another route or say what blocks you."
                ));
            }
            return Verdict::Allow;
        }
        let same = s.calls.iter().filter(|(_, k)| *k == key).count();
        if same > RUNAWAY_MAX {
            s.calls.clear();
            return Verdict::Runaway(format!("the same {id} call came {same} times in {} s", RUNAWAY_WINDOW.as_secs()));
        }
        Verdict::Allow
    }

    /// A read the model already made many times in the window.
    fn check_look(&self, key: &str) -> Verdict {
        let same = self.state.lock().map(|s| s.calls.iter().filter(|(_, k)| k == key).count()).unwrap_or(0);
        if same > LOOKS_MAX {
            return Verdict::Repeat(format!(
                "Not run: you looked {same} times in {} s. To wait for something, make a plan with a watch_until step.",
                RUNAWAY_WINDOW.as_secs()
            ));
        }
        Verdict::Allow
    }

    /// A read whose lane only the caller knows (a connector tool).
    pub fn note_look(&self, id: &str, args: &Value, now: Instant) -> Verdict {
        let key = format!("{id}|{args}");
        if let Ok(mut s) = self.state.lock() {
            while s.calls.front().is_some_and(|(t, _)| now.duration_since(*t) > RUNAWAY_WINDOW) {
                s.calls.pop_front();
            }
            s.calls.push_back((now, key.clone()));
        }
        self.check_look(&key)
    }

    /// Launch rate limiter, applied to every launch whatever asked for it.
    pub fn check_launch(&self, id: &str, args: &Value, now: Instant) -> Verdict {
        let Some(app) = launched_app(id, args) else { return Verdict::Allow };
        // Fail closed: with a poisoned history a repeat launch cannot be ruled out.
        let Ok(mut s) = self.state.lock() else {
            return Verdict::BlockedLaunch(format!(
                "Blocked launch of {app}: the action guard is unavailable (poisoned state). Ask the user to restart KRATOS."
            ));
        };
        while s.launches.front().is_some_and(|(t, _, _)| now.duration_since(*t) > LAUNCH_WINDOW) {
            s.launches.pop_front();
        }
        let recent_same = s.launches.iter().any(|(t, a, _)| *a == app && now.duration_since(*t) < APP_COOLDOWN);
        let burst = s.launches.len() >= LAUNCH_BURST;
        let over = recent_same || burst;
        if over {
            if s.allowance == 0 {
                let why = if recent_same {
                    format!("{app} was launched less than {} s ago", APP_COOLDOWN.as_secs())
                } else {
                    format!("{LAUNCH_BURST} apps were already launched in the last {} s", LAUNCH_WINDOW.as_secs())
                };
                return Verdict::BlockedLaunch(format!(
                    "Blocked repeat launch: {why}. It is already open. Do not launch it again unless the user explicitly asks for another copy."
                ));
            }
            s.allowance -= 1;
        }
        // Reserved now (two parallel calls cannot both slip through);
        // released by `release_launch` when nothing actually launched.
        s.launches.push_back((now, app, over));
        Verdict::Allow
    }

    /// Give back the reservation of a launch that did not happen (it failed
    /// or is waiting for a confirmation).
    pub fn release_launch(&self, id: &str, args: &Value) {
        let Some(app) = launched_app(id, args) else { return };
        let Ok(mut s) = self.state.lock() else { return };
        if let Some(i) = s.launches.iter().rposition(|(_, a, _)| *a == app) {
            if let Some((_, _, used)) = s.launches.remove(i) {
                if used {
                    s.allowance += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open(app: &str) -> Value {
        json!({ "op": "open", "app": app })
    }

    #[test]
    fn same_app_waits_ten_seconds_and_bursts_are_capped() {
        let g = ActionGuard::new();
        let t = Instant::now();
        assert_eq!(g.check_launch("open_app", &open("chrome"), t), Verdict::Allow);
        assert!(matches!(g.check_launch("open_app", &open("Google Chrome"), t + Duration::from_secs(2)), Verdict::BlockedLaunch(_)));
        assert_eq!(g.check_launch("open_app", &open("chrome"), t + Duration::from_secs(11)), Verdict::Allow);
        assert_eq!(g.check_launch("open_app", &open("notepad"), t + Duration::from_secs(12)), Verdict::Allow);
        let v = g.check_launch("open_app", &open("spotify"), t + Duration::from_secs(13));
        assert!(matches!(v, Verdict::BlockedLaunch(ref m) if m.contains("3 apps")), "{v:?}");
        g.release_launch("open_app", &open("notepad"));
        assert_eq!(
            g.check_launch("open_app", &open("spotify"), t + Duration::from_secs(13)),
            Verdict::Allow,
            "a failed launch gives its slot back"
        );
        let raw = json!({ "op": "act", "action": { "type": "open_app", "app": "chrome" } });
        assert!(matches!(g.check_launch("desktop_control", &raw, t + Duration::from_secs(14)), Verdict::BlockedLaunch(_)));
    }

    #[test]
    fn explicit_copies_lift_the_limit_for_that_utterance_only() {
        assert_eq!(requested_copies("open chrome twice"), 2);
        assert_eq!(requested_copies("open three notepad windows"), 3);
        assert_eq!(requested_copies("open 2 copies of calculator"), 2);
        assert_eq!(requested_copies("open chrome"), 1);
        assert_eq!(requested_copies("do it faster next time"), 1);
        let g = ActionGuard::new();
        let t = Instant::now();
        g.set_utterance("open chrome twice");
        assert_eq!(g.check_launch("open_app", &open("chrome"), t), Verdict::Allow);
        assert_eq!(g.check_launch("open_app", &open("chrome"), t), Verdict::Allow);
        assert!(matches!(g.check_launch("open_app", &open("chrome"), t), Verdict::BlockedLaunch(_)));
        g.set_utterance("thanks");
        assert!(matches!(g.check_launch("open_app", &open("chrome"), t + Duration::from_secs(1)), Verdict::BlockedLaunch(_)));
    }

    #[test]
    fn identical_calls_trip_the_runaway_detector() {
        let g = ActionGuard::new();
        let t = Instant::now();
        let args = json!({ "op": "up" });
        for i in 0..RUNAWAY_MAX {
            assert_eq!(g.check_runaway("audio_matrix", &args, t + Duration::from_secs(i as u64)), Verdict::Allow);
        }
        assert!(matches!(g.check_runaway("audio_matrix", &args, t + Duration::from_secs(5)), Verdict::Runaway(_)));
        assert_eq!(g.check_runaway("audio_matrix", &json!({ "op": "down" }), t), Verdict::Allow);
        // calls older than the window age out
        let g = ActionGuard::new();
        for i in 0..10u64 {
            assert_eq!(g.check_runaway("audio_matrix", &args, t + Duration::from_secs(i * 30)), Verdict::Allow);
        }
        let gen = g.stop_generation();
        assert_eq!(g.stopped(), gen + 1);
    }

    #[test]
    fn looking_and_scrolling_never_latch_the_stop_at_a_normal_pace() {
        let g = ActionGuard::new();
        let t = Instant::now();
        let look = json!({ "op": "ui_snapshot" });
        let scroll = json!({ "op": "act", "action": { "type": "scroll", "x": 0, "y": 0, "dx": 0, "dy": -360 } });
        for i in 0..8 {
            let at = t + Duration::from_secs(i * 5);
            assert_eq!(g.check_runaway("desktop_control", &look, at), Verdict::Allow, "look {i}");
            assert_eq!(g.check_runaway("desktop_control", &scroll, at), Verdict::Allow, "scroll {i}");
        }
        // blind repeats are refused first, and halt only when the refusals change nothing
        let g = ActionGuard::new();
        let verdicts: Vec<Verdict> =
            (0..INPUT_STREAK + INPUT_PATIENCE + 1).map(|_| g.check_runaway("desktop_control", &scroll, t)).collect();
        assert!(verdicts[..INPUT_STREAK].iter().all(|v| *v == Verdict::Allow));
        assert!(verdicts[INPUT_STREAK..INPUT_STREAK + INPUT_PATIENCE].iter().all(|v| matches!(v, Verdict::Repeat(_))));
        assert!(matches!(verdicts.last(), Some(Verdict::Runaway(_))));
        let g = ActionGuard::new();
        let looks: Vec<Verdict> = (0..LOOKS_MAX * 2).map(|_| g.check_runaway("desktop_control", &look, t)).collect();
        assert_eq!(looks[LOOKS_MAX - 1], Verdict::Allow);
        assert!(looks[LOOKS_MAX..].iter().all(|v| matches!(v, Verdict::Repeat(_))), "a look is refused, never a halt");
        // launches keep the old brake
        let raw = json!({ "op": "act", "action": { "type": "open_app", "app": "chrome" } });
        let g = ActionGuard::new();
        for _ in 0..RUNAWAY_MAX {
            assert_eq!(g.check_runaway("desktop_control", &raw, t), Verdict::Allow);
        }
        assert!(matches!(g.check_runaway("desktop_control", &raw, t), Verdict::Runaway(_)));
    }

    #[test]
    fn a_poisoned_guard_fails_closed() {
        let g = std::sync::Arc::new(ActionGuard::new());
        let g2 = std::sync::Arc::clone(&g);
        let poisoner = std::thread::spawn(move || {
            let _held = g2.state.lock().expect("fresh lock");
            panic!("poison the guard state on purpose");
        });
        assert!(poisoner.join().is_err(), "the helper thread must panic");
        assert!(g.state.is_poisoned());
        let t = Instant::now();
        assert!(matches!(g.check_launch("open_app", &open("chrome"), t), Verdict::BlockedLaunch(_)));
        assert!(matches!(g.check_runaway("audio_matrix", &json!({ "op": "up" }), t), Verdict::Runaway(_)));
        // calls that are not launches are not the launch limiter's business
        assert_eq!(g.check_launch("audio_matrix", &json!({ "op": "up" }), t), Verdict::Allow);
    }
}
