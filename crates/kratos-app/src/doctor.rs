//! `kratos doctor` — environment and configuration health report.
//!
//! The report never contains secret values: only the *names* of credential
//! sources and whether they are set. `--json` keeps the fields the build
//! script and CI read (`ok`, `config_path`, `config_exists`,
//! `checks[].{level,label,detail}`) and adds the resolved folders, the brain
//! chain, the voice route and the GPU adapters. `ok` is false only when a
//! check failed; warnings describe optional features that are not set up.

use crate::{crash, logging};
use kratos_actions::prometheus::Prometheus;
use kratos_actions::{build_brain, PlatformHooks, SetupState, CAPABILITIES};
use kratos_core::{HealthCheck, HealthLevel, KratosConfig, Secrets};
use kratos_memory::Cerebro;
use kratos_voice::audio::AudioDeviceInfo;
use kratos_voice::engine::{select_route_probed, RouteProbe, VoiceSettings};
use kratos_voice::realtime::VoiceRoute;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// One GPU adapter wgpu can render the HUD with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GpuAdapter {
    pub name: String,
    /// `dx12`, `vulkan`, `gl`, `metal`.
    pub backend: String,
    /// `discrete`, `integrated`, `virtual`, `software`, `other`.
    pub device_type: String,
    /// CPU rasterizer (WARP, llvmpipe, lavapipe, SwiftShader).
    pub software: bool,
    pub driver: String,
}

