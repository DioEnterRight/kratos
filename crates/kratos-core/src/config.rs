use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Top-level `kratos.toml`. Secrets are never stored in this file: only the
/// names of environment variables / Windows Credential Manager targets.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct KratosConfig {
    pub general: GeneralConfig,
    pub brain: BrainConfig,
    pub voice: VoiceConfig,
    pub safety: SafetyConfig,
    pub memory: MemoryConfig,
    pub iot: IotConfig,
    pub alerts: AlertsConfig,
    pub chronos: ChronosConfig,
    pub prometheus: PrometheusConfig,
    pub gesture: GestureConfig,
    pub sentry: SentryConfig,
    pub browser: BrowserConfig,
    pub weather: WeatherConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub assistant_name: String,
    pub wake_word: String,
    pub hotkey: String,
    pub startup: bool,
    pub language: String,
    pub theme: String,
    pub animations: bool,
    pub max_fps: u32,
    pub workspace_dir: Option<String>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            assistant_name: "Kratos".into(),
            wake_word: "kratos".into(),
            hotkey: "Alt+Space".into(),
            startup: false,
            language: "auto".into(),
            theme: "ion".into(),
            animations: true,
            max_fps: 60,
            workspace_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrainConfig {
    /// `auto`, `ollama`, `openai`, `deepseek`, `gemini_live`.
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub api_key_env: String,
    pub api_key_credential: String,
    /// Optional fallback endpoint — e.g. local Ollama while Gemini is offline.
    pub fallback_provider: String,
    pub fallback_model: String,
    pub fallback_base_url: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub request_timeout_secs: u64,
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            provider: "auto".into(),
            model: "llama3.2".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            api_key_env: "KRATOS_API_KEY".into(),
            api_key_credential: "Kratos:api-key".into(),
            fallback_provider: "ollama".into(),
            fallback_model: "llama3.2".into(),
            fallback_base_url: "http://127.0.0.1:11434/v1".into(),
            temperature: 0.35,
            max_tokens: 1024,
            request_timeout_secs: 90,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// `gemini_live`, `openai_stt`, `offline_onnx`.
    pub stt_provider: String,
    /// `gemini_live`, `windows_sapi`, `edge_tts`, `openai_tts`.
    pub tts_provider: String,
    pub whisper_url: String,
    pub whisper_model: String,
    pub whisper_api_key_env: String,
    pub tts_api_key_env: String,
    pub tts_model: String,
    pub dsp_preset: String,
    pub input_sample_rate: u32,
    pub output_sample_rate: u32,
    pub barge_in: bool,
    pub gemini_model: String,
    pub gemini_endpoint: String,
    pub gemini_key_env: String,
    pub gemini_key_credential: String,
    pub edge_tts_voice: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            input_device: None,
            output_device: None,
            stt_provider: "gemini_live".into(),
            tts_provider: "gemini_live".into(),
            whisper_url: "http://127.0.0.1:8080/v1/audio/transcriptions".into(),
            whisper_model: "whisper-1".into(),
            whisper_api_key_env: "WHISPER_API_KEY".into(),
            tts_api_key_env: "OPENAI_API_KEY".into(),
            tts_model: "gpt-4o-mini-tts".into(),
            dsp_preset: "executive".into(),
            input_sample_rate: 16_000,
            output_sample_rate: 24_000,
            barge_in: true,
            gemini_model: "models/gemini-2.5-flash-native-audio-preview-09-2025".into(),
            gemini_endpoint: "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent".into(),
            gemini_key_env: "GEMINI_API_KEY".into(),
            gemini_key_credential: "Kratos:gemini-api-key".into(),
            edge_tts_voice: "en-US-GuyNeural".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetyConfig {
    pub deadband_px: f32,
    pub double_esc_ms: u64,
    pub confirm_ttl_secs: u64,
    pub confirm_destructive: bool,
    pub pause_on_physical_input: bool,
    pub excluded_from_capture: bool,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            deadband_px: 24.0,
            double_esc_ms: 420,
            confirm_ttl_secs: 30,
            confirm_destructive: true,
            pause_on_physical_input: true,
            excluded_from_capture: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    /// Relative paths resolve against the config directory. Defaults to the
    /// per-user data directory when unset.
    pub db_path: Option<String>,
    pub max_entries: u64,
    pub vector_dim: usize,
    pub auto_capture: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self { db_path: None, max_entries: 25_000, vector_dim: 384, auto_capture: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IotConfig {
    pub enabled: bool,
    pub home_assistant_url: String,
    pub token_env: String,
    pub token_credential: String,
    pub presets: BTreeMap<String, String>,
}

impl Default for IotConfig {
    fn default() -> Self {
        let mut presets = BTreeMap::new();
        presets.insert("coding".into(), "scene.kratos_coding_cyan".into());
        presets.insert("crimson_alert".into(), "scene.kratos_crimson_alert".into());
        presets.insert("amber_focus".into(), "scene.kratos_amber_focus".into());
        presets.insert("stealth_blackout".into(), "scene.kratos_stealth_blackout".into());
        Self {
            enabled: true,
            home_assistant_url: "http://homeassistant.local:8123".into(),
            token_env: "HOME_ASSISTANT_TOKEN".into(),
            token_credential: "Kratos:home-assistant".into(),
            presets,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AlertsConfig {
    pub telegram_bot_token_env: String,
    pub telegram_chat_id_env: String,
    pub telegram_bot_token_credential: String,
    pub whatsapp_bridge_url: String,
    pub whatsapp_api_key_env: String,
    pub allowed_telegram_users: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChronosConfig {
    pub enabled: bool,
    pub poll_ms: u64,
    pub overdrive_apps: Vec<String>,
    pub trim_working_set: bool,
    pub switch_power_plan: bool,
    pub idle_release_secs: u64,
    pub watcher_interval_secs: u64,
}

impl Default for ChronosConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            poll_ms: 2500,
            overdrive_apps: vec!["blender.exe".into(), "afterfx.exe".into(), "premiere.exe".into(), "rustc.exe".into(), "cargo.exe".into(), "unity.exe".into(), "unrealeditor.exe".into()],
            trim_working_set: false,
            switch_power_plan: true,
            idle_release_secs: 900,
            watcher_interval_secs: 300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrometheusConfig {
    pub enabled: bool,
    pub plugin_dir: Option<String>,
    /// wasmtime fuel per plugin invocation.
    pub fuel: u64,
    pub max_memory_mb: u32,
    pub allow_network: bool,
}

impl Default for PrometheusConfig {
    fn default() -> Self {
        Self { enabled: false, plugin_dir: None, fuel: 50_000_000, max_memory_mb: 64, allow_network: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GestureConfig {
    pub enabled: bool,
    pub model_path: Option<String>,
    pub camera_index: u32,
    pub frame_interval_ms: u64,
    pub volume_step: u8,
}

impl Default for GestureConfig {
    fn default() -> Self {
        Self { enabled: false, model_path: None, camera_index: 0, frame_interval_ms: 66, volume_step: 6 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SentryConfig {
    pub enabled: bool,
    pub camera_index: u32,
    pub motion_threshold: f32,
    pub cooldown_secs: u64,
    pub alert_on_motion: bool,
}

impl Default for SentryConfig {
    fn default() -> Self {
        Self { enabled: false, camera_index: 0, motion_threshold: 0.08, cooldown_secs: 45, alert_on_motion: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserConfig {
    /// CDP endpoint exposed by a Chromium browser launched with
    /// `--remote-debugging-port=9222`.
    pub cdp_url: String,
    pub default_search_url: String,
    pub search_api_key_env: String,
    pub searx_url: Option<String>,
    pub youtube_home: String,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            cdp_url: "http://127.0.0.1:9222".into(),
            default_search_url: "https://html.duckduckgo.com/html/?q=".into(),
            search_api_key_env: "BRAVE_SEARCH_API_KEY".into(),
            searx_url: None,
            youtube_home: "https://www.youtube.com".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherConfig {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub place: String,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self { latitude: None, longitude: None, place: "auto".into() }
    }
}

/// Secret values loaded from process environment and an optional `env` file.
/// The map is deliberately not `Serialize`/`Debug` so it cannot leak into logs.
#[derive(Clone, Default)]
pub struct Secrets {
    values: BTreeMap<String, String>,
}

impl Secrets {
    pub fn from_env() -> Self {
        let mut s = Self::default();
        for (k, v) in std::env::vars() {
            s.values.insert(k, v);
        }
        s
    }

    pub fn with_env_file(mut self, path: &Path) -> Self {
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let v = v.trim().trim_matches('"').trim_matches('\'');
                    self.values.entry(k.trim().to_string()).or_insert_with(|| v.to_string());
                }
            }
        }
        self
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        if name.is_empty() {
            return None;
        }
        self.values.get(name).map(String::as_str).filter(|v| !v.is_empty())
    }

    pub fn insert_for_test(&mut self, key: &str, value: &str) {
        self.values.insert(key.into(), value.into());
    }
}

impl KratosConfig {
    pub fn from_toml(text: &str) -> crate::Result<Self> {
        let cfg: Self = toml::from_str(text).map_err(|e| crate::KratosError::Config(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load(path: Option<&Path>) -> crate::Result<(Self, PathBuf)> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("KRATOS_CONFIG").map(PathBuf::from))
            .unwrap_or_else(default_config_path);
        if !path.exists() {
            return Ok((Self::default(), path));
        }
        let text = std::fs::read_to_string(&path)?;
        Ok((Self::from_toml(&text)?, path))
    }

    pub fn validate(&self) -> crate::Result<()> {
        let provider = self.brain.provider.to_ascii_lowercase();
        let known = ["auto", "ollama", "openai", "deepseek", "gemini_live", "gemini"];
        if !known.contains(&provider.as_str()) {
            return Err(crate::KratosError::Config(format!(
                "unknown brain.provider `{}` (expected one of {})",
                self.brain.provider,
                known.join(", ")
            )));
        }
        if self.safety.deadband_px < 0.0 || self.safety.double_esc_ms == 0 || self.safety.confirm_ttl_secs == 0 {
            return Err(crate::KratosError::Config("invalid [safety] values".into()));
        }
        if self.general.max_fps == 0 || self.general.max_fps > 240 {
            return Err(crate::KratosError::Config("general.max_fps must be 1..=240".into()));
        }
        Ok(())
    }

    pub fn double_esc_window(&self) -> Duration {
        Duration::from_millis(self.safety.double_esc_ms)
    }

    pub fn config_dir_for(config_path: &Path) -> PathBuf {
        config_path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn resolved_memory_db(&self, config_path: &Path) -> PathBuf {
        match &self.memory.db_path {
            Some(p) if Path::new(p).is_absolute() => PathBuf::from(p),
            Some(p) => Self::config_dir_for(config_path).join(p),
            None => user_data_dir().join("cerebro.db"),
        }
    }

    pub fn resolved_workspace(&self, config_path: &Path) -> PathBuf {
        match &self.general.workspace_dir {
            Some(p) if Path::new(p).is_absolute() => PathBuf::from(p),
            Some(p) => Self::config_dir_for(config_path).join(p),
            None => dirs_home().join("Kratos"),
        }
    }
}

pub fn dirs_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn user_data_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(dirs_home).join("Kratos")
    } else if cfg!(target_os = "macos") {
        dirs_home().join("Library/Application Support/Kratos")
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| dirs_home().join(".local/share")).join("kratos")
    }
}

pub fn default_config_path() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(dirs_home).join("Kratos/kratos.toml")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| dirs_home().join(".config")).join("kratos/kratos.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate_and_never_contain_key_values() {
        let cfg = KratosConfig::default();
        cfg.validate().unwrap();
        let text = toml::to_string(&cfg).unwrap();
        assert!(!text.contains("api_key ="));
        assert!(text.contains("api_key_env"));
    }

    #[test]
    fn rejects_unknown_provider_and_bad_fps() {
        let mut cfg = KratosConfig::default();
        cfg.brain.provider = "made-up".into();
        assert!(cfg.validate().is_err());
        let mut cfg = KratosConfig::default();
        cfg.general.max_fps = 999;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let cfg = KratosConfig::from_toml("[general]\nassistant_name = \"KRATOS\"\n[brain]\nprovider = \"ollama\"\n").unwrap();
        assert_eq!(cfg.general.assistant_name, "KRATOS");
        assert_eq!(cfg.brain.provider, "ollama");
        assert_eq!(cfg.safety.deadband_px, 24.0);
    }

    #[test]
    fn env_file_does_not_override_process_env() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("env");
        std::fs::write(&file, "A=from-file\nB='quoted'\n# comment\n").unwrap();
        let mut s = Secrets::default();
        s.insert_for_test("A", "from-process");
        let s = s.with_env_file(&file);
        assert_eq!(s.get("A"), Some("from-process"));
        assert_eq!(s.get("B"), Some("quoted"));
    }
}
