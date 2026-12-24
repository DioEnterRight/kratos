//! Natural-language routine parsing (English and Hinglish).
//!
//! "every morning at 9 open github and read my calendar",
//! "when I plug in my headphones play lofi", "tell me when battery is below
//! 20%", "jab main vs code kholun dnd on karo", "roz subah 9 baje github kholo".
//!
//! The parser finds the trigger clause anywhere in the sentence, and the
//! rest becomes the action: each part runs through the offline intent engine
//! and becomes a capability step when it is an unambiguous command, a spoken
//! line for "tell me" / "remind me to …", or a directive for the agent. When
//! the trigger cannot be understood the caller gets an error naming the
//! structured form, so a language model can retry with `{trigger, steps}`.

use super::schedule::Schedule;
use super::{Routine, Step, Trigger};
use crate::intent::{self, Intent, IntentContext};
use chrono::NaiveTime;
use serde_json::json;

/// Words that start an action clause.
const VERBS: &[&str] = &[
    "open",
    "launch",
    "start",
    "play",
    "pause",
    "resume",
    "stop",
    "turn",
    "switch",
    "set",
    "mute",
    "unmute",
    "tell",
    "say",
    "speak",
    "remind",
    "notify",
    "alert",
    "warn",
    "let",
    "read",
    "show",
    "check",
    "run",
    "lock",
    "close",
    "dim",
    "brighten",
    "enable",
    "disable",
    "put",
    "give",
    "send",
    "search",
    "brief",
    "take",
    "go",
    "find",
    "make",
    "clean",
    "purge",
    "trim",
    "focus",
    "change",
    "increase",
    "decrease",
    "raise",
    "lower",
    "volume",
    "brightness",
    "kholo",
    "chalao",
    "bajao",
    "bolo",
    "batao",
    "band",
    "karo",
    "laga",
    "lagao",
];

const HEADPHONE_WORDS: &[&str] =
    &["headphones", "headphone", "earphones", "earphone", "headset", "earbuds", "buds", "airpods", "handsfree"];

fn is_verb(w: &str) -> bool {
    VERBS.contains(&w)
}

/// True when the sentence asks for a recurring or event-driven routine.
/// Questions ("when is my meeting") and one-shot reminders are left alone.
pub fn looks_like_routine(cleaned: &str) -> bool {
    let t = cleaned.trim();
    let words: Vec<&str> = t.split_whitespace().map(|w| w.trim_matches(|c: char| c == ',' || c == '.')).collect();
    let Some(first) = words.first().copied() else { return false };
    if matches!(first, "routine" | "routines") && words.len() > 2 {
        return true;
    }
    if t.starts_with("create a routine")
        || t.starts_with("new routine")
        || t.starts_with("add a routine")
        || t.starts_with("make a routine")
    {
        return true;
    }
    let question = |i: usize| {
        matches!(words.get(i + 1).copied(), Some("is" | "was" | "did" | "does" | "do" | "will" | "are" | "were" | "should" | "can"))
    };
    let recurring = ["every", "everyday", "daily", "roz", "rozana", "har", "whenever", "each"];
    for (i, w) in words.iter().enumerate() {
        if recurring.contains(w) && !question(i) {
            // "har" needs a time unit after it ("har din", "har ghante").
            if *w == "har" && !matches!(words.get(i + 1).copied(), Some("din" | "roz" | "ghante" | "ghanta" | "subah" | "shaam" | "raat")) {
                continue;
            }
            return has_action(&words, i) && parse(t).is_ok();
        }
        if matches!(*w, "when" | "jab") && !question(i) {
            return has_action(&words, i) && parse(t).is_ok();
        }
    }
    false
}

fn has_action(words: &[&str], trigger_at: usize) -> bool {
    words.iter().enumerate().any(|(i, w)| i != trigger_at && is_verb(w))
}

/// Parse a sentence into a routine draft (id 0, enabled).
pub fn parse(text: &str) -> Result<Routine, String> {
    let cleaned = intent::clean(text);
    let mut t = cleaned.as_str();
    for prefix in ["create a routine", "add a routine", "make a routine", "new routine", "routine"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            t = rest.trim_start_matches([' ', ':', ',', '-']).trim_start_matches("to ").trim();
            break;
        }
    }
    let tokens = tokenize(t);
    let (trigger, start, end) = find_trigger(&tokens).ok_or_else(|| {
        "I could not tell when to run it. Say \"every day at 9 …\", \"when I open VS Code …\" or \"when battery is below 20% …\", \
         or pass {trigger, steps}."
            .to_string()
    })?;
    trigger.validate()?;
    let mut action: Vec<String> = tokens[..start].to_vec();
    action.extend(tokens[end..].iter().cloned());
    let action_text = action.join(" ").replace(" ,", ",").trim_matches([' ', ',']).to_string();
    if action_text.is_empty() {
        return Err(format!("Got the trigger ({}), but what should I do then?", trigger.describe()));
    }
    let steps = steps_for(&action_text, &trigger);
    let name = name_for(&trigger, &steps, t);
    let routine = Routine {
        id: 0,
        name,
        trigger,
        steps,
        enabled: true,
        cooldown_secs: 0,
        source: text.trim().to_string(),
        last_run: None,
        run_count: 0,
    };
    routine.validate()?;
    Ok(routine)
}

fn tokenize(t: &str) -> Vec<String> {
    let spaced = t.replace(',', " , ").replace(" & ", " and ");
    spaced
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| c == '.' || c == '!' || c == '?' || c == '"').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

fn get(tokens: &[String], i: usize) -> &str {
    tokens.get(i).map(String::as_str).unwrap_or("")
}

