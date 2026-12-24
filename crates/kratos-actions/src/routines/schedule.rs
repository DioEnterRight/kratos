//! Time schedules for routines and their next-fire computation.
//!
//! Everything is generic over [`chrono::TimeZone`]: the runtime passes
//! `chrono::Local` (the Windows time zone, DST included), tests pass fixed
//! offsets such as IST and a rule-based DST zone. Wall-clock rules:
//!
//! - a time that falls in a spring-forward gap fires at the first valid
//!   minute after the gap (02:30 on a 02:00→03:00 night fires at 03:00);
//! - a time that occurs twice on a fall-back night fires once, at the first
//!   occurrence.

use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};
use serde::{Deserialize, Serialize};

/// When a scheduled routine runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "every", rename_all = "snake_case")]
pub enum Schedule {
    /// Every day at `at` (`HH:MM`, local).
    Day { at: String },
    /// On the listed weekdays (0 = Monday … 6 = Sunday) at `at`.
    Week { days: Vec<u8>, at: String },
    /// Every `minutes` minutes, counted from the previous run.
    Interval { minutes: u32 },
    /// Once, at this Unix time.
    Once { at: i64 },
    /// A five-field cron expression: minute hour day-of-month month day-of-week.
    Cron { expr: String },
}

/// Parsed `HH:MM`.
pub fn parse_at(at: &str) -> Option<NaiveTime> {
    let (h, m) = at.trim().split_once(':')?;
    NaiveTime::from_hms_opt(h.trim().parse().ok()?, m.trim().parse().ok()?, 0)
}

fn weekday_index(d: Weekday) -> u8 {
    d.num_days_from_monday() as u8
}

const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

impl Schedule {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Schedule::Day { at } => parse_at(at).map(|_| ()).ok_or_else(|| format!("bad time `{at}` (use HH:MM)")),
            Schedule::Week { days, at } => {
                if days.is_empty() || days.iter().any(|d| *d > 6) {
                    return Err("weekdays must be 0 (Monday) to 6 (Sunday)".into());
                }
                parse_at(at).map(|_| ()).ok_or_else(|| format!("bad time `{at}` (use HH:MM)"))
            }
            Schedule::Interval { minutes } => {
                if (5..=10_080).contains(minutes) {
                    Ok(())
                } else {
                    Err("intervals must be 5 minutes to 7 days".into())
                }
            }
            Schedule::Once { at } if *at <= Utc::now().timestamp() => Err("that time is already past".into()),
            Schedule::Once { .. } => Ok(()),
            Schedule::Cron { expr } if !Cron::parse(expr)?.has_a_date() => Err(format!("`{expr}` never comes: no month has that day")),
            Schedule::Cron { .. } => Ok(()),
        }
    }

    /// "daily 09:00", "weekdays 08:30", "every 30 min", "once 2026-12-20 07:00", "cron 0 9 * * 1-5".
    pub fn describe(&self) -> String {
        match self {
            Schedule::Day { at } => format!("daily {at}"),
            Schedule::Week { days, at } => {
                let mut d = days.clone();
                d.sort_unstable();
                d.dedup();
                let label = if d == [0, 1, 2, 3, 4] {
                    "weekdays".to_string()
                } else if d == [5, 6] {
                    "weekends".to_string()
                } else {
                    d.iter().filter_map(|i| DAY_NAMES.get(*i as usize)).copied().collect::<Vec<_>>().join(",")
                };
                format!("{label} {at}")
            }
            Schedule::Interval { minutes } if minutes % 60 == 0 => format!("every {} h", minutes / 60),
            Schedule::Interval { minutes } => format!("every {minutes} min"),
            Schedule::Once { at } => match chrono::Local.timestamp_opt(*at, 0) {
                LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => format!("once {}", t.format("%Y-%m-%d %H:%M")),
                LocalResult::None => format!("once @{at}"),
            },
            Schedule::Cron { expr } => format!("cron {expr}"),
        }
    }

    /// The first fire time strictly after `after`, in time zone `tz`.
    /// `last_run` anchors interval schedules.
    pub fn next_after<Tz: TimeZone>(&self, tz: &Tz, after: DateTime<Utc>, last_run: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
        match self {
            Schedule::Interval { minutes } => {
                let step = Duration::minutes(i64::from((*minutes).max(1)));
                let mut next = last_run.map(|l| l + step).unwrap_or(after + step);
                if next <= after {
                    // Catch up without firing for every missed slot.
                    let missed = (after - next).num_minutes() / step.num_minutes().max(1) + 1;
                    next += step * missed as i32;
                }
                Some(next)
            }
            Schedule::Once { at } => {
                let t = Utc.timestamp_opt(*at, 0).single()?;
                (t > after).then_some(t)
            }
            Schedule::Day { at } => {
                let time = parse_at(at)?;
                next_matching(tz, after, |_| true, &[time])
            }
            Schedule::Week { days, at } => {
                let time = parse_at(at)?;
                next_matching(tz, after, |d| days.contains(&weekday_index(d.weekday())), &[time])
            }
            Schedule::Cron { expr } => {
                let cron = Cron::parse(expr).ok()?;
                let times = cron.times();
                next_matching(tz, after, |d| cron.matches_date(d), &times)
            }
        }
    }
}

