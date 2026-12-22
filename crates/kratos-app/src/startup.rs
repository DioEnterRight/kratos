//! Start with Windows and the wake-up sequence.
//!
//! * Registration: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//!   value `Kratos` = `"<exe>" --startup` (per user, no admin). Windows'
//!   own switch (Task Manager › Startup apps, stored under
//!   `Explorer\StartupApproved\Run`) is respected: KRATOS never re-enables
//!   an entry the user disabled there, and the doctor reports it.
//! * A `--startup` launch is quiet: the HUD starts minimized (orb only), the
//!   process runs below normal priority while sign-in settles, then after
//!   ~8 s (longer while the CPU is still busy) KRATOS plays the wake sequence
//!   and, with `[general].startup_briefing`, speaks the morning briefing
//!   ([`crate::morning`]). With nothing to report it just says "KRATOS online."
//! * The activity log sampler ([`crate::activity`]) starts with the HUD.

use crate::platform;
use crate::runtime::KratosRuntime;
use kratos_core::wakeprefs::WakePrefs;
use kratos_core::{FeedKind, HealthCheck, KratosConfig, KratosEvent, Speaker, ToastLevel, WakeSource};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The sign-in launch waits this long before waking up.
pub const SETTLE: Duration = Duration::from_secs(8);
/// ... and at most this long for the CPU to calm down.
const SETTLE_MAX: Duration = Duration::from_secs(30);
/// CPU load under which sign-in counts as settled.
const BUSY_CPU: f32 = 70.0;
/// Said when there is nothing to brief.
pub const ONLINE: &str = "KRATOS online.";

/// The Run command for `exe`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn startup_command(exe: &str) -> String {
    format!("\"{exe}\" --startup")
}

/// First byte of a StartupApproved value: even = enabled (02), odd = disabled (03).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn approved_byte(b: u8) -> bool {
    b & 1 == 0
}

/// The stored command starts this executable with `--startup` (else it is stale).
pub fn is_current(command: &str, exe: &str) -> bool {
    let c = command.trim().to_ascii_lowercase();
    c.contains(&exe.to_ascii_lowercase()) && c.ends_with("--startup")
}

/// Keep the Run entry current at HUD start when `[general].startup` is on
/// (exe moved, old `run --minimized` entries). Never re-registers an entry
/// Windows reports as disabled by the user.
pub fn sync_registration(cfg: &KratosConfig) -> Option<String> {
    let state = platform::startup_state();
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    match (cfg.general.startup, &state.command) {
        (true, _) if state.approved == Some(false) => {
            Some("Start with Windows is on in KRATOS but disabled in Task Manager › Startup apps; enable it there.".into())
        }
        (true, Some(cmd)) if is_current(cmd, &exe) => None,
        (true, _) => match platform::set_startup(true) {
            Ok(m) => {
                tracing::info!("{m}");
                None
            }
            Err(e) => Some(format!("Start with Windows could not be registered: {e}")),
        },
        // `false` never removes an entry: that is the sheet's switch or `kratos startup disable`
        (false, _) => None,
    }
}

/// Start the HUD-lifetime services; `startup_launch` = launched by Windows at sign-in.
pub fn begin(rt: &Arc<KratosRuntime>, startup_launch: bool) -> Option<crate::activity::ActivityLogger> {
    if let Some(problem) = sync_registration(&rt.live_config()) {
        rt.bus.feed(FeedKind::Error, "Start with Windows", problem, Some(false), None);
    }
    let logger = crate::activity::ActivityLogger::spawn(Arc::downgrade(rt));
    if startup_launch {
        platform::set_background_priority(true);
        let weak = Arc::downgrade(rt);
        let spawned = std::thread::Builder::new().name("kratos-startup".into()).spawn(move || wake_up(weak));
        if let Err(e) = spawned {
            platform::set_background_priority(false);
            tracing::warn!("startup sequence not started: {e}");
        }
    }
    logger
}