/// `(trigger, first token, one past the last token)`.
fn find_trigger(tokens: &[String]) -> Option<(Trigger, usize, usize)> {
    for i in 0..tokens.len() {
        let w = get(tokens, i);
        let parsed = match w {
            "every" | "everyday" | "daily" | "each" | "roz" | "rozana" | "har" | "on" | "weekdays" | "weekends" => schedule_at(tokens, i),
            "at" => time_first(tokens, i),
            "when" | "whenever" | "jab" | "if" | "once" => event_at(tokens, i),
            _ => None,
        };
        if let Some((trigger, end)) = parsed {
            return Some((trigger, i, end));
        }
    }
    None
}

/// Part of day that shifts a bare hour ("every evening at 7" → 19:00).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DayPart {
    Morning,
    Afternoon,
    Evening,
    Night,
}

fn day_part(w: &str) -> Option<DayPart> {
    Some(match w {
        "morning" | "mornings" | "subah" => DayPart::Morning,
        "afternoon" | "afternoons" | "dopahar" => DayPart::Afternoon,
        "evening" | "evenings" | "shaam" | "sham" => DayPart::Evening,
        "night" | "nights" | "raat" | "tonight" => DayPart::Night,
        _ => return None,
    })
}

fn default_time(part: Option<DayPart>) -> NaiveTime {
    let h = match part {
        Some(DayPart::Morning) | None => 9,
        Some(DayPart::Afternoon) => 14,
        Some(DayPart::Evening) => 19,
        Some(DayPart::Night) => 22,
    };
    NaiveTime::from_hms_opt(h, 0, 0).unwrap_or_default()
}

pub(crate) fn shift(time: NaiveTime, part: Option<DayPart>, had_meridiem: bool) -> NaiveTime {
    use chrono::Timelike;
    let h = time.hour();
    if had_meridiem || h >= 12 {
        return time;
    }
    let h = match part {
        Some(DayPart::Afternoon | DayPart::Evening) if h < 12 => h + 12,
        Some(DayPart::Night) if (5..12).contains(&h) => h + 12,
        _ => h,
    };
    time.with_hour(h).unwrap_or(time)
}

/// A clock time at `i` ("9", "9am", "9 am", "9:30", "21:30", "9 baje", "noon").
/// Returns the time, whether it carried am/pm, and the index after it.
fn clock_at(tokens: &[String], i: usize) -> Option<(NaiveTime, bool, usize)> {
    let w = get(tokens, i).replace('.', ":");
    if w.is_empty() {
        return None;
    }
    let next = get(tokens, i + 1);
    if matches!(next, "am" | "pm") {
        let t = crate::timeparse::parse_clock(&format!("{w}{next}"))?;
        return Some((t, true, i + 2));
    }
    let looks = w.chars().next().is_some_and(|c| c.is_ascii_digit()) || matches!(w.as_str(), "noon" | "midnight" | "midday");
    if !looks {
        return None;
    }
    let t = crate::timeparse::parse_clock(&w)?;
    let meridiem = w.ends_with("am") || w.ends_with("pm") || matches!(w.as_str(), "noon" | "midnight" | "midday");
    let mut end = i + 1;
    if matches!(get(tokens, end), "baje" | "o'clock" | "oclock" | "bajey") {
        end += 1;
    }
    Some((t, meridiem, end))
}

fn hhmm(t: NaiveTime) -> String {
    t.format("%H:%M").to_string()
}

fn weekday_of(w: &str) -> Option<u8> {
    Some(match w.trim_end_matches('s') {
        "monday" | "mon" | "somvar" => 0,
        "tuesday" | "tue" | "mangalvar" => 1,
        "wednesday" | "wed" | "budhvar" => 2,
        "thursday" | "thu" | "guruvar" => 3,
        "friday" | "fri" | "shukravar" => 4,
        "saturday" | "sat" | "shanivar" => 5,
        "sunday" | "sun" | "ravivar" | "itvar" => 6,
        _ => return None,
    })
}

/// Number words used in intervals ("every two hours").
fn small_number(w: &str) -> Option<u32> {
    w.parse().ok().or(match w {
        "a" | "an" | "one" | "ek" => Some(1),
        "two" | "do" => Some(2),
        "three" | "teen" => Some(3),
        "four" | "char" => Some(4),
        "five" | "paanch" => Some(5),
        "six" => Some(6),
        "ten" | "das" => Some(10),
        "fifteen" => Some(15),
        "twenty" => Some(20),
        "thirty" => Some(30),
        "forty-five" => Some(45),
        _ => None,
    })
}