/// Resolve a local wall time: gaps move forward to the first valid minute,
/// repeated times take the first occurrence.
fn resolve<Tz: TimeZone>(tz: &Tz, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(t) => Some(t.with_timezone(&Utc)),
        LocalResult::Ambiguous(a, b) => Some(a.with_timezone(&Utc).min(b.with_timezone(&Utc))),
        LocalResult::None => (1..=240).find_map(|k| match tz.from_local_datetime(&(naive + Duration::minutes(k))) {
            LocalResult::Single(t) => Some(t.with_timezone(&Utc)),
            LocalResult::Ambiguous(a, b) => Some(a.with_timezone(&Utc).min(b.with_timezone(&Utc))),
            LocalResult::None => None,
        }),
    }
}

fn next_matching<Tz: TimeZone>(
    tz: &Tz,
    after: DateTime<Utc>,
    date_ok: impl Fn(NaiveDate) -> bool,
    times: &[NaiveTime],
) -> Option<DateTime<Utc>> {
    if times.is_empty() {
        return None;
    }
    let start = after.with_timezone(tz).date_naive();
    // Five years covers every cron date pattern, Feb 29 on a given weekday included.
    for offset in 0..(366 * 5) {
        let date = start + Duration::days(offset);
        if !date_ok(date) {
            continue;
        }
        if let Some(t) = times.iter().filter_map(|time| resolve(tz, date.and_time(*time))).filter(|t| *t > after).min() {
            return Some(t);
        }
    }
    None
}

/// A parsed five-field cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    dom: Vec<u32>,
    months: Vec<u32>,
    dow: Vec<u32>,
    /// The field starts with `*` (`*` or `*/2`).
    dom_star: bool,
    dow_star: bool,
}

