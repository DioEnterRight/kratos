//! "Remember my activity": a lightweight local log of what was in front.
//!
//! Once a minute (while `[general].activity_log` is on) the foreground app's
//! executable name and window title are appended to Cerebro under
//! `activity/YYYY-MM-DD` (one bounded list per day). Days older than
//! [`RETENTION_DAYS`] are deleted; switching the log off deletes all of it.
//! Nothing is ever uploaded: the only reader is the morning briefing, which
//! adds yesterday's recap here on the PC and keeps it out of the model's prompt.

use crate::runtime::KratosRuntime;
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use kratos_memory::{Cerebro, MemoryRouter};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// One sample a minute.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(60);
/// Days kept (today included).
pub const RETENTION_DAYS: i64 = 7;
const PREFIX: &str = "activity/";
/// Samples kept per day (a full day of minutes, with room).
const MAX_PER_DAY: usize = 1_500;
const TITLE_MAX: usize = 90;

/// One foreground sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// Unix seconds.
    pub t: i64,
    pub app: String,
    pub title: String,
}

pub fn day_key(date: NaiveDate) -> String {
    format!("{PREFIX}{}", date.format("%Y-%m-%d"))
}

/// A window title without the trailing app name ("Report.docx - Word" → "Report.docx"), shortened.
pub fn tidy_title(title: &str) -> String {
    let t = title.trim();
    let core = [" - ", " — ", " | "].iter().filter_map(|sep| t.rfind(sep).map(|i| &t[..i])).max_by_key(|s| s.len()).unwrap_or(t);
    let core = if core.trim().is_empty() { t } else { core.trim() };
    if core.chars().count() > TITLE_MAX {
        let cut: String = core.chars().take(TITLE_MAX - 1).collect();
        format!("{cut}…")
    } else {
        core.to_string()
    }
}

/// Lock screen, the desktop, KRATOS itself: not worth remembering.
pub fn worth_keeping(app: &str, title: &str) -> bool {
    let a = app.trim().to_ascii_lowercase();
    !a.is_empty()
        && !matches!(
            a.as_str(),
            "kratos" | "lockapp" | "logonui" | "explorer" | "searchhost" | "shellexperiencehost" | "startmenuexperiencehost"
        )
        || (a == "explorer" && !title.trim().is_empty() && title.trim() != "Program Manager")
}

/// Append one sample for `now`.
pub fn record(mem: &Cerebro, now: DateTime<Local>, app: &str, title: &str) -> Result<(), String> {
    let sample = Sample { t: now.timestamp(), app: app.trim().to_string(), title: tidy_title(title) };
    let value = serde_json::to_value(&sample).map_err(|e| e.to_string())?;
    mem.kv_push_bounded(&day_key(now.date_naive()), value, MAX_PER_DAY).map(|_| ()).map_err(|e| e.to_string())
}

/// Delete days older than the retention window. Returns how many were removed.
pub fn prune(mem: &Cerebro, today: NaiveDate) -> usize {
    let oldest = today - chrono::Duration::days(RETENTION_DAYS - 1);
    let keys = mem.kv_keys(PREFIX).unwrap_or_default();
    keys.iter()
        .filter(|k| NaiveDate::parse_from_str(&k[PREFIX.len()..], "%Y-%m-%d").map(|d| d < oldest).unwrap_or(true))
        .filter(|k| mem.kv_delete(k).unwrap_or(false))
        .count()
}

/// Delete the whole log.
pub fn clear(mem: &Cerebro) -> usize {
    mem.kv_keys(PREFIX).unwrap_or_default().iter().filter(|k| mem.kv_delete(k).unwrap_or(false)).count()
}

/// Samples of one day, oldest first.
pub fn day(mem: &Cerebro, date: NaiveDate) -> Vec<Sample> {
    let mut out: Vec<Sample> = match mem.kv_get(&day_key(date)) {
        Ok(Some(serde_json::Value::Array(items))) => items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
        _ => Vec::new(),
    };
    out.sort_by_key(|s| s.t);
    out
}