fn schedule_at(tokens: &[String], i: usize) -> Option<(Trigger, usize)> {
    let mut j = i;
    let first = get(tokens, j);
    let mut days: Option<Vec<u8>> = None;
    let mut part: Option<DayPart> = None;
    match first {
        "every" | "each" | "har" | "on" => {
            j += 1;
            let w = get(tokens, j);
            // Intervals: every 30 minutes, every hour, every two hours, har ghante.
            if matches!(w, "hour" | "ghante" | "ghanta") {
                return Some((Trigger::Schedule { schedule: Schedule::Interval { minutes: 60 } }, j + 1));
            }
            if w == "half" && get(tokens, j + 1) == "hour" {
                return Some((Trigger::Schedule { schedule: Schedule::Interval { minutes: 30 } }, j + 2));
            }
            if let Some(n) = small_number(w).filter(|_| first != "on") {
                let unit = get(tokens, j + 1);
                let minutes = match unit {
                    "minutes" | "minute" | "mins" | "min" | "minat" => n,
                    "hours" | "hour" | "hrs" | "hr" | "ghante" => n * 60,
                    "days" | "day" => n * 24 * 60,
                    _ => 0,
                };
                if minutes > 0 {
                    return Some((Trigger::Schedule { schedule: Schedule::Interval { minutes } }, j + 2));
                }
            }
            match w {
                "day" | "din" | "roz" | "single" => {
                    j += 1;
                    if get(tokens, j) == "day" {
                        j += 1;
                    }
                }
                "weekday" | "weekdays" => {
                    days = Some(vec![0, 1, 2, 3, 4]);
                    j += 1;
                }
                "weekend" | "weekends" => {
                    days = Some(vec![5, 6]);
                    j += 1;
                }
                _ => {
                    if let Some(p) = day_part(w) {
                        part = Some(p);
                        j += 1;
                    } else if weekday_of(w).is_some() {
                        let mut list = Vec::new();
                        while let Some(d) = weekday_of(get(tokens, j)) {
                            list.push(d);
                            j += 1;
                            if matches!(get(tokens, j), "and" | "," | "or") && weekday_of(get(tokens, j + 1)).is_some() {
                                j += 1;
                            }
                        }
                        days = Some(list);
                    } else {
                        return None;
                    }
                }
            }
        }
        "everyday" | "daily" | "roz" | "rozana" => j += 1,
        "weekdays" => {
            days = Some(vec![0, 1, 2, 3, 4]);
            j += 1;
        }
        "weekends" => {
            days = Some(vec![5, 6]);
            j += 1;
        }
        _ => return None,
    }
    // Optional part of day after the period ("every day in the morning", "roz subah").
    if get(tokens, j) == "in" && get(tokens, j + 1) == "the" && day_part(get(tokens, j + 2)).is_some() {
        part = day_part(get(tokens, j + 2));
        j += 3;
    } else if let Some(p) = day_part(get(tokens, j)) {
        part = Some(p);
        j += 1;
    }
    let mut time = None;
    if matches!(get(tokens, j), "at" | "around" | "by") {
        if let Some((t, meridiem, end)) = clock_at(tokens, j + 1) {
            time = Some(shift(t, part, meridiem));
            j = end;
        }
    } else if let Some((t, meridiem, end)) = clock_at(tokens, j) {
        time = Some(shift(t, part, meridiem));
        j = end;
    }
    // Hindi order: "roz 9 baje subah".
    if let Some(p) = day_part(get(tokens, j)) {
        if let Some(t) = time {
            time = Some(shift(t, Some(p), false));
        }
        part = Some(p);
        j += 1;
    }
    let at = hhmm(time.unwrap_or_else(|| default_time(part)));
    let schedule = match days {
        Some(days) if !days.is_empty() => Schedule::Week { days, at },
        _ => Schedule::Day { at },
    };
    Some((Trigger::Schedule { schedule }, j))
}

/// "at 9 every day …", "at 7 pm on weekdays …".
fn time_first(tokens: &[String], i: usize) -> Option<(Trigger, usize)> {
    let (t, meridiem, end) = clock_at(tokens, i + 1)?;
    let mut j = end;
    let mut part = None;
    if let Some(p) = day_part(get(tokens, j)) {
        part = Some(p);
        j += 1;
    }
    let (trigger, after) = schedule_at(tokens, j)?;
    let Trigger::Schedule { schedule } = trigger else { return None };
    let at = hhmm(shift(t, part, meridiem));
    let schedule = match schedule {
        Schedule::Day { .. } => Schedule::Day { at },
        Schedule::Week { days, .. } => Schedule::Week { days, at },
        other => other,
    };
    Some((Trigger::Schedule { schedule }, after))
}

/// Skip "i", "my", "the", "a", "main", "mera" ….
fn skip_filler(tokens: &[String], mut j: usize) -> usize {
    while matches!(
        get(tokens, j),
        "i" | "i'm"
            | "im"
            | "my"
            | "the"
            | "a"
            | "an"
            | "main"
            | "mai"
            | "mera"
            | "meri"
            | "mere"
            | "me"
            | "is"
            | "am"
            | "are"
            | "it"
            | "gets"
            | "get"
            | "goes"
            | "go"
    ) {
        j += 1;
    }
    j
}

/// Index of the first action verb at or after `from` (or a comma).
fn clause_end(tokens: &[String], from: usize) -> usize {
    (from..tokens.len()).find(|k| get(tokens, *k) == "," || get(tokens, *k) == "then" || is_verb(get(tokens, *k))).unwrap_or(tokens.len())
}

fn number_percent(tokens: &[String], j: usize) -> Option<(u8, usize)> {
    let w = get(tokens, j).trim_end_matches('%');
    let n: u8 = w.parse().ok()?;
    let mut end = j + 1;
    if matches!(get(tokens, end), "%" | "percent" | "per" | "pc") {
        end += 1;
        if get(tokens, end) == "cent" {
            end += 1;
        }
    }
    Some((n, end))
}

fn folder_for(word: &str) -> Option<String> {
    let home = crate::host::home_dir();
    let name = match word {
        "downloads" | "download" => "Downloads",
        "desktop" => "Desktop",
        "documents" | "document" | "docs" => "Documents",
        "pictures" | "photos" | "screenshots" => "Pictures",
        "music" => "Music",
        "videos" => "Videos",
        _ => return None,
    };
    Some(home.join(name).to_string_lossy().to_string())
}

