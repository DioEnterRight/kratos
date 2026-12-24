//! "Remember my activity": a lightweight local log of what was in front.
//!
//! Once a minute (while `[general].activity_log` is on) the foreground app's
//! executable name and window title are appended to Cerebro under
//! `activity/YYYY-MM-DD` (one bounded list per day). Days older than
//! [`RETENTION_DAYS`] are deleted; switching the log off deletes all of it.
//! The log itself is never uploaded: the only reader is the morning briefing, which
//! summarizes yesterday into a few app names and titles for its prompt.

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

/// Windows draws the frame of every Store app (Settings, Calculator) with this program.
const APP_FRAME: &str = "applicationframehost";

/// The name to remember an app by: a Store app goes by its window title, not
/// by the frame program all of them share.
fn app_name(app: &str, title: &str) -> String {
    let app = app.trim();
    if !app.eq_ignore_ascii_case(APP_FRAME) {
        return app.to_string();
    }
    let last = [" - ", " — ", " | "].iter().filter_map(|sep| title.rsplit(sep).next()).min_by_key(|s| s.len()).unwrap_or(title);
    last.trim().to_string()
}

/// Lock screen, the desktop, KRATOS itself: not worth remembering.
pub fn worth_keeping(app: &str, title: &str) -> bool {
    let a = app.trim().to_ascii_lowercase();
    if a == APP_FRAME {
        // the frame of a Store app says who it is only in its title
        return !title.trim().is_empty();
    }
    !a.is_empty()
        && !matches!(
            a.as_str(),
            "kratos" | "lockapp" | "logonui" | "explorer" | "searchhost" | "shellexperiencehost" | "startmenuexperiencehost"
        )
        || (a == "explorer" && !title.trim().is_empty() && title.trim() != "Program Manager")
}

