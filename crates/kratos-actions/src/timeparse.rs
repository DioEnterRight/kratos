//! Natural-language time parsing for timers and reminders.
//!
//! Durations: "10m", "90 seconds", "1h 30m", "an hour", "half an hour",
//! "two minutes", "1.5 hours". Moments: "in 10 minutes", "at 5pm",
//! "at 17:30", "tomorrow at 9", "tonight", "noon", "on friday at 10am",
//! "2026-12-24 09:00", "kal shaam 7 baje". A bare hour takes the half of the
//! day the sentence names, or else the next time the clock shows it. Everything works on naive local time so it can be
//! tested deterministically; callers convert with [`to_unix`].

use chrono::{Datelike, Duration as CDuration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Weekday};
use std::time::Duration;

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

/// Part of the day named next to a clock time ("tonight at 9", "shaam 7 baje").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayPart {
    Morning,
    Afternoon,
    Evening,
    Night,
}

pub fn day_part(word: &str) -> Option<DayPart> {
    Some(match word {
        "morning" | "mornings" | "subah" => DayPart::Morning,
        "afternoon" | "afternoons" | "dopahar" => DayPart::Afternoon,
        "evening" | "evenings" | "shaam" | "sham" => DayPart::Evening,
        "night" | "nights" | "raat" | "tonight" => DayPart::Night,
        _ => return None,
    })
}

/// True when a clock word fixes its half of the day itself: "5pm", "17:30", "09:00", "noon".
pub fn says_half(word: &str) -> bool {
    let w = word.trim().to_lowercase();
    w.ends_with("am")
        || w.ends_with("pm")
        || w.starts_with('0')
        || matches!(w.as_str(), "noon" | "midday" | "midnight")
        || parse_clock(&w).is_some_and(|t| t.hour() > 12)
}

/// Move a bare clock time into the part of day named with it ("evening at 7" is 19:00).
/// `explicit` times ([`says_half`]) stay as they are.
pub fn shift(time: NaiveTime, part: Option<DayPart>, explicit: bool) -> NaiveTime {
    let h = time.hour();
    if explicit {
        return time;
    }
    let h = match part {
        Some(DayPart::Afternoon | DayPart::Evening) if h < 12 => h + 12,
        Some(DayPart::Night) if (5..12).contains(&h) => h + 12,
        Some(DayPart::Night) if h == 12 => 0,
        _ => h,
    };
    time.with_hour(h).unwrap_or(time)
}

/// [`shift`] for a time without a "now" to compare with (every day, next
/// Monday): with no part of day named, a bare 1 to 6 means the afternoon.
pub fn usual(time: NaiveTime, part: Option<DayPart>, explicit: bool) -> NaiveTime {
    if !explicit && part.is_none() && (1..=6).contains(&time.hour()) {
        return time.with_hour(time.hour() + 12).unwrap_or(time);
    }
    shift(time, part, explicit)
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
        || day_part(w).is_some()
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
            | "aaj"
            | "kal"
            | "parso"
            | "baje"
            | "bajey"
            | "this"
            | "next"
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
    )
}

/// True for a word that counts time: "days", "min", "1h30m".
fn is_unit(word: &str) -> bool {
    unit_seconds(word).is_some()
        || word.starts_with(|c: char| c.is_ascii_digit()) && tokenize(word).last().is_some_and(|t| unit_seconds(t).is_some())
}

/// The amount of time a phrase counts from now ("in 2 days", "after an hour",
/// "a week from now"), and its other words.
fn counted_from_now<'a>(words: &[&'a str]) -> Option<(Duration, Vec<&'a str>)> {
    let but = |from: usize, to: usize| words[..from].iter().chain(&words[to..]).copied().collect();
    if let Some(end) = words.windows(2).position(|w| w == ["from", "now"]) {
        return (0..end).find_map(|start| Some((parse_duration(&words[start..end].join(" "))?, but(start, end + 2))));
    }
    let start = words.iter().position(|w| matches!(*w, "in" | "after"))?;
    // the longest amount; a bare number after it belongs to something else
    (start + 2..=words.len())
        .rev()
        .filter(|end| words[end - 1].parse::<f64>().is_err())
        .find_map(|end| Some((parse_duration(&words[start + 1..end].join(" "))?, but(start, end))))
}

