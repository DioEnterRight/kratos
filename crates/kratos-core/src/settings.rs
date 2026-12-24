//! The in-app settings model shared by the HUD's SETTINGS panel and the
//! runtime that applies it.
//!
//! * [`SettingsSnapshot`] — what the panel shows: which keys are set (never
//!   their values), the voice and brain choices and the orb colour.
//! * [`SettingsUpdate`] — what the panel sends back. Key values travel as
//!   [`SecretValue`], whose `Debug` is redacted, so a logged command can never
//!   leak a key. Keys go to the DPAPI vault; everything else is written to
//!   `kratos.toml` by [`apply_to_toml`], which keeps the file's comments and
//!   layout (it edits the document in place).
//! * Validation and masking helpers, all pure and unit-tested.

use crate::config::{clean_instructions, parse_hex_color, KratosConfig, MAX_INSTRUCTIONS_CHARS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Gemini Live prebuilt voices offered by the panel (the API accepts others too).
pub const GEMINI_VOICES: [&str; 8] = ["Charon", "Puck", "Kore", "Fenrir", "Aoede", "Leda", "Orus", "Zephyr"];
/// Voice modes accepted by `[voice].voice_mode`.
pub const VOICE_MODES: [&str; 3] = ["push_to_talk", "continuous", "wake_word"];
/// Orb colour swatches offered by the panel (#RRGGBB, the orb panel's presets).
pub const ORB_SWATCHES: [&str; 6] = ["#00E5FF", "#FF3B1F", "#34FF7A", "#FFC23D", "#A66BFF", "#F4F8FF"];
/// Longest key value accepted, in characters.
pub const MAX_KEY_LEN: usize = 512;
/// Most bullets shown for a masked value (the length follows as a number).
pub const MASK_BULLETS: usize = 18;

/// One credential the panel can set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySlot {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

/// The credentials offered by the panel, in display order.
pub const KEY_SLOTS: [KeySlot; 8] = [
    KeySlot { id: "gemini", label: "GEMINI API KEY", hint: "free at aistudio.google.com/apikey · what you say then goes to Google" },
    KeySlot { id: "openai", label: "OPENAI API KEY", hint: "optional · OpenAI voice and brain" },
    KeySlot { id: "groq", label: "GROQ API KEY", hint: "optional · fast backup answers · console.groq.com" },
    KeySlot { id: "cerebras", label: "CEREBRAS API KEY", hint: "optional · fast backup answers · cloud.cerebras.ai" },
    KeySlot { id: "openrouter", label: "OPENROUTER API KEY", hint: "optional · free backup models · openrouter.ai" },
    KeySlot { id: "qwen", label: "MODEL STUDIO KEY", hint: "optional · Qwen backup voice · modelstudio.console.alibabacloud.com" },
    KeySlot { id: "brave", label: "BRAVE SEARCH KEY", hint: "optional · web search · brave.com/search/api" },
    KeySlot { id: "home_assistant", label: "HOME ASSISTANT TOKEN", hint: "optional · long-lived token from your HA profile" },
];

/// Every credential the Settings panel manages: `(id, label)`, display order.
pub const ACCOUNT_SLOTS: [(&str, &str); 13] = [
    ("gemini", "Gemini key"),
    ("openai", "OpenAI key"),
    ("groq", "Groq key"),
    ("cerebras", "Cerebras key"),
    ("openrouter", "OpenRouter key"),
    ("qwen", "Model Studio key"),
    ("brave", "Brave Search key"),
    ("home_assistant", "Home Assistant token"),
    ("google_id", "Google client ID"),
    ("google_secret", "Google client secret"),
    ("github", "GitHub token"),
    ("spotify", "Spotify client ID"),
    ("telegram", "Telegram bot token"),
];

/// The vault / environment name behind an [`ACCOUNT_SLOTS`] id.
pub fn account_env(cfg: &KratosConfig, id: &str) -> Option<String> {
    use crate::connectors as c;
    let name = match id {
        "google_id" => c::GOOGLE_CLIENT_ID,
        "google_secret" => c::GOOGLE_CLIENT_SECRET,
        "github" => c::GITHUB_TOKEN,
        "spotify" => c::SPOTIFY_CLIENT_ID,
        "telegram" => cfg.alerts.telegram_bot_token_env.trim(),
        _ => return key_env(cfg, id),
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// The vault / environment name behind a key slot, taken from the config
/// (`[voice].gemini_key_env`, `[voice].tts_api_key_env`, `[browser].search_api_key_env`, `[iot].token_env`).
pub fn key_env(cfg: &KratosConfig, id: &str) -> Option<String> {
    let name = match id {
        "gemini" => &cfg.voice.gemini_key_env,
        "openai" => &cfg.voice.tts_api_key_env,
        "brave" => &cfg.browser.search_api_key_env,
        "home_assistant" => &cfg.iot.token_env,
        "groq" => return Some(crate::config::GROQ_KEY.into()),
        "cerebras" => return Some(crate::config::CEREBRAS_KEY.into()),
        "openrouter" => return Some(crate::config::OPENROUTER_KEY.into()),
        "qwen" => return Some(crate::config::DASHSCOPE_KEY.into()),
        _ => return None,
    };
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// A credential value on its way to the vault. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretValue(String);

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn chars(&self) -> usize {
        self.0.chars().count()
    }
}

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretValue(<{} chars>)", self.chars())
    }
}

/// Whether one key is set (the value itself never leaves the vault).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStatus {
    pub id: String,
    pub label: String,
    /// Environment / vault name, e.g. `GEMINI_API_KEY`.
    pub env: String,
    pub hint: String,
    pub set: bool,
}

/// One self-learn lesson as the LEARNED sheet shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LearningView {
    pub id: i64,
    /// The app or person.
    pub subject: String,
    pub lesson: String,
    /// `ui` | `model` | `user`.
    pub source: String,
    pub uses: u32,
    pub updated_at: i64,
}

/// What the LEARNED sheet asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LearnRequest {
    /// Replace one lesson's text.
    Edit {
        id: i64,
        lesson: String,
    },
    Delete(i64),
    /// Forget every lesson.
    Clear,
}

/// Everything the SETTINGS panel shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    pub keys: Vec<KeyStatus>,
    /// `push_to_talk` | `continuous`.
    pub voice_mode: String,
    pub speak_replies: bool,
    pub gemini_voice: String,
    /// "ollama · llama3.2 → gemini · gemini-flash-latest → offline"
    pub brain_chain: String,
    pub ollama_url: String,
    /// `[brain].local_model`.
    #[serde(default)]
    pub local_model: bool,
    /// `#RRGGBB`.
    pub orb_color: String,
    /// The voice route the engine runs now (`gemini_live · Charon`, `windows_speech`, …).
    pub voice_route: String,
    pub config_path: String,
    /// `[persona].style`: caveman | brief | normal.
    pub style: String,
    /// `[voice].onecore_voice` (empty = automatic).
    pub tts_voice: String,
    pub tts_rate: f32,
    pub tts_pitch: f32,
    /// Installed Windows OneCore voices (display names), best first.
    pub voices: Vec<String>,
    /// `[voice].ptt_hotkey`.
    pub ptt_hotkey: String,
    /// `[hud].agent_cursor`: the ghost cursor that leads KRATOS's input.
    #[serde(default)]
    pub agent_cursor: bool,
    /// `[hud].auto_draw`: KRATOS draws on screen by itself (rings before clicks).
    #[serde(default = "default_true")]
    pub auto_draw: bool,
    /// Full access: KRATOS runs as administrator (the elevated launcher task is registered).
    #[serde(default)]
    pub full_access: bool,
    /// `[voice].voice_lock`.
    pub voice_lock: bool,
    /// `[voice].voice_lock_sensitivity`.
    pub voice_lock_sensitivity: String,
    /// `[voice].voice_lock_ptt`.
    pub voice_lock_ptt: bool,
    /// An enrolled voiceprint exists (`%APPDATA%\Kratos\voiceprint.bin`).
    pub voiceprint: bool,
    /// The WAKE · STARTUP sheet (wake word, speech-to-text, Start with Windows, briefing).
    #[serde(default)]
    pub wake: crate::wakeprefs::WakePrefs,
    /// `[voice].patience_ms`: the pause that ends a spoken sentence.
    #[serde(default = "default_patience")]
    pub patience_ms: u32,
    /// The owner instructions in force (`[persona].instructions`, merged with the
    /// legacy `[brain].persona_notes`); not a secret.
    #[serde(default)]
    pub instructions: String,
    /// Self-learn lessons in the current memory store, newest first (empty when memory is off).
    #[serde(default)]
    pub learnings: Vec<LearningView>,
    /// `[hud].effects` and the per-effect `[hud].effect_*` switches.
    #[serde(default)]
    pub effects: crate::moments::MomentToggles,
    /// Every [`SETTINGS`] key's current value.
    #[serde(default)]
    pub values: BTreeMap<String, SettingValue>,
    /// Every credential the panel manages, stored or not (never the value).
    #[serde(default)]
    pub accounts: Vec<KeyStatus>,
    /// How to talk to KRATOS right now ([`crate::firsthour::talk_hint`]), filled in by the runtime.
    #[serde(default)]
    pub talk_hint: String,
    /// Microphones and speakers Windows offers, by name.
    #[serde(default)]
    pub input_devices: Vec<String>,
    #[serde(default)]
    pub output_devices: Vec<String>,
    /// The last "Run checks" result.
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// A folder or Windows page the About and Voice sections can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    /// The folder holding kratos.toml.
    Settings,
    Logs,
    SoundSettings,
    /// Where to get a key or an OAuth client, on the provider's own site.
    GeminiKeys,
    GoogleConsole,
    GithubTokens,
    SpotifyApps,
}

