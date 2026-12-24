//! Natural-language time parsing for timers and reminders.
//!
//! Durations: "10m", "90 seconds", "1h 30m", "an hour", "half an hour",
//! "two minutes", "1.5 hours". Moments: "in 10 minutes", "at 5pm",
//! "at 17:30", "tomorrow at 9", "tonight", "noon", "on friday at 10am",
//! "2026-12-24 09:00". Everything works on naive local time so it can be
//! tested deterministically; callers convert with [`to_unix`].

use chrono::{Datelike, Duration as CDuration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Weekday};
use std::time::Duration;

use crate::routines::nl::{shift, DayPart};

fn number_word(word: &str) -> Option<f64> {
    let n = match word {
        "a" | "an" | "one" => 1.0,
        "two" | "couple" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "six" => 6.0,
        "seven" => 7.0,
        "eight" => 8.0,
        "nine" => 9.0,
        "ten" => 10.0,
        "eleven" => 11.0,
        "twelve" => 12.0,
        "fifteen" => 15.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        "forty" | "fourty" => 40.0,
        "forty-five" | "fortyfive" => 45.0,
        "fifty" => 50.0,
        "sixty" => 60.0,
        "ninety" => 90.0,
        "half" => 0.5,
        "quarter" => 0.25,
        _ => return None,
    };
    Some(n)
}

fn unit_seconds(unit: &str) -> Option<f64> {
    let u = unit.trim_end_matches(['.', ',']);
    let s = match u {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
        "d" | "day" | "days" => 86_400.0,
        "w" | "week" | "weeks" => 604_800.0,
        _ => return None,
    };
    Some(s)
}

/// Split "1h30m" / "10min" into ("1","h","30","m") style tokens.
fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in text.to_lowercase().split(|c: char| c.is_whitespace() || c == ',') {
        if raw.is_empty() {
            continue;
        }
        let mut cur = String::new();
        let mut cur_is_num: Option<bool> = None;
        for ch in raw.chars() {
            let is_num = ch.is_ascii_digit() || ch == '.';
            if let Some(prev) = cur_is_num {
                if prev != is_num && ch != '-' {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            cur.push(ch);
            cur_is_num = Some(is_num);
        }
        if !cur.is_empty() {
            tokens.push(cur);
        }
    }
    tokens
}

/// Parse a duration phrase. Returns `None` when no unit is present.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let tokens = tokenize(text);
    let mut total = 0.0f64;
    let mut pending: Option<f64> = None;
    let mut found = false;
    let mut last_unit = None;
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i].as_str();
        if let Ok(n) = t.parse::<f64>() {
            pending = Some(n);
        } else if let Some(n) = number_word(t) {
            // "half an hour", "a quarter of an hour"
            if (t == "half" || t == "quarter") && pending.is_none() {
                pending = Some(n);
                // Skip "an"/"a"/"of" fillers that follow.
                while i + 1 < tokens.len() && matches!(tokens[i + 1].as_str(), "an" | "a" | "of") {
                    i += 1;
                }
            } else {
                pending = Some(match pending {
                    // "twenty five" is 25, not 20 × 5
                    Some(p) if p >= 20.0 && p % 10.0 == 0.0 && (1.0..10.0).contains(&n) => p + n,
                    Some(p) if p < 1.0 => p,
                    Some(p) => p * n,
                    None => n,
                });
            }
        } else if let Some(secs) = unit_seconds(t) {
            total += pending.take().unwrap_or(1.0) * secs;
            last_unit = Some(secs);
            found = true;
        } else if t == "and" {
            if i + 2 < tokens.len() && tokens[i + 1] == "a" && tokens[i + 2] == "half" {
                match (pending.as_mut(), last_unit) {
                    // "one and a half hours": half of the unit still to come
                    (Some(n), _) => *n += 0.5,
                    // "an hour and a half": half of the one before
                    (None, Some(secs)) => total += secs / 2.0,
                    (None, None) => pending = Some(0.5),
                }
                i += 2;
            }
        } else if !matches!(t, "of" | "for" | "just" | "about") {
            // Unknown words mean this is not a pure duration phrase.
            return None;
        }
        i += 1;
    }
    if found && total > 0.0 {
        Some(Duration::from_secs_f64(total))
    } else {
        None
    }
}