/// Find a clock time anywhere in the words ("at 5pm", "9 am", "17:30", "7 baje"),
/// and whether it says its half of the day.
fn find_clock(words: &[&str]) -> Option<(NaiveTime, bool)> {
    for (i, w) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or("");
        if matches!(next, "am" | "pm" | "a.m." | "p.m.") {
            if let Some(t) = parse_clock(&format!("{w}{}", next.replace('.', ""))) {
                return Some((t, true));
            }
        }
        let prev = if i > 0 { words[i - 1] } else { "" };
        let looks_like_time = w.contains(':')
            || w.ends_with("am")
            || w.ends_with("pm")
            || matches!(*w, "noon" | "midday" | "midnight")
            || matches!(next, "baje" | "bajey" | "o'clock")
            || prev == "at"
            || day_part(prev).is_some();
        if looks_like_time {
            if let Some(t) = parse_clock(w) {
                return Some((t, says_half(w)));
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
    let lower = lower
        .replace("in the morning", "morning")
        .replace("in the afternoon", "afternoon")
        .replace("in the evening", "evening")
        .replace("at night", "night");
    let words: Vec<&str> = lower.split_whitespace().map(|w| w.trim_end_matches([',', '!'])).collect();
    if !words.iter().all(|w| known_time_word(w)) {
        return None;
    }

    // A phrase cut off in the middle ("at 5pm in 2") is not a moment.
    let cut_off = words.last().is_some_and(|w| matches!(*w, "in" | "at" | "on" | "after" | "from" | "by" | "this" | "next" | "and" | "of"));
    if cut_off {
        return None;
    }

    // "in 10 minutes", "10 minutes from now", "after 2 hours", "in 2 days at 5pm"
    let mut words = words;
    let mut in_days = None;
    if let Some((amount, rest)) = counted_from_now(&words) {
        let secs = amount.as_secs();
        if secs > 100 * 366 * 86_400 {
            return None;
        }
        let other_day = |w: &&str| weekday(w).is_some() || is_unit(w) || matches!(*w, "tomorrow" | "kal" | "parso" | "next");
        let other_day = rest.iter().any(other_day);
        let clocked = find_clock(&rest).is_some() || rest.iter().any(|w| day_part(w).is_some());
        if !clocked && !other_day {
            return Some(now + CDuration::milliseconds(amount.as_millis() as i64));
        }
        // "in 2 hours at 5pm" says two things: not guessed.
        if other_day || secs % 86_400 != 0 {
            return None;
        }
        in_days = Some((secs / 86_400) as i64);
        words = rest;
    } else if words.windows(2).any(|w| w[0] == "in" && (w[1].parse::<f64>().is_ok() || number_word(w[1]).is_some())) {
        return None;
    }
    // "next week at 5pm" names no day, "monday next week" does. An amount of
    // time nobody used means the phrase was not understood.
    let of_week = |i: usize, which: &str| i > 0 && words[i] == "week" && words[i - 1] == which;
    let next_week = (0..words.len()).any(|i| of_week(i, "next"));
    let on_weekday = words.iter().any(|w| weekday(w).is_some());
    if (0..words.len()).any(|i| is_unit(words[i]) && !(on_weekday && (of_week(i, "next") || of_week(i, "this")))) {
        return None;
    }

    let clock = find_clock(&words);
    let part = words.iter().find_map(|w| day_part(w));
    let today = now.date();
    let named_today = words.iter().any(|w| matches!(*w, "today" | "aaj"));
    let days_ahead = if in_days.is_some() {
        in_days
    } else if words.iter().any(|w| matches!(*w, "tomorrow" | "kal")) {
        Some(1)
    } else if words.contains(&"parso") {
        Some(2)
    } else {
        None
    };
    // A bare hour with nothing that says which half of the day.
    let vague = part.is_none() && clock.is_some_and(|(t, explicit)| !explicit && (1..12).contains(&t.hour()));
    let time = match clock {
        Some((t, explicit)) => shift(t, part, explicit),
        None => NaiveTime::from_hms_opt(
            match part {
                Some(DayPart::Night) => 20,
                Some(DayPart::Evening) => 18,
                Some(DayPart::Afternoon) => 15,
                Some(DayPart::Morning) | None => 9,
            },
            0,
            0,
        )?,
    };
    // "tomorrow night at 1" is the small hours after that night.
    let past_midnight = part == Some(DayPart::Night) && time.hour() < 5;
    let later_day = |days: i64| {
        let time = if vague { usual(time, None, false) } else { time };
        (today + CDuration::days(days + i64::from(past_midnight))).and_time(time)
    };
    // The first time today's clock still gets to show it.
    let still_today = || {
        let first = today.and_time(time);
        [Some(first), vague.then(|| first + CDuration::hours(12))].into_iter().flatten().find(|dt| *dt > now)
    };

    if let Some(wd) = words.iter().find_map(|w| weekday(w)) {
        let from = now.weekday().num_days_from_monday() as i64;
        if next_week {
            return Some(later_day(wd.num_days_from_monday() as i64 - from + 7));
        }
        let delta = (wd.num_days_from_monday() as i64 - from + 7) % 7;
        if delta > 0 {
            return Some(later_day(delta));
        }
        // Named today: it is still today's while the time lies ahead.
        let today_counts = (clock.is_some() || part.is_some()) && !words.contains(&"next");
        if today_counts && past_midnight {
            return Some(later_day(0));
        }
        return still_today().filter(|_| today_counts).or_else(|| Some(later_day(7)));
    }
    if let Some(days) = days_ahead {
        return Some(later_day(days));
    }
    if clock.is_none() {
        if part == Some(DayPart::Morning) && !named_today {
            return Some((today + CDuration::days(i64::from(now.hour() >= 9))).and_time(time));
        }
        if part.is_none() && !named_today {
            return None;
        }
    }
    // "at 9" in the evening means tomorrow morning.
    still_today().or_else(|| Some(today.and_time(time) + CDuration::days(1)))
}

/// Words next to a moment that count days or name a week ("next week" before
/// "at 5pm"): the moment is not the whole answer.
fn counts_days(run: &[&str], before: Option<&&str>) -> bool {
    let day = |w: &str| unit_seconds(w).is_some_and(|s| s >= 86_400.0) && w.len() > 1;
    let several = |w: &str| {
        w.parse::<f64>().is_ok() || matches!(w, "next" | "in" | "after") || !matches!(w, "a" | "an" | "one") && number_word(w).is_some()
    };
    // "a hotel for 3 days" is what the reminder is about
    if before.is_some_and(|w| w.eq_ignore_ascii_case("for")) {
        return false;
    }
    run.last() == Some(&"from")
        || run.windows(2).any(|w| if day(w[0]) { matches!(w[1], "from" | "after") } else { day(w[1]) && several(w[0]) })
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
                "in" | "at"
                    | "on"
                    | "tomorrow"
                    | "tonight"
                    | "today"
                    | "after"
                    | "this"
                    | "next"
                    | "noon"
                    | "midnight"
                    | "aaj"
                    | "kal"
                    | "parso"
                    | "subah"
                    | "dopahar"
                    | "shaam"
                    | "sham"
                    | "raat"
            ) || weekday(&first).is_some()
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
            // Time words left over around it that say something else: ask, never guess.
            let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
            let lower: Vec<&str> = lower.iter().map(|w| w.trim_end_matches([',', '!'])).collect();
            let from = lower[..start].iter().rposition(|w| !known_time_word(w)).map_or(0, |i| i + 1);
            let to = lower[end..].iter().position(|w| !known_time_word(w)).map_or(lower.len(), |i| end + i);
            let unsure = counts_days(&lower[from..start], from.checked_sub(1).and_then(|i| lower.get(i)))
                || counts_days(&lower[end..to], None)
                || find_clock(&lower[end..to]).is_some();
            let (start, end, dt) = if unsure { (from, to, None) } else { (start, end, Some(dt)) };
            let mut task: Vec<&str> = words[..start].to_vec();
            task.extend_from_slice(&words[end..]);
            let mut task = task.join(" ");
            for lead in ["to ", "that "] {
                if task.to_lowercase().starts_with(lead) {
                    task = task[lead.len()..].to_string();
                }
            }
            (task.trim().trim_end_matches(['.', '!']).to_string(), dt)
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

/// "in 5 minutes", "at 5:30 PM", "tomorrow at 9:00 AM": a short description of a
/// due time that always says which half of the day it means.
pub fn describe_due(due_unix: i64, now_unix: i64) -> String {
    let delta = due_unix - now_unix;
    if delta < -LATE_SECS {
        return format!("was due {}", clock_phrase(due_unix, now_unix));
    }
    if delta <= 0 {
        return "now".into();
    }
    if delta < 90 {
        return format!("in {delta} seconds");
    }
    if delta < 90 * 60 {
        return format!("in {} minutes", (delta + 30) / 60);
    }
    clock_phrase(due_unix, now_unix)
}

/// Past its time by more than this, a reminder is late rather than due now.
pub const LATE_SECS: i64 = 120;

/// "at 5:30 PM", "tomorrow at 9:00 AM", "on Mon 21 Dec at 5:30 PM".
fn clock_phrase(due_unix: i64, now_unix: i64) -> String {
    let when = Local.timestamp_opt(due_unix, 0).single();
    let today = Local.timestamp_opt(now_unix, 0).single().map(|t| t.date_naive());
    match when {
        Some(t) if today == Some(t.date_naive()) => format!("at {}", t.format("%-I:%M %p")),
        Some(t) if today.and_then(|d| d.succ_opt()) == Some(t.date_naive()) => format!("tomorrow at {}", t.format("%-I:%M %p")),
        Some(t) => format!("on {}", t.format("%a %d %b at %-I:%M %p")),
        None => format!("at unix time {due_unix}"),
    }
}

/// Open reminders in one line, soonest first: what lies ahead, and what was
/// announced but never marked done. `None` when there is nothing to say.
pub fn reminders_line(open: &[&kratos_memory::Reminder], now_unix: i64) -> Option<String> {
    let (overdue, ahead): (Vec<&kratos_memory::Reminder>, Vec<_>) = open.iter().copied().partition(|r| now_unix - r.due_at > LATE_SECS);
    let count = |n: usize| format!("{n} reminder{}", if n == 1 { "" } else { "s" });
    let say = |r: &kratos_memory::Reminder| format!("{} {}", r.text.trim_end_matches('.'), describe_due(r.due_at, now_unix));
    let mut parts = Vec::new();
    if let Some(next) = ahead.first() {
        parts.push(format!("{} ahead; next: {}.", count(ahead.len()), say(next)));
    }
    if let Some(latest) = overdue.last() {
        parts.push(format!("{} not marked done; latest: {}.", count(overdue.len()), say(latest)));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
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
    fn a_spoken_hour_lands_in_the_half_of_day_that_was_meant() {
        let days = |n: i64| CDuration::days(n);
        // no half named: the next time the clock shows it
        assert_eq!(parse_when("at 5", at(14, 0)), Some(at(17, 0)));
        assert_eq!(parse_when("at 9", at(8, 0)), Some(at(9, 0)));
        assert_eq!(parse_when("at 9", at(21, 35)), Some(at(9, 0) + days(1)));
        assert_eq!(parse_when("today at 5:30", at(14, 0)), Some(at(17, 30)));
        // a named part of the day decides
        assert_eq!(parse_when("tonight at 9", at(18, 0)), Some(at(21, 0)));
        assert_eq!(parse_when("tonight at 12", at(18, 0)), Some(at(0, 0) + days(1)));
        assert_eq!(parse_when("tomorrow evening at 8", at(18, 0)), Some(at(20, 0) + days(1)));
        assert_eq!(parse_when("tomorrow night at 1", at(18, 0)), Some(at(1, 0) + days(2)));
        assert_eq!(parse_when("this afternoon at 3", at(10, 0)), Some(at(15, 0)));
        assert_eq!(parse_when("this morning at 11", at(9, 30)), Some(at(11, 0)));
        assert_eq!(parse_when("at 5 in the morning", at(14, 0)), Some(at(5, 0) + days(1)));
        assert_eq!(parse_when("at 9 at night", at(14, 0)), Some(at(21, 0)));
        // another day has no "next": 1 to 6 are afternoon hours, 9 is the morning
        assert_eq!(parse_when("tomorrow at 5", at(14, 0)), Some(at(17, 0) + days(1)));
        assert_eq!(parse_when("tomorrow at 9", at(14, 0)), Some(at(9, 0) + days(1)));
        // a time that says its half is never moved
        assert_eq!(parse_when("at 05:00", at(14, 0)), Some(at(5, 0) + days(1)));
        assert_eq!(parse_when("tomorrow at 5am", at(14, 0)), Some(at(5, 0) + days(1)));
        assert_eq!(parse_when("tonight at 21:15", at(14, 0)), Some(at(21, 15)));
    }

    #[test]
    fn todays_weekday_is_today_while_the_time_is_ahead() {
        // 2026-12-18 is a Friday
        assert_eq!(parse_when("on friday at 5pm", at(9, 0)), Some(at(17, 0)));
        assert_eq!(parse_when("friday evening at 7", at(9, 0)), Some(at(19, 0)));
        assert_eq!(parse_when("on friday at 5pm", at(18, 0)), Some(at(17, 0) + CDuration::days(7)));
        assert_eq!(parse_when("next friday at 5pm", at(9, 0)), Some(at(17, 0) + CDuration::days(7)));
        assert_eq!(parse_when("on friday", at(8, 0)), Some(at(9, 0) + CDuration::days(7)));
    }

    #[test]
    fn days_from_now_keep_their_clock_time() {
        let now = at(9, 0);
        let days = |n: i64| CDuration::days(n);
        assert_eq!(parse_when("in 2 days at 5pm", now), Some(at(17, 0) + days(2)));
        assert_eq!(parse_when("at 5pm in 2 days", now), Some(at(17, 0) + days(2)));
        assert_eq!(parse_when("2 days from now at 5pm", now), Some(at(17, 0) + days(2)));
        assert_eq!(parse_when("in 3 days at 9", at(14, 0)), Some(at(9, 0) + days(3)));
        assert_eq!(parse_when("in 3 days 9 am", at(14, 0)), Some(at(9, 0) + days(3)));
        assert_eq!(parse_when("in a week at noon", now), Some(at(12, 0) + days(7)));
        assert_eq!(parse_when("in 2 days in the evening", now), Some(at(18, 0) + days(2)));
        assert_eq!(parse_when("in 2 days", now), Some(now + days(2)));
        assert_eq!(parse_when("in an hour and a half", now), Some(at(10, 30)));
        assert_eq!(parse_when("10 minutes from now", now), Some(at(9, 10)));
        // 2026-12-18 is a Friday
        assert_eq!(parse_when("monday next week at 10am", now), Some(at(10, 0) + days(3)));
        assert_eq!(parse_when("friday next week at 10am", now), Some(at(10, 0) + days(7)));
        for unclear in ["next week at 5pm", "in 2 hours at 5pm", "in 1.5 days at 5pm", "in 2 days on monday", "at 5pm in 2", "at 5pm in"] {
            assert_eq!(parse_when(unclear, now), None, "{unclear}");
        }
    }

    #[test]
    fn a_reminder_never_drops_part_of_the_time() {
        let now = at(9, 0);
        let split = |text: &str| split_reminder(text, now);
        let (rent, days) = ("pay rent".to_string(), |n: i64| CDuration::days(n));
        assert_eq!(split("remind me in 2 days at 5pm to pay rent"), (rent.clone(), Some(at(17, 0) + days(2))));
        assert_eq!(split("remind me to pay rent in 3 days at 9"), (rent.clone(), Some(at(9, 0) + days(3))));
        // not clear: the caller asks when
        for unclear in ["next week at 5pm", "in 1.5 days at 5pm", "in 2 hours at 5pm", "a week from tomorrow at 5pm"] {
            assert_eq!(split(&format!("remind me {unclear} to pay rent")), (rent.clone(), None), "{unclear}");
        }
        // a time or a number of days can be what it is about
        assert_eq!(split("remind me to meet Bob at 5pm in 2 hours"), ("meet Bob at 5pm".into(), Some(at(11, 0))));
        assert_eq!(split("remind me to book a hotel for 3 days at 5pm"), ("book a hotel for 3 days".into(), Some(at(17, 0))));
        assert_eq!(split("remind me to review my day at 9pm"), ("review my day".into(), Some(at(21, 0))));
    }

    #[test]
    fn hinglish_moments() {
        assert_eq!(parse_when("5 baje", at(14, 0)), Some(at(17, 0)));
        assert_eq!(parse_when("shaam 7 baje", at(14, 0)), Some(at(19, 0)));
        assert_eq!(parse_when("kal subah", at(14, 0)), Some(at(9, 0) + CDuration::days(1)));
        assert_eq!(parse_when("kal subah 6 baje", at(14, 0)), Some(at(6, 0) + CDuration::days(1)));
        let (task, when) = split_reminder("remind me shaam 7 baje to call mum", at(14, 0));
        assert_eq!((task.as_str(), when), ("call mum", Some(at(19, 0))));
        let (task, when) = split_reminder("remind me tonight at 9 to lock up", at(18, 0));
        assert_eq!((task.as_str(), when), ("lock up", Some(at(21, 0))));
    }

    #[test]
    fn a_due_time_says_its_half_of_the_day() {
        let now = to_unix(at(9, 0));
        assert_eq!(describe_due(to_unix(at(17, 0)), now), "at 5:00 PM");
        assert_eq!(describe_due(to_unix(at(5, 0) + CDuration::days(1)), now), "tomorrow at 5:00 AM");
        assert_eq!(describe_due(to_unix(at(17, 30) + CDuration::days(3)), now), "on Mon 21 Dec at 5:30 PM");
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
        assert!(describe_due(1000, 1000 + 7200).starts_with("was due "));
        assert_eq!(describe_due(1000 + 300, 1000), "in 5 minutes");
    }
}