fn wake_up(rt: std::sync::Weak<KratosRuntime>) {
    let t0 = Instant::now();
    std::thread::sleep(SETTLE);
    // let the rest of sign-in finish: wait while the CPU is still busy
    while t0.elapsed() < SETTLE_MAX {
        let Some(r) = rt.upgrade() else { return };
        if r.engine.snapshot().cpu_percent < BUSY_CPU {
            break;
        }
        drop(r);
        std::thread::sleep(Duration::from_secs(2));
    }
    platform::set_background_priority(false);
    let Some(rt) = rt.upgrade() else { return };
    rt.bus.emit(KratosEvent::Wake { source: WakeSource::Startup });
    let cfg = rt.live_config();
    let lines = if cfg.general.startup_briefing {
        let facts = crate::morning::gather(&rt, chrono::Local::now());
        if facts.is_empty() {
            vec![ONLINE.to_string()]
        } else {
            crate::morning::compose(&rt, &facts)
        }
    } else {
        vec![ONLINE.to_string()]
    };
    tracing::info!(lines = lines.len(), "startup briefing");
    rt.bus.caption(Speaker::Kratos, lines.join("\n"), false);
    rt.bus.feed(FeedKind::Proactive, "Morning briefing", lines.join(" "), Some(true), None);
    if let Some(voice) = rt.voice() {
        for line in &lines {
            voice.speak(line);
        }
    }
}

/// Switch to wake word mode listening for `phrase` (enrollment finished), or
/// back to push-to-talk with `None` (wake word deleted).
pub fn set_wake_mode(rt: &KratosRuntime, phrase: Option<&str>) -> Result<(), String> {
    let mut prefs = WakePrefs::from_config(&rt.live_config());
    prefs.wake_word = phrase.is_some();
    if let Some(p) = phrase {
        prefs.phrase = p.to_string();
    }
    if prefs.stt_provider == "whisper" && prefs.whisper_url.trim().is_empty() {
        prefs.stt_provider = "gemini_live".into();
    }
    rt.save_config_with(|existing| kratos_core::wakeprefs::apply_to_toml(existing, &prefs))?;
    // new recordings live outside kratos.toml: load them even if no key moved
    rt.rebuild_engine();
    Ok(())
}

/// Make the Run entry follow `[general].startup` (per user, no admin). Returns
/// what the user should know: a failure, or that Windows has it switched off.
/// Nothing else (a missing wake recording, say) can block this switch.
pub fn register(on: bool) -> Option<String> {
    let state = platform::startup_state();
    if on != state.command.is_some() {
        if let Err(e) = platform::set_startup(on) {
            return Some(format!("Start with Windows could not be changed: {e}"));
        }
    }
    (on && state.approved == Some(false)).then(|| "Windows has this turned off. Enable it in Task Manager, Startup apps.".into())
}

/// The WAKE · STARTUP sheet's SAVE: kratos.toml, the Run entry, hot reload.
pub fn save(rt: &Arc<KratosRuntime>, mut prefs: WakePrefs) {
    let rt = rt.clone();
    let spawned = std::thread::Builder::new().name("kratos-wake-save".into()).spawn(move || {
        let outcome = (|| -> Result<String, String> {
            prefs.validate()?;
            if prefs.wake_word && !crate::wakeword::exists() {
                return Err("enroll the wake word first (ENROLL)".into());
            }
            rt.save_config_with(|existing| kratos_core::wakeprefs::apply_to_toml(existing, &prefs))?;
            let mut notes = Vec::new();
            let state = platform::startup_state();
            if prefs.start_with_windows != state.command.is_some() {
                match platform::set_startup(prefs.start_with_windows) {
                    Ok(m) => notes.push(m),
                    Err(e) => notes.push(format!("Start with Windows: {e}")),
                }
            }
            if prefs.start_with_windows && state.approved == Some(false) {
                notes.push("Start with Windows is disabled in Task Manager › Startup apps; enable it there too.".into());
            }
            Ok(notes.join(" "))
        })();
        match outcome {
            Ok(notes) => {
                rt.bus.toast(ToastLevel::Info, if notes.is_empty() { "Saved.".to_string() } else { format!("Saved. {notes}") });
            }
            Err(e) => {
                tracing::warn!("wake & startup not saved: {e}");
                rt.bus.toast(ToastLevel::Warning, format!("Not saved: {e}"));
            }
        }
        rt.publish_settings(false);
    });
    if let Err(e) = spawned {
        tracing::error!("cannot save wake & startup settings: {e}");
    }
}