impl GpuAdapter {
    fn from_info(info: &wgpu::AdapterInfo) -> Self {
        let device_type = match info.device_type {
            wgpu::DeviceType::DiscreteGpu => "discrete",
            wgpu::DeviceType::IntegratedGpu => "integrated",
            wgpu::DeviceType::VirtualGpu => "virtual",
            wgpu::DeviceType::Cpu => "software",
            wgpu::DeviceType::Other => "other",
        };
        let driver = [info.driver.trim(), info.driver_info.trim()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
        Self {
            name: info.name.trim().to_string(),
            backend: info.backend.to_str().to_string(),
            device_type: device_type.to_string(),
            software: is_software_adapter(&info.name, matches!(info.device_type, wgpu::DeviceType::Cpu)),
            driver,
        }
    }
}

/// Software rasterizers sometimes report `Other` instead of `Cpu`; their
/// names give them away.
fn is_software_adapter(name: &str, cpu_type: bool) -> bool {
    let n = name.to_ascii_lowercase();
    cpu_type || ["basic render", "warp", "llvmpipe", "lavapipe", "softpipe", "swiftshader"].iter().any(|s| n.contains(s))
}

/// Where voice goes with the current configuration and credentials.
#[derive(Debug, Clone, Serialize)]
pub struct VoiceSummary {
    /// `gemini_live`, `local_stt` or `unavailable`.
    pub route: String,
    pub detail: String,
    pub enabled: bool,
    pub live_model: String,
    pub gemini_voice: String,
    pub stt_provider: String,
    pub tts_provider: String,
    pub voice_mode: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct CheckCounts {
    pub ok: usize,
    pub warn: usize,
    pub fail: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub version: String,
    pub target: String,
    pub config_path: String,
    pub config_exists: bool,
    pub data_dir: String,
    pub log_dir: String,
    pub plugin_dir: String,
    pub memory_db: String,
    pub brain_chain: Vec<String>,
    pub voice_route: VoiceSummary,
    pub gpu_adapters: Vec<GpuAdapter>,
    pub last_crash: Option<String>,
    pub counts: CheckCounts,
    pub checks: Vec<HealthCheck>,
}

/// Machine facts the report depends on. `run` probes the real machine;
/// tests substitute fixed folders and devices.
pub struct Environment {
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub plugin_dir: PathBuf,
    pub memory_db: PathBuf,
    pub last_crash: Option<PathBuf>,
    pub now_unix: i64,
    pub gpu: fn() -> Result<Vec<GpuAdapter>, String>,
    pub audio_inputs: fn() -> Result<Vec<AudioDeviceInfo>, String>,
    pub audio_outputs: fn() -> Result<Vec<AudioDeviceInfo>, String>,
    /// The built-in speech recognizer (Windows speech).
    pub speech: fn() -> crate::platform::SpeechAvailability,
    /// TCP reachability of a Whisper URL (300 ms connect).
    pub whisper_probe: fn(&str) -> bool,
    /// The OneCore voice local speech would use for a name hint.
    pub tts_voice: fn(&str) -> Option<String>,
}

fn probe_whisper(url: &str) -> bool {
    kratos_voice::whisper_reachable(url, crate::runtime::WHISPER_PROBE)
}

impl Environment {
    pub fn system(cfg: &KratosConfig, config_path: &Path) -> Self {
        Self {
            data_dir: kratos_core::config::user_data_dir(),
            log_dir: logging::log_dir(),
            plugin_dir: cfg.resolved_plugin_dir(config_path),
            memory_db: cfg.resolved_memory_db(config_path),
            last_crash: crash::last_crash(),
            now_unix: kratos_core::unix_secs(),
            gpu: probe_gpu_adapters,
            audio_inputs: kratos_voice::audio::list_input_devices,
            audio_outputs: kratos_voice::audio::list_output_devices,
            speech: crate::platform::speech_recognition_status,
            whisper_probe: probe_whisper,
            tts_voice: crate::platform::chosen_speech_voice,
        }
    }
}

/// Enumerate adapters without a window: DX12/Vulkan/Metal first, GL only
/// when none of those exist (old drivers, remote sessions).
pub fn probe_gpu_adapters() -> Result<Vec<GpuAdapter>, String> {
    let primary = enumerate_adapters(wgpu::Backends::PRIMARY);
    if !primary.is_empty() {
        return Ok(primary);
    }
    Ok(enumerate_adapters(wgpu::Backends::GL))
}

fn enumerate_adapters(backends: wgpu::Backends) -> Vec<GpuAdapter> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::empty(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    let mut out: Vec<GpuAdapter> = adapters.iter().map(|a| GpuAdapter::from_info(&a.get_info())).collect();
    out.dedup();
    out
}

/// A credential the configuration refers to by environment-variable name.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SecretSource {
    name: String,
    purpose: String,
    /// The active configuration cannot do its job without it.
    needed: bool,
    /// Windows credential-store entry configured as an alternative source.
    credential: Option<String>,
}

fn secret_sources(cfg: &KratosConfig) -> Vec<SecretSource> {
    let provider = cfg.brain.provider.to_ascii_lowercase();
    // the other providers have a key name of their own; `brain_check` says when neither is set
    let cloud_brain = matches!(provider.as_str(), "openai" | "deepseek");
    let own = {
        use kratos_core::config as c;
        [c::GROQ_KEY, c::CEREBRAS_KEY, c::OPENROUTER_KEY, c::DASHSCOPE_KEY].map(str::to_string)
    };
    let gemini_brain = matches!(provider.as_str(), "gemini" | "gemini_live");
    let voice_needs_gemini = cfg.voice.enabled && cfg.voice.stt_provider == "gemini_live" && cfg.voice.whisper_url.trim().is_empty();
    let raw: [(&String, &str, bool, Option<&String>); 13] = [
        (&cfg.brain.api_key_env, "cloud brain API key", cloud_brain, Some(&cfg.brain.api_key_credential)),
        (
            &cfg.voice.gemini_key_env,
            "Gemini Live voice and Gemini brain",
            gemini_brain || voice_needs_gemini,
            Some(&cfg.voice.gemini_key_credential),
        ),
        (&cfg.voice.whisper_api_key_env, "Whisper speech-to-text server", false, None),
        (&cfg.voice.tts_api_key_env, "OpenAI speech synthesis", cfg.voice.enabled && cfg.voice.tts_provider == "openai_tts", None),
        (&cfg.iot.token_env, "Home Assistant scenes", false, Some(&cfg.iot.token_credential)),
        (&cfg.browser.search_api_key_env, "Brave web search", false, None),
        (
            &cfg.alerts.telegram_bot_token_env,
            "Telegram alerts and remote relay",
            cfg.alerts.relay_enabled,
            Some(&cfg.alerts.telegram_bot_token_credential),
        ),
        (&cfg.alerts.telegram_chat_id_env, "Telegram chat id", cfg.alerts.relay_enabled, None),
        (&cfg.alerts.whatsapp_api_key_env, "WhatsApp bridge", !cfg.alerts.whatsapp_bridge_url.trim().is_empty(), None),
        (&own[0], "Groq backup answers", false, None),
        (&own[1], "Cerebras backup answers", false, None),
        (&own[2], "OpenRouter backup answers", false, None),
        (&own[3], "Qwen backup voice and answers", cfg.voice.enabled && cfg.voice.stt_provider == "qwen_live", None),
    ];
    let mut out: Vec<SecretSource> = Vec::new();
    for (name, purpose, needed, credential) in raw {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let credential = credential.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        if let Some(existing) = out.iter_mut().find(|s| s.name == name) {
            existing.purpose = format!("{}; {purpose}", existing.purpose);
            existing.needed |= needed;
            if existing.credential.is_none() {
                existing.credential = credential;
            }
        } else {
            out.push(SecretSource { name: name.to_string(), purpose: purpose.to_string(), needed, credential });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Credential names the app may read, sorted and unique. Values are never printed.
pub fn credential_names(cfg: &KratosConfig) -> Vec<String> {
    secret_sources(cfg).into_iter().map(|s| s.name).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Presence {
    Environment,
    /// Found in the encrypted per-user store under this name.
    Store(String),
    Missing,
}

/// Where a credential is set. The DPAPI store is asked through the platform
/// hooks; the decrypted value is dropped immediately and never reported.
fn presence(source: &SecretSource, secrets: &Secrets, hooks: &dyn PlatformHooks) -> Presence {
    if secrets.get(&source.name).is_some() {
        return Presence::Environment;
    }
    let mut names = vec![source.name.clone()];
    names.extend(source.credential.clone());
    for name in names {
        if let Ok(reply) = hooks.system_control("secret_load", &json!({ "name": name })) {
            if reply.get("value").and_then(Value::as_str).is_some_and(|v| !v.is_empty()) {
                return Presence::Store(name);
            }
        }
    }
    Presence::Missing
}

/// Keys present in the TOML text that the configuration does not know —
/// typos and retired settings that are silently ignored when loading.
fn unknown_keys(text: &str) -> Result<Vec<String>, String> {
    let written: toml::Value = toml::from_str(text).map_err(|e| e.to_string())?;
    let parsed: KratosConfig = toml::from_str(text).map_err(|e| e.to_string())?;
    let known = toml::Value::try_from(&parsed).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    collect_unknown(&written, &known, "", &mut out);
    Ok(out)
}

fn collect_unknown(written: &toml::Value, known: &toml::Value, prefix: &str, out: &mut Vec<String>) {
    let (Some(written), Some(known)) = (written.as_table(), known.as_table()) else { return };
    for (key, value) in written {
        let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
        match known.get(key) {
            Some(known_value) => collect_unknown(value, known_value, &path, out),
            None => out.push(path),
        }
    }
}

/// Create `dir` if needed and prove a file can be written in it.
fn check_writable(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create: {e}"))?;
    let probe = dir.join(format!(".kratos-write-test-{}", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(|e| format!("not writable: {e}"))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn folder_check(id: &str, label: &str, dir: &Path, fail_level: HealthLevel, purpose: &str) -> HealthCheck {
    match check_writable(dir) {
        Ok(()) => HealthCheck::ok(id, label, format!("{} (writable)", dir.display())),
        Err(err) => {
            let detail = format!("{}: {err}; {purpose}", dir.display());
            match fail_level {
                HealthLevel::Fail => HealthCheck::fail(id, label, detail),
                _ => HealthCheck::warn(id, label, detail),
            }
        }
    }
}

fn human_bytes(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

fn human_age(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        s if s < 90 => format!("{s} s"),
        s if s < 90 * 60 => format!("{} min", s / 60),
        s if s < 48 * 3600 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
}

fn provider_key_hint(cfg: &KratosConfig) -> String {
    match cfg.brain.provider.to_ascii_lowercase().as_str() {
        "gemini" | "gemini_live" => format!("env {} (or GEMINI_API_KEY)", cfg.voice.gemini_key_env),
        "openai" => format!("env {} (or OPENAI_API_KEY)", cfg.brain.api_key_env),
        "groq" => format!("env {}", kratos_core::config::GROQ_KEY),
        "cerebras" => format!("env {}", kratos_core::config::CEREBRAS_KEY),
        "openrouter" => format!("env {}", kratos_core::config::OPENROUTER_KEY),
        "qwen" => format!("env {}", kratos_core::config::DASHSCOPE_KEY),
        _ => format!("env {}", cfg.brain.api_key_env),
    }
}

fn brain_check(cfg: &KratosConfig, chain: &[String]) -> HealthCheck {
    let provider = cfg.brain.provider.to_ascii_lowercase();
    let models = chain.len().saturating_sub(1); // the offline intent engine always closes the chain
    let joined = chain.join(" -> ");
    if provider == "offline" {
        HealthCheck::ok("brain", "Language brain", format!("offline intent engine only (brain.provider = offline): {joined}"))
    } else if models == 0 && provider == "auto" {
        HealthCheck::warn(
            "brain",
            "Language brain",
            "no cloud model key and the local model is off; answering with the offline intent engine for now".to_string(),
        )
    } else if models == 0 {
        HealthCheck::warn(
            "brain",
            "Language brain",
            format!("{} needs {} (not set); answering with the offline intent engine for now", cfg.brain.provider, provider_key_hint(cfg)),
        )
    } else {
        HealthCheck::ok("brain", "Language brain", format!("{joined} (endpoints are not contacted by doctor)"))
    }
}

/// What to do when no voice input is set up.
pub const VOICE_FIX: &str = "add your Gemini key in the HUD (gear in the command bar › KEYS) or run `kratos secret set GEMINI_API_KEY`, \
or rely on Windows speech (Settings › Privacy & security › Speech › Online speech recognition)";

fn voice_summary(cfg: &KratosConfig, secrets: &Secrets, env: &Environment) -> (VoiceSummary, HealthCheck) {
    let v = &cfg.voice;
    let settings = VoiceSettings::from_config(cfg, secrets);
    let url = settings.whisper_url.trim().to_string();
    let local = !url.is_empty() && kratos_voice::engine::is_local_url(&url);
    let whisper_reachable = !url.is_empty() && (env.whisper_probe)(&url);
    let speech = (env.speech)();
    let probe = RouteProbe { whisper_reachable, system_stt: speech.engine.clone() };
    let route = select_route_probed(
        v.enabled,
        &settings.stt_provider,
        settings.live_key(),
        &settings.live_model,
        &settings.live_voice,
        &url,
        &probe,
    );
    let fx = if v.jarvis_fx { format!(" + J.A.R.V.I.S. FX {:.0}%", v.fx_amount * 100.0) } else { String::new() };
    let tail = format!("stt {} · tts {} · {} · DSP {}{fx}", v.stt_provider, v.tts_provider, v.voice_mode, v.dsp_preset);
    let whisper_down = local && !whisper_reachable;
    let whisper_note = format!(
        "the Whisper server at {url} is not reachable (Whisper is an optional self-hosted speech-to-text server; you do not need it)"
    );
    let (route, detail, check) = match route {
        VoiceRoute::GeminiLive { model, .. } if model == kratos_voice::omni::MODEL => {
            let detail = format!("Qwen live · voice {} · {model}", kratos_voice::omni::VOICE);
            ("qwen_live", detail.clone(), HealthCheck::ok("voice", "Voice route", format!("{detail} · {tail}")))
        }
        VoiceRoute::GeminiLive { model, voice } => {
            let detail = format!("Gemini Live · voice {voice} · {model}");
            ("gemini_live", detail.clone(), HealthCheck::ok("voice", "Voice route", format!("{detail} · {tail}")))
        }
        VoiceRoute::LocalStt { url } if whisper_down => {
            let detail = format!("local speech-to-text at {url} (unreachable)");
            ("local_stt", detail, HealthCheck::warn("voice", "Voice route", format!("{whisper_note}: {VOICE_FIX}")))
        }
        VoiceRoute::LocalStt { url } => {
            let detail = format!("local speech-to-text at {url}");
            ("local_stt", detail.clone(), HealthCheck::ok("voice", "Voice route", format!("{detail} · {tail}")))
        }
        VoiceRoute::SystemStt { engine } => {
            let check = match (&speech.ready, whisper_down) {
                (Ok(lang), false) => HealthCheck::ok(
                    "voice",
                    "Voice route",
                    format!("{engine} · built-in Windows speech recognition ({lang}); a Gemini key in HUD Settings upgrades to Gemini Live · {tail}"),
                ),
                (Ok(lang), true) => HealthCheck::warn(
                    "voice",
                    "Voice route",
                    format!("{whisper_note}; listening with {engine} ({lang}) instead. For Gemini Live, {VOICE_FIX}"),
                ),
                (Err(how), _) => HealthCheck::warn("voice", "Voice route", format!("{engine} cannot listen yet: {how}. Or {VOICE_FIX}")),
            };
            ("windows_speech", format!("{engine} · built-in Windows speech recognition"), check)
        }
        VoiceRoute::Unavailable { reason } => {
            let check = if v.enabled {
                HealthCheck::warn("voice", "Voice route", format!("{reason}; typed commands still work"))
            } else {
                HealthCheck::ok("voice", "Voice route", format!("{reason}; text mode"))
            };
            ("unavailable", reason, check)
        }
    };
    // Qwen was asked for, or half set up: say what is still missing
    let half = settings.qwen_key.is_some() != !v.qwen_workspace.trim().is_empty();
    let check = match settings.qwen_missing().filter(|_| v.enabled && (half || v.stt_provider == "qwen_live")) {
        Some(missing) => HealthCheck::warn("voice", "Voice route", format!("{missing}; {}", check.detail)),
        None => check,
    };
    let summary = VoiceSummary {
        route: route.to_string(),
        detail,
        enabled: v.enabled,
        live_model: settings.live_model.clone(),
        gemini_voice: v.gemini_voice.clone(),
        stt_provider: v.stt_provider.clone(),
        tts_provider: v.tts_provider.clone(),
        voice_mode: v.voice_mode.clone(),
    };
    (summary, check)
}

fn audio_check(id: &str, label: &str, devices: Result<Vec<AudioDeviceInfo>, String>, missing: &str) -> HealthCheck {
    match devices {
        Ok(list) if list.is_empty() => HealthCheck::warn(id, label, missing),
        Ok(list) => {
            let default = list.iter().find(|d| d.is_default).or(list.first());
            let default = default
                .map(|d| if d.sample_rate > 0 { format!("{} ({} Hz, {} ch)", d.name, d.sample_rate, d.channels) } else { d.name.clone() })
                .unwrap_or_default();
            HealthCheck::ok(id, label, format!("{} found; default {default}", list.len()))
        }
        Err(err) => HealthCheck::warn(id, label, err),
    }
}

fn gpu_check(probe: Result<Vec<GpuAdapter>, String>) -> (Vec<GpuAdapter>, HealthCheck) {
    let adapters = match probe {
        Ok(list) => list,
        Err(err) => return (Vec::new(), HealthCheck::warn("gpu", "GPU adapters", format!("probe failed: {err}"))),
    };
    if adapters.is_empty() {
        let check = if cfg!(target_os = "windows") {
            HealthCheck::fail(
                "gpu",
                "GPU adapters",
                "no DX12, Vulkan or OpenGL adapter: the HUD cannot start (CLI and MCP still work); install or update the GPU driver",
            )
        } else {
            HealthCheck::warn("gpu", "GPU adapters", "no DX12, Vulkan or OpenGL adapter found (headless session?); the HUD needs one")
        };
        return (adapters, check);
    }
    let rank = |a: &GpuAdapter| match (a.software, a.device_type.as_str()) {
        (true, _) => 4,
        (false, "discrete") => 0,
        (false, "integrated") => 1,
        (false, "virtual") => 2,
        _ => 3,
    };
    let best = adapters.iter().min_by_key(|a| rank(a)).cloned().unwrap_or_else(|| adapters[0].clone());
    let more = if adapters.len() > 1 { format!(" (+{} more)", adapters.len() - 1) } else { String::new() };
    let line = format!("{} · {} · {}{more}", best.name, best.backend, best.device_type);
    let check = if best.software {
        HealthCheck::warn("gpu", "GPU adapters", format!("software rendering only: {line}; the HUD runs but slowly, update the GPU driver"))
    } else {
        HealthCheck::ok("gpu", "GPU adapters", line)
    };
    (adapters, check)
}

fn crash_check(last: Option<&Path>, now_unix: i64, log_dir: &Path) -> HealthCheck {
    const RECENT_SECS: i64 = 3 * 86_400;
    match last {
        None => HealthCheck::ok("crash", "Crash reports", format!("none in {}", log_dir.display())),
        Some(path) => match crash::crash_timestamp(path) {
            Some(at) if now_unix - at < RECENT_SECS => HealthCheck::warn(
                "crash",
                "Crash reports",
                format!("KRATOS crashed {} ago; report: {}", human_age(now_unix - at), path.display()),
            ),
            Some(at) => HealthCheck::ok(
                "crash",
                "Crash reports",
                format!("last crash {} ago (older than 3 days): {}", human_age(now_unix - at), path.display()),
            ),
            None => HealthCheck::ok("crash", "Crash reports", format!("latest report: {}", path.display())),
        },
    }
}

/// The sign-in entry, when the platform backend can report it
/// (`system_control("startup_status")` → `{"enabled": bool, "command": "…"}`).
fn startup_check(cfg: &KratosConfig, hooks: &dyn PlatformHooks) -> Option<HealthCheck> {
    let reply = hooks.system_control("startup_status", &json!({})).ok()?;
    let enabled = reply.get("enabled").and_then(Value::as_bool)?;
    let command = reply.get("command").and_then(Value::as_str).unwrap_or("").trim();
    Some(match (enabled, cfg.general.startup) {
        (true, _) => HealthCheck::ok(
            "startup",
            "Sign-in startup",
            if command.is_empty() { "registered".to_string() } else { format!("registered: {command}") },
        ),
        (false, true) => HealthCheck::warn(
            "startup",
            "Sign-in startup",
            "general.startup = true but no sign-in entry exists; run `kratos startup enable`",
        ),
        (false, false) => HealthCheck::ok("startup", "Sign-in startup", "not registered (optional: `kratos startup enable`)"),
    })
}

/// Append one line per connector (`(ok, label, detail)` from the connector
/// hub). A connector problem warns; it never fails the report.
pub fn add_connector_checks(report: &mut DoctorReport, lines: Vec<(bool, String, String)>) {
    for (ok, label, detail) in lines {
        let id = label.replace(' ', "_");
        if ok {
            report.counts.ok += 1;
            report.checks.push(HealthCheck::ok(id, label, detail));
        } else {
            report.counts.warn += 1;
            report.checks.push(HealthCheck::warn(id, label, detail));
        }
    }
}

pub fn run(cfg: &KratosConfig, config_path: &Path, hooks: &dyn PlatformHooks, secrets: &Secrets) -> DoctorReport {
    run_with(cfg, config_path, hooks, secrets, &Environment::system(cfg, config_path))
}

pub fn run_with(cfg: &KratosConfig, config_path: &Path, hooks: &dyn PlatformHooks, secrets: &Secrets, env: &Environment) -> DoctorReport {
    let mut checks = Vec::new();
    let config_exists = config_path.exists();
    let target = crate::platform::target_label();

    checks.push(HealthCheck::ok("version", "KRATOS", format!("v{} · {target} · pid {}", env!("CARGO_PKG_VERSION"), std::process::id())));

    // Configuration file and its contents.
    checks.push(if config_exists {
        HealthCheck::ok("config", "Configuration", format!("loaded {}", config_path.display()))
    } else {
        HealthCheck::warn(
            "config",
            "Configuration",
            format!("no file at {}; built-in defaults are active (run `kratos config init`)", config_path.display()),
        )
    });
    let validation = cfg.validate().err().map(|e| e.to_string());
    let unknown = if config_exists {
        std::fs::read_to_string(config_path).map_err(|e| e.to_string()).and_then(|text| unknown_keys(&text))
    } else {
        Ok(Vec::new())
    };
    let sections = toml::Value::try_from(cfg).ok().and_then(|v| v.as_table().map(|t| t.len())).unwrap_or(0);
    checks.push(match (validation, unknown) {
        (Some(err), _) => HealthCheck::fail("config_valid", "Config validation", err),
        (None, Err(err)) => HealthCheck::warn(
            "config_valid",
            "Config validation",
            format!("values are valid, but the file could not be re-read for key checks: {err}"),
        ),
        (None, Ok(keys)) if !keys.is_empty() => HealthCheck::warn(
            "config_valid",
            "Config validation",
            format!("unknown keys are ignored (typo or retired setting): {}", keys.join(", ")),
        ),
        (None, Ok(_)) => HealthCheck::ok("config_valid", "Config validation", format!("all values valid · {sections} sections")),
    });

    // Capability registry.
    let count = |state: SetupState| CAPABILITIES.iter().filter(|c| c.setup == state).count();
    checks.push(HealthCheck::ok(
        "capabilities",
        "Capability registry",
        format!(
            "{} native capabilities registered ({} local · {} need setup · {} hardware)",
            CAPABILITIES.len(),
            count(SetupState::Local),
            count(SetupState::NeedsSetup),
            count(SetupState::Hardware)
        ),
    ));

    // Folders.
    checks.push(folder_check("data_dir", "Data folder", &env.data_dir, HealthLevel::Fail, "memory, timers and workspace state live here"));
    checks.push(folder_check("log_dir", "Log folder", &env.log_dir, HealthLevel::Warn, "logs and crash reports cannot be written"));
    checks.push(folder_check("plugin_dir", "Plugin folder", &env.plugin_dir, HealthLevel::Warn, "Prometheus plugins cannot be saved"));

    // Cerebro memory.
    checks.push(match Cerebro::open(&env.memory_db) {
        Ok(memory) => match memory.stats() {
            Ok(stats) => {
                let detail = format!(
                    "{} memories · {} entities · {} links · schema v{} · {} at {}",
                    stats.memories,
                    stats.entities,
                    stats.links,
                    stats.schema_version,
                    human_bytes(stats.database_bytes),
                    env.memory_db.display()
                );
                if stats.memories > cfg.memory.max_entries {
                    HealthCheck::warn(
                        "memory",
                        "Cerebro memory",
                        format!("{detail}; above [memory].max_entries = {}, pruned at next launch", cfg.memory.max_entries),
                    )
                } else {
                    HealthCheck::ok("memory", "Cerebro memory", detail)
                }
            }
            Err(err) => {
                HealthCheck::fail("memory", "Cerebro memory", format!("opened {} but cannot read it: {err}", env.memory_db.display()))
            }
        },
        Err(err) => HealthCheck::fail("memory", "Cerebro memory", format!("cannot open {}: {err}", env.memory_db.display())),
    });
    checks.push(crate::memory::doctor_check(cfg, &env.memory_db));

    // Prometheus WebAssembly plugins.
    checks.push(if cfg.prometheus.enabled {
        let plugins = Prometheus::new(env.plugin_dir.clone(), cfg.prometheus.fuel, cfg.prometheus.max_memory_mb).list();
        if plugins.is_empty() {
            HealthCheck::ok(
                "prometheus",
                "Prometheus plugins",
                format!("sandbox enabled · no plugins yet (examples are added on first launch) in {}", env.plugin_dir.display()),
            )
        } else {
            let names: Vec<&str> = plugins.iter().take(8).map(|p| p.name.as_str()).collect();
            let more = if plugins.len() > names.len() { format!(", +{}", plugins.len() - names.len()) } else { String::new() };
            HealthCheck::ok(
                "prometheus",
                "Prometheus plugins",
                format!(
                    "{} plugin(s): {}{more} · fuel {} · {} MB memory cap",
                    plugins.len(),
                    names.join(", "),
                    cfg.prometheus.fuel,
                    cfg.prometheus.max_memory_mb
                ),
            )
        }
    } else {
        HealthCheck::ok("prometheus", "Prometheus plugins", "sandbox disabled in [prometheus].enabled")
    });

    // Language brain chain (constructed only; nothing is contacted).
    let brain_chain = build_brain(cfg, secrets).labels();
    checks.push(brain_check(cfg, &brain_chain));
    if let Some(expert) = kratos_actions::brain::expert_status(cfg, secrets) {
        checks.push(match expert {
            Ok(label) => HealthCheck::ok("expert_model", "Expert model", format!("{label} · for hard turns only")),
            Err(why) => HealthCheck::warn("expert_model", "Expert model", why),
        });
    }
    if cfg.brain.local_model {
        checks.push(match kratos_actions::brain::local_model_problem(&cfg.brain) {
            Some(problem) => HealthCheck::warn("local_model", "Local model", problem.detail),
            None => HealthCheck::ok("local_model", "Local model", format!("switched on · {}", cfg.brain.base_url)),
        });
    }

    // Voice.
    let (voice_route, voice_check) = voice_summary(cfg, secrets, env);
    checks.push(voice_check);
    checks.push(crate::voicelock::doctor_check(cfg, &env.data_dir.join(crate::voicelock::FILE_NAME)));
    checks.push(match (env.tts_voice)(&cfg.voice.onecore_voice) {
        Some(name) => HealthCheck::ok(
            "tts_voice",
            "Local voice",
            format!("Windows OneCore · {name} · rate {:.2} · pitch {:.2}", cfg.voice.tts_rate, cfg.voice.tts_pitch),
        ),
        None => HealthCheck::warn(
            "tts_voice",
            "Local voice",
            "no Windows OneCore voice found; local speech falls back to SAPI (add voices: Settings › Time & language › Speech)",
        ),
    });
    checks.push(audio_check("audio_in", "Microphones", (env.audio_inputs)(), "no microphone detected; typed commands still work"));
    checks.push(audio_check("audio_out", "Speakers", (env.audio_outputs)(), "no playback device detected; replies stay on screen"));

    // GPU.
    let (gpu_adapters, gpu) = gpu_check((env.gpu)());
    checks.push(gpu);

    // Credentials: names and presence only.
    let names = credential_names(cfg);
    let sources = secret_sources(cfg);
    let statuses: Vec<(SecretSource, Presence)> = sources
        .into_iter()
        .map(|s| {
            let found = presence(&s, secrets, hooks);
            (s, found)
        })
        .collect();
    let set: Vec<&str> = statuses.iter().filter(|(_, p)| *p != Presence::Missing).map(|(s, _)| s.name.as_str()).collect();
    let missing_needed = statuses.iter().filter(|(s, p)| s.needed && *p == Presence::Missing).count();
    let summary = format!(
        "{} of {} configured sources set{} (names only; values are never shown)",
        set.len(),
        names.len(),
        if set.is_empty() { String::new() } else { format!(": {}", set.join(", ")) }
    );
    checks.push(if missing_needed > 0 {
        HealthCheck::warn("credentials", "Credentials", format!("{summary}; {missing_needed} needed by this configuration are missing"))
    } else {
        HealthCheck::ok("credentials", "Credentials", summary)
    });
    for (source, found) in statuses {
        let id = format!("secret:{}", source.name);
        checks.push(match found {
            Presence::Environment => HealthCheck::ok(id, source.name.clone(), format!("set (environment / .env) · {}", source.purpose)),
            Presence::Store(entry) => {
                HealthCheck::ok(id, source.name.clone(), format!("set (encrypted store `{entry}`) · {}", source.purpose))
            }
            Presence::Missing if source.needed => {
                HealthCheck::warn(id, source.name.clone(), format!("missing · needed by the current configuration for {}", source.purpose))
            }
            Presence::Missing => HealthCheck::ok(id, source.name.clone(), format!("not set · optional: {}", source.purpose)),
        });
    }

    // Platform backend.
    checks.extend(hooks.platform_checks());
    if let Some(startup) = startup_check(cfg, hooks) {
        checks.push(startup);
    }
    // m5-wake: speech-to-text route, wake word, Start with Windows, activity log
    checks.extend(crate::startup::doctor_checks(cfg, &voice_route.route));

    // Previous crashes.
    checks.push(crash_check(env.last_crash.as_deref(), env.now_unix, &env.log_dir));
    // Command latency (median of the last 50) and speculative-start hit rate.
    checks.push(crate::speculate::doctor_check(&env.log_dir));

    let mut counts = CheckCounts::default();
    for check in &checks {
        match check.level {
            HealthLevel::Ok => counts.ok += 1,
            HealthLevel::Warn => counts.warn += 1,
            HealthLevel::Fail => counts.fail += 1,
        }
    }
    DoctorReport {
        ok: counts.fail == 0,
        version: env!("CARGO_PKG_VERSION").to_string(),
        target: target.to_string(),
        config_path: config_path.display().to_string(),
        config_exists,
        data_dir: env.data_dir.display().to_string(),
        log_dir: env.log_dir.display().to_string(),
        plugin_dir: env.plugin_dir.display().to_string(),
        memory_db: env.memory_db.display().to_string(),
        brain_chain,
        voice_route,
        gpu_adapters,
        last_crash: env.last_crash.as_ref().map(|p| p.display().to_string()),
        counts,
        checks,
    }
}

/// Total width the text report wraps details to.
const TEXT_WIDTH: usize = 100;
/// Labels longer than this get a line of their own.
const MAX_LABEL_WIDTH: usize = 22;

fn level_tag(level: &HealthLevel) -> &'static str {
    match level {
        HealthLevel::Ok => "OK  ",
        HealthLevel::Warn => "WARN",
        HealthLevel::Fail => "FAIL",
    }
}

/// Greedy word wrap; words longer than the width (paths) stay whole.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let needed = if line.is_empty() { word.chars().count() } else { line.chars().count() + 1 + word.chars().count() };
        if needed > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

pub fn render_text(report: &DoctorReport) -> String {
    let mut out = String::new();
    out.push_str(&format!("KRATOS DOCTOR · v{} · {}\n\n", report.version, report.target));
    let config_note = if report.config_exists { "" } else { "  (not created: built-in defaults)" };
    let voice = format!("{} · {}", report.voice_route.route, report.voice_route.detail);
    let header: [(&str, String); 6] = [
        ("config", format!("{}{config_note}", report.config_path)),
        ("data", report.data_dir.clone()),
        ("logs", report.log_dir.clone()),
        ("plugins", report.plugin_dir.clone()),
        ("brain", report.brain_chain.join(" -> ")),
        ("voice", voice),
    ];
    for (key, value) in header {
        out.push_str(&format!("{key:<8} {value}\n"));
    }
    out.push('\n');

    let label_width = report.checks.iter().map(|c| c.label.chars().count()).filter(|&n| n <= MAX_LABEL_WIDTH).max().unwrap_or(12);
    // "  " + tag + "  " + label + "  "
    let detail_col = 2 + 4 + 2 + label_width + 2;
    let detail_width = TEXT_WIDTH.saturating_sub(detail_col).max(40);
    let indent = " ".repeat(detail_col);
    for check in &report.checks {
        let lines = wrap(&check.detail, detail_width);
        let tag = level_tag(&check.level);
        if check.label.chars().count() > label_width {
            out.push_str(&format!("  {tag}  {}\n", check.label));
            for line in &lines {
                out.push_str(&format!("{indent}{line}\n"));
            }
            continue;
        }
        let mut lines = lines.into_iter();
        out.push_str(&format!("  {tag}  {:<label_width$}  {}\n", check.label, lines.next().unwrap_or_default()));
        for line in lines {
            out.push_str(&format!("{indent}{line}\n"));
        }
    }
    let c = &report.counts;
    out.push_str(&format!(
        "\nresult: {} — {} ok · {} warning{} · {} failure{}\n",
        if report.ok { "healthy" } else { "problems found" },
        c.ok,
        c.warn,
        if c.warn == 1 { "" } else { "s" },
        c.fail,
        if c.fail == 1 { "" } else { "s" }
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_actions::PortableHooks;

    fn no_gpu() -> Result<Vec<GpuAdapter>, String> {
        Ok(Vec::new())
    }
    fn discrete_gpu() -> Result<Vec<GpuAdapter>, String> {
        Ok(vec![
            GpuAdapter {
                name: "Microsoft Basic Render Driver".into(),
                backend: "dx12".into(),
                device_type: "software".into(),
                software: true,
                driver: String::new(),
            },
            GpuAdapter {
                name: "NVIDIA GeForce RTX 4060 Laptop GPU".into(),
                backend: "dx12".into(),
                device_type: "discrete".into(),
                software: false,
                driver: "566.36".into(),
            },
        ])
    }
    fn mic() -> Result<Vec<AudioDeviceInfo>, String> {
        Ok(vec![AudioDeviceInfo { name: "Array Microphone".into(), is_default: true, sample_rate: 48_000, channels: 2 }])
    }
    fn speakers() -> Result<Vec<AudioDeviceInfo>, String> {
        Ok(vec![AudioDeviceInfo { name: "Speakers (Realtek)".into(), is_default: true, sample_rate: 48_000, channels: 2 }])
    }
    fn no_devices() -> Result<Vec<AudioDeviceInfo>, String> {
        Ok(Vec::new())
    }

    fn test_env(root: &Path) -> Environment {
        Environment {
            data_dir: root.join("data"),
            log_dir: root.join("data/logs"),
            plugin_dir: root.join("data/plugins"),
            memory_db: root.join("data/cerebro.db"),
            last_crash: None,
            now_unix: 1_800_000_000,
            gpu: discrete_gpu,
            audio_inputs: mic,
            audio_outputs: speakers,
            speech: no_speech,
            whisper_probe: whisper_down,
            tts_voice: guy_voice,
        }
    }

    fn no_speech() -> crate::platform::SpeechAvailability {
        crate::platform::SpeechAvailability { engine: None, ready: Err(kratos_core::firsthour::VoiceBlock::Silent) }
    }

    fn windows_speech() -> crate::platform::SpeechAvailability {
        crate::platform::SpeechAvailability { engine: Some("windows_speech".into()), ready: Ok("en-US".into()) }
    }

    fn whisper_down(_: &str) -> bool {
        false
    }

    fn whisper_up(_: &str) -> bool {
        true
    }

    fn guy_voice(_: &str) -> Option<String> {
        Some("Microsoft Guy".into())
    }

    #[test]
    fn unreachable_whisper_is_a_warning_with_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = KratosConfig::default();
        // a real closed port through the production probe
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/v1/audio/transcriptions", listener.local_addr().unwrap().port());
        drop(listener);
        assert!(!probe_whisper(&url));
        let mut cfg2 = cfg.clone();
        cfg2.voice.whisper_url = url;
        let env = test_env(dir.path());
        let (summary, check) = voice_summary(&cfg2, &Secrets::default(), &env);
        assert_eq!(summary.route, "local_stt");
        assert!(matches!(check.level, HealthLevel::Warn), "{}", check.detail);
        assert!(check.detail.contains("not reachable") && check.detail.contains("Gemini key"), "{}", check.detail);
        // Windows speech takes over, still with the warning about the server
        let env = Environment { speech: windows_speech, ..test_env(dir.path()) };
        let (summary, check) = voice_summary(&cfg, &Secrets::default(), &env);
        assert_eq!(summary.route, "windows_speech");
        assert!(matches!(check.level, HealthLevel::Warn), "{}", check.detail);
        // a running server is fine
        let env = Environment { whisper_probe: whisper_up, ..test_env(dir.path()) };
        let (summary, check) = voice_summary(&cfg, &Secrets::default(), &env);
        assert_eq!(summary.route, "local_stt");
        assert!(matches!(check.level, HealthLevel::Ok), "{}", check.detail);
        // no whisper URL at all: Windows speech is a clean OK
        let mut none = cfg.clone();
        none.voice.whisper_url.clear();
        let env = Environment { speech: windows_speech, ..test_env(dir.path()) };
        let (summary, check) = voice_summary(&none, &Secrets::default(), &env);
        assert_eq!(summary.route, "windows_speech");
        assert!(matches!(check.level, HealthLevel::Ok), "{}", check.detail);
    }

    /// Hooks that expose the optional `startup_status` and `secret_load` ops.
    struct StoreHooks {
        startup: Option<bool>,
        stored: &'static str,
    }
    impl PlatformHooks for StoreHooks {
        fn system_control(&self, op: &str, arg: &Value) -> kratos_core::Result<Value> {
            match (op, self.startup) {
                ("startup_status", Some(enabled)) => {
                    Ok(json!({ "enabled": enabled, "command": "\"C:\\Kratos\\kratos.exe\" run --minimized" }))
                }
                ("secret_load", _) if arg["name"] == self.stored => Ok(json!({ "name": self.stored, "value": "dpapi-secret-value" })),
                _ => Err(kratos_core::KratosError::NotConfigured(op.to_string())),
            }
        }
        fn platform_checks(&self) -> Vec<HealthCheck> {
            vec![HealthCheck::ok("capture", "Screen capture", "GDI")]
        }
    }

    fn find<'a>(report: &'a DoctorReport, id: &str) -> &'a HealthCheck {
        report
            .checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no `{id}` check in {:?}", report.checks.iter().map(|c| &c.id).collect::<Vec<_>>()))
    }

    #[test]
    fn default_config_is_healthy_and_never_prints_secret_values() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = KratosConfig::default();
        let mut secrets = Secrets::default();
        secrets.insert_for_test("GEMINI_API_KEY", "super-secret-value");
        let report = run_with(&cfg, &dir.path().join("kratos.toml"), &PortableHooks::default(), &secrets, &test_env(dir.path()));
        let text = render_text(&report);
        let json = serde_json::to_string(&report).unwrap();
        assert!(text.contains(&format!("{} native capabilities", kratos_actions::CAPABILITIES.len())), "{text}");
        assert!(text.contains("GEMINI_API_KEY"), "doctor should name the credential source");
        assert!(!text.contains("super-secret-value") && !json.contains("super-secret-value"), "doctor leaked a secret value");
        assert!(report.ok, "default configuration should be healthy:\n{text}");
        assert!(!report.config_exists);
        assert_eq!(report.voice_route.route, "gemini_live");
        assert_eq!(report.voice_route.gemini_voice, "Charon");
        assert_eq!(report.brain_chain.last().map(String::as_str), Some("offline · intent engine"));
        assert_eq!(find(&report, "gpu").level_name(), "Ok");
        assert!(find(&report, "gpu").detail.starts_with("NVIDIA GeForce RTX 4060"), "the discrete GPU is preferred");
        assert_eq!(report.counts.ok + report.counts.warn + report.counts.fail, report.checks.len());
    }

    #[test]
    fn json_keeps_the_fields_scripts_read() {
        let dir = tempfile::tempdir().unwrap();
        let report = run_with(
            &KratosConfig::default(),
            &dir.path().join("kratos.toml"),
            &PortableHooks::default(),
            &Secrets::default(),
            &test_env(dir.path()),
        );
        let json = serde_json::to_value(&report).unwrap();
        assert!(json["ok"].is_boolean());
        assert!(json["config_path"].is_string());
        assert!(json["config_exists"].is_boolean());
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        for key in ["target", "data_dir", "log_dir", "plugin_dir", "memory_db"] {
            assert!(json[key].is_string(), "{key} missing");
        }
        assert!(json["brain_chain"].as_array().is_some_and(|a| !a.is_empty()));
        for key in ["route", "gemini_voice", "stt_provider", "tts_provider", "voice_mode"] {
            assert!(json["voice_route"][key].is_string(), "voice_route.{key} missing");
        }
        let checks = json["checks"].as_array().unwrap();
        assert!(checks.len() >= 15);
        for check in checks {
            assert!(matches!(check["level"].as_str(), Some("Ok" | "Warn" | "Fail")), "{check}");
            assert!(check["label"].is_string() && check["detail"].is_string() && check["id"].is_string());
        }
        // Without a Gemini key the default voice route falls back to local STT.
        assert_eq!(json["voice_route"]["route"], "local_stt");
    }

    #[test]
    fn connector_lines_warn_but_never_fail() {
        let dir = tempfile::tempdir().unwrap();
        let mut report = run_with(
            &KratosConfig::default(),
            &dir.path().join("kratos.toml"),
            &PortableHooks::default(),
            &Secrets::default(),
            &test_env(dir.path()),
        );
        let (ok_before, warn_before, fail_before) = (report.counts.ok, report.counts.warn, report.counts.fail);
        add_connector_checks(
            &mut report,
            vec![
                (true, "connector google".into(), "connected ✓".into()),
                (false, "connector notion".into(), "needs sign-in · 0 tools".into()),
            ],
        );
        assert_eq!((report.counts.ok, report.counts.warn, report.counts.fail), (ok_before + 1, warn_before + 1, fail_before));
        assert!(report.checks.iter().any(|c| c.label == "connector notion" && matches!(c.level, HealthLevel::Warn)));
    }

    #[test]
    fn ok_turns_false_only_when_a_check_fails() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"a file where a folder should be").unwrap();
        let mut env = test_env(dir.path());
        env.audio_inputs = no_devices;
        env.audio_outputs = no_devices;
        let warned =
            run_with(&KratosConfig::default(), &dir.path().join("kratos.toml"), &PortableHooks::default(), &Secrets::default(), &env);
        assert!(warned.ok, "warnings alone keep the report healthy");
        assert!(warned.counts.warn >= 2);
        assert_eq!(find(&warned, "audio_in").level_name(), "Warn");

        env.memory_db = blocker.join("cerebro.db");
        env.data_dir = blocker.join("data");
        let failed =
            run_with(&KratosConfig::default(), &dir.path().join("kratos.toml"), &PortableHooks::default(), &Secrets::default(), &env);
        assert!(!failed.ok);
        assert_eq!(find(&failed, "memory").level_name(), "Fail");
        assert_eq!(find(&failed, "data_dir").level_name(), "Fail");
        assert_eq!(failed.counts.fail, 2);
        assert!(render_text(&failed).contains("result: problems found — "));
    }

    #[test]
    fn unknown_and_retired_keys_are_flagged_but_optional_keys_are_not() {
        let text = r#"
[general]
max_fpss = 90
workspace_dir = "D:/Kratos"

[voice]
edge_tts_voice = "en-US-GuyNeural"

[memory]
db_path = "cerebro.db"

[workspaces.streaming]
apps = ["obs64"]
volume = 30
scene = "coding"
lights = true
"#;
        let keys = unknown_keys(text).unwrap();
        assert_eq!(keys, vec!["general.max_fpss", "voice.edge_tts_voice", "workspaces.streaming.lights"]);
        assert!(unknown_keys("[general]\nmax_fps = 60\n").unwrap().is_empty());
        assert!(unknown_keys("not toml = = =").is_err());
    }

    #[test]
    fn config_file_problems_show_up_as_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kratos.toml");
        std::fs::write(&path, "[voice]\nedge_tts_voice = \"x\"\n").unwrap();
        let report = run_with(&KratosConfig::default(), &path, &PortableHooks::default(), &Secrets::default(), &test_env(dir.path()));
        assert!(report.config_exists);
        let check = find(&report, "config_valid");
        assert_eq!(check.level_name(), "Warn");
        assert!(check.detail.contains("voice.edge_tts_voice"));

        let mut bad = KratosConfig::default();
        bad.general.max_fps = 0;
        let report = run_with(&bad, &path, &PortableHooks::default(), &Secrets::default(), &test_env(dir.path()));
        assert_eq!(find(&report, "config_valid").level_name(), "Fail");
        assert!(!report.ok);
    }

    #[test]
    fn gpu_classification_prefers_hardware_and_warns_on_software_only() {
        let (_, check) = gpu_check(discrete_gpu());
        assert_eq!(check.level_name(), "Ok");
        assert!(check.detail.contains("(+1 more)"));
        let warp = vec![GpuAdapter {
            name: "Microsoft Basic Render Driver".into(),
            backend: "dx12".into(),
            device_type: "software".into(),
            software: true,
            driver: String::new(),
        }];
        let (_, check) = gpu_check(Ok(warp));
        assert_eq!(check.level_name(), "Warn");
        assert!(check.detail.starts_with("software rendering only"));
        let (_, check) = gpu_check(no_gpu());
        assert_eq!(check.level_name(), if cfg!(target_os = "windows") { "Fail" } else { "Warn" });
        let (_, check) = gpu_check(Err("driver crashed".into()));
        assert_eq!(check.level_name(), "Warn");
        assert!(is_software_adapter("llvmpipe (LLVM 17.0.6, 256 bits)", false));
        assert!(!is_software_adapter("AMD Radeon 780M", false));
    }

    #[test]
    fn secrets_needed_by_the_configuration_warn_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = KratosConfig::default();
        cfg.alerts.relay_enabled = true;
        cfg.alerts.telegram_bot_token_env = "KRATOS_TG_TOKEN".into();
        cfg.alerts.telegram_chat_id_env = "KRATOS_TG_CHAT".into();
        let env = test_env(dir.path());
        let path = dir.path().join("kratos.toml");
        let report = run_with(&cfg, &path, &PortableHooks::default(), &Secrets::default(), &env);
        assert_eq!(find(&report, "secret:KRATOS_TG_TOKEN").level_name(), "Warn");
        assert!(find(&report, "secret:KRATOS_TG_TOKEN").detail.starts_with("missing"));
        assert_eq!(find(&report, "secret:BRAVE_SEARCH_API_KEY").level_name(), "Ok", "optional keys never warn");
        let summary = find(&report, "credentials");
        assert_eq!(summary.level_name(), "Warn");
        assert!(summary.detail.contains("2 needed by this configuration are missing"), "{}", summary.detail);

        let mut secrets = Secrets::default();
        secrets.insert_for_test("KRATOS_TG_TOKEN", "123:abc");
        let hooks = StoreHooks { startup: None, stored: "KRATOS_TG_CHAT" };
        let report = run_with(&cfg, &path, &hooks, &secrets, &env);
        assert!(find(&report, "secret:KRATOS_TG_TOKEN").detail.starts_with("set (environment"));
        let chat = find(&report, "secret:KRATOS_TG_CHAT");
        assert!(chat.detail.starts_with("set (encrypted store `KRATOS_TG_CHAT`)"), "{}", chat.detail);
        let summary = find(&report, "credentials");
        assert_eq!(summary.level_name(), "Ok");
        assert!(summary.detail.starts_with("2 of 12 configured sources set: KRATOS_TG_CHAT, KRATOS_TG_TOKEN"), "{}", summary.detail);
        let all = serde_json::to_string(&report).unwrap() + &render_text(&report);
        assert!(!all.contains("123:abc") && !all.contains("dpapi-secret-value"));
    }

    #[test]
    fn cloud_brain_without_a_key_warns_and_names_the_variable() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = KratosConfig::default();
        cfg.brain.provider = "deepseek".into();
        cfg.brain.fallback_provider = "offline".into();
        let report = run_with(&cfg, &dir.path().join("kratos.toml"), &PortableHooks::default(), &Secrets::default(), &test_env(dir.path()));
        let brain = find(&report, "brain");
        assert_eq!(brain.level_name(), "Warn");
        assert!(brain.detail.contains("KRATOS_API_KEY"), "{}", brain.detail);
        assert_eq!(find(&report, "secret:KRATOS_API_KEY").level_name(), "Warn");
        assert_eq!(report.brain_chain, vec!["offline · intent engine".to_string()]);
        assert!(!report.checks.iter().any(|c| c.id == "expert_model"), "none configured, nothing to say");
    }

    #[test]
    fn an_expert_model_without_a_key_of_its_own_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = KratosConfig::default();
        cfg.brain.provider = "deepseek".into();
        cfg.brain.expert_model = "openrouter:vendor/big".into();
        let mut secrets = Secrets::default();
        secrets.insert_for_test("KRATOS_API_KEY", "k");
        let report = run_with(&cfg, &dir.path().join("kratos.toml"), &PortableHooks::default(), &secrets, &test_env(dir.path()));
        let expert = find(&report, "expert_model");
        assert_eq!(expert.level_name(), "Warn");
        assert!(expert.detail.contains("openrouter:vendor/big") && expert.detail.contains("deepseek"), "{}", expert.detail);
    }

