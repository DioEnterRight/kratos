use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Top-level `kratos.toml`. Secrets are never stored in this file: only the
/// names of environment variables / Windows Credential Manager targets.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub hud: HudConfig,
    pub orb: OrbConfig,
    pub persona: PersonaConfig,
    /// Switches for rewind, receipts and the pointer trail: `[history]`.
    pub history: crate::history::HistoryConfig,
    /// Proactive alerts, quiet hours and the heartbeat.
    /// Pictures of the screen while the voice link works on the desktop: `[eyes]`.
    pub eyes: EyesConfig,
    pub proactive: crate::proactive::ProactiveConfig,
    /// Scheduled and event-triggered routines.
    pub routines: crate::proactive::RoutinesConfig,
    /// Natural pause, sounds, estimates, habits, clipboard guard, throw.
    pub sense: crate::sense::SenseConfig,
    /// Named "workspace matrix" presets: `[workspaces.coding]`, ...
    pub workspaces: BTreeMap<String, WorkspacePreset>,
    /// External MCP servers: `[[connectors]]` (see `crate::connectors`).
    pub connectors: Vec<crate::connectors::ConnectorConfig>,
    /// The paired-phone link: `[phone]`.
    pub phone: PhoneConfig,
}

/// KRATOS Link: the user's own phones over the local network. Off by default;
/// nothing listens until it is switched on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhoneConfig {
    pub enabled: bool,
    pub port: u16,
    /// Paired phones may ask for a picture of the screen.
    pub allow_screen: bool,
    /// Paired phones may read and write this PC's clipboard.
    pub allow_clipboard: bool,
}

