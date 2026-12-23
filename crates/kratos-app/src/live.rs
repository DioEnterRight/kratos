//! Real data for the offscreen HUD snapshot (`kratos snapshot`).
//!
//! [`collect`] gathers what the live HUD shows right after it boots, from the
//! same sources the runtime reads, without a window, a voice thread, network
//! access or any change to the user's stores:
//!
//! * Cerebro's counters and the latest logged exchange (read only);
//! * the brain chain and voice route resolved from `kratos.toml` and the
//!   credential stores (environment, `.env`, the vault) — no model is called;
//! * the default microphone as the audio host enumerates it (no stream opens);
//! * two telemetry samples 250 ms apart (CPU usage needs a measured interval);
//! * the foreground window through Chronos when `[chronos]` is enabled, on a
//!   scratch store with power-plan switching off;
//! * the plugin count, open reminders and this process's running timers;
//! * a boot-check feed carrying each step's measured latency;
//! * captions: the last logged exchange, or else the offline briefing.
//!
//! The whole collection stays within about 1.5 s: the briefing (which also
//! scans git repositories) gets whatever is left of that budget, and if it
//! is still running the same briefing lines are composed from the data
//! already gathered. The presentation lock and the assistant mode are left
//! to the caller.

use crate::link::HudInfo;
use crate::platform::NativeHooks;
use crate::runtime::{count_plugins, host_label, with_vault, VOICE_DISABLED};
use chrono::Timelike;
use kratos_actions::timeparse::describe_due;
use kratos_actions::{build_brain, CapabilityEngine, EngineContext, PlatformHooks, CAPABILITIES};
use kratos_core::{
    ActiveContext, EventBus, FeedEntry, FeedKind, KratosConfig, KratosEvent, LiveStats, SafetyGate, Secrets, Speaker, SystemSnapshot,
};
use kratos_memory::{Cerebro, Reminder, Turn};
use kratos_voice::audio::AudioDeviceInfo;
use kratos_voice::engine::VoiceSettings;
use kratos_voice::VoiceRoute;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Spacing of the telemetry samples (above sysinfo's 200 ms CPU minimum).
const SAMPLE_GAP: Duration = Duration::from_millis(250);
/// Everything, briefing included, finishes within this.
const BUDGET: Duration = Duration::from_millis(1_450);
/// Turns read back when looking for the latest exchange.
const RECENT_TURNS: usize = 12;
/// Longest caption carried into the snapshot.
const CAPTION_CHARS: usize = 420;
/// Open reminders the briefing considers.
const REMINDERS: usize = 20;
/// The briefing's reminder horizon.
const REMINDER_HORIZON_SECS: i64 = 18 * 3600;

/// One real snapshot of everything the HUD shows (see the module docs).
pub struct LiveSnapshot {
    info: HudInfo,
    voice_detail: String,
    telemetry: Vec<SystemSnapshot>,
    stats: Option<LiveStats>,
    context: Option<ActiveContext>,
    feed: Vec<FeedEntry>,
    captions: Vec<(Speaker, String)>,
}

impl LiveSnapshot {
    /// The chrome facts, exactly as the runtime's `hud_info` reports them.
    pub fn info(&self) -> HudInfo {
        self.info.clone()
    }

    /// The snapshot as the event stream a live HUD would have received:
    /// brain and voice state, every telemetry sample (oldest first), the
    /// counters, the foreground context, the boot checks and the captions.
    pub fn events(&self) -> Vec<KratosEvent> {
        let mut out = Vec::with_capacity(4 + self.telemetry.len() + self.feed.len() + self.captions.len());
        out.push(KratosEvent::Brain { label: self.info.brain.clone() });
        out.push(KratosEvent::Voice { active: false, route: self.info.voice_route.clone(), detail: self.voice_detail.clone() });
        out.extend(self.telemetry.iter().cloned().map(|snapshot| KratosEvent::Telemetry { snapshot }));
        if let Some(stats) = self.stats {
            out.push(KratosEvent::Stats { stats });
        }
        if let Some(context) = &self.context {
            out.push(KratosEvent::Context { context: context.clone() });
        }
        out.extend(self.feed.iter().cloned().map(|entry| KratosEvent::Feed { entry }));
        out.extend(self.captions.iter().map(|(who, text)| KratosEvent::Caption { who: *who, text: text.clone(), partial: false }));
        out
    }
}

/// Boot checks, in the order they ran, each with its measured latency.
#[derive(Default)]
struct Checks(Vec<FeedEntry>);

impl Checks {
    fn record(&mut self, title: &str, outcome: Result<String, String>, started: Instant) {
        let elapsed_ms = (started.elapsed().as_secs_f32() * 10_000.0).round() / 10.0;
        let (kind, detail, ok) = match outcome {
            Ok(detail) => (FeedKind::Info, detail, true),
            Err(detail) => (FeedKind::Error, detail, false),
        };
        self.0.push(FeedEntry {
            kind,
            title: title.to_string(),
            detail,
            ok: Some(ok),
            elapsed_ms: Some(elapsed_ms),
            at_unix_ms: kratos_core::unix_ms(),
        });
    }
}

/// Start `work` on its own thread; [`by`] collects it.
fn off_thread<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static) -> Option<mpsc::Receiver<T>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let _ = tx.send(work());
    });
    spawned.ok().map(|_| rx)
}