/// One line of the diagnostics report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// 0 fine, 1 needs a look, 2 broken.
    pub level: u8,
    pub label: String,
    pub detail: String,
}

fn default_true() -> bool {
    true
}

fn default_patience() -> u32 {
    crate::config::PATIENCE_DEFAULT_MS
}

impl SettingsSnapshot {
    /// Build from the configuration; `has_key(name)` says whether a credential
    /// name resolves (environment, `.env` or vault).
    pub fn from_config(
        cfg: &KratosConfig,
        has_key: impl Fn(&str) -> bool,
        brain_chain: &str,
        voice_route: &str,
        speak_replies: bool,
        config_path: &str,
    ) -> Self {
        let keys = KEY_SLOTS
            .iter()
            .filter_map(|slot| {
                let env = key_env(cfg, slot.id)?;
                Some(KeyStatus { id: slot.id.into(), label: slot.label.into(), set: has_key(&env), env, hint: slot.hint.into() })
            })
            .collect();
        Self {
            keys,
            voice_mode: cfg.voice.voice_mode.clone(),
            speak_replies,
            gemini_voice: cfg.voice.gemini_voice.clone(),
            brain_chain: brain_chain.to_string(),
            ollama_url: ollama_url(cfg),
            local_model: cfg.brain.local_model,
            orb_color: cfg.orb.color.clone(),
            voice_route: voice_route.to_string(),
            config_path: config_path.to_string(),
            style: cfg.persona.style.clone(),
            tts_voice: cfg.voice.onecore_voice.clone(),
            tts_rate: cfg.voice.tts_rate,
            tts_pitch: cfg.voice.tts_pitch,
            voices: Vec::new(),
            ptt_hotkey: cfg.voice.ptt_hotkey.clone(),
            agent_cursor: cfg.hud.agent_cursor,
            auto_draw: cfg.hud.auto_draw,
            full_access: false,
            voice_lock: cfg.voice.voice_lock,
            voice_lock_sensitivity: cfg.voice.voice_lock_sensitivity.clone(),
            voice_lock_ptt: cfg.voice.voice_lock_ptt,
            voiceprint: false,
            wake: crate::wakeprefs::WakePrefs::from_config(cfg),
            patience_ms: cfg.voice.patience_ms,
            instructions: cfg.owner_instructions(),
            learnings: Vec::new(),
            effects: crate::moments::MomentToggles::from_hud(&cfg.hud),
            values: setting_values(cfg),
            accounts: ACCOUNT_SLOTS
                .iter()
                .filter_map(|(id, label)| {
                    let env = account_env(cfg, id)?;
                    Some(KeyStatus { id: (*id).into(), label: (*label).into(), set: has_key(&env), env, hint: String::new() })
                })
                .collect(),
            input_devices: Vec::new(),
            output_devices: Vec::new(),
            diagnostics: Vec::new(),
            talk_hint: String::new(),
        }
    }

    pub fn key(&self, id: &str) -> Option<&KeyStatus> {
        self.keys.iter().find(|k| k.id == id)
    }
}

/// What the panel asks the runtime to apply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingsUpdate {
    /// `(vault name, value)` for every key field the user typed into.
    pub keys: Vec<(String, SecretValue)>,
    pub voice_mode: String,
    pub speak_replies: bool,
    pub gemini_voice: String,
    pub ollama_url: String,
    /// `[brain].local_model` (`None` = leave kratos.toml as it is).
    pub local_model: Option<bool>,
    pub orb_color: String,
    pub style: String,
    pub tts_voice: String,
    pub tts_rate: f32,
    pub tts_pitch: f32,
    pub ptt_hotkey: String,
    /// `[hud].agent_cursor`.
    pub agent_cursor: bool,
    /// `[hud].auto_draw` (`None` = leave kratos.toml as it is).
    pub auto_draw: Option<bool>,
    /// Voice lock switches (`None` = leave kratos.toml as it is; boxed to keep
    /// `HudCommand::SaveSettings` small).
    pub voice_lock: Option<Box<VoiceLockUpdate>>,
    /// `[voice].patience_ms` (`None` = leave kratos.toml as it is).
    pub patience_ms: Option<u32>,
    /// `[persona].instructions` (`None` = leave kratos.toml as it is). Writing it
    /// also drops the legacy `[brain].persona_notes`, whose text the sheet showed.
    pub instructions: Option<String>,
    /// Moment effect switches (`None` = leave kratos.toml as it is).
    pub effects: Option<crate::moments::MomentToggles>,
}

/// The SETTINGS panel's voice lock switches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceLockUpdate {
    pub enabled: bool,
    /// `strict` | `normal` | `relaxed`.
    pub sensitivity: String,
    pub push_to_talk: bool,
}

/// Brain keys that carry the local Ollama endpoint: `base_url` when the primary
/// provider is local (`auto` / `ollama`), `fallback_base_url` when the fallback is
/// Ollama. Falls back to `base_url` when neither is (the URL is then stored for later).
pub fn ollama_targets(cfg: &KratosConfig) -> Vec<&'static str> {
    let mut keys = Vec::new();
    if matches!(cfg.brain.provider.trim().to_ascii_lowercase().as_str(), "auto" | "ollama") {
        keys.push("base_url");
    }
    if cfg.brain.fallback_provider.trim().eq_ignore_ascii_case("ollama") {
        keys.push("fallback_base_url");
    }
    if keys.is_empty() {
        keys.push("base_url");
    }
    keys
}

/// The Ollama endpoint the panel shows.
pub fn ollama_url(cfg: &KratosConfig) -> String {
    match ollama_targets(cfg).first() {
        Some(&"fallback_base_url") => cfg.brain.fallback_base_url.clone(),
        _ => cfg.brain.base_url.clone(),
    }
}

/// A pasted or typed API key, normalized: surrounding whitespace and quotes are
/// dropped; inner whitespace, control characters and absurd lengths are refused.
pub fn validate_key(raw: &str) -> Result<String, String> {
    let value = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if value.is_empty() {
        return Err("empty".into());
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("keys contain no spaces".into());
    }
    if value.chars().count() > MAX_KEY_LEN {
        return Err(format!("longer than {MAX_KEY_LEN} characters"));
    }
    if value.chars().count() < 8 {
        return Err("too short for an API key".into());
    }
    Ok(value.to_string())
}

/// An `http(s)://host[:port][/path]` endpoint, trimmed and without a trailing slash.
pub fn validate_url(raw: &str) -> Result<String, String> {
    let url = raw.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| "must start with http:// or https://".to_string())?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let bare = if host.starts_with('[') {
        host.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        host.split(':').next().unwrap_or("")
    };
    if bare.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("needs a host, e.g. http://127.0.0.1:11434/v1".into());
    }
    if let Some(port) = host.rsplit_once(':').map(|(_, p)| p).filter(|_| !host.ends_with(']')) {
        if !host.starts_with('[') && port.parse::<u16>().is_err() {
            return Err(format!("bad port `{port}`"));
        }
    }
    Ok(url.to_string())
}