impl Default for PhoneConfig {
    fn default() -> Self {
        Self { enabled: false, port: 47815, allow_screen: false, allow_clipboard: false }
    }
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
    /// How KRATOS addresses you ("sir", "ma'am", your name, or empty).
    pub honorific: String,
    /// Your name, used in briefings. Empty keeps it formal.
    pub user_name: String,
    /// Show the boot briefing in the HUD when it opens.
    pub greet_on_start: bool,
    /// Speak the boot briefing aloud (skipped for `run --minimized`).
    pub speak_on_start: bool,
    /// Start with Windows (`kratos --startup`): after sign-in, play the wake
    /// sequence and speak a short morning briefing (time, weather, today, yesterday's work).
    pub startup_briefing: bool,
    /// "Remember my activity": sample the foreground app and window title once a
    /// minute into Cerebro (kept 7 days, never uploaded: the morning briefing
    /// adds yesterday's recap on this PC, no model sees it). Off until asked for.
    pub activity_log: bool,
    /// Mention project folders with unsaved Git work in the spoken briefing.
    pub briefing_projects: bool,
    /// Look for a newer version once a day (one request to GitHub, nothing sent).
    pub update_check: bool,
    /// Which generation of defaults this file was written for (see
    /// [`crate::firsthour::pin_old_defaults`]). Written by KRATOS.
    pub setup: u32,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            assistant_name: "Kratos".into(),
            wake_word: "kratos".into(),
            hotkey: "Alt+Space".into(),
            startup: false,
            language: "auto".into(),
            theme: "orb".into(),
            animations: true,
            max_fps: 144,
            workspace_dir: None,
            honorific: String::new(),
            user_name: String::new(),
            greet_on_start: true,
            speak_on_start: true,
            startup_briefing: true,
            activity_log: false,
            briefing_projects: false,
            update_check: true,
            setup: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrainConfig {
    /// `auto`, `ollama`, `openai`, `deepseek`, `gemini`, `offline`.
    pub provider: String,
    pub model: String,
    pub base_url: String,
    /// Use a model served on this PC (Ollama) in the `auto` chain and as the
    /// default fallback. Off: a local server is never contacted.
    pub local_model: bool,
    /// The Ollama model used when `local_model` is on and `model` is left at its
    /// default. KRATOS never downloads it.
    pub local_model_name: String,
    /// A strong model for hard turns, "provider:model" or a model of
    /// `provider`. Empty = none; used only when the owner sets it.
    pub expert_model: String,
    pub api_key_env: String,
    pub api_key_credential: String,
    /// Optional fallback endpoint — e.g. local Ollama while Gemini is offline.
    pub fallback_provider: String,
    pub fallback_model: String,
    pub fallback_base_url: String,
    #[serde(serialize_with = "tidy_f32")]
    pub temperature: f32,
    pub max_tokens: u32,
    pub request_timeout_secs: u64,
    /// Upper bound on tool rounds per directive before KRATOS reports back.
    pub max_tool_rounds: u32,
    /// Conversation turns kept in the prompt (older turns stay in Cerebro).
    pub history_turns: u32,
    /// Legacy standing instructions; read as `[persona].instructions` (which
    /// wins) and dropped the next time the INSTRUCTIONS sheet saves.
    pub persona_notes: String,
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            provider: "auto".into(),
            model: "llama3.2".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            local_model: false,
            local_model_name: "qwen3.5:4b-q4_K_M".into(),
            expert_model: String::new(),
            api_key_env: "KRATOS_API_KEY".into(),
            api_key_credential: "Kratos:api-key".into(),
            fallback_provider: "ollama".into(),
            fallback_model: "llama3.2".into(),
            fallback_base_url: "http://127.0.0.1:11434/v1".into(),
            temperature: 0.35,
            max_tokens: 1024,
            request_timeout_secs: 90,
            max_tool_rounds: 40,
            history_turns: 12,
            persona_notes: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    pub enabled: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// `gemini_live`, `qwen_live`, `whisper` (any Whisper-compatible HTTP endpoint), `openai_stt`,
    /// `windows_speech` (the built-in Windows recognizer) or `auto`.
    pub stt_provider: String,
    /// `gemini_live`, `windows_sapi`, `openai_tts`.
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
    /// Gemini Live prebuilt voice (Charon, Puck, Kore, Fenrir, Orus, ...).
    pub gemini_voice: String,
    /// `push_to_talk` (Alt+Space / mic button opens one turn),
    /// `continuous` (alias `auto`: stays open after each reply until toggled off) or
    /// `wake_word` (an on-device spotter waits for `[general].wake_word`; nothing is
    /// sent anywhere until it hears it).
    pub voice_mode: String,
    /// Speak replies to typed directives aloud (the HUD's VOICE chip; voice turns are always spoken).
    pub speak_replies: bool,
    /// Windows OneCore voice for local speech: substring of an installed voice name
    /// (e.g. "Guy", "Aria", "Natural"). Empty = the best installed voice, picked automatically.
    pub onecore_voice: String,
    /// Speaking rate for the OneCore voice (0.5..=3.0; 1.0 = normal).
    #[serde(serialize_with = "tidy_f32")]
    pub tts_rate: f32,
    /// Pitch for the OneCore voice (0.0..=2.0; 1.0 = normal, lower = deeper).
    #[serde(serialize_with = "tidy_f32")]
    pub tts_pitch: f32,
    /// Hold-to-talk key combination while voice_mode = "push_to_talk" (e.g. "Ctrl+Alt+Space", "Alt+Shift+K").
    pub ptt_hotkey: String,
    /// OpenAI-compatible speech endpoint used by `tts_provider = "openai_tts"`.
    pub tts_url: String,
    pub tts_voice: String,
    /// Substring of an installed Windows voice name (SAPI), e.g. "David".
    pub sapi_voice: String,
    /// Spatial J.A.R.V.I.S. treatment on synthesized speech.
    pub jarvis_fx: bool,
    /// 0..1 strength of the spatial treatment.
    #[serde(serialize_with = "tidy_f32")]
    pub fx_amount: f32,
    /// Voice lock: only the enrolled owner's voice is sent on (verified locally first).
    pub voice_lock: bool,
    /// `strict`, `normal` or `relaxed`.
    pub voice_lock_sensitivity: String,
    /// Also verify the speaker in push-to-talk.
    pub voice_lock_ptt: bool,
    /// Wake word spotter: `strict`, `normal` or `relaxed`.
    pub wake_sensitivity: String,
    /// Patience: how long a pause (ms) must last before KRATOS treats the
    /// sentence as finished ([`PATIENCE_MIN_MS`]..=[`PATIENCE_MAX_MS`]). The
    /// Gemini Live end-of-speech silence and the local VAD hangover both
    /// follow it, so mid-sentence pauses are not cut off.
    pub patience_ms: u32,
    /// The workspace id of your Alibaba Cloud Model Studio account (Singapore).
    /// With it and `DASHSCOPE_API_KEY`, Qwen is the live voice when no Gemini
    /// model is left. Not a secret.
    pub qwen_workspace: String,
}

/// Shortest pause that may end a spoken turn.
pub const PATIENCE_MIN_MS: u32 = 600;
/// Longest pause KRATOS waits before answering.
pub const PATIENCE_MAX_MS: u32 = 2_000;
/// Default patience: lets the owner breathe mid-sentence (900-1200 ms band).
pub const PATIENCE_DEFAULT_MS: u32 = 1_000;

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
            gemini_model: DEFAULT_LIVE_MODEL.into(),
            gemini_endpoint:
                "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
                    .into(),
            gemini_key_env: "GEMINI_API_KEY".into(),
            gemini_key_credential: "Kratos:gemini-api-key".into(),
            gemini_voice: "Charon".into(),
            voice_mode: "push_to_talk".into(),
            speak_replies: true,
            onecore_voice: String::new(),
            tts_rate: 1.05,
            tts_pitch: 0.9,
            ptt_hotkey: "Ctrl+Alt+Space".into(),
            tts_url: "https://api.openai.com/v1/audio/speech".into(),
            tts_voice: "onyx".into(),
            sapi_voice: String::new(),
            jarvis_fx: true,
            fx_amount: 0.55,
            voice_lock: false,
            voice_lock_sensitivity: "normal".into(),
            voice_lock_ptt: false,
            wake_sensitivity: "normal".into(),
            patience_ms: PATIENCE_DEFAULT_MS,
            qwen_workspace: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetyConfig {
    #[serde(serialize_with = "tidy_f32")]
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
    /// `long_term` (on disk) | `short_term` (RAM, this session only) | `off`.
    pub mode: String,
    /// Model-assisted fact extraction when a language model is available
    /// (rule patterns remain the offline path).
    pub extract_with_model: bool,
    /// Daily episode summary plus dedupe/decay pass (long-term only).
    pub consolidate_daily: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            db_path: None,
            max_entries: 25_000,
            vector_dim: 384,
            auto_capture: true,
            mode: "long_term".into(),
            extract_with_model: true,
            consolidate_daily: true,
        }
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
    /// Long-poll the Telegram bot for remote commands (`omni_telepathy`).
    pub relay_enabled: bool,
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
            overdrive_apps: vec![
                "blender.exe".into(),
                "afterfx.exe".into(),
                "premiere.exe".into(),
                "unity.exe".into(),
                "unrealeditor.exe".into(),
            ],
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
}