    #[test]
    fn startup_and_crash_checks_use_what_the_backend_and_logs_report() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = KratosConfig::default();
        cfg.general.startup = true;
        let mut env = test_env(dir.path());
        let path = dir.path().join("kratos.toml");
        let none = run_with(&cfg, &path, &PortableHooks::default(), &Secrets::default(), &env);
        assert!(none.checks.iter().all(|c| c.id != "startup"), "backends without startup_status add no check");
        assert_eq!(find(&none, "crash").level_name(), "Ok");

        let off = run_with(&cfg, &path, &StoreHooks { startup: Some(false), stored: "" }, &Secrets::default(), &env);
        assert_eq!(find(&off, "startup").level_name(), "Warn");
        assert!(off.checks.iter().any(|c| c.id == "capture"), "platform checks are included");
        let on = run_with(&cfg, &path, &StoreHooks { startup: Some(true), stored: "" }, &Secrets::default(), &env);
        assert!(find(&on, "startup").detail.contains("run --minimized"));

        env.last_crash = Some(dir.path().join(format!("crash-{}.log", env.now_unix - 7200)));
        let recent = run_with(&cfg, &path, &PortableHooks::default(), &Secrets::default(), &env);
        assert_eq!(find(&recent, "crash").level_name(), "Warn");
        assert!(find(&recent, "crash").detail.contains("crashed 2 h ago"), "{}", find(&recent, "crash").detail);
        assert!(recent.last_crash.is_some());
        env.last_crash = Some(dir.path().join(format!("crash-{}.log", env.now_unix - 30 * 86_400)));
        let old = run_with(&cfg, &path, &PortableHooks::default(), &Secrets::default(), &env);
        assert_eq!(find(&old, "crash").level_name(), "Ok");
    }

    #[test]
    fn text_report_keeps_details_in_one_column() {
        let dir = tempfile::tempdir().unwrap();
        let mut report = run_with(
            &KratosConfig::default(),
            &dir.path().join("kratos.toml"),
            &PortableHooks::default(),
            &Secrets::default(),
            &test_env(dir.path()),
        );
        report.checks.push(HealthCheck::warn("long", "Short", "word ".repeat(60)));
        report.checks.push(HealthCheck::ok("label", "A label far longer than the column allows", "detail on its own line"));
        let text = render_text(&report);
        assert!(!text.contains('\u{1b}'), "no colour codes");
        let label_width = report.checks.iter().map(|c| c.label.chars().count()).filter(|&n| n <= MAX_LABEL_WIDTH).max().unwrap();
        let col = 2 + 4 + 2 + label_width + 2;
        let body: Vec<&str> = text.lines().skip_while(|l| !l.starts_with("  OK  ")).take_while(|l| !l.is_empty()).collect();
        assert!(body.len() > report.checks.len(), "the long detail wrapped");
        for line in &body {
            if *line == "  OK    A label far longer than the column allows" {
                continue;
            }
            let chars: Vec<char> = line.chars().collect();
            assert!(chars.len() > col && chars[col - 1] == ' ' && chars[col] != ' ', "detail not at column {col}: {line:?}");
            let detail: String = chars[col..].iter().collect();
            assert!(chars.len() <= TEXT_WIDTH || !detail.contains(' '), "line too wide: {line}");
        }
        assert!(text.contains("  OK    A label far longer than the column allows\n"));
        assert!(text.contains(&format!("{}detail on its own line", " ".repeat(col))));
        assert!(text.starts_with("KRATOS DOCTOR · v"));
        assert!(text.contains("\nbrain    "));
    }

    #[test]
    fn credential_names_are_unique_sorted_and_cover_every_integration() {
        let mut cfg = KratosConfig::default();
        cfg.alerts.telegram_bot_token_env = "TG_TOKEN".into();
        cfg.alerts.whatsapp_api_key_env = "WA_KEY".into();
        let names = credential_names(&cfg);
        for expected in [
            "KRATOS_API_KEY",
            "GEMINI_API_KEY",
            "WHISPER_API_KEY",
            "OPENAI_API_KEY",
            "HOME_ASSISTANT_TOKEN",
            "BRAVE_SEARCH_API_KEY",
            "TG_TOKEN",
            "WA_KEY",
        ] {
            assert!(names.iter().any(|n| n == expected), "{expected} missing from {names:?}");
        }
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(names, sorted);
        assert!(names.iter().all(|n| !n.trim().is_empty()));
        // A name shared by two settings is reported once with both purposes.
        cfg.voice.tts_api_key_env = "KRATOS_API_KEY".into();
        let merged = secret_sources(&cfg).into_iter().find(|s| s.name == "KRATOS_API_KEY").unwrap();
        assert!(merged.purpose.contains("cloud brain") && merged.purpose.contains("OpenAI speech"));
    }

    #[test]
    fn wrap_never_splits_words_and_handles_empty_text() {
        assert_eq!(wrap("", 10), vec![String::new()]);
        assert_eq!(wrap("alpha beta gamma", 10), vec!["alpha beta", "gamma"]);
        assert_eq!(wrap("C:/a/very/long/path/that/exceeds/width ok", 10), vec!["C:/a/very/long/path/that/exceeds/width", "ok"]);
    }

    #[test]
    fn real_probe_runs_without_a_window() {
        // Exercises wgpu enumeration on whatever this machine has (often
        // nothing in CI); it must return instead of panicking or hanging.
        let adapters = probe_gpu_adapters().unwrap();
        assert!(adapters.iter().all(|a| !a.backend.is_empty()));
    }

    trait LevelName {
        fn level_name(&self) -> &'static str;
    }
    impl LevelName for HealthCheck {
        fn level_name(&self) -> &'static str {
            match self.level {
                HealthLevel::Ok => "Ok",
                HealthLevel::Warn => "Warn",
                HealthLevel::Fail => "Fail",
            }
        }
    }
}