/// [`record`] through the memory router: follows the memory mode (disk,
/// RAM only, or nowhere when memory is off).
pub fn record_via(mind: &MemoryRouter, now: DateTime<Local>, app: &str, title: &str) -> Result<(), String> {
    mind.with_store(|s| Ok(record(s, now, app, title))).map_err(|e| e.to_string())?.unwrap_or(Ok(()))
}

/// [`prune`] through the memory router.
pub fn prune_via(mind: &MemoryRouter, today: NaiveDate) -> usize {
    mind.with_store(|s| Ok(prune(s, today))).ok().flatten().unwrap_or(0)
}

/// [`clear`] through the memory router (every store the router can hold).
pub fn clear_via(mind: &MemoryRouter) -> usize {
    mind.with_store(|s| Ok(clear(s))).ok().flatten().unwrap_or(0)
}

/// [`day`] through the memory router.
pub fn day_via(mind: &MemoryRouter, date: NaiveDate) -> Vec<Sample> {
    mind.with_store(|s| Ok(day(s, date))).ok().flatten().unwrap_or_default()
}

/// What a day looked like.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DaySummary {
    /// Apps by minutes in front, most first.
    pub apps: Vec<(String, u32)>,
    /// Distinct window titles by minutes, most first.
    pub titles: Vec<String>,
    /// First and last sample (unix seconds).
    pub span: Option<(i64, i64)>,
}

pub fn summarize(samples: &[Sample]) -> DaySummary {
    let mut apps: BTreeMap<String, u32> = BTreeMap::new();
    let mut titles: BTreeMap<String, u32> = BTreeMap::new();
    for s in samples {
        *apps.entry(s.app.clone()).or_default() += 1;
        if !s.title.is_empty() {
            *titles.entry(s.title.clone()).or_default() += 1;
        }
    }
    let mut apps: Vec<(String, u32)> = apps.into_iter().collect();
    apps.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut titles: Vec<(String, u32)> = titles.into_iter().collect();
    titles.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    DaySummary {
        apps,
        titles: titles.into_iter().map(|(t, _)| t).collect(),
        span: samples.first().zip(samples.last()).map(|(a, b)| (a.t, b.t)),
    }
}

/// The local calendar day before `now`.
pub fn yesterday(now: DateTime<Local>) -> NaiveDate {
    now.date_naive() - chrono::Duration::days(1)
}

/// Unix seconds of local midnight starting `date`.
pub fn midnight(date: NaiveDate) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).unwrap_or_default();
    Local.from_local_datetime(&naive).earliest().map(|d| d.timestamp()).unwrap_or_else(|| naive.and_utc().timestamp())
}

/// Background sampler: one thread, wakes once a minute, reads the live
/// config each time (Settings › Wake & startup switches it on and off).
pub struct ActivityLogger {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ActivityLogger {
    pub fn spawn(rt: Weak<KratosRuntime>) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("kratos-activity".into())
            .spawn(move || {
                let mut was_on = true;
                let mut last_prune: Option<NaiveDate> = None;
                while !flag.load(Ordering::SeqCst) {
                    let Some(rt) = rt.upgrade() else { return };
                    let on = rt.live_config().general.activity_log;
                    let now = Local::now();
                    if on {
                        if last_prune != Some(now.date_naive()) {
                            let removed = prune_via(&rt.engine.mind, now.date_naive());
                            if removed > 0 {
                                tracing::info!(removed, "activity log: old days deleted");
                            }
                            last_prune = Some(now.date_naive());
                        }
                        if let Some((app, title)) = crate::platform::foreground_app() {
                            if worth_keeping(&app, &title) {
                                if let Err(e) = record_via(&rt.engine.mind, now, &app, &title) {
                                    tracing::debug!("activity sample not stored: {e}");
                                }
                            }
                        }
                    } else if was_on {
                        let removed = clear_via(&rt.engine.mind) + clear(&rt.memory);
                        if removed > 0 {
                            tracing::info!(removed, "activity log switched off: deleted");
                        }
                    }
                    was_on = on;
                    drop(rt);
                    // sleep in short steps so shutdown never waits a minute
                    let mut slept = Duration::ZERO;
                    while slept < SAMPLE_EVERY && !flag.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(250));
                        slept += Duration::from_millis(250);
                    }
                }
            })
            .ok()?;
        Some(Self { stop, thread: Some(thread) })
    }
}

