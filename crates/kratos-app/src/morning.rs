//! The morning briefing spoken after a Start-with-Windows launch.
//!
//! Facts come from real local sources only: the clock, the configured weather
//! provider, any registered [`DaySource`] (calendar / mail connectors plug in
//! here, so this compiles without them), KRATOS's own memory (yesterday's
//! directives, notes and today's reminders), yesterday's foreground apps from
//! the activity log, and recently opened files (names only) from the Windows
//! Recent folder. Gemini turns them into at most four caveman lines when a
//! language model is configured; otherwise a local template does.

use crate::activity;
use crate::runtime::KratosRuntime;
use chrono::{DateTime, Local};
use kratos_actions::brain::{Brain, ChatMessage};
use kratos_core::connectors::ConnState;
use kratos_core::KratosError;
use kratos_memory::Reminder;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Lines the briefing may have.
pub const MAX_LINES: usize = 4;
/// Words per line (caveman: short).
pub const MAX_WORDS: usize = 14;

/// Today's agenda from a connector (calendar, mail).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DayAgenda {
    /// "10:00 Design review", in order.
    pub events: Vec<String>,
    /// Unread mail in the inbox, when the source knows.
    pub unread_mail: Option<u32>,
}

/// A source of today's agenda. Connectors (the Google calendar / mail
/// connector when it is part of the build) register one with
/// [`register_day_source`] at start-up; without any, the briefing simply has
/// no calendar or mail line.
pub trait DaySource: Send + Sync {
    fn name(&self) -> &str;
    /// Today's agenda; `None` when the source is not signed in or unreachable.
    fn today(&self) -> Option<DayAgenda>;
}

/// [`DaySource`] backed by the native Google connector (Calendar events today
/// and the unread inbox count). It reads nothing and calls no network unless
/// Google is signed in; otherwise it returns `None`.
pub struct ConnectorDay {
    hub: Arc<kratos_connectors::Hub>,
}

impl ConnectorDay {
    pub fn new(hub: Arc<kratos_connectors::Hub>) -> Self {
        Self { hub }
    }
}

impl DaySource for ConnectorDay {
    fn name(&self) -> &str {
        "google"
    }

    fn today(&self) -> Option<DayAgenda> {
        let day = self.hub.day_brief("google")?;
        Some(DayAgenda { events: day.events, unread_mail: day.unread })
    }
}

/// Meeting alerts from the Google Calendar connector (silent unless signed in).
pub struct GoogleCalendar {
    hub: Arc<kratos_connectors::Hub>,
}

impl kratos_actions::sentinel::CalendarSource for GoogleCalendar {
    fn label(&self) -> String {
        "Google Calendar".into()
    }

    fn upcoming(&self, within: Duration) -> kratos_core::Result<Vec<kratos_actions::sentinel::Meeting>> {
        let secs = i64::try_from(within.as_secs()).unwrap_or(3600);
        let Some(events) = self.hub.upcoming("google", secs) else {
            // the hub gives no reason: signed out is no news, a signed-in calendar without an answer is a failure
            let signed_in = self.hub.snapshot().items.iter().any(|i| i.id == "google" && i.state == ConnState::Connected);
            return if signed_in { Err(KratosError::Backend("Google Calendar did not answer".into())) } else { Ok(Vec::new()) };
        };
        Ok(events.into_iter().map(|(id, title, starts_at)| kratos_actions::sentinel::Meeting { id, title, starts_at }).collect())
    }
}

/// Register the Google connector as a briefing source and the meeting-alert
/// calendar (start-up).
pub fn register_connector_sources(hub: &Arc<kratos_connectors::Hub>, proactive: &kratos_actions::routines::ProactiveHub) {
    proactive.set_calendar(Some(Arc::new(GoogleCalendar { hub: hub.clone() })));
    register_day_source(Arc::new(ConnectorDay::new(hub.clone())));
}

/// Fold every source's agenda into `f` (unread counts add up).
fn merge_sources(f: &mut MorningFacts, sources: &[Arc<dyn DaySource>]) {
    for source in sources {
        if let Some(day) = source.today() {
            f.events.extend(day.events.into_iter().map(|e| short(&e, 50)));
            f.unread_mail = match (f.unread_mail, day.unread_mail) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
        }
    }
}

static SOURCES: Mutex<Vec<Arc<dyn DaySource>>> = Mutex::new(Vec::new());

/// Register an agenda source for the morning briefing (see [`DaySource`]).
pub fn register_day_source(source: Arc<dyn DaySource>) {
    if let Ok(mut s) = SOURCES.lock() {
        s.retain(|x| x.name() != source.name());
        s.push(source);
    }
}

