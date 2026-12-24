//! Which model a live voice session is opened with: the wire protocol each one
//! speaks, whether it takes typed text, and which ones are out for now (their
//! free sessions of the day are used up, or they keep refusing to connect).

use chrono::{DateTime, Datelike as _, NaiveDate, Utc, Weekday};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Refusals in a row after which a model is left out until KRATOS restarts.
const MAX_MISSES: u8 = 2;
/// How long a limit that is not a daily one (sessions open at the same time,
/// requests per minute) keeps a model out.
const SHORT_LIMIT: Duration = Duration::from_secs(120);

/// The wire protocol a live model speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// `BidiGenerateContent` ([`crate::realtime`]).
    Bidi,
    /// The Live Interactions API ([`crate::duplex`]).
    Duplex,
    /// Qwen Omni on Model Studio ([`crate::omni`]).
    Omni,
}

pub fn protocol(model: &str) -> Protocol {
    let name = model.trim().trim_start_matches("models/");
    if name.starts_with("gemini-live-duplex") {
        Protocol::Duplex
    } else if name.starts_with("qwen") {
        Protocol::Omni
    } else {
        Protocol::Bidi
    }
}

/// The name a live model is listed under (Gemini models with their `models/` prefix).
pub fn full_name(model: &str) -> String {
    match protocol(model) {
        Protocol::Omni => model.trim().to_string(),
        _ => crate::realtime::normalize_model_name(model),
    }
}

/// Whether text can be sent into an open session. The duplex models only listen.
pub fn takes_text(model: &str) -> bool {
    protocol(model) != Protocol::Duplex
}

/// Whether the service said that the free limit of this model is used up.
pub fn limit_used_up(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    ["quota", "exhausted", "rate_limit", "rate limit", "too_many_requests", "too many requests", "http 429", "429 too many", "throttling"]
        .iter()
        .any(|mark| e.contains(mark))
}

/// A limit that passes by itself in a minute or two.
fn limit_is_short(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    ["concurrent", "perminute", "per minute", "per_minute", "throttling.ratequota"].iter().any(|mark| e.contains(mark))
}

/// Time until the next midnight Pacific, when the daily limits of the Gemini
/// API start over (US daylight saving: second Sunday of March to first of
/// November). The text brain has the same rule in `kratos-actions`.
pub fn until_pacific_midnight(now: DateTime<Utc>) -> Duration {
    let day = |month: u32, nth: u8, hour: u32| {
        NaiveDate::from_weekday_of_month_opt(now.year(), month, Weekday::Sun, nth).and_then(|d| d.and_hms_opt(hour, 0, 0))
    };
    let summer = matches!((day(3, 2, 10), day(11, 1, 9)), (Some(a), Some(b)) if now.naive_utc() >= a && now.naive_utc() < b);
    let offset: i64 = if summer { 7 * 3600 } else { 8 * 3600 };
    let local = now.timestamp() - offset;
    Duration::from_secs((86_400 - local.rem_euclid(86_400)) as u64)
}

#[derive(Debug, Clone, Default)]
struct Entry {
    /// The limit is used up until then.
    until: Option<DateTime<Utc>>,
    /// Refusals in a row while another model answered.
    misses: u8,
}

/// What this process learned about the live models. One per process, so a
/// changed setting (which starts a new voice engine) does not forget it.
#[derive(Debug, Default)]
pub struct ModelHealth {
    models: Mutex<HashMap<String, Entry>>,
}

impl ModelHealth {
    #[cfg(not(test))]
    pub fn of_process() -> Arc<Self> {
        static SHARED: std::sync::OnceLock<Arc<ModelHealth>> = std::sync::OnceLock::new();
        SHARED.get_or_init(Arc::default).clone()
    }