/// Check and normalize an update in place (keys trimmed, URL tidied, colour upper-cased).
pub fn validate_update(update: &mut SettingsUpdate) -> Result<(), String> {
    for (name, value) in update.keys.iter_mut() {
        if name.trim().is_empty() {
            return Err("a key has no vault name in kratos.toml".into());
        }
        let clean = validate_key(value.expose()).map_err(|e| format!("{name}: {e}"))?;
        *value = SecretValue::new(clean);
    }
    if !VOICE_MODES.contains(&update.voice_mode.as_str()) {
        return Err(format!("voice mode must be push_to_talk, continuous or wake_word, not `{}`", update.voice_mode));
    }
    let voice = update.gemini_voice.trim();
    if voice.is_empty() || !voice.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(format!("`{}` is not a Gemini voice name", update.gemini_voice));
    }
    update.gemini_voice = voice.to_string();
    update.ollama_url = validate_url(&update.ollama_url).map_err(|e| format!("Ollama URL {e}"))?;
    let hex = update.orb_color.trim();
    if parse_hex_color(hex).is_none() {
        return Err(format!("`{hex}` is not a #RRGGBB colour"));
    }
    update.orb_color = format!("#{}", hex.trim_start_matches('#').to_ascii_uppercase());
    if !crate::persona::STYLES.contains(&update.style.as_str()) {
        return Err(format!("reply style must be caveman, brief or normal, not `{}`", update.style));
    }
    update.tts_voice = update.tts_voice.trim().to_string();
    if update.tts_voice.chars().any(|c| c.is_control() || c == '"') {
        return Err("voice name has odd characters".into());
    }
    update.tts_rate = (update.tts_rate * 100.0).round() / 100.0;
    update.tts_pitch = (update.tts_pitch * 100.0).round() / 100.0;
    if !(0.5..=3.0).contains(&update.tts_rate) || !(0.0..=2.0).contains(&update.tts_pitch) {
        return Err("rate must be 0.5..3.0 and pitch 0.0..2.0".into());
    }
    update.ptt_hotkey = normalize_hotkey(&update.ptt_hotkey)?;
    if let Some(ms) = update.patience_ms {
        use crate::config::{PATIENCE_MAX_MS, PATIENCE_MIN_MS};
        if !(PATIENCE_MIN_MS..=PATIENCE_MAX_MS).contains(&ms) {
            return Err(format!("patience must be {PATIENCE_MIN_MS}..{PATIENCE_MAX_MS} ms, not {ms}"));
        }
    }
    if let Some(text) = update.instructions.as_mut() {
        *text = validate_instructions(text)?;
    }
    if let Some(lock) = update.voice_lock.as_mut() {
        lock.sensitivity = lock.sensitivity.trim().to_ascii_lowercase();
        if !crate::voicelock::SENSITIVITIES.contains(&lock.sensitivity.as_str()) {
            return Err(format!("voice lock sensitivity must be strict, normal or relaxed, not `{}`", lock.sensitivity));
        }
    }
    Ok(())
}

/// Owner instructions checked and normalized ([`crate::config::clean_instructions`]):
/// refused above [`MAX_INSTRUCTIONS_CHARS`] characters rather than cut silently.
pub fn validate_instructions(raw: &str) -> Result<String, String> {
    let chars = raw.trim().chars().count();
    if chars > MAX_INSTRUCTIONS_CHARS {
        return Err(format!("instructions are {chars} characters; the limit is {MAX_INSTRUCTIONS_CHARS}"));
    }
    Ok(clean_instructions(raw))
}

/// Modifier names accepted in a hotkey.
const MODIFIERS: [&str; 4] = ["Ctrl", "Alt", "Shift", "Win"];

/// `ctrl + space` → `Ctrl+Space`: modifiers in a fixed order, one non-modifier key,
/// at least one modifier (a bare key would swallow normal typing).
pub fn normalize_hotkey(raw: &str) -> Result<String, String> {
    let mut mods = [false; 4];
    let mut key: Option<String> = None;
    for part in raw.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        let lower = part.to_ascii_lowercase();
        let m = match lower.as_str() {
            "ctrl" | "control" => Some(0),
            "alt" => Some(1),
            "shift" => Some(2),
            "win" | "super" | "meta" => Some(3),
            _ => None,
        };
        match m {
            Some(i) => mods[i] = true,
            None if key.is_none() => {
                let mut chars = lower.chars();
                let name = match chars.next() {
                    Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                    None => return Err("empty key".into()),
                };
                key = Some(name);
            }
            None => return Err(format!("`{raw}` has two keys; use modifiers + one key")),
        }
    }
    let key = key.ok_or_else(|| format!("`{raw}` needs a key besides the modifiers"))?;
    if !mods.iter().any(|m| *m) {
        return Err(format!("`{raw}` needs Ctrl, Alt, Shift or Win"));
    }
    let mut parts: Vec<String> = MODIFIERS.iter().zip(mods).filter(|(_, on)| *on).map(|(m, _)| m.to_string()).collect();
    parts.push(key);
    Ok(parts.join("+"))
}

/// Bullets standing in for a typed key: `•••••••• 39` (never any of its characters).
pub fn mask(chars: usize) -> String {
    if chars == 0 {
        return String::new();
    }
    let bullets = "•".repeat(chars.min(MASK_BULLETS));
    if chars > MASK_BULLETS {
        format!("{bullets} {chars}")
    } else {
        bullets
    }
}

/// Write the non-secret part of `update` into a kratos.toml document. `existing`
/// is the current file (`None` = no file yet): comments, ordering and every other
/// key are kept. The result is checked to parse as a valid configuration.
pub fn apply_to_toml(existing: Option<&str>, update: &SettingsUpdate) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let current = match existing {
        Some(text) => KratosConfig::from_toml(text).map_err(|e| e.to_string())?,
        None => KratosConfig::default(),
    };
    if existing.is_none() {
        doc.decor_mut().set_prefix(
            "# KRATOS configuration. Written by the HUD settings panel; every key left out keeps its default\n\
             # (see kratos.example.toml). API keys are never stored here: they live in the DPAPI vault.\n\n",
        );
    }
    let mut set = |section: &str, key: &str, item: toml_edit::Item| -> Result<(), String> {
        let table = doc.entry(section).or_insert(toml_edit::table());
        let table = table.as_table_like_mut().ok_or_else(|| format!("[{section}] in kratos.toml is not a table"))?;
        let mut item = item;
        // keep the owner's trailing comment on a key we rewrite in place
        if let (Some(old), Some(new)) = (table.get(key).and_then(|o| o.as_value()), item.as_value_mut()) {
            *new.decor_mut() = old.decor().clone();
        }
        table.insert(key, item);
        Ok(())
    };
    set("voice", "voice_mode", value(update.voice_mode.as_str()))?;
    set("voice", "gemini_voice", value(update.gemini_voice.as_str()))?;
    set("voice", "speak_replies", value(update.speak_replies))?;
    for key in ollama_targets(&current) {
        set("brain", key, value(update.ollama_url.as_str()))?;
    }
    if let Some(on) = update.local_model {
        set("brain", "local_model", value(on))?;
    }
    set("orb", "color", value(update.orb_color.as_str()))?;
    set("persona", "style", value(update.style.as_str()))?;
    set("voice", "onecore_voice", value(update.tts_voice.as_str()))?;
    set("voice", "tts_rate", value(f64::from(update.tts_rate)))?;
    set("voice", "tts_pitch", value(f64::from(update.tts_pitch)))?;
    set("voice", "ptt_hotkey", value(update.ptt_hotkey.as_str()))?;
    set("hud", "agent_cursor", value(update.agent_cursor))?;
    if let Some(on) = update.auto_draw {
        set("hud", "auto_draw", value(on))?;
    }
    if let Some(ms) = update.patience_ms {
        set("voice", "patience_ms", value(i64::from(ms)))?;
    }
    if let Some(fx) = &update.effects {
        for (key, on) in fx.toml_pairs() {
            set("hud", key, value(on))?;
        }
    }
    if let Some(lock) = &update.voice_lock {
        set("voice", "voice_lock", value(lock.enabled))?;
        set("voice", "voice_lock_sensitivity", value(lock.sensitivity.as_str()))?;
        set("voice", "voice_lock_ptt", value(lock.push_to_talk))?;
    }
    if let Some(text) = &update.instructions {
        write_instructions(&mut doc, text)?;
    }
    let text = doc.to_string();
    KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

/// `[persona].instructions = text`, and the legacy `[brain].persona_notes` removed
/// (its text was merged into what the owner just saw and saved).
fn write_instructions(doc: &mut toml_edit::DocumentMut, text: &str) -> Result<(), String> {
    use toml_edit::value;
    let persona = doc.entry("persona").or_insert(toml_edit::table());
    let persona = persona.as_table_like_mut().ok_or_else(|| "[persona] in kratos.toml is not a table".to_string())?;
    persona.insert("instructions", value(text));
    if let Some(brain) = doc.get_mut("brain").and_then(|b| b.as_table_like_mut()) {
        brain.remove("persona_notes");
    }
    Ok(())
}

/// Save only the owner instructions (the INSTRUCTIONS sheet): `text` is
/// validated and written to `[persona].instructions`, everything else kept.
pub fn set_instructions_in_toml(existing: Option<&str>, text: &str) -> Result<String, String> {
    use toml_edit::DocumentMut;
    let clean = validate_instructions(text)?;
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    write_instructions(&mut doc, &clean)?;
    let out = doc.to_string();
    KratosConfig::from_toml(&out).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(out)
}

/// Switch `[safety].confirm_destructive` in a kratos.toml document, keeping everything else.
pub fn set_confirm_destructive_in_toml(existing: Option<&str>, on: bool) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let table = doc.entry("safety").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or_else(|| "[safety] in kratos.toml is not a table".to_string())?;
    table.insert("confirm_destructive", value(on));
    let text = doc.to_string();
    KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