fn day_sources() -> Vec<Arc<dyn DaySource>> {
    SOURCES.lock().map(|s| s.clone()).unwrap_or_default()
}

/// Everything the briefing may mention.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MorningFacts {
    /// "Saturday 19 December, 08:12".
    pub when: String,
    pub greeting: String,
    pub weather: Option<String>,
    pub events: Vec<String>,
    pub unread_mail: Option<u32>,
    /// Today's open reminders ("call the plumber at 11:00").
    pub reminders: Vec<String>,
    /// The reminder store could not be read: say so instead of "none".
    pub reminders_unavailable: bool,
    /// Yesterday's directives to KRATOS (short).
    pub asked: Vec<String>,
    /// Notes / memories stored yesterday.
    pub notes: Vec<String>,
    /// Yesterday's apps with minutes in front.
    pub apps: Vec<(String, u32)>,
    /// Yesterday's busiest window titles.
    pub titles: Vec<String>,
    /// Files opened since yesterday (names only).
    pub files: Vec<String>,
}

impl MorningFacts {
    /// Nothing beyond the clock.
    pub fn is_empty(&self) -> bool {
        self.weather.is_none()
            && self.events.is_empty()
            && self.unread_mail.is_none()
            && self.reminders.is_empty()
            && !self.reminders_unavailable
            && self.asked.is_empty()
            && self.notes.is_empty()
            && self.apps.is_empty()
            && self.files.is_empty()
    }

    /// The facts as plain text for the model (no instructions inside).
    pub fn prompt(&self) -> String {
        let mut out = vec![format!("Now: {}.", self.when)];
        if let Some(w) = &self.weather {
            out.push(format!("Weather: {w}."));
        }
        if !self.events.is_empty() {
            out.push(format!("Today's calendar: {}.", self.events.join("; ")));
        }
        if let Some(n) = self.unread_mail {
            out.push(format!("Unread mail: {n}."));
        }
        if !self.reminders.is_empty() {
            out.push(format!("Reminders today: {}.", self.reminders.join("; ")));
        }
        if self.reminders_unavailable {
            out.push("Reminders: unavailable (the reminder store could not be read).".into());
        }
        if !self.apps.is_empty() {
            let apps: Vec<String> = self.apps.iter().take(5).map(|(a, m)| format!("{a} {}", minutes(*m))).collect();
            out.push(format!("Yesterday's apps: {}.", apps.join(", ")));
        }
        if !self.titles.is_empty() {
            out.push(format!("Yesterday's main windows: {}.", self.titles.iter().take(5).cloned().collect::<Vec<_>>().join("; ")));
        }
        if !self.files.is_empty() {
            out.push(format!("Recent files: {}.", self.files.iter().take(6).cloned().collect::<Vec<_>>().join(", ")));
        }
        if !self.asked.is_empty() {
            out.push(format!("Asked KRATOS yesterday: {}.", self.asked.iter().take(5).cloned().collect::<Vec<_>>().join("; ")));
        }
        if !self.notes.is_empty() {
            out.push(format!("Notes saved yesterday: {}.", self.notes.iter().take(4).cloned().collect::<Vec<_>>().join("; ")));
        }
        out.join("\n")
    }
}