    /// Tests run side by side in one process: each gets its own.
    #[cfg(test)]
    pub fn of_process() -> Arc<Self> {
        Arc::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.models.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether a session may be opened with `model` at `now`.
    pub fn usable(&self, model: &str, now: DateTime<Utc>) -> bool {
        self.lock().get(model).is_none_or(|e| e.misses < MAX_MISSES && e.until.is_none_or(|t| now >= t))
    }

    /// The service refused `model` with `error` because a limit is used up.
    pub fn used_up(&self, model: &str, error: &str, now: DateTime<Utc>) {
        let pause = if limit_is_short(error) { SHORT_LIMIT } else { until_pacific_midnight(now) };
        self.lock().entry(model.to_string()).or_default().until = Some(now + pause);
    }

    /// `model` could not be connected although another one could.
    pub fn missed(&self, model: &str) {
        let mut models = self.lock();
        let entry = models.entry(model.to_string()).or_default();
        entry.misses = entry.misses.saturating_add(1);
    }

    pub fn answered(&self, model: &str) {
        self.lock().remove(model);
    }

    /// When the first of `models` that is only used up can be used again.
    pub fn back_at(&self, models: &[String], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let known = self.lock();
        models.iter().filter_map(|m| known.get(m)).filter(|e| e.misses < MAX_MISSES).filter_map(|e| e.until).filter(|t| *t > now).min()
    }
}

/// What KRATOS says when no live model is left.
pub fn used_up_line(back: Option<DateTime<Utc>>) -> String {
    match back {
        Some(at) => format!("Live voice is used up for now. It is back at {}.", at.with_timezone(&chrono::Local).format("%H:%M")),
        None => "Live voice is not available right now. Typing still works.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn every_model_has_its_protocol() {
        assert_eq!(protocol("models/gemini-live-duplex-1"), Protocol::Duplex);
        assert_eq!(protocol("gemini-live-duplex-1"), Protocol::Duplex);
        assert_eq!(protocol("models/gemini-live-1"), Protocol::Bidi);
        assert_eq!(protocol(crate::omni::MODEL), Protocol::Omni);
        assert_eq!(
            (full_name("gemini-live-1").as_str(), full_name(crate::omni::MODEL).as_str()),
            ("models/gemini-live-1", crate::omni::MODEL)
        );
        assert!(!takes_text("models/gemini-live-duplex-1") && takes_text("models/gemini-live-1"));
    }

    #[test]
    fn a_used_up_model_is_out_until_midnight_pacific() {
        let health = ModelHealth::default();
        let model = "models/gemini-live-duplex-1";
        // 12:00 in California (winter)
        let now = at("2026-12-24T20:00:00Z");
        assert!(health.usable(model, now));
        health.used_up(model, "duplex: quota_exceeded: daily sessions", now);
        assert!(!health.usable(model, now + chrono::Duration::hours(11)));
        assert!(health.usable(model, at("2026-12-25T08:00:00Z")));
        assert!(health.usable("models/gemini-live-1", now), "each model has its own limit");
        let all = [model.to_string(), "models/gemini-live-1".to_string()];
        assert_eq!(health.back_at(&all, now), Some(at("2026-12-25T08:00:00Z")));
        health.used_up(model, "HTTP 429: too many concurrent sessions", now);
        assert!(health.usable(model, now + chrono::Duration::minutes(3)), "a second open session is not the day's limit");
        // daylight saving time
        assert_eq!(until_pacific_midnight(at("2026-07-01T06:00:00Z")), Duration::from_secs(3600));
    }

    #[test]
    fn two_refusals_in_a_row_bench_a_model_and_an_answer_clears_them() {
        let health = ModelHealth::default();
        let now = at("2026-12-24T20:00:00Z");
        health.missed("m");
        assert!(health.usable("m", now), "once can be a hiccup");
        health.answered("m");
        health.missed("m");
        assert!(health.usable("m", now), "not in a row");
        health.missed("m");
        assert!(!health.usable("m", now + chrono::Duration::days(3)));
        assert_eq!(health.back_at(&["m".into()], now), None);
    }

    #[test]
    fn limits_are_told_from_other_errors() {
        for error in [
            "live session closed by server: You exceeded your current quota (1011)",
            "duplex: HTTP 429: RESOURCE_EXHAUSTED",
            "duplex: rate_limit_exceeded",
            "too_many_requests",
        ] {
            assert!(limit_used_up(error), "{error}");
        }
        for error in ["models/x is not found (1008)", "API key not valid. (1007)", "internal error (1011)", "live voice read failed: reset"]
        {
            assert!(!limit_used_up(error), "{error}");
        }
    }

    #[test]
    fn the_sentence_names_the_hour() {
        let line = used_up_line(Some(at("2026-12-25T08:00:00Z")));
        assert!(line.contains("back at ") && line.contains(':'), "{line}");
        assert!(!used_up_line(None).contains("back at"));
    }
}