impl Drop for ActivityLogger {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).earliest().unwrap()
    }

    #[test]
    fn titles_are_tidied_and_noise_skipped() {
        assert_eq!(tidy_title("Q3 report.docx - Word"), "Q3 report.docx");
        assert_eq!(tidy_title("kratos – main.rs - Visual Studio Code"), "kratos – main.rs");
        assert_eq!(tidy_title("  YouTube  "), "YouTube");
        assert!(tidy_title(&"x".repeat(300)).chars().count() <= TITLE_MAX);
        assert!(worth_keeping("Code", "main.rs"));
        assert!(!worth_keeping("LockApp", "Windows Default Lock Screen"));
        assert!(!worth_keeping("kratos", "KRATOS"));
        assert!(!worth_keeping("", "x"));
        assert!(worth_keeping("explorer", "Downloads"));
        assert!(!worth_keeping("explorer", "Program Manager"));
    }

    #[test]
    fn records_summarizes_and_keeps_seven_days() {
        let mem = Cerebro::open_in_memory().unwrap();
        let day1 = at(2026, 12, 18, 10, 0);
        for i in 0..30 {
            record(&mem, day1 + chrono::Duration::minutes(i), "Code", "main.rs - kratos - Visual Studio Code").unwrap();
        }
        for i in 0..10 {
            record(&mem, day1 + chrono::Duration::minutes(40 + i), "chrome", "Roblox Creator Hub - Google Chrome").unwrap();
        }
        let samples = day(&mem, day1.date_naive());
        assert_eq!(samples.len(), 40);
        let sum = summarize(&samples);
        assert_eq!(sum.apps[0], ("Code".to_string(), 30));
        assert_eq!(sum.apps[1], ("chrome".to_string(), 10));
        assert_eq!(sum.titles[0], "main.rs - kratos");
        assert!(sum.span.is_some_and(|(a, b)| b - a == 49 * 60));
        // retention: a day 8 days old goes, a day inside the window stays
        record(&mem, at(2026, 12, 10, 9, 0), "old", "old").unwrap();
        let today = at(2026, 12, 19, 8, 0).date_naive();
        assert_eq!(prune(&mem, today), 1);
        assert_eq!(day(&mem, day1.date_naive()).len(), 40);
        assert_eq!(yesterday(at(2026, 12, 19, 8, 0)), day1.date_naive());
        assert!(midnight(today) > midnight(day1.date_naive()));
        assert_eq!(clear(&mem), 1);
        assert!(day(&mem, day1.date_naive()).is_empty());
    }

    #[test]
    fn activity_follows_the_memory_mode() {
        use kratos_memory::MemoryMode;
        let disk = std::sync::Arc::new(Cerebro::open_in_memory().unwrap());
        let mind = MemoryRouter::new(disk.clone(), MemoryMode::ShortTerm);
        let now = at(2026, 12, 18, 10, 0);
        record_via(&mind, now, "Code", "a.rs - Code").unwrap();
        assert_eq!(day_via(&mind, now.date_naive()).len(), 1);
        assert!(day(&disk, now.date_naive()).is_empty(), "short-term never touches the disk");
        mind.set_mode(MemoryMode::Off);
        record_via(&mind, now, "Code", "b.rs - Code").unwrap();
        assert!(day_via(&mind, now.date_naive()).is_empty(), "off keeps nothing");
    }
}
