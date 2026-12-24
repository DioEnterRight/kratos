//! "While you were away": when to show the card, and what to say.

use serde::{Deserialize, Serialize};

/// Two signs of the same return (unlock and first input) make one card.
const SAME_RETURN_SECS: i64 = 180;
/// Items listed per group; the rest are counted.
const LISTED: usize = 4;

/// Follows lock and idle so that one return produces one absence.
#[derive(Debug, Default)]
pub struct AwayTracker {
    locked_at: Option<i64>,
    returned_at: Option<i64>,
}

impl AwayTracker {
    pub fn locked(&mut self, now: i64) {
        self.locked_at.get_or_insert(now);
    }

    /// The screen was unlocked: the start of the absence, if long enough.
    pub fn unlocked(&mut self, now: i64, at_least_secs: i64) -> Option<i64> {
        let since = self.locked_at.take()?;
        self.accept(since, now, at_least_secs)
    }

    /// Input came back after `idle_secs` without any.
    pub fn returned(&mut self, idle_secs: i64, now: i64, at_least_secs: i64) -> Option<i64> {
        // typing the password on the lock screen is not yet "back"
        if let Some(locked) = self.locked_at.as_mut() {
            // Windows locked by itself after a while: the absence began with the last input
            *locked = (*locked).min(now.saturating_sub(idle_secs));
            return None;
        }
        self.accept(now.saturating_sub(idle_secs), now, at_least_secs)
    }

    fn accept(&mut self, since: i64, now: i64, at_least_secs: i64) -> Option<i64> {
        if now.saturating_sub(since) < at_least_secs || self.returned_at.is_some_and(|r| now.saturating_sub(r) < SAME_RETURN_SECS) {
            return None;
        }
        self.returned_at = Some(now);
        Some(since)
    }
}

/// What happened in between, in people's words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayReport {
    pub away_secs: u64,
    pub finished: Vec<String>,
    pub waiting: Vec<String>,
    pub failed: Vec<String>,
    /// Alerts raised while nobody was there.
    pub noticed: Vec<String>,
}

impl AwayReport {
    pub fn is_empty(&self) -> bool {
        self.finished.is_empty() && self.waiting.is_empty() && self.failed.is_empty() && self.noticed.is_empty()
    }

    /// One short spoken or toasted line: counts only.
    pub fn headline(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.waiting.is_empty() {
            parts.push(format!("{} waiting for you", self.waiting.len()));
        }
        if !self.failed.is_empty() {
            parts.push(format!("{} failed", self.failed.len()));
        }
        if !self.finished.is_empty() {
            parts.push(format!("{} finished", self.finished.len()));
        }
        if !self.noticed.is_empty() {
            parts.push(format!("{} alert{}", self.noticed.len(), if self.noticed.len() == 1 { "" } else { "s" }));
        }
        Some(format!("While you were away: {}.", parts.join(", ")))
    }

    /// The full answer to "what did I miss?".
    pub fn detail(&self) -> String {
        if self.is_empty() {
            return "Nothing happened while you were away.".to_string();
        }
        let group = |title: &str, items: &[String]| -> Option<String> {
            if items.is_empty() {
                return None;
            }
            let mut listed: Vec<&str> = items.iter().take(LISTED).map(|s| s.trim().trim_end_matches('.')).collect();
            let more = items.len().saturating_sub(LISTED);
            let tail = format!("and {more} more");
            if more > 0 {
                listed.push(&tail);
            }
            Some(format!("{title}: {}.", listed.join("; ")))
        };
        [
            group("Waiting for you", &self.waiting),
            group("Failed", &self.failed),
            group("Finished", &self.finished),
            group("Alerts", &self.noticed),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlock_and_return_make_one_absence() {
        let mut t = AwayTracker::default();
        t.locked(1_000);
        assert_eq!(t.returned(900, 1_900, 600), None, "password typing on the lock screen");
        assert_eq!(t.unlocked(1_905, 600), Some(1_000));
        assert_eq!(t.returned(900, 1_910, 600), None, "same return");
        assert_eq!(t.returned(700, 10_000, 600), Some(9_300));
    }

    #[test]
    fn an_automatic_lock_does_not_shorten_the_absence() {
        let mut t = AwayTracker::default();
        t.locked(1_480); // eight idle minutes after the last input at 1_000
        assert_eq!(t.returned(780, 1_780, 600), None);
        assert_eq!(t.unlocked(1_785, 600), Some(1_000));
    }

    #[test]
    fn short_absences_say_nothing() {
        let mut t = AwayTracker::default();
        t.locked(0);
        assert_eq!(t.unlocked(30, 600), None);
        assert_eq!(t.returned(120, 500, 600), None);
        assert_eq!(t.unlocked(9_999, 600), None, "not locked");
    }

    #[test]
    fn silent_when_there_is_nothing_and_short_when_there_is() {
        assert_eq!(AwayReport::default().headline(), None);
        let r = AwayReport {
            away_secs: 900,
            finished: (1..=6).map(|i| format!("Task {i}.")).collect(),
            waiting: vec!["Delete the old folder".into()],
            failed: Vec::new(),
            noticed: vec!["Battery 18%. Plug in.".into()],
        };
        assert_eq!(r.headline().unwrap(), "While you were away: 1 waiting for you, 6 finished, 1 alert.");
        assert_eq!(
            r.detail(),
            "Waiting for you: Delete the old folder. Finished: Task 1; Task 2; Task 3; Task 4; and 2 more. Alerts: Battery 18%. Plug in."
        );
    }
}