fn minutes(m: u32) -> String {
    if m >= 60 {
        format!("{}h{:02}", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

/// System prompt for the summary (the facts follow as the user turn).
pub const SYSTEM: &str = "You are KRATOS, a desktop assistant giving the owner a spoken morning briefing. \
Caveman style: short plain words, no filler, no greetings beyond one word, no markdown, no lists markers. \
At most 4 lines, each under 12 words. Line 1: time and weather. Then today's calendar, mail or reminders if any. \
Then what the owner worked on yesterday, by name. Only use the facts given; never invent anything.";

/// Clean model output into at most [`MAX_LINES`] short lines.
pub fn clamp_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim().trim_start_matches(['-', '*', '•', '#', ' ']).trim().replace("**", ""))
        .filter(|l| !l.is_empty())
        .map(|l| {
            let words: Vec<&str> = l.split_whitespace().collect();
            if words.len() > MAX_WORDS {
                format!("{}.", words[..MAX_WORDS].join(" ").trim_end_matches(['.', ',', ';']))
            } else {
                l
            }
        })
        .take(MAX_LINES)
        .collect()
}

/// The local template (no model): ≤ 4 caveman lines.
pub fn template_lines(f: &MorningFacts) -> Vec<String> {
    let mut lines = Vec::new();
    let mut first = format!("{}. {}.", f.greeting, f.when);
    if let Some(w) = &f.weather {
        first = format!("{}. {}. {w}.", f.greeting, f.when);
    }
    lines.push(first);
    // what matters most first: a part that does not fit is left out, never cut in half
    let mut parts = Vec::new();
    if let Some(r) = f.reminders.first() {
        parts.push(r.clone());
    }
    if f.reminders_unavailable {
        parts.push("reminders unavailable".into());
    }
    if !f.events.is_empty() {
        parts.push(format!("{} meeting{}, first {}", f.events.len(), if f.events.len() == 1 { "" } else { "s" }, f.events[0]));
    }
    if let Some(n) = f.unread_mail.filter(|n| *n > 0) {
        parts.push(format!("{n} unread mail"));
    }
    let mut today: Vec<String> = Vec::new();
    let mut room = MAX_WORDS - 1;
    for part in parts {
        let words = part.split_whitespace().count();
        if words <= room {
            room -= words;
            today.push(part);
        }
    }
    if !today.is_empty() {
        lines.push(format!("Today: {}.", today.join(", ")));
    }
    if !f.apps.is_empty() {
        let apps: Vec<String> = f.apps.iter().take(3).map(|(a, m)| format!("{a} {}", minutes(*m))).collect();
        lines.push(format!("Yesterday: {}.", apps.join(", ")));
    }
    let focus = f.titles.first().or(f.files.first()).or(f.asked.first()).or(f.notes.first());
    if let Some(item) = focus {
        lines.push(format!("Last work: {item}."));
    }
    clamp_lines(&lines.join("\n"))
}

/// Shortcut names in the Windows Recent folder modified after `since`, newest first (names only).
pub fn recent_files(dir: &Path, since: SystemTime, limit: usize) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<(SystemTime, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let path = e.path();
            if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            let name = path.file_stem()?.to_string_lossy().to_string();
            // folders have no extension in the shortcut name; keep files only
            (modified >= since && Path::new(&name).extension().is_some()).then_some((modified, name))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    found.into_iter().map(|(_, n)| n).take(limit).collect()
}

/// `%APPDATA%\Microsoft\Windows\Recent`.
pub fn recent_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Microsoft").join("Windows").join("Recent"))
}

fn short(text: &str, max: usize) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max {
        format!("{}…", t.chars().take(max - 1).collect::<String>())
    } else {
        t
    }
}

fn greeting(now: DateTime<Local>) -> &'static str {
    match chrono::Timelike::hour(&now) {
        5..=11 => "Morning",
        12..=16 => "Afternoon",
        17..=21 => "Evening",
        _ => "Late",
    }
}

/// A reminder this many seconds past its time was announced and is over.
const REMINDER_LATE_SECS: i64 = 120;
/// Longest reminder text in the briefing; the time always follows whole.
const REMINDER_CHARS: usize = 40;
const REMINDER_WORDS: usize = 8;

/// What is still to come before `horizon`, soonest first: "pay rent at 11:00".
/// Reminders from earlier days that nobody ticked off are not today's.
fn todays_reminders(open: &[Reminder], now: i64, horizon: i64) -> Vec<String> {
    open.iter()
        .filter(|r| r.due_at >= now - REMINDER_LATE_SECS && r.due_at < horizon)
        .take(3)
        .map(|r| {
            let words: Vec<&str> = r.text.split_whitespace().collect();
            let mut text = words.iter().take(REMINDER_WORDS).copied().collect::<Vec<_>>().join(" ");
            if words.len() > REMINDER_WORDS {
                text.push('…');
            }
            let text = short(&text, REMINDER_CHARS);
            match chrono::DateTime::from_timestamp(r.due_at, 0) {
                Some(at) => format!("{text} at {}", at.with_timezone(&Local).format("%H:%M")),
                None => text,
            }
        })
        .collect()
}