/// Change the `[phone]` switches in a kratos.toml document, keeping everything else.
pub fn set_phone_in_toml(
    existing: Option<&str>,
    enabled: Option<bool>,
    allow_screen: Option<bool>,
    allow_clipboard: Option<bool>,
) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let table = doc.entry("phone").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or_else(|| "[phone] in kratos.toml is not a table".to_string())?;
    for (key, on) in [("enabled", enabled), ("allow_screen", allow_screen), ("allow_clipboard", allow_clipboard)] {
        if let Some(on) = on {
            table.insert(key, value(on));
        }
    }
    let text = doc.to_string();
    KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

// ---------------------------------------------------------------------------------------------
// The key table: every `kratos.toml` value the Settings panel edits.
// ---------------------------------------------------------------------------------------------

/// One setting's value on its way between the panel and `kratos.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<String>),
}

impl SettingValue {
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// How a value is checked before it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingKind {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    Float {
        min: f64,
        max: f64,
    },
    Choice(&'static [&'static str]),
    /// Free text of at most `max` characters; empty is allowed.
    Text {
        max: usize,
    },
    /// A name that must not be empty.
    Name {
        max: usize,
    },
    /// An `http(s)://` address; `optional` also allows empty.
    Url {
        optional: bool,
    },
    Hotkey,
    Colour,
    WakePhrase,
    /// `HH:MM-HH:MM`, or empty for none.
    Hours,
    /// Numeric chat ids.
    Ids,
    Instructions,
    /// An audio device name; empty = the system default (the key is removed).
    Device,
    /// Minutes: 0 (off) or 5 and up.
    Heartbeat,
}

/// When a saved value takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// At once.
    Live,
    /// The next time KRATOS starts (it only matters at start).
    NextStart,
    /// Read once at launch: KRATOS must be restarted.
    Restart,
}

/// One editable key. `key` is the `section.name` path in `kratos.toml`.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    pub key: &'static str,
    pub kind: SettingKind,
    pub apply: Apply,
}

/// The local Ollama address: written to `[brain].base_url` and / or
/// `fallback_base_url`, wherever Ollama is used ([`ollama_targets`]).
pub const OLLAMA_URL_KEY: &str = "brain.ollama_url";
/// The owner instructions (also drops the legacy `[brain].persona_notes`).
pub const INSTRUCTIONS_KEY: &str = "persona.instructions";

const fn live(key: &'static str, kind: SettingKind) -> Setting {
    Setting { key, kind, apply: Apply::Live }
}

const fn next_start(key: &'static str, kind: SettingKind) -> Setting {
    Setting { key, kind, apply: Apply::NextStart }
}

const fn restart(key: &'static str, kind: SettingKind) -> Setting {
    Setting { key, kind, apply: Apply::Restart }
}

const SENS: &[&str] = &["strict", "normal", "relaxed"];
const ON: SettingKind = SettingKind::Bool;

/// Everything the panel can write. The safety brakes (`[safety].deadband_px`,
/// `double_esc_ms`, `pause_on_physical_input`) are deliberately not here: they
/// are shown, never loosened.
pub const SETTINGS: &[Setting] = &[
    // General
    live("general.startup", ON),
    next_start("general.startup_briefing", ON),
    restart("general.hotkey", SettingKind::Hotkey),
    live("general.honorific", SettingKind::Text { max: 40 }),
    live("general.user_name", SettingKind::Text { max: 40 }),
    next_start("general.greet_on_start", ON),
    next_start("general.speak_on_start", ON),
    restart("weather.place", SettingKind::Text { max: 80 }),
    live("general.briefing_projects", ON),
    live("general.update_check", ON),
    live("hud.pace", SettingKind::Choice(&crate::config::PACES)),
    live("sense.sounds", ON),
    live("sense.sound_volume", SettingKind::Float { min: 0.0, max: 1.0 }),
    live("sense.etas", ON),
    live("sense.habit_offers", ON),
    // Voice
    live("voice.enabled", ON),
    live("voice.voice_mode", SettingKind::Choice(&VOICE_MODES)),
    live("voice.input_device", SettingKind::Device),
    live("voice.output_device", SettingKind::Device),
    live("voice.ptt_hotkey", SettingKind::Hotkey),
    live("voice.gemini_voice", SettingKind::Name { max: 40 }),
    live("voice.onecore_voice", SettingKind::Text { max: 120 }),
    live("voice.speak_replies", ON),
    live("voice.stt_provider", SettingKind::Choice(&crate::wakeprefs::STT_ROUTES)),
    live("voice.whisper_url", SettingKind::Url { optional: true }),
    live("voice.gemini_model", SettingKind::Choice(&crate::config::LIVE_MODELS)),
    live("voice.qwen_workspace", SettingKind::Text { max: 63 }),
    live("general.wake_word", SettingKind::WakePhrase),
    live("voice.wake_sensitivity", SettingKind::Choice(SENS)),
    live("voice.voice_lock", ON),
    live("voice.voice_lock_sensitivity", SettingKind::Choice(SENS)),
    live("voice.voice_lock_ptt", ON),
    live("voice.patience_ms", SettingKind::Int { min: 600, max: 2000 }),
    live("voice.tts_rate", SettingKind::Float { min: 0.5, max: 3.0 }),
    live("voice.tts_pitch", SettingKind::Float { min: 0.0, max: 2.0 }),
    live("voice.barge_in", ON),
    live("voice.tts_provider", SettingKind::Choice(&["auto", "gemini_live", "windows_sapi", "openai_tts"])),
    live("voice.jarvis_fx", ON),
    live("voice.fx_amount", SettingKind::Float { min: 0.0, max: 1.0 }),
    // Brain
    live("persona.style", SettingKind::Choice(&crate::persona::STYLES)),
    live("brain.local_model", ON),
    live("brain.local_model_name", SettingKind::Name { max: 120 }),
    live(OLLAMA_URL_KEY, SettingKind::Url { optional: false }),
    live(INSTRUCTIONS_KEY, SettingKind::Instructions),
    live(
        "brain.provider",
        SettingKind::Choice(&[
            "auto",
            "gemini",
            "gemini_live",
            "openai",
            "deepseek",
            "openrouter",
            "groq",
            "cerebras",
            "qwen",
            "ollama",
            "lmstudio",
            "offline",
        ]),
    ),
    // Accounts and keys (the secrets themselves go to the vault, never here)
    restart("iot.home_assistant_url", SettingKind::Url { optional: true }),
    restart("iot.enabled", ON),
    restart("alerts.allowed_telegram_users", SettingKind::Ids),
    restart("alerts.relay_enabled", ON),
    // Memory
    live("memory.mode", SettingKind::Choice(&crate::memview::MEMORY_MODES)),
    live("memory.auto_capture", ON),
    // Routines and alerts
    live("proactive.enabled", ON),
    live("proactive.speak", ON),
    live("proactive.quiet_hours", SettingKind::Hours),
    live("proactive.heartbeat_minutes", SettingKind::Heartbeat),
    live("proactive.max_alerts_per_10min", SettingKind::Int { min: 1, max: 60 }),
    live("proactive.battery_low", SettingKind::Int { min: 5, max: 90 }),
    live("proactive.battery_critical", SettingKind::Int { min: 1, max: 50 }),
    live("proactive.disk_free_percent", SettingKind::Int { min: 1, max: 50 }),
    live("proactive.cpu_temp_c", SettingKind::Float { min: 50.0, max: 110.0 }),
    live("proactive.gpu_temp_c", SettingKind::Float { min: 50.0, max: 110.0 }),
    live("proactive.headset_battery", SettingKind::Int { min: 5, max: 90 }),
    live("proactive.meeting_lead_minutes", SettingKind::Int { min: 1, max: 120 }),
    live("proactive.process_min_secs", SettingKind::Int { min: 10, max: 3600 }),
    live("proactive.alert_battery", ON),
    live("proactive.alert_disk", ON),
    live("proactive.alert_thermal", ON),
    live("proactive.alert_network", ON),
    live("proactive.alert_headset", ON),
    live("proactive.alert_meeting", ON),
    live("proactive.alert_process", ON),
    live("proactive.alert_heartbeat", ON),
    live("proactive.alert_routine", ON),
    live("sense.natural_pause", ON),
    live("sense.away_card", ON),
    // Phone
    live("phone.port", SettingKind::Int { min: 1, max: 65535 }),
    // Privacy and safety
    live("safety.confirm_destructive", ON),
    live("eyes.enabled", ON),
    live("sense.clipboard_guard", ON),
    live("general.activity_log", ON),
    restart("chronos.enabled", ON),
    next_start("hud.lock_on_start", ON),
    restart("hud.relock_after_secs", SettingKind::Int { min: 0, max: 86_400 }),
    restart("safety.confirm_ttl_secs", SettingKind::Int { min: 10, max: 120 }),
    restart("safety.excluded_from_capture", ON),
    restart("gesture.enabled", ON),
    restart("sentry.enabled", ON),
    restart("prometheus.enabled", ON),
    // Appearance
    live("orb.color", SettingKind::Colour),
    live("hud.density", SettingKind::Choice(&crate::config::DENSITIES)),
    live("hud.agent_cursor", ON),
    live("hud.auto_draw", ON),
    live("hud.reduce_motion", ON),
    live("hud.wake_animation", ON),
    live("hud.effects", ON),
    live("hud.effect_listening", ON),
    live("hud.effect_thinking", ON),
    live("hud.effect_executing", ON),
    live("hud.effect_done", ON),
    live("hud.effect_error", ON),
    live("hud.effect_approval", ON),
    live("hud.effect_drawing", ON),
    live("hud.effect_halt", ON),
    live("hud.effect_autopilot", ON),
    live("hud.effect_watching", ON),
    restart("orb.enabled", ON),
    restart("orb.show", SettingKind::Choice(&["auto", "always", "never"])),
    restart("orb.size", SettingKind::Int { min: 64, max: 512 }),
    restart("orb.corner", SettingKind::Choice(&["bottom-right", "bottom-left", "top-right", "top-left"])),
    restart("orb.system_cursor", ON),
    restart("hud.auto_draw_secs", SettingKind::Float { min: 2.0, max: 30.0 }),
    restart("hud.always_on_top", ON),
    restart("hud.parallax", ON),
];