fn event_at(tokens: &[String], i: usize) -> Option<(Trigger, usize)> {
    let j = skip_filler(tokens, i + 1);
    let w = get(tokens, j);
    let rest: Vec<&str> = tokens[j..].iter().map(String::as_str).collect();
    let has = |words: &[&str]| rest.iter().take(8).any(|r| words.contains(r));

    // Battery.
    if matches!(w, "battery" | "charge" | "charging") {
        let mut k = j + 1;
        while matches!(get(tokens, k), "is" | "goes" | "drops" | "falls" | "gets" | "level" | "hits" | "reaches" | "at") {
            k += 1;
        }
        let dir = get(tokens, k);
        let (below, k) = match dir {
            "below" | "under" | "lower" | "beneath" => (Some(true), k + 1),
            "less" | "kam" => (Some(true), k + 1),
            "above" | "over" | "more" | "higher" => (Some(false), k + 1),
            "low" => return Some((Trigger::BatteryBelow { percent: 20 }, k + 1)),
            "critical" => return Some((Trigger::BatteryBelow { percent: 10 }, k + 1)),
            "full" => return Some((Trigger::BatteryAbove { percent: 100 }, k + 1)),
            _ => (None, k),
        };
        let k = if matches!(get(tokens, k), "than" | "se") { k + 1 } else { k };
        if let Some((n, end)) = number_percent(tokens, k) {
            // Hindi: "battery 20 se kam".
            let (below, end) = match (below, get(tokens, end), get(tokens, end + 1)) {
                (None, "se", "kam") => (Some(true), end + 2),
                (None, "se", "zyada") => (Some(false), end + 2),
                (b, _, _) => (b, end),
            };
            let end = if matches!(get(tokens, end), "ho" | "hai" | "jaye" | "jaaye") { end + 1 } else { end };
            return Some((
                if below.unwrap_or(true) { Trigger::BatteryBelow { percent: n } } else { Trigger::BatteryAbove { percent: n } },
                end,
            ));
        }
        return None;
    }
    // Charger / power.
    let plug = matches!(w, "plug" | "plugin" | "connect" | "insert" | "attach" | "pair" | "lagaun" | "lagau");
    let unplug = matches!(w, "unplug" | "disconnect" | "remove" | "eject" | "detach" | "unpair");
    if has(&["charger", "power", "adapter", "ac"])
        && (plug || unplug || has(&["connected", "plugged", "disconnected", "unplugged", "removed"]))
    {
        let end = clause_end(tokens, j + 1)
            .max((j..tokens.len()).find(|k| matches!(get(tokens, *k), "charger" | "power" | "adapter")).map(|k| k + 1).unwrap_or(j + 1));
        let off = unplug || has(&["disconnected", "unplugged", "removed"]);
        return Some((if off { Trigger::PowerUnplugged } else { Trigger::PowerPlugged }, end_after(tokens, end)));
    }
    // Headphones / audio.
    if has(HEADPHONE_WORDS) && (plug || unplug || has(&["connected", "plugged", "disconnected", "unplugged", "in", "on", "connect"])) {
        let at = (j..tokens.len()).find(|k| HEADPHONE_WORDS.contains(&get(tokens, *k))).unwrap_or(j);
        let off = unplug || has(&["disconnected", "unplugged", "removed"]);
        let end = end_after(tokens, at + 1);
        return Some((
            if off { Trigger::AudioRemoved { name: None, output: true } } else { Trigger::AudioArrived { name: None, output: true } },
            end,
        ));
    }
    // Wi-Fi join ("when I connect to HomeNet wifi").
    if matches!(w, "connect" | "join" | "joined" | "connected") && has(&["wifi", "wi-fi", "network"]) && !has(&["charger", "usb"]) {
        let mut k = j + 1;
        if get(tokens, k) == "to" {
            k += 1;
        }
        k = skip_filler(tokens, k);
        let stop = (k..tokens.len()).find(|x| matches!(get(tokens, *x), "wifi" | "wi-fi" | "network")).unwrap_or(k);
        let ssid: Vec<&str> = tokens[k..stop].iter().map(String::as_str).collect();
        let ssid = (!ssid.is_empty()).then(|| ssid.join(" "));
        return Some((Trigger::WifiJoined { ssid }, end_after(tokens, stop + 1)));
    }
    // USB / drives / generic devices.
    if plug || unplug {
        let mut k = j + 1;
        if get(tokens, k) == "in" {
            k += 1;
        }
        k = skip_filler(tokens, k);
        let end = clause_end(tokens, k);
        let name: Vec<&str> =
            tokens[k..end].iter().map(String::as_str).filter(|w| !matches!(*w, "in" | "drive" | "device" | "stick")).collect();
        let generic = name.is_empty() || name.iter().any(|w| matches!(*w, "usb" | "pendrive" | "pen" | "flash" | "thumb" | "external"));
        let filter = (!generic).then(|| name.join(" "));
        let end = end_after(tokens, end);
        return Some((if unplug { Trigger::DeviceRemoved { name: filter } } else { Trigger::DeviceArrived { name: filter } }, end));
    }
    // Network.
    if matches!(w, "internet" | "wifi" | "wi-fi" | "network" | "net" | "connection") {
        let k = j + 1;
        let tail: Vec<&str> = tokens[k..tokens.len().min(k + 4)].iter().map(String::as_str).collect();
        let down = tail.iter().any(|t| {
            matches!(*t, "down" | "drops" | "disconnects" | "lost" | "dies" | "fails" | "goes" | "chala" | "gaya" | "off" | "out")
        }) && !tail.contains(&"back");
        let up = tail.iter().any(|t| matches!(*t, "back" | "returns" | "reconnects" | "restored" | "connects" | "up" | "aaye" | "aa"));
        let end = end_after(
            tokens,
            (k..tokens.len())
                .find(|x| is_verb(get(tokens, *x)) && !matches!(get(tokens, *x), "go" | "turn"))
                .unwrap_or(tokens.len())
                .min(k + 4),
        );
        if down {
            return Some((Trigger::NetworkDown, end));
        }
        if up {
            return Some((Trigger::NetworkUp, end));
        }
        return None;
    }
    // Session.
    if matches!(w, "unlock" | "unlocked") {
        let end = clause_end(tokens, j + 1);
        return Some((Trigger::Unlock, end_after(tokens, end)));
    }
    if matches!(w, "log" | "login" | "sign" | "boot" | "startup" | "pc" | "computer" | "laptop" | "kratos" | "windows")
        && has(&["in", "on", "login", "starts", "start", "boots", "startup", "up", "khule"])
    {
        let end = (j..tokens.len().min(j + 5))
            .rev()
            .find(|k| matches!(get(tokens, *k), "in" | "on" | "starts" | "start" | "boots" | "startup" | "up" | "login"))
            .map(|k| k + 1)
            .unwrap_or(j + 1);
        return Some((Trigger::Login, end_after(tokens, end)));
    }
    // Idle / return.
    if matches!(w, "idle" | "away" | "afk" | "inactive") || (w == "leave" && !has(&["wifi", "network"])) {
        let mut k = j + 1;
        let mut minutes = 5;
        if get(tokens, k) == "for" {
            k += 1;
        }
        if let Some(n) = small_number(get(tokens, k)) {
            if matches!(get(tokens, k + 1), "minutes" | "minute" | "mins" | "min") {
                minutes = n;
                k += 2;
            } else if matches!(get(tokens, k + 1), "hours" | "hour") {
                minutes = n * 60;
                k += 2;
            }
        }
        return Some((Trigger::Idle { minutes }, end_after(tokens, k)));
    }
    if matches!(w, "come" | "back" | "return" | "returns") {
        let k = if get(tokens, j + 1) == "back" { j + 2 } else { j + 1 };
        let k = if matches!(get(tokens, k), "to" | "at") { skip_filler(tokens, k + 1) + 1 } else { k };
        return Some((Trigger::Return, end_after(tokens, k.min(tokens.len()))));
    }
    // Files.
    if has(&["file", "files", "folder", "something"])
        && has(&["changes", "change", "changed", "added", "appears", "lands", "arrives", "new", "saved", "downloaded"])
    {
        let at = (j..tokens.len()).find(|k| folder_for(get(tokens, *k)).is_some() || get(tokens, *k).contains(['\\', '/']));
        if let Some(at) = at {
            let word = get(tokens, at);
            let path = folder_for(word).unwrap_or_else(|| word.to_string());
            let end = clause_end(tokens, at + 1);
            return Some((Trigger::FileChanged { path }, end_after(tokens, end)));
        }
        return None;
    }
    // Apps: "when i open vs code", "when chrome opens", "when i close spotify", "jab main code kholun".
    let opens = ["open", "launch", "start", "run", "kholun", "kholu", "kholta", "chalaun"];
    let closes = ["close", "quit", "exit", "kill", "band"];
    let focus = ["switch", "focus", "use", "using"];
    if opens.contains(&w) || closes.contains(&w) || focus.contains(&w) {
        let mut k = j + 1;
        if w == "switch" && get(tokens, k) == "to" {
            k += 1;
        }
        let k = skip_filler(tokens, k);
        // The app name runs until the first action verb (at least one word).
        let end = (k + 1..tokens.len())
            .find(|x| get(tokens, *x) == "," || get(tokens, *x) == "then" || is_verb(get(tokens, *x)))
            .unwrap_or(tokens.len());
        let app = tokens[k..end].join(" ");
        if app.is_empty() {
            return None;
        }
        let trigger = if opens.contains(&w) {
            Trigger::AppStart { app }
        } else if closes.contains(&w) {
            Trigger::AppExit { app }
        } else {
            Trigger::AppFocus { app }
        };
        return Some((trigger, end_after(tokens, end)));
    }
    // "when chrome opens / closes", "jab code khule".
    let verb_at = (j..tokens.len().min(j + 5))
        .find(|k| matches!(get(tokens, *k), "opens" | "starts" | "launches" | "closes" | "quits" | "exits" | "khule" | "band"));
    if let Some(v) = verb_at.filter(|v| *v > j) {
        let app = tokens[j..v].join(" ");
        let trigger = if matches!(get(tokens, v), "closes" | "quits" | "exits" | "band") {
            Trigger::AppExit { app }
        } else {
            Trigger::AppStart { app }
        };
        let mut end = v + 1;
        if matches!(get(tokens, end), "ho" | "hota" | "hai") {
            end += 1;
        }
        return Some((trigger, end_after(tokens, end)));
    }
    None
}

