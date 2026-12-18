//! `kratos doctor` — environment and configuration health report.
//!
//! The report never contains secret values; only whether a credential source
//! is present. Machine-readable output is produced with `--json`.

use kratos_actions::{PlatformHooks, CAPABILITIES};
use kratos_core::{HealthCheck, HealthLevel, KratosConfig, Secrets};
use kratos_memory::Cerebro;
use kratos_voice::realtime::{choose_route, VoiceRoute};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub version: String,
    pub target: String,
    pub config_path: String,
    pub config_exists: bool,
    pub checks: Vec<HealthCheck>,
}

/// Credential names the app may read. Values are never printed.
pub fn credential_names(cfg: &KratosConfig) -> Vec<String> {
    let mut names = vec![
        cfg.brain.api_key_env.clone(),
        cfg.voice.gemini_key_env.clone(),
        cfg.voice.whisper_api_key_env.clone(),
        cfg.voice.tts_api_key_env.clone(),
    ];
    if !cfg.iot.token_env.trim().is_empty() {
        names.push(cfg.iot.token_env.clone());
    }
    names.retain(|n| !n.trim().is_empty());
    names.sort();
    names.dedup();
    names
}

pub fn run(cfg: &KratosConfig, config_path: &std::path::Path, hooks: &dyn PlatformHooks, secrets: &Secrets) -> DoctorReport {
    let mut checks = Vec::new();
    let config_exists = config_path.exists();

    checks.push(HealthCheck::ok("version", "Kratos", format!("v{} · {}", env!("CARGO_PKG_VERSION"), crate::platform::target_label())));

    if config_exists {
        checks.push(HealthCheck::ok("config", "Configuration", format!("loaded {}", config_path.display())));
    } else {
        checks.push(HealthCheck::warn(
            "config",
            "Configuration",
            format!("no file at {}; built-in defaults are active (run `kratos config init`)", config_path.display()),
        ));
    }

    checks.push(HealthCheck::ok("capabilities", "Capability registry", format!("{} native capabilities registered", CAPABILITIES.len())));

    // Memory: open (or create) the configured Cerebro database.
    let db_path = cfg.resolved_memory_db(config_path);
    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match Cerebro::open(&db_path) {
        Ok(memory) => match memory.stats() {
            Ok(stats) => checks.push(HealthCheck::ok(
                "memory",
                "Cerebro memory",
                format!("{} memories · {} entities · {} bytes at {}", stats.memories, stats.entities, stats.database_bytes, db_path.display()),
            )),
            Err(err) => checks.push(HealthCheck::fail("memory", "Cerebro memory", format!("opened but stats failed: {err}"))),
        },
        Err(err) => checks.push(HealthCheck::fail("memory", "Cerebro memory", format!("cannot open {}: {err}", db_path.display()))),
    }

    // Brain provider.
    let provider = cfg.brain.provider.to_ascii_lowercase();
    let brain_detail = match provider.as_str() {
        "auto" | "ollama" => format!("{} · {} via {} (local or user-managed endpoint)", cfg.brain.provider, cfg.brain.model, cfg.brain.base_url),
        _ => {
            let present = secrets.get(&cfg.brain.api_key_env).is_some();
            if present {
                format!("{} · {} (key env {} present)", cfg.brain.provider, cfg.brain.model, cfg.brain.api_key_env)
            } else {
                format!("{} · {} needs env {} (not set)", cfg.brain.provider, cfg.brain.model, cfg.brain.api_key_env)
            }
        }
    };
    if matches!(provider.as_str(), "auto" | "ollama") || secrets.get(&cfg.brain.api_key_env).is_some() {
        checks.push(HealthCheck::ok("brain", "Language brain", brain_detail));
    } else {
        checks.push(HealthCheck::warn("brain", "Language brain", brain_detail));
    }

    // Voice routing.
    let gemini_key = secrets.get(&cfg.voice.gemini_key_env);
    let local_stt = if cfg.voice.whisper_url.trim().is_empty() { None } else { Some(cfg.voice.whisper_url.as_str()) };
    match choose_route(gemini_key, &cfg.voice.gemini_model, &cfg.voice.edge_tts_voice, local_stt, cfg.voice.enabled) {
        VoiceRoute::GeminiLive { model, .. } => checks.push(HealthCheck::ok("voice", "Voice route", format!("Gemini Live ({model}) · DSP preset {}", cfg.voice.dsp_preset))),
        VoiceRoute::LocalStt { url } => checks.push(HealthCheck::ok("voice", "Voice route", format!("local STT at {url} + native TTS"))),
        VoiceRoute::Unavailable { reason } => checks.push(HealthCheck::warn("voice", "Voice route", reason)),
    }

    // Audio devices (informational; absence is normal in remote/CI sessions).
    match kratos_voice::audio::list_input_devices() {
        Ok(devices) if devices.is_empty() => checks.push(HealthCheck::warn("audio", "Audio devices", "no microphone detected; text mode still works")),
        Ok(devices) => checks.push(HealthCheck::ok("audio", "Audio devices", format!("{} input device(s); default: {}", devices.len(), devices.iter().find(|d| d.is_default).map(|d| d.name.as_str()).unwrap_or("none")))),
        Err(err) => checks.push(HealthCheck::warn("audio", "Audio devices", err)),
    }

    // Secrets: names and presence only.
    let present: Vec<String> = credential_names(cfg).into_iter().filter(|n| secrets.get(n).is_some()).collect();
    checks.push(HealthCheck::ok(
        "secrets",
        "Credential sources",
        if present.is_empty() { "no API keys set (local brain and text mode need none)".into() } else { format!("present: {}", present.join(", ")) },
    ));

    checks.extend(hooks.platform_checks());

    let ok = !checks.iter().any(|c| matches!(c.level, HealthLevel::Fail));
    DoctorReport {
        ok,
        version: env!("CARGO_PKG_VERSION").to_string(),
        target: crate::platform::target_label().to_string(),
        config_path: config_path.display().to_string(),
        config_exists,
        checks,
    }
}