/// Append one sample for `now`.
pub fn record(mem: &Cerebro, now: DateTime<Local>, app: &str, title: &str) -> Result<(), String> {
    let sample = Sample { t: now.timestamp(), app: app_name(app, title), title: tidy_title(title) };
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

/// Delete the whole log. An error means some of it may still be there.
pub fn clear(mem: &Cerebro) -> Result<usize, String> {
    let mut removed = 0;
    for key in mem.kv_keys(PREFIX).map_err(|e| e.to_string())? {
        removed += usize::from(mem.kv_delete(&key).map_err(|e| e.to_string())?);
    }
    Ok(removed)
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

/// [`prune`] the store in use and the one on `disk`: days written before the
/// memory mode changed must go too.
pub fn prune_via(mind: &MemoryRouter, disk: &Cerebro, today: NaiveDate) -> usize {
    mind.with_store(|s| Ok(prune(s, today))).ok().flatten().unwrap_or(0) + prune(disk, today)
}

/// [`clear`] the store in use and the one on `disk`.
pub fn clear_via(mind: &MemoryRouter, disk: &Cerebro) -> Result<usize, String> {
    let live = mind.with_store(|s| Ok(clear(s))).map_err(|e| e.to_string())?.unwrap_or(Ok(0))?;
    Ok(live + clear(disk)?)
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

/// Unix seconds of the start of the local day `date`.
pub fn midnight(date: NaiveDate) -> i64 {
    day_start(date, &Local)
}

/// Where the clocks go forward at midnight the day starts at its first time that exists.
fn day_start<Tz: TimeZone>(date: NaiveDate, zone: &Tz) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).unwrap_or_default();
    (0..=8)
        .find_map(|quarters| zone.from_local_datetime(&(naive + chrono::Duration::minutes(15 * quarters))).earliest())
        .map(|d| d.timestamp())
        .unwrap_or_else(|| naive.and_utc().timestamp())
}

/// Background sampler: one thread, wakes once a minute, reads the live
/// config each time (Settings › Wake & startup switches it on and off).
pub struct ActivityLogger {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ActivityLogger {
    pub fn spawn(weak: Weak<KratosRuntime>) -> Option<Self> {
        const STEP: Duration = Duration::from_millis(250);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("kratos-activity".into())
            .spawn(move || {
                // the log still has to be deleted once the switch is off
                let mut to_clear = true;
                let mut last_prune: Option<NaiveDate> = None;
                while !flag.load(Ordering::SeqCst) {
                    let Some(rt) = weak.upgrade() else { return };
                    let on = rt.live_config().general.activity_log;
                    let now = Local::now();
                    if on {
                        to_clear = true;
                        if last_prune != Some(now.date_naive()) {
                            let removed = prune_via(&rt.engine.mind, &rt.memory, now.date_naive());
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
                    } else if to_clear {
                        match clear_via(&rt.engine.mind, &rt.memory) {
                            Ok(removed) => {
                                to_clear = false;
                                if removed > 0 {
                                    tracing::info!(removed, "activity log switched off: deleted");
                                }
                            }
                            Err(e) => tracing::warn!("activity log switched off, but not deleted yet; trying again in a minute: {e}"),
                        }
                    }
                    drop(rt);
                    // sleep in short steps so shutdown never waits a minute, and look at the
                    // switch meanwhile: off and on again within the minute still wipes the log
                    let mut slept = Duration::ZERO;
                    while slept < SAMPLE_EVERY && !flag.load(Ordering::SeqCst) {
                        std::thread::sleep(STEP);
                        slept += STEP;
                        if on && slept.as_millis() % 1_000 == 0 && weak.upgrade().is_some_and(|rt| !rt.live_config().general.activity_log) {
                            break;
                        }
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
        assert_eq!(clear(&mem), Ok(1));
        assert!(day(&mem, day1.date_naive()).is_empty());
    }

    #[test]
    fn a_store_app_is_remembered_by_its_own_name() {
        let mem = Cerebro::open_in_memory().unwrap();
        let now = at(2026, 12, 18, 10, 0);
        assert!(worth_keeping("ApplicationFrameHost", "Calculator"));
        assert!(!worth_keeping("ApplicationFrameHost", " "));
        record(&mem, now, "ApplicationFrameHost", "Calculator").unwrap();
        record(&mem, now, "ApplicationFrameHost", "trip.jpg - Photos").unwrap();
        record(&mem, now, "Code", "main.rs - Code").unwrap();
        let apps: Vec<String> = day(&mem, now.date_naive()).into_iter().map(|s| s.app).collect();
        assert_eq!(apps, ["Calculator", "Photos", "Code"]);
    }

    /// Clocks one hour ahead of UTC until the night of `0`, two hours from then
    /// on: that day has no 00:00 to 01:00, as in Cairo or Santiago.
    #[derive(Clone)]
    struct ForwardAtMidnight(NaiveDate);

    impl TimeZone for ForwardAtMidnight {
        type Offset = chrono::FixedOffset;
        fn from_offset(_: &Self::Offset) -> Self {
            Self(NaiveDate::default())
        }
        fn offset_from_local_date(&self, local: &NaiveDate) -> chrono::LocalResult<Self::Offset> {
            self.offset_from_local_datetime(&local.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_local_datetime(&self, local: &chrono::NaiveDateTime) -> chrono::LocalResult<Self::Offset> {
            let change = self.0.and_hms_opt(0, 0, 0).unwrap();
            let east = |hours: i32| chrono::LocalResult::Single(chrono::FixedOffset::east_opt(hours * 3600).unwrap());
            match *local {
                t if t < change => east(1),
                t if t < change + chrono::Duration::hours(1) => chrono::LocalResult::None,
                _ => east(2),
            }
        }
        fn offset_from_utc_date(&self, utc: &NaiveDate) -> Self::Offset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> Self::Offset {
            let ahead = if *utc < self.0.and_hms_opt(0, 0, 0).unwrap() - chrono::Duration::hours(1) { 1 } else { 2 };
            chrono::FixedOffset::east_opt(ahead * 3600).unwrap()
        }
    }

    #[test]
    fn a_day_without_a_midnight_starts_at_its_first_hour() {
        let change = NaiveDate::from_ymd_opt(2026, 4, 24).unwrap();
        let zone = ForwardAtMidnight(change);
        let utc_midnight = change.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        // 01:00 at UTC+2 is the same moment as 24:00 at UTC+1
        assert_eq!(day_start(change, &zone), utc_midnight - 3600);
        assert_eq!(day_start(change.pred_opt().unwrap(), &zone), utc_midnight - 24 * 3600 - 3600);
    }

    #[test]
    fn old_days_and_a_switched_off_log_leave_the_disk_in_every_mode() {
        use kratos_memory::MemoryMode;
        for mode in [MemoryMode::ShortTerm, MemoryMode::Off] {
            let disk = std::sync::Arc::new(Cerebro::open_in_memory().unwrap());
            record(&disk, at(2026, 12, 1, 9, 0), "Code", "old").unwrap();
            record(&disk, at(2026, 12, 18, 9, 0), "Code", "new").unwrap();
            let mind = MemoryRouter::new(disk.clone(), mode);
            assert_eq!(prune_via(&mind, &disk, at(2026, 12, 19, 8, 0).date_naive()), 1);
            assert!(day(&disk, at(2026, 12, 1, 9, 0).date_naive()).is_empty());
            assert_eq!(clear_via(&mind, &disk), Ok(1));
            assert!(day(&disk, at(2026, 12, 18, 9, 0).date_naive()).is_empty());
        }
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