/// Swallow a trailing comma or "then" after a trigger clause.
fn end_after(tokens: &[String], mut end: usize) -> usize {
    while matches!(get(tokens, end), "," | "then" | "to" | "toh" | "to," | "do" | "please") && end < tokens.len() {
        // "to" only when an action verb follows ("remind me … to drink water" keeps its "to").
        if get(tokens, end) == "to" && !is_verb(get(tokens, end + 1)) {
            break;
        }
        end += 1;
    }
    end.min(tokens.len())
}

/// The spoken line a bare "tell me" uses for each trigger.
fn default_line(trigger: &Trigger) -> String {
    match trigger {
        Trigger::BatteryBelow { .. } | Trigger::BatteryAbove { .. } => "Battery {percent}%.".into(),
        Trigger::PowerPlugged => "Charger in.".into(),
        Trigger::PowerUnplugged => "On battery now.".into(),
        Trigger::NetworkDown => "Internet down.".into(),
        Trigger::NetworkUp => "Internet back.".into(),
        Trigger::WifiJoined { .. } => "On {ssid}.".into(),
        Trigger::AppStart { .. } => "{app} open.".into(),
        Trigger::AppExit { .. } => "{app} closed.".into(),
        Trigger::AppFocus { .. } => "{app} in focus.".into(),
        Trigger::DeviceArrived { .. } | Trigger::AudioArrived { .. } => "{device} connected.".into(),
        Trigger::DeviceRemoved { .. } | Trigger::AudioRemoved { .. } => "{device} removed.".into(),
        Trigger::FileChanged { .. } => "Change in {path}.".into(),
        Trigger::Idle { .. } => "You've been away a while.".into(),
        Trigger::Return => "Welcome back.".into(),
        Trigger::Login | Trigger::Unlock => "Online.".into(),
        Trigger::Schedule { .. } => "Routine time.".into(),
    }
}