pub fn render_text(report: &DoctorReport) -> String {
    let mut out = String::new();
    out.push_str(&format!("KRATOS DOCTOR  v{}  target {}\n", report.version, report.target));
    out.push_str(&format!("config: {}{}\n\n", report.config_path, if report.config_exists { "" } else { " (not created; defaults)" }));
    for check in &report.checks {
        let tag = match check.level {
            HealthLevel::Ok => "OK  ",
            HealthLevel::Warn => "WARN",
            HealthLevel::Fail => "FAIL",
        };
        out.push_str(&format!("[{tag}] {:<18} {}\n", check.label, check.detail));
    }
    out.push_str(&format!("\nresult: {}\n", if report.ok { "healthy" } else { "problems found" }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_actions::PortableHooks;

    #[test]
    fn default_config_doctor_has_51_capabilities_and_no_secret_values() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = KratosConfig::default();
        let path = dir.path().join("kratos.toml");
        let mut secrets = Secrets::from_env();
        secrets.insert_for_test("GEMINI_API_KEY", "super-secret-value");
        let report = run(&cfg, &path, &PortableHooks::default(), &secrets);
        let text = render_text(&report);
        assert!(text.contains("51 native capabilities"));
        assert!(!text.contains("super-secret-value"), "doctor leaked a secret value");
        assert!(text.contains("GEMINI_API_KEY"), "doctor should name the credential source");
        assert!(report.ok, "default configuration should be healthy: {text}");
        assert!(!report.config_exists);
    }

    #[test]
    fn report_serialises_for_json_output() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = KratosConfig::default();
        let report = run(&cfg, &dir.path().join("kratos.toml"), &PortableHooks::default(), &Secrets::default());
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        assert!(json["checks"].as_array().unwrap().len() >= 6);
        assert!(json["ok"].is_boolean());
    }

    #[test]
    fn credential_names_are_unique_and_nonempty() {
        let names = credential_names(&KratosConfig::default());
        assert!(names.contains(&"KRATOS_API_KEY".to_string()));
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(names, sorted);
        assert!(names.iter().all(|n| !n.trim().is_empty()));
    }
}