pub fn setting(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// The value of one table key in `cfg`.
pub fn read_setting(cfg: &KratosConfig, key: &str) -> Option<SettingValue> {
    let json = serde_json::to_value(cfg).ok()?;
    read_from(&json, cfg, setting(key)?)
}

/// Every table key's value: what the panel shows.
pub fn setting_values(cfg: &KratosConfig) -> BTreeMap<String, SettingValue> {
    let Ok(json) = serde_json::to_value(cfg) else { return BTreeMap::new() };
    SETTINGS.iter().filter_map(|s| Some((s.key.to_string(), read_from(&json, cfg, s)?))).collect()
}

fn read_from(json: &serde_json::Value, cfg: &KratosConfig, s: &Setting) -> Option<SettingValue> {
    match s.key {
        OLLAMA_URL_KEY => return Some(SettingValue::Text(ollama_url(cfg))),
        INSTRUCTIONS_KEY => return Some(SettingValue::Text(cfg.owner_instructions())),
        _ => {}
    }
    let (section, name) = s.key.split_once('.')?;
    let v = json.get(section)?.get(name)?;
    Some(match s.kind {
        SettingKind::Bool => SettingValue::Bool(v.as_bool()?),
        SettingKind::Int { .. } | SettingKind::Heartbeat => SettingValue::Int(v.as_i64()?),
        // f32 fields come back with binary noise (1.0499999523…)
        SettingKind::Float { .. } => SettingValue::Float((v.as_f64()? * 10_000.0).round() / 10_000.0),
        SettingKind::Ids => SettingValue::List(v.as_array()?.iter().filter_map(|i| i.as_str().map(str::to_string)).collect()),
        SettingKind::Device => SettingValue::Text(v.as_str().unwrap_or_default().to_string()),
        _ => SettingValue::Text(v.as_str()?.to_string()),
    })
}

/// Check and normalize a value for `key`. The error is a sentence for the row.
pub fn check_setting(key: &str, value: &SettingValue) -> Result<SettingValue, String> {
    use SettingValue as V;
    let s = setting(key).ok_or_else(|| format!("`{key}` is not a setting that can be changed here."))?;
    let wrong = || format!("`{key}` does not take that kind of value.");
    let text = || match value {
        V::Text(t) => Ok(t.trim().to_string()),
        _ => Err(wrong()),
    };
    let plain = |t: String, max: usize| {
        if t.chars().count() > max {
            Err(format!("Keep it under {max} characters."))
        } else if t.chars().any(char::is_control) {
            Err("That has characters that cannot be saved.".to_string())
        } else {
            Ok(V::Text(t))
        }
    };
    match s.kind {
        SettingKind::Bool => value.as_bool().map(V::Bool).ok_or_else(wrong),
        SettingKind::Int { min, max } => match value {
            V::Int(i) if (min..=max).contains(i) => Ok(V::Int(*i)),
            V::Int(_) => Err(format!("Pick a number from {min} to {max}.")),
            _ => Err(wrong()),
        },
        SettingKind::Heartbeat => match value {
            V::Int(i) if *i == 0 || (5..=1440).contains(i) => Ok(V::Int(*i)),
            V::Int(_) => Err("Pick Off, or 5 minutes and up.".into()),
            _ => Err(wrong()),
        },
        SettingKind::Float { min, max } => {
            let f = (value.as_f64().ok_or_else(wrong)? * 100.0).round() / 100.0;
            if (min..=max).contains(&f) {
                Ok(V::Float(f))
            } else {
                Err(format!("Pick a number from {min} to {max}."))
            }
        }
        SettingKind::Choice(options) => {
            let t = text()?;
            if options.contains(&t.as_str()) {
                Ok(V::Text(t))
            } else {
                Err(format!("Pick one of {}.", options.join(", ")))
            }
        }
        SettingKind::Text { max } => plain(text()?, max),
        SettingKind::Name { max } => {
            let t = text()?;
            if t.is_empty() {
                Err("This cannot be empty.".into())
            } else {
                plain(t, max)
            }
        }
        SettingKind::Device => plain(text()?, 256),
        SettingKind::Url { optional } => {
            let t = text()?;
            if optional && t.is_empty() {
                Ok(V::Text(t))
            } else if t.chars().count() > MAX_KEY_LEN {
                Err(format!("Keep it under {MAX_KEY_LEN} characters."))
            } else {
                validate_url(&t).map(V::Text).map_err(|_| "Start the address with http:// or https://.".to_string())
            }
        }
        SettingKind::Hotkey => {
            normalize_hotkey(&text()?).map(V::Text).map_err(|_| "Use Ctrl, Alt, Shift or Win with one other key.".to_string())
        }
        SettingKind::Colour => {
            let t = text()?;
            if parse_hex_color(&t).is_none() {
                return Err("Write the colour as #RRGGBB.".into());
            }
            Ok(V::Text(format!("#{}", t.trim_start_matches('#').to_ascii_uppercase())))
        }
        SettingKind::WakePhrase => {
            let t = text()?.split_whitespace().collect::<Vec<_>>().join(" ");
            if crate::wakeprefs::valid_phrase(&t) {
                Ok(V::Text(t))
            } else {
                Err("Use one to three words, 2 to 24 letters.".into())
            }
        }
        SettingKind::Hours => {
            let t = text()?.replace(' ', "");
            if t.is_empty() || t.eq_ignore_ascii_case("off") {
                return Ok(V::Text(String::new()));
            }
            let clock = |c: &str| {
                let (h, m) = c.split_once(':')?;
                let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
                (h < 24 && m < 60).then(|| format!("{h:02}:{m:02}"))
            };
            match t.split_once('-').and_then(|(a, b)| Some((clock(a)?, clock(b)?))) {
                Some((a, b)) => Ok(V::Text(format!("{a}-{b}"))),
                None => Err("Write it like 23:00-07:00, or leave it empty.".into()),
            }
        }
        SettingKind::Ids => match value {
            V::List(ids) => {
                let ids: Vec<String> = ids.iter().map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).collect();
                if ids.iter().all(|i| i.trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) && i.len() <= 20) {
                    Ok(V::List(ids))
                } else {
                    Err("Telegram user IDs are numbers, separated by commas.".into())
                }
            }
            _ => Err(wrong()),
        },
        SettingKind::Instructions => match value {
            V::Text(t) => validate_instructions(t).map(V::Text),
            _ => Err(wrong()),
        },
    }
}

/// Write one setting into a kratos.toml document (`None` = no file yet),
/// keeping comments, layout and every other key. The caller reads the file
/// right before this, so a change made elsewhere (by voice, by hand) survives.
pub fn write_setting(existing: Option<&str>, key: &str, value: &SettingValue) -> Result<String, String> {
    use toml_edit::{value as item, DocumentMut};
    let checked = check_setting(key, value)?;
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let current = match existing {
        Some(text) => KratosConfig::from_toml(text).map_err(|e| e.to_string())?,
        None => KratosConfig::default(),
    };
    if key == INSTRUCTIONS_KEY {
        write_instructions(&mut doc, checked.as_str().unwrap_or_default())?;
    } else {
        let targets: Vec<(&str, &str)> = if key == OLLAMA_URL_KEY {
            ollama_targets(&current).into_iter().map(|name| ("brain", name)).collect()
        } else {
            vec![key.split_once('.').ok_or_else(|| format!("bad key `{key}`"))?]
        };
        for (section, name) in targets {
            let table = doc.entry(section).or_insert(toml_edit::table());
            let table = table.as_table_like_mut().ok_or_else(|| format!("[{section}] in kratos.toml is not a table"))?;
            let new = match &checked {
                SettingValue::Text(t) if t.is_empty() && matches!(setting(key).map(|s| s.kind), Some(SettingKind::Device)) => {
                    table.remove(name);
                    continue;
                }
                SettingValue::Bool(b) => item(*b),
                SettingValue::Int(i) => item(*i),
                SettingValue::Float(f) => item(*f),
                SettingValue::Text(t) => item(t.as_str()),
                SettingValue::List(l) => item(l.iter().map(String::as_str).collect::<toml_edit::Array>()),
            };
            let mut new = new;
            // keep the owner's trailing comment on a key we rewrite in place
            if let (Some(old), Some(new)) = (table.get(name).and_then(|o| o.as_value()), new.as_value_mut()) {
                *new.decor_mut() = old.decor().clone();
            }
            table.insert(name, new);
        }
    }
    let text = doc.to_string();
    KratosConfig::from_toml(&text).map_err(|e| format!("The new value was not accepted: {e}"))?;
    Ok(text)
}