impl Default for PrometheusConfig {
    fn default() -> Self {
        Self { enabled: true, plugin_dir: None, fuel: 50_000_000, max_memory_mb: 64 }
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
    #[serde(serialize_with = "tidy_f32")]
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherConfig {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// A city, or `auto` = find it from the internet address (one lookup at
    /// ipwho.is). Empty = ask first.
    pub place: String,
}

/// `[hud].pace` values.
pub const PACES: [&str; 3] = ["calm", "normal", "fast"];
/// `[hud].density` values.
pub const DENSITIES: [&str; 2] = ["calm", "full"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HudConfig {
    /// Keep the HUD above other windows.
    pub always_on_top: bool,
    /// Initial window size in logical pixels.
    pub width: u32,
    pub height: u32,
    /// Show the frame rate in the title bar and the status chrome.
    pub show_fps: bool,
    /// How much the HUD shows: "calm" (what matters now) or "full" (adds the
    /// instruments, which only ever show real data).
    pub density: String,
    /// Frame rate while nothing is animating (the reactor keeps breathing).
    pub idle_fps: u32,
    /// Frameless, per-pixel transparent window: the HUD floats over the desktop.
    /// Falls back to an opaque deep-space backdrop when the GPU cannot compose alpha.
    pub transparent: bool,
    /// Windows 11 system backdrop behind the transparent HUD: acrylic | mica | tabbed | none.
    pub backdrop: String,
    /// Layers drift with the cursor (depth parallax). Off with general.animations = false.
    pub parallax: bool,
    /// Start in the sealed "SYSTEM LOCKED" vault state; the first wake (Alt+Space, a click on
    /// the core or orb, any directive, or saying "unlock") plays the unlock sequence.
    pub lock_on_start: bool,
    /// Re-seal after this many idle seconds (0 = never).
    pub relock_after_secs: u64,
    /// Show the KRATOS ghost cursor (a glowing pointer with a caveman step label)
    /// that leads every click, move, drag, scroll and keystroke KRATOS injects.
    pub agent_cursor: bool,
    /// The full-screen wake sequence (energy collapsing into the orb) on wake word, startup and summon.
    pub wake_animation: bool,
    /// Calmer wake sequence (a short fade). Windows' "Show animations" off implies it.
    pub reduce_motion: bool,
    /// Moment effects master switch (see [`crate::moments`]); each effect also has its own key.
    pub effects: bool,
    pub effect_listening: bool,
    pub effect_thinking: bool,
    pub effect_executing: bool,
    pub effect_done: bool,
    pub effect_error: bool,
    pub effect_approval: bool,
    pub effect_drawing: bool,
    pub effect_halt: bool,
    pub effect_autopilot: bool,
    pub effect_watching: bool,
    /// KRATOS draws on screen by itself when it helps (a hand-drawn ring and
    /// label on what it is about to click). Explicit drawings work either way.
    pub auto_draw: bool,
    /// Seconds those automatic marks stay before they fade.
    pub auto_draw_secs: f32,
    /// How fast KRATOS moves the pointer and types: calm | normal | fast.
    pub pace: String,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self {
            always_on_top: false,
            width: 1600,
            height: 900,
            show_fps: true,
            density: "calm".into(),
            idle_fps: 30,
            transparent: false,
            backdrop: "acrylic".into(),
            parallax: true,
            lock_on_start: false,
            relock_after_secs: 0,
            agent_cursor: true,
            wake_animation: true,
            reduce_motion: false,
            effects: true,
            effect_listening: true,
            effect_thinking: true,
            effect_executing: true,
            effect_done: true,
            effect_error: true,
            effect_approval: true,
            effect_drawing: true,
            effect_halt: true,
            effect_autopilot: true,
            effect_watching: true,
            auto_draw: true,
            auto_draw_secs: crate::ink::AUTO_HOLD_SECS,
            pace: "normal".into(),
        }
    }
}

/// The particle orb overlay: KRATOS's always-on-top presence while you work in other apps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OrbConfig {
    pub enabled: bool,
    /// auto = when the HUD is not the foreground window; always; never.
    pub show: String,
    /// Orb colour as #RRGGBB (the orb's right-click menu can change it live).
    pub color: String,
    /// Orb window side in logical pixels.
    pub size: u32,
    /// Particles in the orb (GPU-instanced; 500..=60000).
    pub particles: u32,
    /// Starting corner of the primary display's work area: bottom-right | bottom-left | top-right | top-left.
    /// Dragging the orb elsewhere is remembered.
    pub corner: String,
    /// Apply the matching KRATOS cursor theme system-wide while KRATOS runs (restored on exit).
    pub system_cursor: bool,
}

impl Default for OrbConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show: "auto".into(),
            color: "#FF3B1F".into(),
            size: 120,
            particles: 12_000,
            corner: "bottom-right".into(),
            system_cursor: false,
        }
    }
}