fn split_actions(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        let next = words.get(i + 1).copied().unwrap_or("");
        let split = match w {
            "," | "then" | "phir" | "aur" => true,
            "and" => is_verb(next) || next == "then",
            _ => false,
        };
        if split {
            if !current.is_empty() {
                parts.push(current.join(" "));
                current.clear();
            }
            if w == "and" && next == "then" {
                i += 1;
            }
        } else {
            current.push(w);
        }
        i += 1;
    }
    if !current.is_empty() {
        parts.push(current.join(" "));
    }
    parts.into_iter().map(|p| p.trim_matches([' ', ',']).to_string()).filter(|p| !p.is_empty()).collect()
}

/// Turn the action text into steps.
pub fn steps_for(text: &str, trigger: &Trigger) -> Vec<Step> {
    let ctx = IntentContext::default();
    split_actions(text)
        .into_iter()
        .map(|part| {
            let p = part.trim();
            for bare in
                ["tell me", "let me know", "notify me", "alert me", "warn me", "remind me", "ping me", "mujhe batao", "batao", "bata dena"]
            {
                if p == bare {
                    return Step::Say { text: default_line(trigger) };
                }
            }
            for lead in ["remind me to ", "remind me ", "tell me to ", "yaad dilao "] {
                if let Some(rest) = p.strip_prefix(lead) {
                    return Step::Say { text: format!("Reminder: {}.", rest.trim().trim_end_matches('.')) };
                }
            }
            for lead in ["say ", "announce ", "tell me ", "bolo "] {
                if let Some(rest) = p.strip_prefix(lead) {
                    let rest = rest.trim().trim_matches('"');
                    if !rest.is_empty() {
                        return Step::Say { text: rest.to_string() };
                    }
                }
            }
            match intent::parse(p, &ctx) {
                Intent::Capability { id, args } if intent::is_reflex(&Intent::Capability { id, args: args.clone() }) => {
                    Step::Capability { id: id.to_string(), args }
                }
                _ => Step::Directive { text: p.to_string() },
            }
        })
        .collect()
}

fn name_for(trigger: &Trigger, steps: &[Step], text: &str) -> String {
    let head = if text.contains("morning") || text.contains("subah") {
        "Morning".to_string()
    } else if text.contains("evening") || text.contains("shaam") {
        "Evening".to_string()
    } else if text.contains("night") || text.contains("raat") {
        "Night".to_string()
    } else {
        let d = trigger.describe();
        let mut c = d.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or(d)
    };
    let first = match steps.first() {
        Some(Step::Capability { id, args }) => {
            let target = ["app", "query", "name", "page"].iter().find_map(|k| args.get(*k).and_then(|v| v.as_str()).map(str::to_string));
            target.unwrap_or_else(|| id.replace('_', " "))
        }
        Some(Step::Say { .. }) => "alert".into(),
        Some(Step::Directive { text }) => text.split_whitespace().take(3).collect::<Vec<_>>().join(" "),
        None => String::new(),
    };
    crate::host::truncate(&format!("{head} · {first}"), 48)
}

/// A routine from structured model output: `{name?, trigger: {kind, …}, steps: [{kind, …}] | text}`.
pub fn from_structured(args: &serde_json::Value, source: &str) -> Result<Routine, String> {
    let trigger: Trigger = serde_json::from_value(args.get("trigger").cloned().ok_or("`trigger` is required")?)
        .map_err(|e| format!("bad trigger: {e}. Kinds: schedule{{schedule:{{every:day|week|interval|once|cron,…}}}}, login, unlock, idle, return, app_start, app_exit, app_focus, battery_below, battery_above, power_plugged, power_unplugged, network_up, network_down, wifi_joined, device_arrived, device_removed, audio_arrived, audio_removed, file_changed"))?;
    let steps: Vec<Step> = match args.get("steps") {
        Some(serde_json::Value::String(text)) => steps_for(text, &trigger),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
            format!("bad steps: {e}. Steps: {{kind: capability, id, args}} | {{kind: say, text}} | {{kind: directive, text}}")
        })?,
        None => match args.get("action").and_then(|v| v.as_str()) {
            Some(text) => steps_for(text, &trigger),
            None => return Err("`steps` is required".into()),
        },
    };
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| name_for(&trigger, &steps, source));
    let routine = Routine {
        id: 0,
        name,
        trigger,
        steps,
        enabled: true,
        cooldown_secs: args.get("cooldown_secs").and_then(|v| v.as_u64()).unwrap_or(0),
        source: source.to_string(),
        last_run: None,
        run_count: 0,
    };
    routine.validate()?;
    Ok(routine)
}