/// Everything the voice engine and the brain chain are built from. A save that
/// leaves this unchanged keeps the running voice session (no reconnect, no lost
/// conversation for flipping an unrelated switch).
pub fn engine_fingerprint(cfg: &KratosConfig) -> String {
    let mut voice = cfg.voice.clone();
    voice.speak_replies = false;
    let g = &cfg.general;
    let names = [&g.assistant_name, &g.wake_word, &g.honorific, &g.user_name, &g.language];
    serde_json::to_string(&(voice, &cfg.brain, &cfg.persona, names, &cfg.memory.mode, &cfg.connectors)).unwrap_or_default()
}

impl SettingsUpdate {
    /// An update that saves exactly what `snap` shows (no keys, voice lock and
    /// patience left as they are): the base for changing one setting.
    pub fn from_snapshot(snap: &SettingsSnapshot) -> Self {
        Self {
            keys: Vec::new(),
            voice_mode: snap.voice_mode.clone(),
            speak_replies: snap.speak_replies,
            gemini_voice: snap.gemini_voice.clone(),
            ollama_url: snap.ollama_url.clone(),
            local_model: None,
            orb_color: snap.orb_color.clone(),
            style: snap.style.clone(),
            tts_voice: snap.tts_voice.clone(),
            tts_rate: snap.tts_rate,
            tts_pitch: snap.tts_pitch,
            ptt_hotkey: snap.ptt_hotkey.clone(),
            agent_cursor: snap.agent_cursor,
            voice_lock: None,
            patience_ms: None,
            instructions: None,
            effects: None,
            auto_draw: None,
        }
    }
}