/// Doctor lines: speech-to-text route, wake word, Start with Windows, activity log.
pub fn doctor_checks(cfg: &KratosConfig, voice_route: &str) -> Vec<HealthCheck> {
    let mut out = Vec::new();
    let stt = WakePrefs::from_config(cfg);
    let label = kratos_core::wakeprefs::STT_LABELS[stt.stt_index()].to_ascii_lowercase();
    let detail = format!("{label} ({}) · running route: {voice_route}", cfg.voice.stt_provider);
    let fell_back = (stt.stt_provider == "gemini_live" && !voice_route.contains("gemini"))
        || (stt.stt_provider == "windows_speech" && !voice_route.contains("windows"))
        || (stt.stt_provider == "whisper"
            && !(voice_route.contains("local") || voice_route.contains("whisper") || voice_route.contains("stt")));
    out.push(if fell_back && cfg.voice.enabled {
        HealthCheck::warn("stt_route", "Speech to text", format!("{detail} — the chosen route is not available; check its key or URL"))
    } else {
        HealthCheck::ok("stt_route", "Speech to text", detail)
    });
    out.push(crate::wakeword::doctor_check(cfg, &crate::wakeword::wakeword_path()));
    let state = platform::startup_state();
    out.push(match (cfg.general.startup, state.command.as_deref(), state.approved) {
        (_, Some(_), Some(false)) => HealthCheck::warn(
            "start_with_windows",
            "Start with Windows",
            "registered but disabled in Task Manager › Startup apps (Windows will not start KRATOS)",
        ),
        (true, Some(cmd), _) => HealthCheck::ok(
            "start_with_windows",
            "Start with Windows",
            format!("on: {cmd}{}", if cfg.general.startup_briefing { " · morning briefing" } else { "" }),
        ),
        (true, None, _) if cfg!(target_os = "windows") => HealthCheck::warn(
            "start_with_windows",
            "Start with Windows",
            "general.startup = true but no Run entry yet (opens with the HUD)",
        ),
        (_, Some(cmd), _) => HealthCheck::ok("start_with_windows", "Start with Windows", format!("registered: {cmd}")),
        (_, None, _) => HealthCheck::ok("start_with_windows", "Start with Windows", "off (Settings › General)"),
    });
    out.push(HealthCheck::ok(
        "activity_log",
        "Activity log",
        if cfg.general.activity_log {
            "on · foreground app + title once a minute · this PC only · 7 days · never uploaded"
        } else {
            "off (nothing recorded)"
        },
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_and_approval_flags() {
        let cmd = startup_command("C:\\Tools\\Kratos\\kratos.exe");
        assert_eq!(cmd, "\"C:\\Tools\\Kratos\\kratos.exe\" --startup");
        assert!(is_current(&cmd, "C:\\Tools\\Kratos\\kratos.exe"));
        assert!(
            !is_current("\"C:\\Tools\\Kratos\\kratos.exe\" run --minimized", "C:\\Tools\\Kratos\\kratos.exe"),
            "old entries are refreshed"
        );
        assert!(!is_current(&cmd, "D:\\Other\\kratos.exe"), "a moved exe is refreshed");
        assert!(approved_byte(0x02) && approved_byte(0x06));
        assert!(!approved_byte(0x03) && !approved_byte(0x07));
        let on = platform::StartupState { command: Some(cmd), approved: None };
        assert!(on.active());
        assert!(!platform::StartupState { command: on.command.clone(), approved: Some(false) }.active());
        assert!(!platform::StartupState { command: None, approved: Some(true) }.active());
    }

    #[test]
    fn doctor_lists_route_wake_startup_and_activity() {
        let cfg = KratosConfig::default();
        let checks = doctor_checks(&cfg, "gemini_live · Charon");
        let ids: Vec<&str> = checks.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["stt_route", "wake_word", "start_with_windows", "activity_log"]);
        assert!(matches!(checks[0].level, kratos_core::HealthLevel::Ok));
        let fallback = doctor_checks(&cfg, "windows_speech");
        assert!(matches!(fallback[0].level, kratos_core::HealthLevel::Warn), "{}", fallback[0].detail);
        assert!(checks[3].detail.contains("never uploaded"));
    }
}
