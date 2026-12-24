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
pub const KEY_SLOTS: [KeySlot; 4] = [
    KeySlot { id: "gemini", label: "GEMINI API KEY", hint: "free at aistudio.google.com/apikey · what you say then goes to Google" },
    KeySlot { id: "openai", label: "OPENAI API KEY", hint: "optional · OpenAI voice and brain" },
    KeySlot { id: "brave", label: "BRAVE SEARCH KEY", hint: "optional · web search · brave.com/search/api" },
    KeySlot { id: "home_assistant", label: "HOME ASSISTANT TOKEN", hint: "optional · long-lived token from your HA profile" },
];

/// The vault / environment name behind a key slot, taken from the config
/// (`[voice].gemini_key_env`, `[voice].tts_api_key_env`, `[browser].search_api_key_env`, `[iot].token_env`).
pub fn key_env(cfg: &KratosConfig, id: &str) -> Option<String> {
    let name = match id {
        "gemini" => &cfg.voice.gemini_key_env,
        "openai" => &cfg.voice.tts_api_key_env,
        "brave" => &cfg.browser.search_api_key_env,
        "home_assistant" => &cfg.iot.token_env,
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
    /// How to talk to KRATOS right now ([`crate::firsthour::talk_hint`]), filled in by the runtime.
    #[serde(default)]
    pub talk_hint: String,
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
        assert_eq!(snap.keys.len(), 4);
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