/// Parse a clock time such as "5pm", "5:30 pm", "17:30", "9", "noon".
pub fn parse_clock(text: &str) -> Option<NaiveTime> {
    let t = text.trim().to_lowercase().replace('.', "");
    match t.as_str() {
        "noon" | "midday" => return NaiveTime::from_hms_opt(12, 0, 0),
        "midnight" => return NaiveTime::from_hms_opt(0, 0, 0),
        _ => {}
    }
    let (body, meridiem) = if let Some(b) = t.strip_suffix("am") {
        (b.trim(), Some(false))
    } else if let Some(b) = t.strip_suffix("pm") {
        (b.trim(), Some(true))
    } else {
        (t.as_str(), None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None => (body.trim().parse::<u32>().ok()?, 0),
    };
    let hour = match meridiem {
        Some(true) if h < 12 => h + 12,
        Some(false) if h == 12 => 0,
        _ => h,
    };
    NaiveTime::from_hms_opt(hour, m, 0)
}

fn weekday(word: &str) -> Option<Weekday> {
    Some(match word.trim_end_matches(['.', ',']) {
        "monday" | "mon" => Weekday::Mon,
        "tuesday" | "tue" | "tues" => Weekday::Tue,
        "wednesday" | "wed" => Weekday::Wed,
        "thursday" | "thu" | "thurs" => Weekday::Thu,
        "friday" | "fri" => Weekday::Fri,
        "saturday" | "sat" => Weekday::Sat,
        "sunday" | "sun" => Weekday::Sun,
        _ => return None,
    })
}

/// Words the moment parser understands; anything else means the phrase is
/// not purely a time expression (so "tomorrow to send the draft" is rejected
/// and the caller can try a shorter span).
fn known_time_word(word: &str) -> bool {
    let w = word.trim_end_matches([',', '!']);
    if w.is_empty()
        || w.parse::<f64>().is_ok()
        || parse_clock(w).is_some()
        || weekday(w).is_some()
        || number_word(w).is_some()
        || unit_seconds(w).is_some()
    {
        return true;
    }
    if tokenize(w).iter().all(|t| t.parse::<f64>().is_ok() || unit_seconds(t).is_some()) {
        return true; // "1h30m", "10min"
    }
    matches!(
        w,
        "in" | "at"
            | "on"
            | "after"
            | "from"
            | "now"
            | "today"
            | "tomorrow"
            | "tonight"
            | "this"
            | "next"
            | "morning"
            | "afternoon"
            | "evening"
            | "noon"
            | "midday"
            | "midnight"
            | "am"
            | "pm"
            | "a.m."
            | "p.m."
            | "and"
            | "of"
            | "o'clock"
            | "by"
            | "night"
            | "baje"
            | "bajey"
            | "aaj"
            | "kal"
            | "subah"
            | "dopahar"
            | "shaam"
            | "sham"
            | "raat"
    )
}

/// Find a clock time anywhere in the words ("at 5pm", "9 am", "17:30", "5
/// baje"), and whether it already says which half of the day it means.
fn find_clock(words: &[&str]) -> Option<(NaiveTime, bool)> {
    let said = |w: &str, t: NaiveTime| {
        let half = w.ends_with("am") || w.ends_with("pm") || matches!(w, "noon" | "midday" | "midnight");
        (t, half || w.starts_with('0') || t.hour() == 0 || t.hour() > 12)
    };
    for (i, w) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or("");
        if matches!(next, "am" | "pm" | "a.m." | "p.m.") {
            if let Some(t) = parse_clock(&format!("{w}{}", next.replace('.', ""))) {
                return Some((t, true));
            }
        }
        let prev = if i > 0 { words[i - 1] } else { "" };
        let looks_like_time =
            w.contains(':') || w.ends_with("am") || w.ends_with("pm") || matches!(*w, "noon" | "midday" | "midnight") || prev == "at";
        if looks_like_time || matches!(next, "baje" | "bajey" | "o'clock") {
            if let Some(t) = parse_clock(w) {
                return Some(said(w, t));
            }
        }
    }
    None
}