/// How much KRATOS says (see [`crate::persona`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonaConfig {
    /// caveman (≤12 words) | brief (one or two short sentences, default) | normal.
    pub style: String,
    /// Owner instructions: free text KRATOS always follows (after the safety
    /// rules, which they can never override). Capped at
    /// [`MAX_INSTRUCTIONS_CHARS`]; not a secret. Edited on the INSTRUCTIONS sheet.
    pub instructions: String,
}

impl Default for PersonaConfig {
    fn default() -> Self {
        Self { style: crate::persona::DEFAULT_STYLE.into(), instructions: String::new() }
    }
}

/// Longest owner-instructions text, in characters.
pub const MAX_INSTRUCTIONS_CHARS: usize = 4000;

/// Owner instructions normalized for storage and prompts: line endings unified,
/// control characters (except newline and tab) dropped, trailing blanks per line
/// and around the text trimmed, and cut at [`MAX_INSTRUCTIONS_CHARS`].
pub fn clean_instructions(raw: &str) -> String {
    let unified = raw.replace("\r\n", "\n").replace('\r', "\n");
    let kept: String = unified.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect();
    let lines: Vec<&str> = kept.lines().map(str::trim_end).collect();
    let text = lines.join("\n");
    text.trim().chars().take(MAX_INSTRUCTIONS_CHARS).collect::<String>().trim_end().to_string()
}

/// Parses `#RRGGBB` (or `RRGGBB`) into linear-ish 0..1 sRGB components.
/// The Gemini Live model used unless the config names another: the quickest
/// one to act. Measured with the same spoken command on 24 December 2026,
/// `gemini-live-1` and `gemini-4-live` called the tool 0.3 s after the last
/// word, `gemini-live-duplex-1` 19 s after it, or only said that it would.
pub const DEFAULT_LIVE_MODEL: &str = "models/gemini-live-1";

/// The live models Settings offers.
pub const LIVE_MODELS: [&str; 3] = [DEFAULT_LIVE_MODEL, "models/gemini-4-live", "models/gemini-live-duplex-1"];

/// Defaults of earlier releases. The service closes these sessions (`1008
/// Requested entity was not found`) as soon as they call one of KRATOS's tools,
/// so a config that still names one gets the current default.
pub fn is_retired_live_model(model: &str) -> bool {
    matches!(
        model.trim().trim_start_matches("models/"),
        "gemini-2.5-flash-native-audio-preview-09-2025" | "gemini-2.5-flash-native-audio-preview-12-2025"
    )
}

/// Vault names of the extra model providers. They are fixed: every provider has
/// a key of its own, so one company's key never goes to another.
pub const GROQ_KEY: &str = "GROQ_API_KEY";
pub const CEREBRAS_KEY: &str = "CEREBRAS_API_KEY";
pub const OPENROUTER_KEY: &str = "OPENROUTER_API_KEY";
pub const DASHSCOPE_KEY: &str = "DASHSCOPE_API_KEY";

/// The host of a Model Studio workspace (Singapore). `None`: no workspace id,
/// or one that could not be part of a host name.
pub fn qwen_host(workspace: &str) -> Option<String> {
    let id = workspace.trim();
    let fits = !id.is_empty() && id.len() <= 63 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    fits.then(|| format!("{id}.ap-southeast-1.maas.aliyuncs.com"))
}

/// The live model to start with. KRATOS writes its defaults into
/// `kratos.toml`, so a value that was the default of an earlier release says
/// nothing about what the owner wants: it follows the default. Any other name
/// is the owner's choice.
pub fn effective_live_model(configured: &str) -> String {
    let name = configured.trim().trim_start_matches("models/");
    let former = is_retired_live_model(name) || matches!(name, "" | "gemini-3.8-live" | "gemini-3.1-flash-live-preview");
    if former {
        DEFAULT_LIVE_MODEL.into()
    } else {
        configured.trim().to_string()
    }
}

pub fn parse_hex_color(text: &str) -> Option<[f32; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|b| f32::from(b) / 255.0);
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// One "workspace matrix" preset: apps, pages and folders opened together,
/// plus optional volume, power plan and Home Assistant scene.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct WorkspacePreset {
    pub apps: Vec<String>,
    pub urls: Vec<String>,
    pub folders: Vec<String>,
    pub volume: Option<u8>,
    /// Key of an `[iot.presets]` scene or a raw Home Assistant entity id.
    pub scene: Option<String>,
    pub performance_power: Option<bool>,
    /// Arrange the opened windows across displays after launching.
    pub tile: bool,
    pub announce: String,
}

/// Serializes an `f32` through its shortest decimal form so `config init` writes
/// `temperature = 0.35` instead of the widened `0.3499999940395355`.
fn tidy_f32<S: serde::Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
    let shortest: f64 = value.to_string().parse().unwrap_or(f64::from(*value));
    serializer.serialize_f64(shortest)
}