/// Collect the facts from the runtime's real stores.
pub fn gather(rt: &KratosRuntime, now: DateTime<Local>) -> MorningFacts {
    let cfg = rt.live_config();
    let mut f = MorningFacts {
        when: format!("{}, {}", now.format("%A %-d %B"), now.format("%H:%M")),
        greeting: greeting(now).to_string(),
        ..MorningFacts::default()
    };
    let w = &cfg.weather;
    if w.latitude.is_some() || !w.place.trim().is_empty() {
        if let Ok(v) = kratos_actions::network::weather(w.latitude, w.longitude, &w.place) {
            f.weather = v["summary"].as_str().map(|s| short(s, 60));
        }
    }
    merge_sources(&mut f, &day_sources());
    let y = activity::yesterday(now);
    let (start, end) = (activity::midnight(y), activity::midnight(now.date_naive()));
    let in_yesterday = |t: i64| t >= start && t < end;
    if let Ok(turns) = rt.engine.mind.recent_turns(400) {
        f.asked = turns.iter().filter(|t| t.role == "user" && in_yesterday(t.created_at)).map(|t| short(&t.content, 50)).collect();
        f.asked.dedup();
        let keep = f.asked.len().saturating_sub(6);
        f.asked.drain(..keep);
    }
    if let Ok(recent) = rt.engine.mind.recent(40) {
        // the consolidated episode of yesterday leads; plain notes follow
        let episode = recent.iter().filter(|h| h.kind == "episode" && h.created_at >= start).max_by_key(|h| h.created_at);
        f.notes = episode
            .into_iter()
            .map(|h| short(&h.content, 90))
            .chain(recent.iter().filter(|h| h.kind != "episode" && in_yesterday(h.created_at)).map(|h| short(&h.content, 60)))
            .take(4)
            .collect();
    }
    let horizon = end + 24 * 3600;
    // the oldest come first, so ask for enough to get past those that were never ticked off
    match rt.memory.reminders_open(500) {
        Ok(open) => f.reminders = todays_reminders(&open, now.timestamp(), horizon),
        Err(err) => {
            tracing::warn!("morning briefing: reminders could not be read: {err}");
            f.reminders_unavailable = true;
        }
    }
    if cfg.general.activity_log {
        let sum = activity::summarize(&activity::day_via(&rt.engine.mind, y));
        f.apps = sum.apps.into_iter().take(5).collect();
        f.titles = sum.titles.into_iter().take(5).collect();
    }
    if let Some(dir) = recent_dir() {
        let since = SystemTime::now() - Duration::from_secs(36 * 3600);
        f.files = recent_files(&dir, since, 6);
    }
    f
}

