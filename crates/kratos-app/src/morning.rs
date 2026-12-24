//! The morning briefing spoken after a Start-with-Windows launch.
//!
//! Facts come from real local sources only: the clock, the configured weather
//! provider, any registered [`DaySource`] (calendar / mail connectors plug in
//! here, so this compiles without them), KRATOS's own memory (yesterday's
//! directives, notes and today's reminders), yesterday's foreground apps from
//! the activity log, and recently opened files (names only) from the Windows
//! Recent folder (the last two only while "Remember my activity" is on).
//!
//! What leaves the PC: only the clock, the weather and today's agenda, and only
//! when a language model is configured ([`MorningFacts::prompt`]). Everything
//! about yesterday is written here by [`recap_lines`] and never sent anywhere.

use crate::activity;
use crate::runtime::KratosRuntime;
use chrono::{DateTime, Local};
use kratos_actions::brain::{Brain, ChatMessage};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Lines the briefing may have.
pub const MAX_LINES: usize = 4;
/// Words per line.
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
        Ok(self
            .hub
            .upcoming("google", secs)
            .unwrap_or_default()
            .into_iter()
            .map(|(id, title, starts_at)| kratos_actions::sentinel::Meeting { id, title, starts_at })
            .collect())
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

    /// There is an agenda worth asking a model to phrase.
    fn has_agenda(&self) -> bool {
        self.weather.is_some() || !self.events.is_empty() || self.unread_mail.is_some() || !self.reminders.is_empty()
    }

    /// The facts a model may see, as plain text (no instructions inside): the
    /// clock, the weather and today's agenda. Never yesterday's apps, window
    /// titles, file names, requests or notes.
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
Calm, polite and brief: short plain sentences, no filler, no markdown, no list markers. \
At most 2 lines, each under 14 words. Line 1: a greeting, the time and the weather. Line 2: today's calendar, mail or \
reminders, if any. Only use the facts given; never invent anything.";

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

/// The local template (no model): at most four short lines.
pub fn template_lines(f: &MorningFacts) -> Vec<String> {
    let mut lines = agenda_lines(f);
    lines.extend(recap_lines(f));
    clamp_lines(&lines.join("\n"))
}

fn agenda_lines(f: &MorningFacts) -> Vec<String> {
    let mut lines = Vec::new();
    let mut first = format!("{}. {}.", f.greeting, f.when);
    if let Some(w) = &f.weather {
        first = format!("{}. {}. {w}.", f.greeting, f.when);
    }
    lines.push(first);
    let mut today = Vec::new();
    if !f.events.is_empty() {
        today.push(format!("{} meeting{}, first {}", f.events.len(), if f.events.len() == 1 { "" } else { "s" }, f.events[0]));
    }
    if let Some(n) = f.unread_mail.filter(|n| *n > 0) {
        today.push(format!("{n} unread mail"));
    }
    if let Some(r) = f.reminders.first() {
        today.push(format!("reminder: {r}"));
    }
    if f.reminders_unavailable {
        today.push("reminders unavailable".into());
    }
    if !today.is_empty() {
        lines.push(format!("Today: {}.", today.join(", ")));
    }
    lines
}

/// Yesterday in two lines, written here so none of it leaves the PC.
fn recap_lines(f: &MorningFacts) -> Vec<String> {
    let mut lines = Vec::new();
    if !f.apps.is_empty() {
        let apps: Vec<String> = f.apps.iter().take(3).map(|(a, m)| format!("{a} {}", minutes(*m))).collect();
        lines.push(format!("Yesterday: {}.", apps.join(", ")));
    }
    let focus = f.titles.first().or(f.files.first()).or(f.asked.first()).or(f.notes.first());
    if let Some(item) = focus {
        lines.push(format!("Last work: {item}."));
    }
    lines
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
    kratos_core::firsthour::day_greeting(chrono::Timelike::hour(&now))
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
    if kratos_actions::network::weather_place_known(w) {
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
    match rt.memory.reminders_open(20) {
        Ok(open) => {
            f.reminders = open
                .iter()
                .filter(|r| r.due_at < horizon)
                .map(|r| {
                    let at = chrono::DateTime::from_timestamp(r.due_at, 0).map(|d| d.with_timezone(&Local).format("%H:%M").to_string());
                    short(&format!("{}{}", r.text, at.map(|a| format!(" at {a}")).unwrap_or_default()), 50)
                })
                .take(3)
                .collect();
        }
        Err(err) => {
            tracing::warn!("morning briefing: reminders could not be read: {err}");
            f.reminders_unavailable = true;
        }
    }
    if cfg.general.activity_log {
        let sum = activity::summarize(&activity::day_via(&rt.engine.mind, y));
        f.apps = sum.apps.into_iter().take(5).collect();
        f.titles = sum.titles.into_iter().take(5).collect();
        // what was opened is activity too: the same switch rules it
        if let Some(dir) = recent_dir() {
            let since = SystemTime::now() - Duration::from_secs(36 * 3600);
            f.files = recent_files(&dir, since, 6);
        }
    }
    f
}

/// Lines to speak: the model phrases today's agenda when one is up, the recap
/// of yesterday is always added here on the PC.
pub fn compose(rt: &KratosRuntime, facts: &MorningFacts) -> Vec<String> {
    if facts.has_agenda() && rt.brain.has_language_model() {
        let messages = [ChatMessage::system(SYSTEM), ChatMessage::user(facts.prompt())];
        match rt.brain.chat(&messages, &[]) {
            Ok(reply) if !reply.provider.starts_with("offline") => {
                let mut lines = clamp_lines(&kratos_actions::brain::strip_think(&reply.text));
                if !lines.is_empty() {
                    lines.truncate(MAX_LINES - 2);
                    lines.extend(recap_lines(facts));
                    return clamp_lines(&lines.join("\n"));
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

    fn facts() -> MorningFacts {
        MorningFacts {
            when: "Saturday 19 December, 08:12".into(),
            greeting: "Good morning".into(),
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
        assert!(lines[2].contains("Code 3h10") && lines[2].contains("RobloxStudio 1h15"));
        assert!(lines.iter().all(|l| l.split_whitespace().count() <= MAX_WORDS + 1));
        let bare = MorningFacts { when: "x".into(), greeting: "Good morning".into(), ..MorningFacts::default() };
        assert!(bare.is_empty());
        assert!(!facts().is_empty());
    }

    #[test]
    fn a_reminder_store_error_says_unavailable_instead_of_none() {
        let f = MorningFacts { when: "x".into(), greeting: "Good morning".into(), reminders_unavailable: true, ..MorningFacts::default() };
        assert!(!f.is_empty(), "an unreadable store is still news");
        assert!(f.prompt().contains("Reminders: unavailable"));
        assert!(template_lines(&f).iter().any(|l| l.contains("reminders unavailable")), "{:?}", template_lines(&f));
        assert!(!facts().prompt().contains("unavailable"));
    }

    #[test]
    fn prompt_carries_only_facts_and_model_output_is_clamped() {
        let p = facts().prompt();
        assert!(p.contains("Unread mail: 7.") && p.contains("10:00 Design review") && p.contains("pay rent"));
        // the promise "never uploaded": nothing about yesterday is in what the model gets
        for private in ["Code", "RobloxStudio", "main.rs - kratos", "MOU draft.docx", "open roblox studio"] {
            assert!(!p.contains(private), "`{private}` would leave the PC: {p}");
        }
        assert!(recap_lines(&facts()).join(" ").contains("main.rs - kratos"), "it is still said, from here");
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