/// The result of [`off_thread`] work, if it is there by `deadline`.
fn by<T>(work: Option<mpsc::Receiver<T>>, deadline: Instant) -> Option<T> {
    work?.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
}

/// Gather a real snapshot for `cfg` (loaded from `config_path`). Never
/// touches the network, never blocks for more than about 1.5 s, and works
/// on the portable hooks as well as on Windows.
pub fn collect(cfg: &KratosConfig, config_path: &Path) -> LiveSnapshot {
    collect_with(cfg, config_path, Arc::new(NativeHooks::new()))
}

/// [`collect`] over hooks the caller already built (building them takes the
/// first OS counter sample, seconds on a cold or busy PC).
fn collect_with(cfg: &KratosConfig, config_path: &Path, hooks: Arc<dyn PlatformHooks>) -> LiveSnapshot {
    let started = Instant::now();
    let deadline = started + BUDGET;
    let mut checks = Checks::default();
    // Listing voices starts WinRT, seconds on a cold or busy PC: it runs beside
    // everything else and is left out if it misses the deadline.
    let voices = off_thread("kratos-snapshot-voices", crate::platform::speech_voices);

    let t = Instant::now();
    let config = match cfg.validate() {
        Ok(()) if config_path.exists() => Ok(format!("{} · valid", config_path.display())),
        Ok(()) => Ok(format!("defaults · no file at {} yet", config_path.display())),
        Err(e) => Err(e.to_string()),
    };
    checks.record("Config", config, t);

    let t = Instant::now();
    let env = Secrets::from_env().with_env_file(&KratosConfig::config_dir_for(config_path).join(".env"));
    let secrets = with_vault(env, cfg, hooks.as_ref());
    let names = cfg.secret_names();
    let present = names.iter().filter(|name| secrets.has(name)).count();
    checks.record("Credentials", Ok(format!("{present} of {} configured keys available", names.len())), t);

    let t = Instant::now();
    let db = cfg.resolved_memory_db(config_path);
    let (memory, memory_stats) = match Cerebro::open(&db) {
        Ok(memory) => {
            let stats = memory.stats();
            match &stats {
                Ok(s) => checks.record("Cerebro", Ok(format!("online · {} memories · {} turns", s.memories, s.turns)), t),
                Err(e) => checks.record("Cerebro", Err(format!("opened, counters unreadable: {e}")), t),
            }
            (Some(Arc::new(memory)), stats.ok())
        }
        Err(e) => {
            checks.record("Cerebro", Err(format!("{} — {e}", db.display())), t);
            (None, None)
        }
    };
    let turns = memory.as_ref().and_then(|m| m.recent_turns(RECENT_TURNS).ok()).unwrap_or_default();
    let reminders = memory.as_ref().and_then(|m| m.reminders_open(REMINDERS).ok());

    let t = Instant::now();
    let plugins = count_plugins(&cfg.resolved_plugin_dir(config_path));
    checks.record("Prometheus", Ok(format!("{plugins} WebAssembly plugins")), t);

    let t = Instant::now();
    let brain = build_brain(cfg, &secrets).labels().join(" → ");
    checks.record("Brain", Ok(brain.clone()), t);

    let t = Instant::now();
    let settings = VoiceSettings::from_config(cfg, &secrets);
    let (voice_route, voice_detail, voice_ok) = if cfg.voice.enabled {
        let mics = kratos_voice::audio::list_input_devices();
        let (detail, ok) = voice_detail(&settings.route, mics);
        (settings.route_label(), detail, ok)
    } else {
        (VOICE_DISABLED.to_string(), "voice input is off in kratos.toml".to_string(), true)
    };
    let line = format!("{voice_route} · {voice_detail}");
    checks.record("Voice", if voice_ok { Ok(line) } else { Err(line) }, t);

    // Two engines, both with Prometheus seeding and power-plan switching off.
    // The probe samples telemetry and runs Chronos on a scratch store (its
    // first tick persists focus time, which must never overwrite the running
    // HUD's record); the briefing engine reads the real Cerebro and keeps its
    // own sampler, so neither shortens the other's CPU interval.
    let gate = Arc::new(SafetyGate::default());
    let mut engine_cfg = cfg.clone();
    engine_cfg.prometheus.enabled = false;
    engine_cfg.chronos.switch_power_plan = false;
    engine_cfg.chronos.trim_working_set = false;
    let engine_cfg = Arc::new(engine_cfg);
    let context_for = |memory: Arc<Cerebro>| EngineContext {
        config: engine_cfg.clone(),
        config_path: config_path.to_path_buf(),
        secrets: secrets.clone(),
        hooks: hooks.clone(),
        memory,
        gate: gate.clone(),
        bus: EventBus::sink(),
    };
    let exchange = last_exchange(&turns);
    let briefing_engine = match (&exchange, &memory) {
        (None, Some(memory)) => Some(Arc::new(CapabilityEngine::new(context_for(memory.clone())))),
        _ => None,
    };
    let probe = match Cerebro::open_in_memory() {
        Ok(scratch) => Some(CapabilityEngine::new(context_for(Arc::new(scratch)))),
        Err(e) => {
            checks.record("Telemetry", Err(format!("no scratch store for the sampler: {e}")), Instant::now());
            None
        }
    };

    let primed = Instant::now();
    if let Some(probe) = &probe {
        // Primes the CPU baseline and the network counters; not a sample.
        let _ = probe.snapshot();
    }
    std::thread::sleep(SAMPLE_GAP.saturating_sub(primed.elapsed()));

    let briefing = briefing_engine
        .and_then(|engine| off_thread("kratos-snapshot-briefing", move || engine.briefing(false)).map(|rx| (rx, Instant::now())));

    let mut telemetry = Vec::with_capacity(2);
    let mut context = None;
    if let Some(probe) = &probe {
        let first_at = Instant::now();
        telemetry.push(probe.snapshot());
        if cfg.chronos.enabled {
            let t = Instant::now();
            context = probe.tick_chronos();
            let seen = match &context {
                Some(c) if !c.app.is_empty() => Ok(format!("{} in front · {}", c.app, c.category)),
                Some(_) => Ok("no foreground window reported by this desktop".to_string()),
                None => Err("Chronos returned no observation".to_string()),
            };
            checks.record("Chronos", seen, t);
        }
        std::thread::sleep(SAMPLE_GAP.saturating_sub(first_at.elapsed()));
        let t = Instant::now();
        let second = probe.snapshot();
        checks.record("Telemetry", Ok(telemetry_line(&second)), t);
        telemetry.push(second);
    }

    let briefing_text = briefing.and_then(|(rx, t)| match by(Some(rx), deadline) {
        Some(text) => {
            checks.record("Briefing", Ok(format!("composed offline · {} words", text.split_whitespace().count())), t);
            Some(text)
        }
        None => {
            checks.record("Briefing", Err("still scanning repositories at the snapshot deadline; core lines shown".to_string()), t);
            None
        }
    });

    let captions = match exchange {
        Some(exchange) => exchange,
        None => {
            let text = briefing_text.unwrap_or_else(|| compact_briefing(cfg, telemetry.last(), reminders.as_deref(), chrono::Local::now()));
            vec![(Speaker::Kratos, clip(&text, CAPTION_CHARS))]
        }
    };

    let timers = probe.as_ref().map(|p| p.timers().len() as u64).unwrap_or(0);
    let stats = memory_stats.as_ref().map(|m| LiveStats {
        memories: m.memories,
        plugins: plugins as u64,
        reminders: m.reminders_open,
        timers,
        turns: m.turns,
    });
    let mut settings_snapshot = kratos_core::SettingsSnapshot::from_config(
        cfg,
        |name| secrets.has(name),
        &brain,
        &voice_route,
        cfg.voice.enabled && cfg.voice.speak_replies,
        &config_path.display().to_string(),
    );
    settings_snapshot.voices = by(voices, deadline).unwrap_or_default();
    let info = HudInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        settings: settings_snapshot,
        brain,
        voice_route,
        capabilities: CAPABILITIES.len(),
        plugins,
        memories: memory_stats.as_ref().map(|m| m.memories).unwrap_or(0),
        host: host_label(),
    };
    tracing::debug!(elapsed_ms = started.elapsed().as_millis() as u64, "live snapshot collected");
    LiveSnapshot { info, voice_detail, telemetry, stats, context, feed: checks.0, captions }
}