/// Lines to speak: Gemini (or the configured model) when one is up, else the template.
pub fn compose(rt: &KratosRuntime, facts: &MorningFacts) -> Vec<String> {
    if rt.brain.has_language_model() {
        let messages = [ChatMessage::system(SYSTEM), ChatMessage::user(facts.prompt())];
        match rt.brain.chat(&messages, &[]) {
            Ok(reply) if !reply.provider.starts_with("offline") => {
                let lines = clamp_lines(&kratos_actions::brain::strip_think(&reply.text));
                if !lines.is_empty() {
                    return lines;
                }
            }
            Ok(_) => {}
            Err(e) => tracing::info!("morning briefing: model unavailable ({e}); using the local summary"),
        }
    }
    template_lines(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn facts() -> MorningFacts {
        MorningFacts {
            when: "Saturday 19 December, 08:12".into(),
            greeting: "Morning".into(),
            weather: Some("18°C, clear".into()),
            events: vec!["10:00 Design review".into(), "15:00 Investor call".into()],
            unread_mail: Some(7),
            reminders: vec!["pay rent at 11:00".into()],
            reminders_unavailable: false,
            asked: vec!["open roblox studio".into()],
            notes: vec![],
            apps: vec![("Code".into(), 190), ("RobloxStudio".into(), 75), ("chrome".into(), 40)],
            titles: vec!["main.rs - kratos".into()],
            files: vec!["MOU draft.docx".into()],
        }
    }

    #[test]
    fn template_is_four_short_lines_from_real_facts() {
        let lines = template_lines(&facts());
        assert!(lines.len() <= MAX_LINES && lines.len() >= 3, "{lines:?}");
        assert!(lines[0].contains("08:12") && lines[0].contains("18°C"));
        assert!(lines[1].contains("2 meetings") && lines[1].contains("7 unread"));
        assert!(lines[1].contains("pay rent at 11:00"), "a reminder keeps its time: {}", lines[1]);
        assert!(lines[2].contains("Code 3h10") && lines[2].contains("RobloxStudio 1h15"));
        assert!(lines.iter().all(|l| l.split_whitespace().count() <= MAX_WORDS + 1));
        let bare = MorningFacts { when: "x".into(), greeting: "Morning".into(), ..MorningFacts::default() };
        assert!(bare.is_empty());
        assert!(!facts().is_empty());
    }

    #[test]
    fn what_does_not_fit_is_left_out_whole_and_never_the_reminder() {
        let mut f = facts();
        f.events[0] = "10:00 Quarterly design review with the whole hardware team in Pune".into();
        let line = template_lines(&f)[1].clone();
        assert_eq!(line, "Today: pay rent at 11:00, 7 unread mail.");
        f.reminders.clear();
        f.reminders_unavailable = true;
        assert!(template_lines(&f)[1].starts_with("Today: reminders unavailable"));
    }

    #[test]
    fn only_todays_reminders_count_and_they_keep_their_time() {
        let noon = Local.with_ymd_and_hms(2026, 12, 19, 12, 0, 0).earliest().unwrap();
        let due = |text: &str, minutes: i64| Reminder {
            id: 1,
            text: text.into(),
            due_at: noon.timestamp() + minutes * 60,
            created_at: 0,
            done: false,
            notified: minutes < 0,
        };
        let open = [
            due("call the plumber", -5 * 24 * 60),
            due("water the plants", -60),
            due("send the signed rental agreement to the landlord", 90),
            due("next week", 7 * 24 * 60),
        ];
        let said = todays_reminders(&open, noon.timestamp(), noon.timestamp() + 12 * 3600);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("send the signed rental") && said[0].ends_with(" at 13:30"), "{said:?}");
    }

    #[test]
    fn a_reminder_store_error_says_unavailable_instead_of_none() {
        let f = MorningFacts { when: "x".into(), greeting: "Morning".into(), reminders_unavailable: true, ..MorningFacts::default() };
        assert!(!f.is_empty(), "an unreadable store is still news");
        assert!(f.prompt().contains("Reminders: unavailable"));
        assert!(template_lines(&f).iter().any(|l| l.contains("reminders unavailable")), "{:?}", template_lines(&f));
        assert!(!facts().prompt().contains("unavailable"));
    }

    #[test]
    fn prompt_carries_only_facts_and_model_output_is_clamped() {
        let p = facts().prompt();
        assert!(p.contains("Unread mail: 7.") && p.contains("Code 3h10") && p.contains("MOU draft.docx"));
        let raw = "**Morning.** 08:12, clear.\n- Two meetings: design 10, investors 15.\n\n* Yesterday: Code three hours, Roblox Studio, MOU draft and a whole lot more words that run on and on.\nExtra line.\nOne too many.";
        let lines = clamp_lines(raw);
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines[0], "Morning. 08:12, clear.");
        assert!(lines[1].starts_with("Two meetings"));
        assert!(lines[2].split_whitespace().count() <= MAX_WORDS);
    }

    #[test]
    fn google_source_is_silent_until_signed_in() {
        // no vault entries: needs setup → nothing, and no network is touched
        let hub = kratos_connectors::Hub::new(Arc::new(kratos_connectors::MemoryHost::new()), &[]);
        let src = ConnectorDay::new(hub);
        assert_eq!(src.name(), "google");
        assert_eq!(src.today(), None);
        use kratos_actions::sentinel::CalendarSource;
        let hub = kratos_connectors::Hub::new(Arc::new(kratos_connectors::MemoryHost::new()), &[]);
        let cal = GoogleCalendar { hub };
        assert!(cal.upcoming(Duration::from_secs(600)).unwrap().is_empty(), "no meetings, no network, when signed out");
    }

    #[test]
    fn agenda_sources_plug_in_and_recent_files_are_names_only() {
        struct Cal;
        impl DaySource for Cal {
            fn name(&self) -> &str {
                "test-calendar"
            }
            fn today(&self) -> Option<DayAgenda> {
                Some(DayAgenda { events: vec!["09:30 Standup".into()], unread_mail: Some(2) })
            }
        }
        register_day_source(Arc::new(Cal));
        register_day_source(Arc::new(Cal));
        struct Down;
        impl DaySource for Down {
            fn name(&self) -> &str {
                "test-down"
            }
            fn today(&self) -> Option<DayAgenda> {
                None
            }
        }
        let mut facts = MorningFacts::default();
        merge_sources(&mut facts, &[Arc::new(Cal), Arc::new(Down), Arc::new(Cal)]);
        assert_eq!(facts.events, vec!["09:30 Standup".to_string(), "09:30 Standup".to_string()]);
        assert_eq!(facts.unread_mail, Some(4), "unread counts add; a source that is down adds nothing");
        let mut none = MorningFacts::default();
        merge_sources(&mut none, &[Arc::new(Down)]);
        assert!(none.events.is_empty() && none.unread_mail.is_none());
        assert_eq!(day_sources().iter().filter(|s| s.name() == "test-calendar").count(), 1, "re-registering replaces");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Report.docx.lnk"), b"x").unwrap();
        std::fs::write(dir.path().join("Downloads.lnk"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        let since = SystemTime::now() - Duration::from_secs(60);
        assert_eq!(recent_files(dir.path(), since, 5), vec!["Report.docx".to_string()]);
        assert!(recent_files(dir.path(), SystemTime::now() + Duration::from_secs(3600), 5).is_empty());
        assert!(recent_files(&dir.path().join("missing"), since, 5).is_empty());
    }
}