fn field(text: &str, lo: u32, hi: u32, name: &str) -> Result<(Vec<u32>, bool), String> {
    let mut out = Vec::new();
    let star = text.starts_with(['*', '?']);
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().map_err(|_| format!("bad step in {name} `{part}`"))?),
            None => (part, 1),
        };
        if step == 0 {
            return Err(format!("zero step in {name}"));
        }
        let (a, b) = if range == "*" || range == "?" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (a.parse().map_err(|_| format!("bad {name} `{part}`"))?, b.parse().map_err(|_| format!("bad {name} `{part}`"))?)
        } else {
            let v: u32 = range.parse().map_err(|_| format!("bad {name} `{part}`"))?;
            (v, if part.contains('/') { hi } else { v })
        };
        if a < lo || b > hi || a > b {
            return Err(format!("{name} `{part}` is outside {lo}-{hi}"));
        }
        out.extend((a..=b).step_by(step as usize));
    }
    out.sort_unstable();
    out.dedup();
    Ok((out, star))
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!("cron needs 5 fields (minute hour day month weekday), got `{expr}`"));
        }
        let (minutes, _) = field(parts[0], 0, 59, "minute")?;
        let (hours, _) = field(parts[1], 0, 23, "hour")?;
        let (dom, dom_star) = field(parts[2], 1, 31, "day")?;
        let (months, _) = field(parts[3], 1, 12, "month")?;
        let (mut dow, dow_star) = field(parts[4], 0, 7, "weekday")?;
        // 0 and 7 are both Sunday.
        for d in dow.iter_mut() {
            if *d == 7 {
                *d = 0;
            }
        }
        dow.sort_unstable();
        dow.dedup();
        Ok(Cron { minutes, hours, dom, months, dow, dom_star, dow_star })
    }

    fn times(&self) -> Vec<NaiveTime> {
        self.hours.iter().flat_map(|h| self.minutes.iter().filter_map(move |m| NaiveTime::from_hms_opt(*h, *m, 0))).collect()
    }

    fn matches_date(&self, d: NaiveDate) -> bool {
        if !self.months.contains(&d.month()) {
            return false;
        }
        let dom = self.dom.contains(&d.day());
        let dow = self.dow.contains(&d.weekday().num_days_from_sunday());
        // Vixie cron: a field that starts with `*` only narrows the other one;
        // when neither does, either may match.
        if self.dom_star || self.dow_star {
            dom && dow
        } else {
            dom || dow
        }
    }

    /// False for a date no year has, such as 31 February.
    fn has_a_date(&self) -> bool {
        let longest = |month: u32| match month {
            2 => 29,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let by_weekday = !self.dom_star && !self.dow_star;
        by_weekday || self.months.iter().any(|m| self.dom.iter().any(|d| *d <= longest(*m)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::{FixedOffset, MappedLocalTime, Offset};

    /// A rule-based DST zone (US Eastern since 2007): UTC−5, UTC−4 from the
    /// second Sunday of March 02:00 to the first Sunday of November 02:00.
    #[derive(Debug, Clone, Copy)]
    pub struct Eastern;

    fn nth_sunday(year: i32, month: u32, n: u32) -> NaiveDate {
        let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
        let to_sun = (7 - first.weekday().num_days_from_sunday()) % 7;
        first + Duration::days(i64::from(to_sun + 7 * (n - 1)))
    }

    fn dst_utc_bounds(year: i32) -> (NaiveDateTime, NaiveDateTime) {
        // 02:00 EST = 07:00 UTC; 02:00 EDT = 06:00 UTC.
        let start = nth_sunday(year, 3, 2).and_hms_opt(7, 0, 0).unwrap();
        let end = nth_sunday(year, 11, 1).and_hms_opt(6, 0, 0).unwrap();
        (start, end)
    }

    fn est() -> FixedOffset {
        FixedOffset::west_opt(5 * 3600).unwrap()
    }
    fn edt() -> FixedOffset {
        FixedOffset::west_opt(4 * 3600).unwrap()
    }

    impl TimeZone for Eastern {
        type Offset = FixedOffset;
        fn from_offset(_: &FixedOffset) -> Self {
            Eastern
        }
        fn offset_from_local_date(&self, local: &NaiveDate) -> MappedLocalTime<FixedOffset> {
            self.offset_from_local_datetime(&local.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
            let as_est = *local + Duration::hours(5);
            let as_edt = *local + Duration::hours(4);
            let ok_est = self.offset_from_utc_datetime(&as_est) == est();
            let ok_edt = self.offset_from_utc_datetime(&as_edt) == edt();
            match (ok_edt, ok_est) {
                (true, true) => MappedLocalTime::Ambiguous(edt(), est()),
                (true, false) => MappedLocalTime::Single(edt()),
                (false, true) => MappedLocalTime::Single(est()),
                (false, false) => MappedLocalTime::None,
            }
        }
        fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            let (start, end) = dst_utc_bounds(utc.year());
            if *utc >= start && *utc < end {
                edt()
            } else {
                est()
            }
        }
    }

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    fn ist() -> FixedOffset {
        FixedOffset::east_opt(5 * 3600 + 1800).unwrap()
    }

    #[test]
    fn daily_in_ist_has_no_dst_surprises() {
        let s = Schedule::Day { at: "09:00".into() };
        // 2026-12-19 23:30 IST = 18:00 UTC → next 2026-12-20 09:00 IST = 03:30 UTC.
        let next = s.next_after(&ist(), utc(2026, 12, 19, 18, 0), None).unwrap();
        assert_eq!(next, utc(2026, 12, 20, 3, 30));
        // Exactly at the fire time: strictly after → tomorrow.
        assert_eq!(s.next_after(&ist(), next, None).unwrap(), utc(2026, 12, 21, 3, 30));
        assert_eq!(ist().fix().local_minus_utc(), 19_800);
    }

    #[test]
    fn weekly_and_weekday_schedules() {
        let s = Schedule::Week { days: vec![0, 1, 2, 3, 4], at: "08:30".into() };
        // Saturday 2026-12-19 10:00 IST → Monday 2026-12-21 08:30 IST.
        let next = s.next_after(&ist(), utc(2026, 12, 19, 4, 30), None).unwrap();
        assert_eq!(next.with_timezone(&ist()).weekday(), Weekday::Mon);
        assert_eq!(next.with_timezone(&ist()).format("%H:%M").to_string(), "08:30");
        assert_eq!(s.describe(), "weekdays 08:30");
        assert!(Schedule::Week { days: vec![9], at: "08:00".into() }.validate().is_err());
    }

    #[test]
    fn spring_forward_gap_fires_right_after_the_gap() {
        // 2026-03-08: clocks jump 02:00 → 03:00 in Eastern.
        let s = Schedule::Day { at: "02:30".into() };
        let next = s.next_after(&Eastern, utc(2026, 3, 8, 5, 0), None).unwrap();
        // 03:00 EDT = 07:00 UTC.
        assert_eq!(next, utc(2026, 3, 8, 7, 0));
        // The next day is a normal 02:30 EDT.
        assert_eq!(s.next_after(&Eastern, next, None).unwrap(), utc(2026, 3, 9, 6, 30));
    }

    #[test]
    fn fall_back_repeat_fires_once() {
        // 2026-11-01: 01:00–02:00 happens twice in Eastern.
        let s = Schedule::Day { at: "01:30".into() };
        let first = s.next_after(&Eastern, utc(2026, 11, 1, 4, 0), None).unwrap();
        assert_eq!(first, utc(2026, 11, 1, 5, 30), "first occurrence, 01:30 EDT");
        // After it fired, the second 01:30 (EST, 06:30 UTC) is skipped.
        let second = s.next_after(&Eastern, first, None).unwrap();
        assert_eq!(second, utc(2026, 11, 2, 6, 30));
        // A 9 am routine shifts its UTC instant across the change.
        let nine = Schedule::Day { at: "09:00".into() };
        assert_eq!(nine.next_after(&Eastern, utc(2026, 10, 31, 14, 0), None).unwrap(), utc(2026, 11, 1, 14, 0));
        assert_eq!(nine.next_after(&Eastern, utc(2026, 10, 30, 12, 0), None).unwrap(), utc(2026, 10, 30, 13, 0));
    }

    #[test]
    fn cron_fields_ranges_steps_and_or_semantics() {
        let c = Cron::parse("*/15 9-17 * * 1-5").unwrap();
        assert_eq!(c.minutes, vec![0, 15, 30, 45]);
        assert!(Cron::parse("0 9 * *").is_err() && Cron::parse("61 * * * *").is_err() && Cron::parse("0 0 0 * *").is_err());
        let s = Schedule::Cron { expr: "0 9 * * 1-5".into() };
        // Saturday → Monday 09:00 IST.
        let next = s.next_after(&ist(), utc(2026, 12, 19, 4, 30), None).unwrap();
        assert_eq!(next, utc(2026, 12, 21, 3, 30));
        // Day 1 of the month OR Sundays.
        let or = Schedule::Cron { expr: "0 12 1 * 0".into() };
        let n = or.next_after(&ist(), utc(2026, 12, 21, 0, 0), None).unwrap().with_timezone(&ist());
        assert_eq!((n.day(), n.weekday()), (27, Weekday::Sun));
        // */2 starts with a star: odd days that are Mondays, not either.
        let and = Schedule::Cron { expr: "0 9 */2 * 1".into() };
        let n = and.next_after(&ist(), utc(2026, 12, 21, 12, 0), None).unwrap().with_timezone(&ist());
        assert_eq!((n.month(), n.day(), n.weekday()), (1, 11, Weekday::Mon));
        for never in ["0 9 31 2 *", "0 9 30 2 *", "0 9 31 4,6 *"] {
            assert!(Schedule::Cron { expr: never.into() }.validate().is_err(), "{never}");
        }
        for fine in ["0 9 31 2 1", "0 9 29 2 *", "0 9 31 2,3 *"] {
            assert!(Schedule::Cron { expr: fine.into() }.validate().is_ok(), "{fine}");
        }
        let sunday7 = Cron::parse("0 0 * * 7").unwrap();
        assert_eq!(sunday7.dow, vec![0]);
        // Feb 29 only.
        let leap = Schedule::Cron { expr: "0 0 29 2 *".into() };
        let l = leap.next_after(&Utc, utc(2026, 1, 1, 0, 0), None).unwrap();
        assert_eq!((l.year(), l.month(), l.day()), (2028, 2, 29));
    }

    #[test]
    fn intervals_anchor_on_the_last_run_and_catch_up_once() {
        let s = Schedule::Interval { minutes: 30 };
        let now = utc(2026, 12, 19, 12, 0);
        assert_eq!(s.next_after(&Utc, now, None).unwrap(), utc(2026, 12, 19, 12, 30));
        assert_eq!(s.next_after(&Utc, now, Some(utc(2026, 12, 19, 11, 50))).unwrap(), utc(2026, 12, 19, 12, 20));
        // Asleep for hours: the next slot after now, not a burst.
        assert_eq!(s.next_after(&Utc, now, Some(utc(2026, 12, 19, 7, 10))).unwrap(), utc(2026, 12, 19, 12, 10));
        assert!(Schedule::Interval { minutes: 1 }.validate().is_err());
        assert!(Schedule::Once { at: Utc::now().timestamp() - 1 }.validate().is_err(), "a past time never fires");
        assert!(Schedule::Once { at: Utc::now().timestamp() + 60 }.validate().is_ok());
        let once = Schedule::Once { at: now.timestamp() + 60 };
        assert_eq!(once.next_after(&Utc, now, None), Some(now + Duration::seconds(60)));
        assert_eq!(once.next_after(&Utc, now + Duration::seconds(61), None), None);
    }
}