/// Fast-path intents for routines and proactive alerts: creating ("every day
/// at 9 …"), listing, running, pausing, resuming and deleting routines, and
/// "tell me when cargo finishes".
pub fn intent_for(t: &str) -> Option<Intent> {
    let cap = |id: &'static str, args: serde_json::Value| Some(Intent::Capability { id, args });
    let t = t.trim();
    if matches!(
        t,
        "routines"
            | "my routines"
            | "list routines"
            | "list my routines"
            | "show routines"
            | "show my routines"
            | "what are my routines"
            | "what routines do i have"
            | "meri routines"
            | "routines dikhao"
    ) {
        return cap("macro_protocol", json!({"op": "routines"}));
    }
    if matches!(t, "alerts" | "alert status" | "show alerts" | "proactive status" | "what alerts are on") {
        return cap("proactive", json!({"op": "alerts"}));
    }
    for (lead, op) in [
        ("run routine ", "routine_run"),
        ("run the routine ", "routine_run"),
        ("pause routine ", "routine_pause"),
        ("pause the routine ", "routine_pause"),
        ("disable routine ", "routine_pause"),
        ("resume routine ", "routine_resume"),
        ("enable routine ", "routine_resume"),
        ("delete routine ", "routine_delete"),
        ("delete the routine ", "routine_delete"),
        ("remove routine ", "routine_delete"),
    ] {
        if let Some(rest) = t.strip_prefix(lead) {
            return cap("macro_protocol", json!({"op": op, "name": rest.trim()}));
        }
    }
    for (verb, op) in [("pause", "routine_pause"), ("resume", "routine_resume"), ("delete", "routine_delete"), ("run", "routine_run")] {
        if let Some(rest) = t.strip_prefix(verb).and_then(|r| r.strip_suffix(" routine")) {
            let name = rest.trim().trim_start_matches("the ").trim_start_matches("my ").trim();
            if !name.is_empty() {
                return cap("macro_protocol", json!({"op": op, "name": name}));
            }
        }
    }
    for lead in ["tell me when ", "let me know when ", "notify me when ", "batao jab "] {
        if let Some(rest) = t.strip_prefix(lead) {
            for tail in [" finishes", " is done", " completes", " ends", " exits", " khatam ho"] {
                if let Some(name) = rest.strip_suffix(tail) {
                    let name = name.trim().trim_start_matches("the ").trim();
                    if !name.is_empty() && name.split_whitespace().count() <= 3 {
                        return cap("proactive", json!({"op": "watch", "name": name}));
                    }
                }
            }
        }
    }
    if looks_like_routine(t) {
        return cap("macro_protocol", json!({"op": "routine_add", "text": t}));
    }
    None
}