pub fn default_workspaces() -> BTreeMap<String, WorkspacePreset> {
    let mut map = BTreeMap::new();
    map.insert(
        "coding".into(),
        WorkspacePreset {
            apps: vec!["code".into(), "wt".into()],
            urls: vec!["https://github.com".into()],
            folders: Vec::new(),
            volume: Some(25),
            scene: Some("coding".into()),
            performance_power: Some(true),
            tile: true,
            announce: "Coding matrix engaged. Editor, terminal and repositories are up.".into(),
        },
    );
    map.insert(
        "focus".into(),
        WorkspacePreset {
            apps: Vec::new(),
            urls: Vec::new(),
            folders: Vec::new(),
            volume: Some(10),
            scene: Some("amber_focus".into()),
            performance_power: None,
            tile: false,
            announce: "Focus mode. I'll keep distractions to a minimum.".into(),
        },
    );
    map.insert(
        "content".into(),
        WorkspacePreset {
            apps: vec!["obs64".into()],
            urls: vec!["https://studio.youtube.com".into()],
            folders: Vec::new(),
            volume: Some(45),
            scene: None,
            performance_power: Some(true),
            tile: true,
            announce: "Content setup is live. Studio and capture are ready.".into(),
        },
    );
    map.insert(
        "gaming".into(),
        WorkspacePreset {
            apps: vec!["steam".into()],
            urls: Vec::new(),
            folders: Vec::new(),
            volume: Some(60),
            scene: Some("stealth_blackout".into()),
            performance_power: Some(true),
            tile: false,
            announce: "Gaming mode. Overdrive power plan is active.".into(),
        },
    );
    map
}

/// `[eyes]`: after each step on the desktop the live voice model gets a picture
/// of the screen, so it acts on what is there. Pictures stay in memory and go
/// only to the voice model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EyesConfig {
    pub enabled: bool,
    /// Program names or window title fragments that are never shown.
    pub excluded: Vec<String>,
    /// Hide private and incognito browser windows.
    pub hide_private: bool,
    /// Hide windows whose title names a bank or a payment service.
    pub hide_banking: bool,
}

impl Default for EyesConfig {
    fn default() -> Self {
        Self { enabled: true, excluded: Vec::new(), hide_private: true, hide_banking: true }
    }
}

impl Default for KratosConfig {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            brain: BrainConfig::default(),
            voice: VoiceConfig::default(),
            safety: SafetyConfig::default(),
            memory: MemoryConfig::default(),
            iot: IotConfig::default(),
            alerts: AlertsConfig::default(),
            chronos: ChronosConfig::default(),
            prometheus: PrometheusConfig::default(),
            gesture: GestureConfig::default(),
            sentry: SentryConfig::default(),
            browser: BrowserConfig::default(),
            weather: WeatherConfig::default(),
            hud: HudConfig::default(),
            orb: OrbConfig::default(),
            persona: PersonaConfig::default(),
            history: crate::history::HistoryConfig::default(),
            eyes: EyesConfig::default(),
            proactive: crate::proactive::ProactiveConfig::default(),
            routines: crate::proactive::RoutinesConfig::default(),
            sense: crate::sense::SenseConfig::default(),
            workspaces: default_workspaces(),
            connectors: Vec::new(),
            phone: PhoneConfig::default(),
        }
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

    /// Fills every name in `names` that the environment and `.env` left unset from a
    /// credential store — on Windows the DPAPI vault behind `kratos secret set`.
    /// Environment values always win; empty or missing store entries are skipped.
    pub fn with_credential_store(mut self, names: &[String], load: impl Fn(&str) -> Option<String>) -> Self {
        for name in names {
            let name = name.trim();
            if name.is_empty() || self.get(name).is_some() {
                continue;
            }
            if let Some(value) = load(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
                self.values.insert(name.to_string(), value);
            }
        }
        self
    }

    /// Whether `name` resolved to a non-empty value (never exposes the value).
    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

impl KratosConfig {
    /// Every secret name the configuration refers to: the `*_env` variable names and the
    /// `*_credential` vault names, de-duplicated and sorted. Values are never part of the config.
    pub fn secret_names(&self) -> Vec<String> {
        let mut names = vec![
            self.brain.api_key_env.clone(),
            self.brain.api_key_credential.clone(),
            self.voice.gemini_key_env.clone(),
            self.voice.gemini_key_credential.clone(),
            self.voice.whisper_api_key_env.clone(),
            self.voice.tts_api_key_env.clone(),
            self.iot.token_env.clone(),
            self.iot.token_credential.clone(),
            self.alerts.telegram_bot_token_env.clone(),
            self.alerts.telegram_chat_id_env.clone(),
            self.alerts.telegram_bot_token_credential.clone(),
            self.alerts.whatsapp_api_key_env.clone(),
            self.browser.search_api_key_env.clone(),
            GROQ_KEY.into(),
            CEREBRAS_KEY.into(),
            OPENROUTER_KEY.into(),
            DASHSCOPE_KEY.into(),
        ];
        names.retain(|n| !n.trim().is_empty());
        names.sort();
        names.dedup();
        names
    }

    pub fn from_toml(text: &str) -> crate::Result<Self> {
        let mut cfg: Self = toml::from_str(text).map_err(|e| crate::KratosError::Config(e.to_string()))?;
        if is_retired_live_model(&cfg.voice.gemini_model) {
            cfg.voice.gemini_model = DEFAULT_LIVE_MODEL.into();
        }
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
        let mut text = std::fs::read_to_string(&path)?;
        if crate::configstore::is_blank(&text) {
            // a blank file is a write that was cut short: the backup stands in for it
            text = crate::configstore::read(&path).map_err(crate::KratosError::Config)?.unwrap_or_default();
        }
        Ok((Self::from_toml(&text)?, path))
    }