/// Voice state for an enabled voice subsystem: the route's own reason when it
/// is unavailable, otherwise standby on the default microphone. The flag is
/// false when voice cannot work as configured.
fn voice_detail(route: &VoiceRoute, mics: Result<Vec<AudioDeviceInfo>, String>) -> (String, bool) {
    if let VoiceRoute::Unavailable { reason } = route {
        return (reason.clone(), false);
    }
    match mics {
        Ok(list) => match list.iter().find(|d| d.is_default).or_else(|| list.first()) {
            Some(mic) => (format!("standby · {}", mic.name), true),
            None => ("no microphone detected".to_string(), false),
        },
        Err(e) => (e, false),
    }
}

/// "16 cores · CPU 7% · RAM 9.4/31.9 GB · 312 processes"
fn telemetry_line(s: &SystemSnapshot) -> String {
    format!(
        "{} cores · CPU {:.0}% · RAM {:.1}/{:.1} GB · {} processes",
        s.cpu_cores.len(),
        s.cpu_percent,
        s.memory_used_mb as f64 / 1024.0,
        s.memory_total_mb as f64 / 1024.0,
        s.process_count
    )
}

/// The latest logged exchange as captions: the user's line (when it was
/// logged) followed by KRATOS's reply.
fn last_exchange(turns: &[Turn]) -> Option<Vec<(Speaker, String)>> {
    let reply_at = turns.iter().rposition(|t| t.role == "assistant" && !t.content.trim().is_empty())?;
    let mut out = Vec::with_capacity(2);
    if let Some(user) = turns[..reply_at].iter().rev().find(|t| t.role == "user") {
        out.push((Speaker::User, clip(&user.content, CAPTION_CHARS)));
    }
    out.push((Speaker::Kratos, clip(&kratos_core::reasoning::clean(&turns[reply_at].content), CAPTION_CHARS)));
    Some(out)
}