/// JSON for the capability arguments a parsed routine was built from.
pub fn draft_json(r: &Routine) -> serde_json::Value {
    json!({ "name": r.name, "trigger": r.trigger, "steps": r.steps, "cooldown_secs": r.cooldown_secs, "source": r.source })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Routine {
        parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn sched(r: &Routine) -> Schedule {
        match &r.trigger {
            Trigger::Schedule { schedule } => schedule.clone(),
            other => panic!("expected a schedule, got {other:?}"),
        }
    }

    #[test]
    fn every_morning_at_nine_opens_github_then_reads_the_calendar() {
        let r = p("KRATOS, every morning at 9 open GitHub and read my calendar");
        assert_eq!(sched(&r), Schedule::Day { at: "09:00".into() });
        assert_eq!(r.steps.len(), 2, "{:?}", r.steps);
        assert!(
            matches!(&r.steps[0], Step::Capability { id, .. } if id == "open_app" || id == "youtube_video" || id == "browser_control"),
            "{:?}",
            r.steps[0]
        );
        assert_eq!(r.steps[1], Step::Directive { text: "read my calendar".into() });
        assert!(r.name.starts_with("Morning"), "{}", r.name);
    }

    #[test]
    fn schedule_phrasings() {
        assert_eq!(sched(&p("every day at 9:30 pm brief me")), Schedule::Day { at: "21:30".into() });
        assert_eq!(sched(&p("every evening at 7 play lofi")), Schedule::Day { at: "19:00".into() });
        assert_eq!(sched(&p("daily at 18:45 lock the pc")), Schedule::Day { at: "18:45".into() });
        assert_eq!(sched(&p("every weekday at 8 am open outlook")), Schedule::Week { days: vec![0, 1, 2, 3, 4], at: "08:00".into() });
        assert_eq!(sched(&p("every monday and friday at 10 open jira")), Schedule::Week { days: vec![0, 4], at: "10:00".into() });
        assert_eq!(sched(&p("every 30 minutes remind me to drink water")), Schedule::Interval { minutes: 30 });
        assert_eq!(sched(&p("every hour tell me the time")), Schedule::Interval { minutes: 60 });
        assert_eq!(sched(&p("at 7 pm every day open spotify")), Schedule::Day { at: "19:00".into() });
        assert_eq!(sched(&p("remind me every day at 9 to drink water")), Schedule::Day { at: "09:00".into() });
        assert_eq!(p("remind me every day at 9 to drink water").steps, vec![Step::Say { text: "Reminder: drink water.".into() }]);
        assert_eq!(sched(&p("every night open spotify")), Schedule::Day { at: "22:00".into() });
    }

    #[test]
    fn hinglish_schedules() {
        assert_eq!(sched(&p("roz subah 9 baje github kholo")), Schedule::Day { at: "09:00".into() });
        assert_eq!(sched(&p("har din shaam 7 baje lofi bajao")), Schedule::Day { at: "19:00".into() });
        assert_eq!(sched(&p("har ghante mujhe batao")), Schedule::Interval { minutes: 60 });
    }

    #[test]
    fn headphones_battery_and_app_triggers() {
        let r = p("when I plug in my headphones play lofi");
        assert_eq!(r.trigger, Trigger::AudioArrived { name: None, output: true });
        assert_eq!(r.steps.len(), 1);
        let r = p("when battery below 20% tell me");
        assert_eq!(r.trigger, Trigger::BatteryBelow { percent: 20 });
        assert_eq!(r.steps, vec![Step::Say { text: "Battery {percent}%.".into() }]);
        let r = p("tell me when the battery is under 15 percent");
        assert_eq!(r.trigger, Trigger::BatteryBelow { percent: 15 });
        let r = p("when I open VS Code turn on do not disturb");
        assert_eq!(r.trigger, Trigger::AppStart { app: "vs code".into() });
        assert!(matches!(&r.steps[0], Step::Capability { id, args } if id == "computer_settings" && args["op"] == "dnd"), "{:?}", r.steps);
        let r = p("when chrome closes, mute the volume");
        assert_eq!(r.trigger, Trigger::AppExit { app: "chrome".into() });
        assert!(matches!(&r.steps[0], Step::Capability { id, .. } if id == "audio_matrix"), "{:?}", r.steps);
        let r = p("jab battery 20 se kam ho tab mujhe batao");
        assert_eq!(r.trigger, Trigger::BatteryBelow { percent: 20 });
    }

    #[test]
    fn power_network_usb_session_idle_and_files() {
        assert_eq!(p("when I plug in the charger say charging").trigger, Trigger::PowerPlugged);
        assert_eq!(p("when I unplug the charger turn brightness down").trigger, Trigger::PowerUnplugged);
        assert_eq!(p("when the internet goes down tell me").trigger, Trigger::NetworkDown);
        assert_eq!(p("when wifi is back tell me").trigger, Trigger::NetworkUp);
        assert_eq!(p("when I connect to HomeNet wifi open spotify").trigger, Trigger::WifiJoined { ssid: Some("homenet".into()) });
        assert_eq!(p("when I plug in a usb drive open file explorer").trigger, Trigger::DeviceArrived { name: None });
        assert_eq!(p("when I unlock my pc brief me").trigger, Trigger::Unlock);
        assert_eq!(p("when I log in open outlook").trigger, Trigger::Login);
        assert_eq!(p("when I'm idle for 10 minutes lock the pc").trigger, Trigger::Idle { minutes: 10 });
        assert_eq!(p("when I come back brief me").trigger, Trigger::Return);
        let r = p("when a new file lands in downloads tell me");
        assert!(matches!(&r.trigger, Trigger::FileChanged { path } if path.ends_with("Downloads")), "{:?}", r.trigger);
    }

    #[test]
    fn detection_leaves_questions_and_plain_commands_alone() {
        assert!(looks_like_routine("every morning at 9 open github"));
        assert!(looks_like_routine("when i plug in my headphones play lofi"));
        assert!(looks_like_routine("when battery below 20% tell me"));
        assert!(looks_like_routine("roz subah 9 baje github kholo"));
        assert!(!looks_like_routine("when is my next meeting"));
        assert!(!looks_like_routine("open github"));
        assert!(!looks_like_routine("remind me in 10 minutes to stretch"));
        assert!(!looks_like_routine("what happens when the battery dies"));
        assert!(!looks_like_routine("har cheez band karo"));
        assert!(parse("open spotify").is_err());
        assert!(parse("every day at 9").unwrap_err().contains("what should I do"));
    }

    #[test]
    fn fast_path_intents_for_management_and_creation() {
        let id_op = |t: &str| match intent_for(t) {
            Some(Intent::Capability { id, args }) => (id, args["op"].as_str().unwrap_or("").to_string()),
            other => panic!("{t}: {other:?}"),
        };
        assert_eq!(id_op("list my routines"), ("macro_protocol", "routines".into()));
        assert_eq!(id_op("pause the morning routine"), ("macro_protocol", "routine_pause".into()));
        assert_eq!(id_op("delete routine 3"), ("macro_protocol", "routine_delete".into()));
        assert_eq!(id_op("run routine github"), ("macro_protocol", "routine_run".into()));
        assert_eq!(id_op("tell me when cargo finishes"), ("proactive", "watch".into()));
        assert_eq!(id_op("every morning at 9 open github"), ("macro_protocol", "routine_add".into()));
        assert_eq!(id_op("when i open vs code turn on do not disturb"), ("macro_protocol", "routine_add".into()));
        assert!(intent_for("open github").is_none());
        assert!(intent_for("when is my meeting").is_none());
    }

    #[test]
    fn structured_model_output_is_accepted_and_validated() {
        let args = json!({
            "name": "Focus",
            "trigger": {"kind": "app_start", "app": "code"},
            "steps": [{"kind": "capability", "id": "computer_settings", "args": {"op": "dnd", "on": true}}]
        });
        let r = from_structured(&args, "when I open code enable dnd").unwrap();
        assert_eq!((r.name.as_str(), r.steps.len()), ("Focus", 1));
        let text_steps = json!({"trigger": {"kind": "schedule", "schedule": {"every": "day", "at": "09:00"}}, "steps": "open github"});
        assert_eq!(from_structured(&text_steps, "").unwrap().steps.len(), 1);
        assert!(from_structured(&json!({"trigger": {"kind": "teleport"}, "steps": []}), "").is_err());
        let back: Routine = {
            let d = draft_json(&r);
            from_structured(&d, &r.source).unwrap()
        };
        assert_eq!(back.trigger, r.trigger);
    }
}