    pub fn validate(&self) -> crate::Result<()> {
        crate::connectors::validate_all(&self.connectors)?;
        if self.phone.port == 0 {
            return Err(crate::KratosError::Config("phone.port must be between 1 and 65535".into()));
        }
        if crate::memview::normalize_memory_mode(&self.memory.mode).is_none() {
            return Err(crate::KratosError::Config(format!(
                "unknown memory.mode `{}` (expected one of {})",
                self.memory.mode,
                crate::memview::MEMORY_MODES.join(", ")
            )));
        }
        let provider = self.brain.provider.to_ascii_lowercase();
        let known = [
            "auto",
            "ollama",
            "openai",
            "deepseek",
            "gemini_live",
            "gemini",
            "offline",
            "lmstudio",
            "openrouter",
            "groq",
            "cerebras",
            "qwen",
        ];
        if !known.contains(&provider.as_str()) {
            return Err(crate::KratosError::Config(format!(
                "unknown brain.provider `{}` (expected one of {})",
                self.brain.provider,
                known.join(", ")
            )));
        }
        self.proactive.validate().map_err(crate::KratosError::Config)?;
        self.routines.validate().map_err(crate::KratosError::Config)?;
        self.sense.validate().map_err(crate::KratosError::Config)?;
        if self.safety.deadband_px < 0.0 || self.safety.double_esc_ms == 0 || self.safety.confirm_ttl_secs == 0 {
            return Err(crate::KratosError::Config("invalid [safety] values".into()));
        }
        if self.general.max_fps == 0 || self.general.max_fps > 240 {
            return Err(crate::KratosError::Config("general.max_fps must be 1..=240".into()));
        }
        if !matches!(self.hud.backdrop.as_str(), "acrylic" | "mica" | "tabbed" | "none") {
            return Err(crate::KratosError::Config(format!(
                "hud.backdrop must be acrylic, mica, tabbed or none, not `{}`",
                self.hud.backdrop
            )));
        }
        if !PACES.contains(&self.hud.pace.as_str()) {
            return Err(crate::KratosError::Config(format!("hud.pace must be calm, normal or fast, not `{}`", self.hud.pace)));
        }
        if !DENSITIES.contains(&self.hud.density.as_str()) {
            return Err(crate::KratosError::Config(format!("hud.density must be calm or full, not `{}`", self.hud.density)));
        }
        if parse_hex_color(&self.orb.color).is_none() {
            return Err(crate::KratosError::Config(format!("orb.color must look like #00E5FF, not `{}`", self.orb.color)));
        }
        if !matches!(self.orb.show.as_str(), "auto" | "always" | "never") {
            return Err(crate::KratosError::Config(format!("orb.show must be auto, always or never, not `{}`", self.orb.show)));
        }
        if !matches!(self.orb.corner.as_str(), "bottom-right" | "bottom-left" | "top-right" | "top-left") {
            return Err(crate::KratosError::Config(format!(
                "orb.corner must be bottom-right, bottom-left, top-right or top-left, not `{}`",
                self.orb.corner
            )));
        }
        if !(500..=60_000).contains(&self.orb.particles) || !(64..=512).contains(&self.orb.size) {
            return Err(crate::KratosError::Config("orb.particles must be 500..=60000 and orb.size 64..=512".into()));
        }
        if !(crate::ink::HOLD_MIN_SECS..=crate::ink::HOLD_MAX_SECS).contains(&self.hud.auto_draw_secs) {
            return Err(crate::KratosError::Config(format!(
                "hud.auto_draw_secs must be {}..={} seconds, not {}",
                crate::ink::HOLD_MIN_SECS,
                crate::ink::HOLD_MAX_SECS,
                self.hud.auto_draw_secs
            )));
        }
        if self.hud.idle_fps == 0 || self.hud.idle_fps > 240 {
            return Err(crate::KratosError::Config("hud.idle_fps must be 1..=240".into()));
        }
        if !crate::persona::STYLES.contains(&self.persona.style.as_str()) {
            return Err(crate::KratosError::Config(format!(
                "persona.style must be caveman, brief or normal, not `{}`",
                self.persona.style
            )));
        }
        if !(0.5..=3.0).contains(&self.voice.tts_rate) || !(0.0..=2.0).contains(&self.voice.tts_pitch) {
            return Err(crate::KratosError::Config("voice.tts_rate must be 0.5..=3.0 and voice.tts_pitch 0.0..=2.0".into()));
        }
        if !matches!(self.voice.voice_mode.as_str(), "push_to_talk" | "continuous" | "auto" | "wake_word") {
            return Err(crate::KratosError::Config(format!(
                "voice.voice_mode must be `push_to_talk`, `continuous` (or `auto`) or `wake_word`, not `{}`",
                self.voice.voice_mode
            )));
        }
        if !crate::voicelock::SENSITIVITIES.contains(&self.voice.wake_sensitivity.as_str()) {
            return Err(crate::KratosError::Config(format!(
                "voice.wake_sensitivity must be strict, normal or relaxed, not `{}`",
                self.voice.wake_sensitivity
            )));
        }
        if self.voice.voice_mode == "wake_word" && !crate::wakeprefs::valid_phrase(&self.general.wake_word) {
            return Err(crate::KratosError::Config(format!(
                "general.wake_word `{}` must be 1-3 words (2-24 letters) for voice_mode = \"wake_word\"",
                self.general.wake_word
            )));
        }
        if !matches!(self.voice.tts_provider.as_str(), "gemini_live" | "windows_sapi" | "openai_tts" | "auto") {
            return Err(crate::KratosError::Config(format!(
                "voice.tts_provider must be gemini_live, windows_sapi, openai_tts or auto, not `{}`",
                self.voice.tts_provider
            )));
        }
        if !matches!(self.voice.stt_provider.as_str(), "gemini_live" | "qwen_live" | "whisper" | "openai_stt" | "windows_speech" | "auto") {
            return Err(crate::KratosError::Config(format!(
                "voice.stt_provider must be gemini_live, qwen_live, whisper, openai_stt, windows_speech or auto, not `{}`",
                self.voice.stt_provider
            )));
        }
        if !self.voice.qwen_workspace.trim().is_empty() && qwen_host(&self.voice.qwen_workspace).is_none() {
            return Err(crate::KratosError::Config(
                "voice.qwen_workspace is the workspace id from Model Studio: letters, digits, - and _ only".into(),
            ));
        }
        if !(PATIENCE_MIN_MS..=PATIENCE_MAX_MS).contains(&self.voice.patience_ms) {
            return Err(crate::KratosError::Config(format!("voice.patience_ms must be between {PATIENCE_MIN_MS} and {PATIENCE_MAX_MS}")));
        }
        if !(0.0..=1.0).contains(&self.voice.fx_amount) {
            return Err(crate::KratosError::Config("voice.fx_amount must be between 0 and 1".into()));
        }
        if !crate::voicelock::SENSITIVITIES.contains(&self.voice.voice_lock_sensitivity.as_str()) {
            return Err(crate::KratosError::Config(format!(
                "voice.voice_lock_sensitivity must be strict, normal or relaxed, not `{}`",
                self.voice.voice_lock_sensitivity
            )));
        }
        if self.prometheus.fuel == 0 || self.prometheus.max_memory_mb == 0 {
            return Err(crate::KratosError::Config("[prometheus] fuel and max_memory_mb must be positive".into()));
        }
        if self.brain.max_tool_rounds == 0 || self.brain.max_tool_rounds > 64 {
            return Err(crate::KratosError::Config("brain.max_tool_rounds must be 1..=64".into()));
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

    pub fn resolved_plugin_dir(&self, config_path: &Path) -> PathBuf {
        match &self.prometheus.plugin_dir {
            Some(p) if Path::new(p).is_absolute() => PathBuf::from(p),
            Some(p) => Self::config_dir_for(config_path).join(p),
            None => user_data_dir().join("plugins"),
        }
    }

    /// Address used in speech and briefings, e.g. "sir" or "Dexter".
    /// The owner instructions in force: `[persona].instructions`, plus the
    /// legacy `[brain].persona_notes` when it says something else (read-only
    /// migration; the INSTRUCTIONS sheet writes the merged text to
    /// `[persona].instructions` and drops the old key).
    pub fn owner_instructions(&self) -> String {
        let new = clean_instructions(&self.persona.instructions);
        let old = clean_instructions(&self.brain.persona_notes);
        if old.is_empty() || new.contains(&old) {
            new
        } else if new.is_empty() {
            old
        } else {
            clean_instructions(&format!("{new}\n{old}"))
        }
    }

    pub fn address(&self) -> String {
        let h = self.general.honorific.trim();
        if !h.is_empty() {
            h.to_string()
        } else {
            self.general.user_name.trim().to_string()
        }
    }

    /// [`Self::address`] as a noun for prompts, never empty.
    pub fn owner(&self) -> String {
        let address = self.address();
        if address.is_empty() {
            "the owner".into()
        } else {
            address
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
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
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
    fn default_workspaces_and_new_sections_roundtrip() {
        let cfg = KratosConfig::default();
        assert!(cfg.workspaces.contains_key("coding"));
        let text = toml::to_string(&cfg).unwrap();
        let back = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(back.workspaces, cfg.workspaces);
        assert_eq!(back.hud.idle_fps, 30);
        assert_eq!(back.voice.gemini_voice, "Charon");
        assert_eq!(back.address(), "", "nobody is called sir unasked");
        assert_eq!(back.owner(), "the owner");
    }

    #[test]
    fn rejects_bad_voice_mode_and_tts_provider() {
        let mut cfg = KratosConfig::default();
        cfg.voice.voice_mode = "telepathy".into();
        assert!(cfg.validate().is_err());
        let mut cfg = KratosConfig::default();
        cfg.voice.tts_provider = "edge_tts".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn voice_lock_defaults_off_and_validates_sensitivity() {
        let cfg = KratosConfig::default();
        assert!(!cfg.voice.voice_lock);
        assert!(!cfg.voice.voice_lock_ptt);
        assert_eq!(cfg.voice.voice_lock_sensitivity, "normal");
        let parsed = KratosConfig::from_toml("[voice]\nvoice_lock = true\nvoice_lock_sensitivity = \"strict\"\n").unwrap();
        assert!(parsed.voice.voice_lock);
        assert_eq!(parsed.voice.voice_lock_sensitivity, "strict");
        let mut bad = KratosConfig::default();
        bad.voice.voice_lock_sensitivity = "paranoid".into();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn auto_draw_defaults_on_and_its_hold_is_checked() {
        let cfg = KratosConfig::default();
        assert!(cfg.hud.auto_draw);
        assert_eq!(cfg.hud.auto_draw_secs, crate::ink::AUTO_HOLD_SECS);
        let off = KratosConfig::from_toml("[hud]\nauto_draw = false\nauto_draw_secs = 10.0\n").unwrap();
        assert!(!off.hud.auto_draw);
        assert_eq!(off.hud.auto_draw_secs, 10.0);
        let mut bad = KratosConfig::default();
        bad.hud.auto_draw_secs = 0.0;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn legacy_keys_are_ignored() {
        let cfg = KratosConfig::from_toml("[voice]\nedge_tts_voice = \"en-US-GuyNeural\"\n").unwrap();
        assert_eq!(cfg.voice.gemini_voice, "Charon");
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

    #[test]
    fn floats_serialize_in_their_shortest_form() {
        let body = toml::to_string_pretty(&KratosConfig::default()).expect("serialize");
        assert!(body.contains("temperature = 0.35"), "{body}");
        assert!(body.contains("fx_amount = 0.55"), "{body}");
        assert!(body.contains("motion_threshold = 0.08"), "{body}");
        let back: KratosConfig = toml::from_str(&body).expect("roundtrip");
        assert!((back.brain.temperature - 0.35).abs() < 1e-6);
    }

    #[test]
    fn shipped_example_config_matches_the_defaults() {
        let example: KratosConfig = toml::from_str(include_str!("../../../kratos.example.toml")).expect("kratos.example.toml parses");
        example.validate().expect("example validates");
        let as_value = |cfg: &KratosConfig| toml::Value::try_from(cfg).expect("serialize");
        assert_eq!(
            as_value(&example),
            as_value(&KratosConfig::default()),
            "kratos.example.toml drifted from KratosConfig::default(); regenerate it with `kratos config init`"
        );
    }

    #[test]
    fn credential_store_fills_only_missing_names() {
        let mut base = Secrets::default();
        base.insert_for_test("GEMINI_API_KEY", "from-env");
        let names = vec!["GEMINI_API_KEY".to_string(), "KRATOS_API_KEY".to_string(), "EMPTY".to_string(), String::new()];
        let secrets = base.with_credential_store(&names, |name| match name {
            "GEMINI_API_KEY" => Some("from-vault".into()),
            "KRATOS_API_KEY" => Some("  vault-key \n".into()),
            "EMPTY" => Some("   ".into()),
            _ => None,
        });
        assert_eq!(secrets.get("GEMINI_API_KEY"), Some("from-env"));
        assert_eq!(secrets.get("KRATOS_API_KEY"), Some("vault-key"));
        assert!(!secrets.has("EMPTY"));
    }

    #[test]
    fn a_former_default_live_model_means_the_default_and_another_name_is_a_choice() {
        for former in ["gemini-3.8-live", "models/gemini-3.1-flash-live-preview", ""] {
            assert_eq!(effective_live_model(former), DEFAULT_LIVE_MODEL, "{former}");
        }
        for chosen in ["models/gemini-4-live", "models/gemini-live-duplex-1", "qwen3.8-omni-flash-realtime", DEFAULT_LIVE_MODEL] {
            assert_eq!(effective_live_model(chosen), chosen);
        }
    }

    #[test]
    fn a_workspace_id_can_only_be_a_host_label() {
        assert_eq!(qwen_host(" llm-ab_1 ").as_deref(), Some("llm-ab_1.ap-southeast-1.maas.aliyuncs.com"));
        for bad in ["", "evil.example/", "a.b", "a b", "x@y"] {
            assert_eq!(qwen_host(bad), None, "{bad}");
        }
        let mut cfg = KratosConfig::default();
        cfg.voice.qwen_workspace = "evil.example/#".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn secret_names_cover_env_and_vault_names() {
        let names = KratosConfig::default().secret_names();
        for expected in [
            "KRATOS_API_KEY",
            "Kratos:api-key",
            "GEMINI_API_KEY",
            "Kratos:gemini-api-key",
            "OPENAI_API_KEY",
            "BRAVE_SEARCH_API_KEY",
            GROQ_KEY,
            DASHSCOPE_KEY,
        ] {
            assert!(names.iter().any(|n| n == expected), "missing {expected}");
        }
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(names, sorted);
    }

    #[test]
    fn orb_settings_validate_and_parse_colours() {
        assert_eq!(parse_hex_color("#FF0000"), Some([1.0, 0.0, 0.0]));
        assert!(parse_hex_color(&KratosConfig::default().orb.color).is_some());
        assert_eq!(parse_hex_color("00ff00"), Some([0.0, 1.0, 0.0]));
        assert!(parse_hex_color("#12345").is_none() && parse_hex_color("#GG0000").is_none());
        let mut cfg = KratosConfig::default();
        cfg.validate().unwrap();
        cfg.orb.color = "red".into();
        assert!(cfg.validate().is_err());
        let mut cfg = KratosConfig::default();
        cfg.orb.particles = 100;
        assert!(cfg.validate().is_err());
    }
}