/// Switch `[voice].voice_lock` in a kratos.toml document (enrollment finished
/// or the voiceprint was reset), keeping everything else.
pub fn set_voice_lock_in_toml(existing: Option<&str>, enabled: bool) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let table = doc.entry("voice").or_insert(toml_edit::table());
    let table = table.as_table_like_mut().ok_or_else(|| "[voice] in kratos.toml is not a table".to_string())?;
    table.insert("voice_lock", value(enabled));
    let text = doc.to_string();
    KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_destructive_toggles_in_place_and_updates_round_trip_a_snapshot() {
        let text = "# mine\n[safety]\ndeadband_px = 30.0\n";
        let off = set_confirm_destructive_in_toml(Some(text), false).unwrap();
        assert!(off.contains("# mine") && off.contains("deadband_px = 30.0"));
        assert!(!KratosConfig::from_toml(&off).unwrap().safety.confirm_destructive);
        assert!(KratosConfig::from_toml(&set_confirm_destructive_in_toml(Some(&off), true).unwrap()).unwrap().safety.confirm_destructive);
        let cfg = KratosConfig::default();
        let snap = SettingsSnapshot::from_config(&cfg, |_| false, "offline", "off", true, "kratos.toml");
        let mut update = SettingsUpdate::from_snapshot(&snap);
        assert!(update.keys.is_empty() && update.voice_lock.is_none());
        validate_update(&mut update).expect("a snapshot saves back as is");
        assert_eq!(update.orb_color.to_ascii_uppercase(), cfg.orb.color.to_ascii_uppercase());
    }

    fn update() -> SettingsUpdate {
        SettingsUpdate {
            keys: vec![("GEMINI_API_KEY".into(), SecretValue::new("  \"AIzaSyA-test_key_0123456789\" "))],
            voice_mode: "continuous".into(),
            speak_replies: false,
            gemini_voice: " Puck ".into(),
            ollama_url: "http://127.0.0.1:11500/v1/".into(),
            local_model: Some(true),
            orb_color: "#34ff7a".into(),
            style: "brief".into(),
            tts_voice: " Guy ".into(),
            tts_rate: 1.054,
            tts_pitch: 0.9,
            ptt_hotkey: "space + ctrl".into(),
            agent_cursor: false,
            auto_draw: Some(false),
            voice_lock: Some(Box::new(VoiceLockUpdate { enabled: true, sensitivity: " Strict ".into(), push_to_talk: true })),
            patience_ms: Some(1200),
            instructions: None,
            effects: None,
        }
    }

    #[test]
    fn instructions_round_trip_migrate_and_cap() {
        let legacy = "[brain]\npersona_notes = \"Call me boss\"\n";
        let cfg = KratosConfig::from_toml(legacy).unwrap();
        assert_eq!(cfg.owner_instructions(), "Call me boss", "the legacy key is still read");
        assert_eq!(SettingsSnapshot::from_config(&cfg, |_| false, "", "", true, "").instructions, "Call me boss");
        let merged =
            KratosConfig::from_toml("[persona]\ninstructions = \"Be terse\"\n[brain]\npersona_notes = \"Call me boss\"\n").unwrap();
        assert_eq!(merged.owner_instructions(), "Be terse\nCall me boss");
        let same =
            KratosConfig::from_toml("[persona]\ninstructions = \"Call me boss\"\n[brain]\npersona_notes = \"Call me boss\"\n").unwrap();
        assert_eq!(same.owner_instructions(), "Call me boss", "no duplication when both say the same");
        // saving moves the text to [persona].instructions and drops the old key
        let out = set_instructions_in_toml(Some(legacy), "  Call me boss\r\nAnswer in Hindi \u{7}  ").unwrap();
        let cfg = KratosConfig::from_toml(&out).unwrap();
        assert_eq!(cfg.persona.instructions, "Call me boss\nAnswer in Hindi");
        assert!(cfg.brain.persona_notes.is_empty() && !out.contains("persona_notes"), "{out}");
        assert_eq!(cfg.owner_instructions(), "Call me boss\nAnswer in Hindi");
        // through the settings update path too
        let mut u = update();
        u.instructions = Some("Always greet me".into());
        validate_update(&mut u).unwrap();
        let out = apply_to_toml(Some(legacy), &u).unwrap();
        assert_eq!(KratosConfig::from_toml(&out).unwrap().owner_instructions(), "Always greet me");
        let mut keep = update();
        validate_update(&mut keep).unwrap();
        let kept = apply_to_toml(Some(&out), &keep).unwrap();
        assert_eq!(KratosConfig::from_toml(&kept).unwrap().persona.instructions, "Always greet me", "None leaves it alone");
        // 4000 characters fit, one more is refused
        let max = "x".repeat(MAX_INSTRUCTIONS_CHARS);
        assert_eq!(validate_instructions(&max).unwrap().chars().count(), MAX_INSTRUCTIONS_CHARS);
        assert!(validate_instructions(&format!("{max}y")).is_err());
        let mut long = update();
        long.instructions = Some("y".repeat(MAX_INSTRUCTIONS_CHARS + 1));
        assert!(validate_update(&mut long).is_err());
        // a hand-edited oversize value is cut at use, never refused at boot
        let huge = format!("[persona]\ninstructions = \"{}\"\n", "z".repeat(MAX_INSTRUCTIONS_CHARS + 50));
        assert_eq!(KratosConfig::from_toml(&huge).unwrap().owner_instructions().chars().count(), MAX_INSTRUCTIONS_CHARS);
        assert!(set_instructions_in_toml(Some("[voice\nbroken"), "x").is_err());
    }

    #[test]
    fn moment_effect_switches_round_trip_through_kratos_toml() {
        use crate::moments::{MomentKind, MomentToggles};
        let mut fx = MomentToggles::default();
        fx.set(MomentKind::Listening, false);
        fx.set(MomentKind::Error, false);
        let mut u = update();
        u.effects = Some(fx);
        validate_update(&mut u).unwrap();
        let text = apply_to_toml(Some("[hud]\nagent_cursor = true # mine\n"), &u).unwrap();
        assert!(text.contains("# mine"));
        let cfg = KratosConfig::from_toml(&text).unwrap();
        let snap = SettingsSnapshot::from_config(&cfg, |_| false, "", "", true, "");
        assert_eq!(snap.effects, fx);
        fx.enabled = false;
        u.effects = Some(fx);
        let off = apply_to_toml(Some(&text), &u).unwrap();
        let cfg = KratosConfig::from_toml(&off).unwrap();
        assert!(!cfg.hud.effects && !cfg.hud.effect_listening && cfg.hud.effect_done);
        // untouched when the panel sends nothing
        u.effects = None;
        let kept = apply_to_toml(Some(&off), &u).unwrap();
        assert!(!KratosConfig::from_toml(&kept).unwrap().hud.effects);
        // an old snapshot without the field reads as all on
        let json = serde_json::to_value(&snap).unwrap();
        let mut obj = json.as_object().unwrap().clone();
        obj.remove("effects");
        let back: SettingsSnapshot = serde_json::from_value(serde_json::Value::Object(obj)).unwrap();
        assert_eq!(back.effects, MomentToggles::default());
    }

    #[test]
    fn voice_lock_switches_round_trip_through_kratos_toml() {
        let mut u = update();
        validate_update(&mut u).unwrap();
        assert_eq!(u.voice_lock.as_ref().unwrap().sensitivity, "strict");
        let text = apply_to_toml(None, &u).unwrap();
        let cfg = KratosConfig::from_toml(&text).unwrap();
        assert!(cfg.voice.voice_lock && cfg.voice.voice_lock_ptt);
        assert_eq!(cfg.voice.voice_lock_sensitivity, "strict");
        let off = set_voice_lock_in_toml(Some(&text), false).unwrap();
        let cfg = KratosConfig::from_toml(&off).unwrap();
        assert!(!cfg.voice.voice_lock);
        assert_eq!(cfg.voice.voice_lock_sensitivity, "strict", "other keys are kept");
        let mut keep = update();
        keep.voice_lock = None;
        validate_update(&mut keep).unwrap();
        let cfg = KratosConfig::from_toml(&apply_to_toml(Some(&off), &keep).unwrap()).unwrap();
        assert_eq!(cfg.voice.voice_lock_sensitivity, "strict");
        let mut bad = update();
        bad.voice_lock = Some(Box::new(VoiceLockUpdate { enabled: true, sensitivity: "paranoid".into(), push_to_talk: false }));
        assert!(validate_update(&mut bad).is_err());
        let snap = SettingsSnapshot::from_config(&cfg, |_| false, "", "", true, "");
        assert!(!snap.voice_lock && !snap.voiceprint);
    }

    #[test]
    fn auto_draw_switch_round_trips_and_none_keeps_the_file() {
        let mut u = update();
        validate_update(&mut u).unwrap();
        let text = apply_to_toml(None, &u).unwrap();
        let cfg = KratosConfig::from_toml(&text).unwrap();
        assert!(!cfg.hud.auto_draw);
        assert!(!SettingsSnapshot::from_config(&cfg, |_| false, "", "", true, "").auto_draw);
        let mut keep = update();
        keep.auto_draw = None;
        validate_update(&mut keep).unwrap();
        let cfg = KratosConfig::from_toml(&apply_to_toml(Some(&text), &keep).unwrap()).unwrap();
        assert!(!cfg.hud.auto_draw, "None leaves the saved switch alone");
        let mut on = update();
        on.auto_draw = Some(true);
        validate_update(&mut on).unwrap();
        assert!(KratosConfig::from_toml(&apply_to_toml(Some(&text), &on).unwrap()).unwrap().hud.auto_draw);
        // an older snapshot without the field reads as on
        let mut v = serde_json::to_value(SettingsSnapshot::default()).unwrap();
        v.as_object_mut().unwrap().remove("auto_draw");
        assert!(serde_json::from_value::<SettingsSnapshot>(v).unwrap().auto_draw);
    }

    #[test]
    fn the_phone_link_is_off_by_default_and_toggles_in_place() {
        let fresh = KratosConfig::default().phone;
        assert!(!fresh.enabled && !fresh.allow_screen && !fresh.allow_clipboard);
        assert_eq!(fresh.port, 47815);
        let text = set_phone_in_toml(Some("# mine\n[phone]\nport = 9000\n"), Some(true), None, None).unwrap();
        let phone = KratosConfig::from_toml(&text).unwrap().phone;
        assert!(text.contains("# mine") && phone.enabled && !phone.allow_screen && phone.port == 9000, "{text}");
        let text = set_phone_in_toml(Some(&text), None, Some(true), Some(true)).unwrap();
        let phone = KratosConfig::from_toml(&text).unwrap().phone;
        assert!(phone.allow_screen && phone.allow_clipboard);
        assert!(set_phone_in_toml(Some("phone = 3"), Some(true), None, None).is_err());
        assert!(KratosConfig::from_toml("[phone]\nport = 0").is_err());
    }

    /// A valid value that differs from what `cfg` holds.
    fn sample(s: &Setting, cfg: &KratosConfig) -> SettingValue {
        use SettingValue as V;
        let now = read_setting(cfg, s.key).unwrap_or_else(|| panic!("{} is not in the configuration", s.key));
        match s.kind {
            SettingKind::Bool => V::Bool(!now.as_bool().unwrap()),
            SettingKind::Int { max, .. } => {
                let n = now.as_f64().unwrap() as i64;
                V::Int(if n < max { n + 1 } else { n - 1 })
            }
            SettingKind::Float { min, max } => V::Float(if now == V::Float(max) { min } else { max }),
            SettingKind::Choice(options) => V::text(*options.iter().find(|o| Some(**o) != now.as_str()).unwrap()),
            SettingKind::Text { .. } | SettingKind::Name { .. } => V::text("Contoso"),
            SettingKind::Device => V::text("Contoso Microphone (2)"),
            SettingKind::Url { .. } => V::text("http://contoso.test:1234"),
            SettingKind::Hotkey => V::text("Ctrl+Alt+K"),
            SettingKind::Colour => V::text("#123456"),
            SettingKind::WakePhrase => V::text("hey there"),
            SettingKind::Hours => V::text("01:30-05:45"),
            SettingKind::Ids => V::List(vec!["123".into(), "456".into()]),
            SettingKind::Instructions => V::text("Answer briefly"),
            SettingKind::Heartbeat => V::Int(45),
        }
    }

    #[test]
    fn every_setting_round_trips_through_kratos_toml() {
        let cfg = KratosConfig::default();
        let values = setting_values(&cfg);
        for s in SETTINGS {
            assert!(values.contains_key(s.key), "{} has no current value", s.key);
            let value = sample(s, &cfg);
            let text = write_setting(Some("# mine\n"), s.key, &value).unwrap_or_else(|e| panic!("{}: {e}", s.key));
            assert!(text.contains("# mine"), "{}", s.key);
            let back = KratosConfig::from_toml(&text).unwrap();
            assert_eq!(read_setting(&back, s.key), Some(value), "{} did not come back:\n{text}", s.key);
        }
    }

    #[test]
    fn a_save_never_loses_another_setting() {
        let start = "# my file\n[general]\nassistant_name = \"Contoso\" # keep me\n\n[voice]\ntts_rate = 1.2 # mine too\n";
        let cfg = KratosConfig::default();
        let mut text = start.to_string();
        for s in SETTINGS {
            text = write_setting(Some(&text), s.key, &sample(s, &cfg)).unwrap_or_else(|e| panic!("{}: {e}", s.key));
        }
        let back = KratosConfig::from_toml(&text).unwrap();
        for s in SETTINGS {
            assert_eq!(read_setting(&back, s.key), Some(sample(s, &cfg)), "{} was overwritten", s.key);
        }
        assert!(text.contains("# my file") && text.contains("# keep me") && text.contains("# mine too"), "{text}");
        assert_eq!(back.general.assistant_name, "Contoso");
    }

    #[test]
    fn a_change_made_by_voice_survives_the_next_panel_change() {
        // the panel was opened on this file
        let opened = write_setting(None, "orb.color", &SettingValue::text("#00E5FF")).unwrap();
        // then voice changed the Gemini voice and the orb colour
        let by_voice = write_setting(Some(&opened), "voice.gemini_voice", &SettingValue::text("Puck")).unwrap();
        let by_voice = write_setting(Some(&by_voice), "orb.color", &SettingValue::text("#34FF7A")).unwrap();
        // the panel writes one key on top of the file as it is now
        let after = write_setting(Some(&by_voice), "hud.agent_cursor", &SettingValue::Bool(false)).unwrap();
        let cfg = KratosConfig::from_toml(&after).unwrap();
        assert_eq!(cfg.voice.gemini_voice, "Puck");
        assert_eq!(cfg.orb.color, "#34FF7A");
        assert!(!cfg.hud.agent_cursor);
    }

    #[test]
    fn brakes_and_unknown_keys_are_refused_and_values_are_checked() {
        for key in ["safety.deadband_px", "safety.double_esc_ms", "safety.pause_on_physical_input", "brain.api_key_env", "x.y"] {
            assert!(write_setting(None, key, &SettingValue::Bool(false)).is_err(), "{key} must be refused");
        }
        let bad = [
            ("voice.voice_mode", SettingValue::text("telepathy")),
            ("voice.patience_ms", SettingValue::Int(100)),
            ("voice.tts_rate", SettingValue::Float(9.0)),
            ("proactive.heartbeat_minutes", SettingValue::Int(2)),
            ("proactive.quiet_hours", SettingValue::text("late")),
            ("iot.home_assistant_url", SettingValue::text("contoso")),
            ("alerts.allowed_telegram_users", SettingValue::List(vec!["bob".into()])),
            ("general.wake_word", SettingValue::text("x")),
            ("orb.color", SettingValue::text("green")),
            ("hud.agent_cursor", SettingValue::Int(1)),
        ];
        for (key, value) in bad {
            let e = check_setting(key, &value).expect_err(key);
            assert!(e.ends_with('.'), "{key}: {e}");
        }
        assert_eq!(check_setting("proactive.quiet_hours", &SettingValue::text("9:00 - 7:30")), Ok(SettingValue::text("09:00-07:30")));
        assert_eq!(check_setting("proactive.quiet_hours", &SettingValue::text("Off")), Ok(SettingValue::text("")));
    }

    #[test]
    fn clearing_a_device_removes_the_key() {
        let set = write_setting(None, "voice.input_device", &SettingValue::text("Contoso Mic")).unwrap();
        let back = write_setting(Some(&set), "voice.input_device", &SettingValue::text("")).unwrap();
        assert!(!back.contains("input_device"), "{back}");
        assert_eq!(KratosConfig::from_toml(&back).unwrap().voice.input_device, None);
    }

    #[test]
    fn only_voice_and_brain_changes_need_a_new_engine() {
        let base = KratosConfig::default();
        let print = engine_fingerprint(&base);
        for (key, value) in [("hud.agent_cursor", SettingValue::Bool(false)), ("voice.speak_replies", SettingValue::Bool(false))] {
            let text = write_setting(None, key, &value).unwrap();
            assert_eq!(engine_fingerprint(&KratosConfig::from_toml(&text).unwrap()), print, "{key}");
        }
        for key in ["voice.tts_rate", "persona.style", "general.wake_word", "brain.local_model"] {
            let value = sample(setting(key).unwrap(), &base);
            let text = write_setting(None, key, &value).unwrap();
            assert_ne!(engine_fingerprint(&KratosConfig::from_toml(&text).unwrap()), print, "{key}");
        }
    }

    #[test]
    fn secret_values_never_print() {
        let u = update();
        let shown = format!("{u:?}");
        assert!(!shown.contains("AIza"), "{shown}");
        assert!(shown.contains("chars"), "{shown}");
    }

    #[test]
    fn keys_are_normalized_and_checked() {
        assert_eq!(validate_key("  'sk-abcdef123456'\n").unwrap(), "sk-abcdef123456");
        assert!(validate_key("").is_err());
        assert!(validate_key("short").is_err());
        assert!(validate_key("has a space inside").is_err());
        assert!(validate_key(&"x".repeat(MAX_KEY_LEN + 1)).is_err());
    }

    #[test]
    fn urls_are_checked() {
        assert_eq!(validate_url(" http://127.0.0.1:11434/v1/ ").unwrap(), "http://127.0.0.1:11434/v1");
        assert_eq!(validate_url("https://ollama.lan").unwrap(), "https://ollama.lan");
        assert!(validate_url("127.0.0.1:11434").is_err());
        assert!(validate_url("http://").is_err());
        assert!(validate_url("http://host:port/v1").is_err());
        assert!(validate_url("http://[::1]:11434/v1").is_ok());
    }

    #[test]
    fn update_validation_normalizes_everything() {
        let mut u = update();
        validate_update(&mut u).unwrap();
        assert_eq!(u.keys[0].1.expose(), "AIzaSyA-test_key_0123456789");
        assert_eq!(u.gemini_voice, "Puck");
        assert_eq!(u.ollama_url, "http://127.0.0.1:11500/v1");
        assert_eq!(u.orb_color, "#34FF7A");
        let mut bad = update();
        bad.voice_mode = "telepathy".into();
        assert!(validate_update(&mut bad).is_err());
        let mut bad = update();
        bad.orb_color = "green".into();
        assert!(validate_update(&mut bad).is_err());
        let mut bad = update();
        bad.keys[0].1 = SecretValue::new("two words key");
        assert!(validate_update(&mut bad).is_err());
    }

    #[test]
    fn hotkeys_are_normalized() {
        assert_eq!(normalize_hotkey("space+ctrl").unwrap(), "Ctrl+Space");
        assert_eq!(normalize_hotkey("Shift + alt + k").unwrap(), "Alt+Shift+K");
        assert_eq!(normalize_hotkey("Win+F1").unwrap(), "Win+F1");
        assert!(normalize_hotkey("Space").is_err(), "a bare key would swallow typing");
        assert!(normalize_hotkey("Ctrl+").is_err());
        assert!(normalize_hotkey("Ctrl+A+B").is_err());
    }

    #[test]
    fn masking_shows_length_only() {
        assert_eq!(mask(0), "");
        assert_eq!(mask(4), "••••");
        assert_eq!(mask(39), format!("{} 39", "•".repeat(MASK_BULLETS)));
    }

    #[test]
    fn snapshot_reports_names_not_values() {
        let cfg = KratosConfig::default();
        let snap = SettingsSnapshot::from_config(&cfg, |n| n == "GEMINI_API_KEY", "offline", "windows_speech", true, "/k/kratos.toml");
        assert_eq!(snap.keys.len(), KEY_SLOTS.len());
        assert_eq!(snap.key("groq").unwrap().env, "GROQ_API_KEY");
        assert_eq!(snap.key("qwen").unwrap().env, "DASHSCOPE_API_KEY");
        assert!(snap.key("gemini").unwrap().set);
        assert_eq!(snap.key("gemini").unwrap().env, "GEMINI_API_KEY");
        assert!(!snap.key("brave").unwrap().set);
        assert_eq!(snap.key("brave").unwrap().env, "BRAVE_SEARCH_API_KEY");
        assert_eq!(snap.key("home_assistant").unwrap().env, "HOME_ASSISTANT_TOKEN");
        assert_eq!(snap.ollama_url, "http://127.0.0.1:11434/v1");
        assert_eq!(snap.voice_mode, "push_to_talk");
    }

    #[test]
    fn toml_writer_creates_a_clean_file() {
        let mut u = update();
        validate_update(&mut u).unwrap();
        let text = apply_to_toml(None, &u).unwrap();
        assert!(!text.contains("AIza"), "keys never reach kratos.toml");
        let cfg = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(cfg.voice.voice_mode, "continuous");
        assert_eq!(cfg.voice.gemini_voice, "Puck");
        assert!(!cfg.voice.speak_replies);
        assert_eq!(cfg.brain.base_url, "http://127.0.0.1:11500/v1");
        assert_eq!(cfg.brain.fallback_base_url, "http://127.0.0.1:11500/v1");
        assert_eq!(cfg.orb.color, "#34FF7A");
        assert_eq!(cfg.persona.style, "brief");
        assert_eq!(cfg.voice.onecore_voice, "Guy");
        assert!((cfg.voice.tts_rate - 1.05).abs() < 1e-6);
        assert_eq!(cfg.voice.ptt_hotkey, "Ctrl+Space");
        assert_eq!(cfg.voice.patience_ms, 1200, "the Patience slider reaches kratos.toml");
        let mut too_eager = update();
        too_eager.patience_ms = Some(100);
        assert!(validate_update(&mut too_eager).is_err(), "patience below the floor is refused");
        let mut untouched = update();
        untouched.patience_ms = None;
        validate_update(&mut untouched).unwrap();
        let kept = apply_to_toml(Some("[voice]\npatience_ms = 1500\n"), &untouched).unwrap();
        assert_eq!(KratosConfig::from_toml(&kept).unwrap().voice.patience_ms, 1500);
        // everything else stays at its default
        assert_eq!(cfg.voice.whisper_url, KratosConfig::default().voice.whisper_url);
    }

    #[test]
    fn toml_writer_keeps_comments_and_other_keys() {
        let existing =
            "# my notes\n[general]\nhonorific = \"boss\" # keep me\n\n[brain]\nprovider = \"openai\"\nfallback_provider = \"ollama\"\n";
        let mut u = update();
        validate_update(&mut u).unwrap();
        let text = apply_to_toml(Some(existing), &u).unwrap();
        assert!(text.contains("# my notes"));
        assert!(text.contains("# keep me"));
        let cfg = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(cfg.general.honorific, "boss");
        assert_eq!(cfg.brain.provider, "openai");
        // only the Ollama fallback takes the URL: the OpenAI base stays untouched
        assert_eq!(cfg.brain.base_url, KratosConfig::default().brain.base_url);
        assert_eq!(cfg.brain.fallback_base_url, "http://127.0.0.1:11500/v1");
    }

    #[test]
    fn toml_writer_refuses_a_broken_file() {
        assert!(apply_to_toml(Some("[voice\nbroken"), &update()).is_err());
    }
}