/// The offline briefing's core lines composed from data already gathered:
/// greeting, local time, vitals and the next reminder. Used when the full
/// briefing (which also scans git repositories) misses the snapshot budget.
/// Without readable reminders the reminder line is left out, not guessed.
fn compact_briefing(
    cfg: &KratosConfig,
    vitals: Option<&SystemSnapshot>,
    reminders: Option<&[Reminder]>,
    now: chrono::DateTime<chrono::Local>,
) -> String {
    let greeting = match now.hour() {
        5..=11 => "Good morning",
        12..=16 => "Good afternoon",
        17..=21 => "Good evening",
        _ => "Working late",
    };
    let name = if cfg.general.user_name.trim().is_empty() { cfg.address() } else { cfg.general.user_name.trim().to_string() };
    let mut parts = vec![if name.is_empty() { format!("{greeting}.") } else { format!("{greeting}, {name}.") }];
    parts.push(format!("It's {} on {}.", now.format("%H:%M"), now.format("%A, %-d %B")));
    if let Some(s) = vitals {
        let disks = if s.disk_total_gb > 0.0 { format!(", disks {:.0}% full", s.disk_fraction() * 100.0) } else { String::new() };
        parts.push(format!("CPU {:.0}%, memory {:.0}%{disks}.", s.cpu_percent, s.memory_fraction() * 100.0));
    }
    if let Some(list) = reminders {
        let now_unix = now.timestamp();
        let soon: Vec<&Reminder> = list.iter().filter(|r| r.due_at <= now_unix + REMINDER_HORIZON_SECS).collect();
        if let Some(next) = soon.first() {
            parts.push(format!(
                "{} reminder{} ahead; next: {} {}.",
                soon.len(),
                if soon.len() == 1 { "" } else { "s" },
                next.text.trim_end_matches('.'),
                describe_due(next.due_at, now_unix)
            ));
        }
    }
    parts.push("Standing by.".to_string());
    parts.join(" ")
}