/// Resolve a moment phrase relative to `now` (naive local time).
pub fn parse_when(text: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let lower = text.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    // ISO forms.
    for fmt in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(&lower, fmt) {
            return Some(dt);
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(&lower, "%Y-%m-%d") {
        return d.and_hms_opt(9, 0, 0);
    }
    let words: Vec<&str> = lower.split_whitespace().collect();
    if !words.iter().all(|w| known_time_word(w)) {
        return None;
    }

    // "in 10 minutes", "10 minutes from now", "after 2 hours"
    if let Some(pos) = words.iter().position(|w| matches!(*w, "in" | "after")) {
        if let Some(d) = parse_duration(&words[pos + 1..].join(" ")) {
            return Some(now + CDuration::milliseconds(d.as_millis() as i64));
        }
    }
    if lower.contains("from now") {
        if let Some(d) = parse_duration(&lower.replace("from now", "")) {
            return Some(now + CDuration::milliseconds(d.as_millis() as i64));
        }
    }

    let clock = find_clock(&words);
    let mut day_offset: Option<i64> = None;
    let mut default_time = NaiveTime::from_hms_opt(9, 0, 0)?;
    let has = |any: &[&str]| words.iter().any(|w| any.contains(&w.trim_end_matches(',')));
    if has(&["tomorrow", "kal"]) {
        day_offset = Some(1);
    } else if has(&["today", "aaj"]) {
        day_offset = Some(0);
    }
    let mut part = None;
    if has(&["tonight", "night", "raat"]) {
        part = Some(DayPart::Night);
        day_offset.get_or_insert(0);
        default_time = NaiveTime::from_hms_opt(20, 0, 0)?;
    } else if has(&["evening", "shaam", "sham"]) {
        part = Some(DayPart::Evening);
        day_offset.get_or_insert(0);
        default_time = NaiveTime::from_hms_opt(18, 0, 0)?;
    } else if has(&["afternoon", "dopahar"]) {
        part = Some(DayPart::Afternoon);
        day_offset.get_or_insert(0);
        default_time = NaiveTime::from_hms_opt(15, 0, 0)?;
    } else if has(&["morning", "subah"]) {
        part = Some(DayPart::Morning);
        default_time = NaiveTime::from_hms_opt(9, 0, 0)?;
        if day_offset.is_none() {
            // "this morning at 11", said at ten
            let still_ahead = clock.map_or(now.hour() < 9, |(t, _)| t > now.time());
            day_offset = Some(if still_ahead { 0 } else { 1 });
        }
    }
    if let Some(wd) = words.iter().find_map(|w| weekday(w)) {
        let today = now.weekday().num_days_from_monday() as i64;
        let target = wd.num_days_from_monday() as i64;
        let mut delta = (target - today + 7) % 7;
        if delta == 0 {
            delta = 7;
        }
        day_offset = Some(delta);
    }

    // "at 5" with no half of the day named is the next five o'clock there is:
    // at two in the afternoon that is 17:00, not tomorrow at dawn
    if let (None | Some(0), None, Some((time, false))) = (day_offset, part, clock) {
        let today = now.date().and_time(time);
        let later = today + CDuration::hours(12);
        if today <= now && time.hour() < 12 && later > now {
            return Some(later);
        }
    }
    let clock = clock.map(|(time, half_said)| shift(time, part, half_said));
    if let (Some(DayPart::Night), Some(offset), Some(time)) = (part, day_offset, clock) {
        // the small hours of a night belong to the next date, "12" is midnight
        let time = if time.hour() == 12 { time - CDuration::hours(12) } else { time };
        let begun = offset == 0 && now.hour() < 5 && time > now.time();
        if time.hour() < 5 && !begun {
            return Some((now.date() + CDuration::days(offset + 1)).and_time(time));
        }
    }

    match (day_offset, clock) {
        (Some(offset), time) => {
            let date = now.date() + CDuration::days(offset);
            let dt = date.and_time(time.unwrap_or(default_time));
            Some(if dt <= now { dt + CDuration::days(1) } else { dt })
        }
        (None, Some(time)) => {
            let dt = now.date().and_time(time);
            // "at 9" in the evening means tomorrow morning.
            Some(if dt <= now { dt + CDuration::days(1) } else { dt })
        }
        (None, None) => None,
    }
}

/// Split "remind me to call mom in 10 minutes" into ("call mom", moment).
pub fn split_reminder(text: &str, now: NaiveDateTime) -> (String, Option<NaiveDateTime>) {
    let mut t = text.trim().to_string();
    let lower = t.to_lowercase();
    for prefix in ["remind me to ", "remind me that ", "remind me about ", "remind me ", "reminder to ", "reminder: ", "reminder "] {
        if lower.starts_with(prefix) {
            t = t[prefix.len()..].to_string();
            break;
        }
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    // Try every split point: the longest trailing or leading phrase that
    // parses as a moment wins; the rest is the task.
    let mut best: Option<(usize, usize, NaiveDateTime)> = None;
    for start in 0..words.len() {
        for end in (start + 1..=words.len()).rev() {
            let phrase = words[start..end].join(" ");
            let first = words[start].to_lowercase();
            let anchored = matches!(
                first.as_str(),
                "in" | "at" | "on" | "tomorrow" | "tonight" | "today" | "after" | "this" | "next" | "noon" | "midnight" | "kal" | "aaj"
            ) || matches!(first.as_str(), "subah" | "dopahar" | "shaam" | "sham" | "raat")
                || weekday(&first).is_some()
                || words.get(start + 1).is_some_and(|w| matches!(w.to_lowercase().as_str(), "baje" | "bajey"));
            if !anchored {
                continue;
            }
            if let Some(dt) = parse_when(&phrase, now) {
                let span = end - start;
                if best.is_none_or(|(s, e, _)| span > e - s) {
                    best = Some((start, end, dt));
                }
                break;
            }
        }
    }
    match best {
        Some((start, end, dt)) => {
            let mut task: Vec<&str> = words[..start].to_vec();
            task.extend_from_slice(&words[end..]);
            let mut task = task.join(" ");
            for lead in ["to ", "that "] {
                if task.to_lowercase().starts_with(lead) {
                    task = task[lead.len()..].to_string();
                }
            }
            (task.trim().trim_end_matches(['.', '!']).to_string(), Some(dt))
        }
        None => (t.trim().trim_end_matches(['.', '!']).to_string(), None),
    }
}

/// Convert naive local time to a Unix timestamp (DST-safe).
pub fn to_unix(dt: NaiveDateTime) -> i64 {
    Local.from_local_datetime(&dt).earliest().map(|d| d.timestamp()).unwrap_or_else(|| dt.and_utc().timestamp())
}

pub fn now_local() -> NaiveDateTime {
    Local::now().naive_local()
}

/// "in 5 minutes", "at 17:30 tomorrow" — short human description of a due time.
pub fn describe_due(due_unix: i64, now_unix: i64) -> String {
    let delta = due_unix - now_unix;
    if delta <= 0 {
        return "now".into();
    }
    if delta < 90 {
        return format!("in {delta} seconds");
    }
    if delta < 90 * 60 {
        return format!("in {} minutes", (delta + 30) / 60);
    }
    let when = Local.timestamp_opt(due_unix, 0).single();
    match when {
        Some(t) if delta < 20 * 3600 => format!("at {}", t.format("%H:%M")),
        Some(t) => format!("on {}", t.format("%a %d %b at %H:%M")),
        None => format!("in {} hours", delta / 3600),
    }
}

pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s} second{}", if s == 1 { "" } else { "s" }),
        (0, m, 0) => format!("{m} minute{}", if m == 1 { "" } else { "s" }),
        (0, m, s) => format!("{m}m {s}s"),
        (h, 0, _) => format!("{h} hour{}", if h == 1 { "" } else { "s" }),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 18).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn durations_in_many_shapes() {
        assert_eq!(parse_duration("10m"), Some(Duration::from_secs(600)));
        assert_eq!(parse_duration("90 seconds"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("1h 30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("an hour"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_duration("half an hour"), Some(Duration::from_secs(1800)));
        assert_eq!(parse_duration("two minutes"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("1.5 hours"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("an hour and a half"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("one and a half hours"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("2 and a half hours"), Some(Duration::from_secs(9000)));
        assert_eq!(parse_duration("two and a half minutes"), Some(Duration::from_secs(150)));
        assert_eq!(parse_duration("5 minutes and a half"), Some(Duration::from_secs(330)));
        assert_eq!(parse_duration("a day and a half"), Some(Duration::from_secs(129_600)));
        assert_eq!(parse_duration("twenty five minutes"), Some(Duration::from_secs(1500)));
        assert_eq!(parse_duration("nothing here"), None);
    }

    #[test]
    fn clock_times() {
        assert_eq!(parse_clock("5pm"), NaiveTime::from_hms_opt(17, 0, 0));
        assert_eq!(parse_clock("5:30 pm"), NaiveTime::from_hms_opt(17, 30, 0));
        assert_eq!(parse_clock("12am"), NaiveTime::from_hms_opt(0, 0, 0));
        assert_eq!(parse_clock("17:45"), NaiveTime::from_hms_opt(17, 45, 0));
        assert_eq!(parse_clock("noon"), NaiveTime::from_hms_opt(12, 0, 0));
        assert_eq!(parse_clock("25:00"), None);
    }

    #[test]
    fn moments_relative_to_now() {
        let now = at(21, 35);
        assert_eq!(parse_when("in 10 minutes", now), Some(at(21, 45)));
        assert_eq!(parse_when("tomorrow at 9", now), Some(at(9, 0) + CDuration::days(1)));
        assert_eq!(parse_when("tomorrow", now), Some(at(9, 0) + CDuration::days(1)));
        // 5pm already passed today, so it rolls to tomorrow.
        assert_eq!(parse_when("at 5pm", now), Some(at(17, 0) + CDuration::days(1)));
        assert_eq!(parse_when("at 23:15", now), Some(at(23, 15)));
        assert_eq!(parse_when("2026-12-24 09:00", now), Some(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(9, 0, 0).unwrap()));
        // 2026-12-18 is a Friday; "on monday" is three days later.
        assert_eq!(parse_when("on monday at 10am", now), Some(at(10, 0) + CDuration::days(3)));
        assert_eq!(parse_when("whenever", now), None);
    }

    #[test]
    fn a_reminder_rings_in_the_right_half_of_the_day() {
        let day = CDuration::days(1);
        assert_eq!(parse_when("at 5", at(14, 0)), Some(at(17, 0)), "the next five o'clock");
        assert_eq!(parse_when("today at 5", at(14, 0)), Some(at(17, 0)));
        assert_eq!(parse_when("at 9", at(8, 0)), Some(at(9, 0)));
        assert_eq!(parse_when("at 5", at(20, 0)), Some(at(5, 0) + day));
        assert_eq!(parse_when("at 5am", at(14, 0)), Some(at(5, 0) + day), "am is am");
        assert_eq!(parse_when("at 05:00", at(14, 0)), Some(at(5, 0) + day));
        assert_eq!(parse_when("tonight at 9", at(20, 0)), Some(at(21, 0)));
        assert_eq!(parse_when("tonight at 12", at(20, 0)), Some(at(0, 0) + day));
        assert_eq!(parse_when("tonight at 1", at(23, 0)), Some(at(1, 0) + day));
        assert_eq!(parse_when("tonight at 1", at(0, 30)), Some(at(1, 0)));
        assert_eq!(parse_when("tomorrow evening at 7", at(14, 0)), Some(at(19, 0) + day));
        assert_eq!(parse_when("this afternoon at 3", at(10, 0)), Some(at(15, 0)));
        assert_eq!(parse_when("this morning at 11", at(10, 0)), Some(at(11, 0)));
        assert_eq!(parse_when("5 baje", at(14, 0)), Some(at(17, 0)));
        assert_eq!(parse_when("shaam 7 baje", at(14, 0)), Some(at(19, 0)));
        assert_eq!(parse_when("kal subah", at(14, 0)), Some(at(9, 0) + day));
        let (task, when) = split_reminder("remind me at 5 to call mum", at(14, 0));
        assert_eq!((task.as_str(), when), ("call mum", Some(at(17, 0))));
        let (task, when) = split_reminder("remind me shaam 7 baje to call mum", at(14, 0));
        assert_eq!((task.as_str(), when), ("call mum", Some(at(19, 0))));
    }

    #[test]
    fn reminder_phrases_split_task_and_time() {
        let now = at(21, 35);
        let (task, when) = split_reminder("remind me to call mom in 10 minutes", now);
        assert_eq!(task, "call mom");
        assert_eq!(when, Some(at(21, 45)));
        let (task, when) = split_reminder("remind me in 2 hours to stretch", now);
        assert_eq!(task, "stretch");
        assert_eq!(when, Some(at(23, 35)));
        let (task, when) = split_reminder("remind me tomorrow at 8am to send the MOU draft", now);
        assert_eq!(task, "send the MOU draft");
        assert_eq!(when, Some(at(8, 0) + CDuration::days(1)));
        let (task, when) = split_reminder("remind me to water the plants", now);
        assert_eq!(task, "water the plants");
        assert!(when.is_none());
    }

    #[test]
    fn human_descriptions() {
        assert_eq!(format_duration(Duration::from_secs(600)), "10 minutes");
        assert_eq!(format_duration(Duration::from_secs(5400)), "1h 30m");
        assert_eq!(describe_due(1000, 1000 + 5), "now");
        assert_eq!(describe_due(1000 + 300, 1000), "in 5 minutes");
    }
}