/// Whitespace-collapsed text, cut to `max` characters with an ellipsis.
fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::testkit::config;
    use chrono::TimeZone;
    use serde_json::Value;

    /// Strings from the old hardcoded demo HUD and generic filler.
    const FAKE: &[&str] = &[
        "1,284",
        "1284",
        "Two meetings before noon",
        "Priya",
        "Deep Focus",
        "WORKSTATION",
        "Q4 forecast",
        "21:47:09",
        "demo",
        "lorem",
        "placeholder",
        "TODO",
        "N/A",
    ];

    fn strings(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(s) => out.push(s.clone()),
            Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
            Value::Object(map) => map.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }

    fn assert_no_fake_text(events: &[KratosEvent]) {
        for event in events {
            let mut texts = Vec::new();
            strings(&serde_json::to_value(event).unwrap(), &mut texts);
            for text in texts {
                for fake in FAKE {
                    assert!(!text.contains(fake), "{event:?} carries placeholder text {fake:?}");
                }
            }
        }
    }

    fn feed_entry<'a>(snap: &'a LiveSnapshot, title: &str) -> &'a FeedEntry {
        snap.feed.iter().find(|e| e.title == title).unwrap_or_else(|| panic!("no {title} check in {:?}", snap.feed))
    }

    #[test]
    fn optional_work_never_holds_the_snapshot_past_its_deadline() {
        let (hold, never) = mpsc::channel::<()>();
        let hung = off_thread("hung", move || never.recv().is_ok());
        let started = Instant::now();
        assert_eq!(by(hung, started + Duration::from_millis(50)), None);
        assert!(started.elapsed() >= Duration::from_millis(50));
        drop(hold);
        assert_eq!(by(off_thread("quick", || 7), Instant::now() + Duration::from_secs(30)), Some(7));
    }

    #[test]
    fn collect_reads_real_counters_telemetry_and_the_offline_briefing() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        let path = dir.path().join("kratos.toml");
        {
            let memory = Cerebro::open(&cfg.resolved_memory_db(&path)).unwrap();
            for fact in ["The reactor test runs on Fridays", "Preferred editor is Zed", "The staging server lives in Mumbai"] {
                memory.remember(fact, "fact", "test", 0.7).unwrap();
            }
            memory.reminder_add("renew the domain", kratos_core::unix_secs() + 2 * 3600).unwrap();
        }
        let plugins = cfg.resolved_plugin_dir(&path);
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("alpha.wat"), "(module)").unwrap();
        std::fs::write(plugins.join("beta.wasm"), [0u8, 97, 115, 109]).unwrap();
        let before = kratos_core::unix_ms();
        // The cold first samples (performance counters, process table) are the
        // machine's cost, not this code's: taken before the clock starts.
        let hooks = Arc::new(NativeHooks::new());
        kratos_actions::Telemetry::new().snapshot();
        let started = Instant::now();
        let snap = collect_with(&cfg, &path, hooks);
        let took = started.elapsed();
        let after = kratos_core::unix_ms();
        // The budget is 1.5 s; the slack covers debug builds on a loaded machine.
        assert!(took < Duration::from_millis(2_500), "collect took {took:?}");
        assert!(took >= SAMPLE_GAP * 2, "two spaced telemetry samples were taken");

        let stats = snap.stats.expect("Cerebro counters");
        assert_eq!(
            (stats.memories, stats.reminders, stats.turns, stats.plugins, stats.timers),
            (3, 1, 0, 2, 0),
            "every counter is read from its store"
        );
        let info = snap.info();
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.memories, 3);
        assert_eq!(info.plugins, 2);
        assert_eq!(info.capabilities, CAPABILITIES.len());
        assert!(info.brain.contains("offline"), "{}", info.brain);
        assert_eq!(info.voice_route, VOICE_DISABLED);
        assert_eq!(info.host, host_label());
        assert_eq!(count_plugins(&plugins), 2, "a snapshot never seeds plugins");

        assert_eq!(snap.telemetry.len(), 2);
        let reference = kratos_actions::Telemetry::new().snapshot();
        for sample in &snap.telemetry {
            assert_eq!(sample.cpu_cores.len(), reference.cpu_cores.len(), "one gauge per sysinfo core");
            assert_eq!(sample.memory_total_mb, reference.memory_total_mb);
            assert!(sample.process_count > 0 && sample.uptime_secs > 0);
            assert!((0.0..=100.0).contains(&sample.cpu_percent));
            assert!(sample.download_kbps >= 0.0 && sample.upload_kbps >= 0.0);
        }
        assert!(snap.context.is_none(), "Chronos is disabled in this configuration");

        assert_eq!(snap.captions.len(), 1, "{:?}", snap.captions);
        let (who, text) = &snap.captions[0];
        assert_eq!(*who, Speaker::Kratos);
        assert!(text.ends_with("Standing by."), "{text}");
        assert!(text.contains("renew the domain"), "the briefing names the real reminder: {text}");

        let titles: Vec<&str> = snap.feed.iter().map(|e| e.title.as_str()).collect();
        for title in ["Config", "Credentials", "Cerebro", "Prometheus", "Brain", "Voice", "Telemetry", "Briefing"] {
            assert!(titles.contains(&title), "missing {title} in {titles:?}");
        }
        assert!(feed_entry(&snap, "Cerebro").detail.contains("3 memories"));
        assert!(feed_entry(&snap, "Prometheus").detail.starts_with("2 "));
        assert!(feed_entry(&snap, "Telemetry").detail.starts_with(&format!("{} cores", reference.cpu_cores.len())));
        for entry in &snap.feed {
            assert!(entry.elapsed_ms.is_some_and(|ms| ms >= 0.0 && ms.is_finite()), "{entry:?}");
            assert!((before..=after).contains(&entry.at_unix_ms), "{entry:?}");
            assert!(!entry.detail.trim().is_empty());
        }

        let events = snap.events();
        assert!(matches!(&events[0], KratosEvent::Brain { label } if *label == info.brain));
        assert!(matches!(&events[1], KratosEvent::Voice { active: false, route, .. } if route == VOICE_DISABLED));
        assert!(matches!(events[2], KratosEvent::Telemetry { .. }) && matches!(events[3], KratosEvent::Telemetry { .. }));
        assert!(matches!(events[4], KratosEvent::Stats { stats: s } if s == stats));
        assert!(matches!(events.last(), Some(KratosEvent::Caption { who: Speaker::Kratos, partial: false, .. })));
        assert_eq!(events.iter().filter(|e| matches!(e, KratosEvent::Feed { .. })).count(), snap.feed.len());
        assert_no_fake_text(&events);
    }

    #[test]
    fn captions_replay_the_last_logged_exchange() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        let path = dir.path().join("kratos.toml");
        {
            let memory = Cerebro::open(&cfg.resolved_memory_db(&path)).unwrap();
            for (role, text) in [
                ("user", "open the build log"),
                ("assistant", "The build log is open."),
                ("user", "how long did   the last build take?"),
                ("assistant", "Four minutes and twelve seconds."),
            ] {
                memory.log_turn(role, text).unwrap();
            }
        }
        let snap = collect(&cfg, &path);
        assert_eq!(
            snap.captions,
            vec![
                (Speaker::User, "how long did the last build take?".to_string()),
                (Speaker::Kratos, "Four minutes and twelve seconds.".to_string())
            ]
        );
        assert_eq!(snap.stats.map(|s| s.turns), Some(4));
        assert!(!snap.feed.iter().any(|e| e.title == "Briefing"), "no briefing is composed when an exchange exists");
        assert_no_fake_text(&snap.events());
    }

    #[test]
    fn chronos_context_comes_from_the_desktop_without_power_changes_or_cerebro_writes() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.chronos.enabled = true;
        cfg.chronos.switch_power_plan = true;
        let path = dir.path().join("kratos.toml");
        let snap = collect(&cfg, &path);
        let context = snap.context.clone().expect("Chronos observed the desktop");
        let window = NativeHooks::new().active_window().ok().flatten();
        assert_eq!(context.app, window.map(|w| w.app).unwrap_or_default());
        assert_eq!(context.focus_secs, 0, "a fresh observer has seen no streak yet");
        assert!(snap.events().iter().any(|e| matches!(e, KratosEvent::Context { context: c } if *c == context)));
        assert!(snap.feed.iter().any(|e| e.title == "Chronos"));
        let memory = Cerebro::open(&cfg.resolved_memory_db(&path)).unwrap();
        assert!(memory.kv_keys("chronos:").unwrap().is_empty(), "the real store gets no focus record from a snapshot");
    }

    #[test]
    fn a_missing_store_is_reported_not_invented() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        // A directory where the database file should be cannot be opened.
        let db = dir.path().join("not-a-db");
        std::fs::create_dir_all(&db).unwrap();
        cfg.memory.db_path = Some(db.to_string_lossy().to_string());
        let snap = collect(&cfg, &dir.path().join("kratos.toml"));
        assert!(snap.stats.is_none(), "no counters without a readable store");
        assert!(!snap.events().iter().any(|e| matches!(e, KratosEvent::Stats { .. })));
        let cerebro = feed_entry(&snap, "Cerebro");
        assert_eq!((cerebro.kind, cerebro.ok), (FeedKind::Error, Some(false)));
        let (_, caption) = &snap.captions[0];
        assert!(!caption.contains("reminder"), "reminders are not guessed: {caption}");
        assert!(caption.ends_with("Standing by."));
    }

    #[test]
    fn voice_detail_reports_route_problems_and_the_default_microphone() {
        let live = VoiceRoute::GeminiLive { model: "m".into(), voice: "Charon".into() };
        let mic = |name: &str, is_default: bool| AudioDeviceInfo { name: name.into(), is_default, sample_rate: 48_000, channels: 1 };
        assert_eq!(
            voice_detail(&live, Ok(vec![mic("USB Headset", false), mic("Array Mic", true)])),
            ("standby · Array Mic".to_string(), true)
        );
        assert_eq!(voice_detail(&live, Ok(vec![mic("USB Headset", false)])), ("standby · USB Headset".to_string(), true));
        assert_eq!(voice_detail(&live, Ok(vec![])), ("no microphone detected".to_string(), false));
        assert_eq!(voice_detail(&live, Err("host error".into())), ("host error".to_string(), false));
        let off = VoiceRoute::Unavailable { reason: "no GEMINI_API_KEY and no [voice].stt_url configured".into() };
        assert_eq!(voice_detail(&off, Ok(vec![mic("Array Mic", true)])).0, "no GEMINI_API_KEY and no [voice].stt_url configured");
    }

    #[test]
    fn compact_briefing_uses_only_the_data_it_is_given() {
        let mut cfg = KratosConfig::default();
        cfg.general.user_name = String::new();
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 19, 9, 5, 0).single().unwrap();
        let vitals = SystemSnapshot {
            cpu_percent: 12.4,
            memory_used_mb: 8_192,
            memory_total_mb: 16_384,
            disk_used_gb: 400.0,
            disk_total_gb: 1_000.0,
            ..Default::default()
        };
        let soon =
            Reminder { id: 1, text: "call the bank.".into(), due_at: now.timestamp() + 1_800, created_at: 0, done: false, notified: false };
        let later = Reminder { due_at: now.timestamp() + 3 * 86_400, text: "renew passport".into(), ..soon.clone() };
        let text = compact_briefing(&cfg, Some(&vitals), Some(&[soon, later]), now);
        let address = cfg.address();
        let opening = if address.is_empty() { "Good morning.".to_string() } else { format!("Good morning, {address}.") };
        assert!(text.starts_with(&opening), "{text}");
        assert!(text.contains("It's 09:05 on Saturday, 19 December."), "{text}");
        assert!(text.contains("CPU 12%, memory 50%, disks 40% full."), "{text}");
        assert!(text.contains("1 reminder ahead; next: call the bank in 30 minutes."), "{text}");
        assert!(!text.contains("passport"), "beyond the 18 h horizon");
        assert!(text.ends_with("Standing by."));
        let bare = compact_briefing(&cfg, None, None, now);
        assert!(!bare.contains("CPU") && !bare.contains("reminder"), "{bare}");
        let late = chrono::Local.with_ymd_and_hms(2026, 12, 19, 23, 30, 0).single().unwrap();
        assert!(compact_briefing(&cfg, None, None, late).starts_with("Working late"));
    }

    /// Print what a snapshot of this machine's real configuration contains:
    /// `cargo test -p kratos-app live::tests::print_real_snapshot -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_real_snapshot() {
        let (cfg, path) = KratosConfig::load(None).unwrap_or_else(|e| panic!("kratos.toml does not load: {e}"));
        let started = Instant::now();
        let snap = collect(&cfg, &path);
        let took = started.elapsed();
        let events: Vec<Value> = snap.events().iter().map(|e| serde_json::to_value(e).unwrap()).collect();
        println!("{}", serde_json::to_string_pretty(&events).unwrap());
        println!("collected in {took:?} from {}", path.display());
        assert_no_fake_text(&snap.events());
    }

    #[test]
    fn exchanges_and_clipping() {
        let turn = |role: &str, content: &str| Turn { id: 0, role: role.into(), content: content.into(), created_at: 0 };
        assert!(last_exchange(&[]).is_none());
        assert!(last_exchange(&[turn("user", "hello?")]).is_none(), "an unanswered line is not an exchange");
        assert_eq!(last_exchange(&[turn("assistant", "Online.")]), Some(vec![(Speaker::Kratos, "Online.".to_string())]));
        let turns =
            [turn("user", "first"), turn("assistant", "One."), turn("user", "second"), turn("system", "note"), turn("assistant", "Two.")];
        assert_eq!(last_exchange(&turns), Some(vec![(Speaker::User, "second".to_string()), (Speaker::Kratos, "Two.".to_string())]));
        assert_eq!(clip("  a   b\nc ", 10), "a b c");
        assert_eq!(clip("abcdefghij", 5), "abcd…");
        assert_eq!(clip("abc", 0), "…");
    }
}
