//! Wake & startup preferences: the settings behind the HUD's WAKE · STARTUP
//! sheet (opened from SETTINGS) — wake word, speech-to-text route, Start
//! with Windows, the morning briefing, the activity log and the wake
//! sequence. [`WakePrefs`] travels in [`crate::SettingsSnapshot::wake`] and
//! back in `HudCommand::SaveWake`; [`apply_to_toml`] writes it into
//! kratos.toml in place (comments and layout kept), like the main panel.

use crate::config::KratosConfig;
use crate::settings::validate_url;
use serde::{Deserialize, Serialize};

/// Speech-to-text routes offered by the sheet (`[voice].stt_provider`).
pub const STT_ROUTES: [&str; 3] = ["gemini_live", "windows_speech", "whisper"];
/// What the sheet calls them.
pub const STT_LABELS: [&str; 3] = ["GEMINI LIVE", "WINDOWS", "WHISPER SERVER"];
/// One line under each route.
pub const STT_HINTS: [&str; 3] = [
    "Online, best · needs the free Gemini key",
    "Built into Windows · no key · turn on online speech recognition",
    "Advanced · your own Whisper-compatible server URL",
];

/// Everything the WAKE · STARTUP sheet shows and edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WakePrefs {
    /// `[voice].voice_mode == "wake_word"`.
    pub wake_word: bool,
    /// `[general].wake_word`: the phrase enrolled and listened for.
    pub phrase: String,
    /// `[voice].wake_sensitivity`.
    pub sensitivity: String,
    /// `[voice].stt_provider` (one of [`STT_ROUTES`]; others are shown as Gemini).
    pub stt_provider: String,
    /// `[voice].whisper_url`.
    pub whisper_url: String,
    /// `[general].startup`: Start with Windows.
    pub start_with_windows: bool,
    /// `[general].startup_briefing`.
    pub startup_briefing: bool,
    /// `[general].activity_log`: Remember my activity.
    pub activity_log: bool,
    /// `[hud].wake_animation`.
    pub wake_animation: bool,
    /// `[hud].reduce_motion`.
    pub reduce_motion: bool,
    /// Snapshot only: wake word templates are enrolled on this PC.
    pub enrolled: bool,
    /// Snapshot only: the Run entry exists and Windows has not disabled it.
    pub startup_registered: bool,
}

impl Default for WakePrefs {
    fn default() -> Self {
        Self::from_config(&KratosConfig::default())
    }
}

/// A wake phrase the spotter can be enrolled with: 1-3 words, 2-24 letters.
/// Hindi vowel signs and joined letters are marks, not letters, but belong to a word.
pub fn valid_phrase(phrase: &str) -> bool {
    let p = phrase.trim();
    let letters = p.chars().filter(|c| c.is_alphabetic()).count();
    let words = p.split_whitespace().count();
    let fits = |c: char| c.is_alphabetic() || matches!(c, ' ' | '-' | '\'' | '\u{0900}'..='\u{0963}');
    (2..=24).contains(&letters) && (1..=3).contains(&words) && p.chars().all(fits)
}

impl WakePrefs {
    pub fn from_config(cfg: &KratosConfig) -> Self {
        let stt = cfg.voice.stt_provider.trim().to_ascii_lowercase();
        Self {
            wake_word: cfg.voice.voice_mode == "wake_word",
            phrase: cfg.general.wake_word.trim().to_string(),
            sensitivity: cfg.voice.wake_sensitivity.clone(),
            stt_provider: match stt.as_str() {
                "windows_speech" => "windows_speech".into(),
                "whisper" | "openai_stt" => "whisper".into(),
                _ => "gemini_live".into(),
            },
            whisper_url: cfg.voice.whisper_url.clone(),
            start_with_windows: cfg.general.startup,
            startup_briefing: cfg.general.startup_briefing,
            activity_log: cfg.general.activity_log,
            wake_animation: cfg.hud.wake_animation,
            reduce_motion: cfg.hud.reduce_motion,
            enrolled: false,
            startup_registered: false,
        }
    }

    /// Index of the STT route in [`STT_ROUTES`].
    pub fn stt_index(&self) -> usize {
        STT_ROUTES.iter().position(|r| *r == self.stt_provider).unwrap_or(0)
    }

    /// Check and normalize in place.
    pub fn validate(&mut self) -> Result<(), String> {
        self.phrase = self.phrase.split_whitespace().collect::<Vec<_>>().join(" ");
        if !valid_phrase(&self.phrase) {
            return Err(format!("wake phrase `{}` must be 1-3 words of letters (2-24 letters)", self.phrase));
        }
        self.sensitivity = self.sensitivity.trim().to_ascii_lowercase();
        if !crate::voicelock::SENSITIVITIES.contains(&self.sensitivity.as_str()) {
            return Err(format!("wake sensitivity must be strict, normal or relaxed, not `{}`", self.sensitivity));
        }
        if !STT_ROUTES.contains(&self.stt_provider.as_str()) {
            return Err(format!("speech-to-text must be one of {}, not `{}`", STT_ROUTES.join(", "), self.stt_provider));
        }
        if self.stt_provider == "whisper" || !self.whisper_url.trim().is_empty() {
            self.whisper_url = validate_url(&self.whisper_url).map_err(|e| format!("Whisper server URL {e}"))?;
        }
        Ok(())
    }
}

/// Write `prefs` into a kratos.toml document (`None` = no file yet), keeping
/// everything else. `voice_mode` switches to `wake_word` when the wake word is
/// on, and back to `push_to_talk` when it is turned off from `wake_word`.
pub fn apply_to_toml(existing: Option<&str>, prefs: &WakePrefs) -> Result<String, String> {
    use toml_edit::{value, DocumentMut};
    let mut prefs = prefs.clone();
    prefs.validate()?;
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?,
        None => DocumentMut::new(),
    };
    let current = match existing {
        Some(text) => KratosConfig::from_toml(text).map_err(|e| e.to_string())?,
        None => KratosConfig::default(),
    };
    let mut set = |section: &str, key: &str, mut item: toml_edit::Item| -> Result<(), String> {
        let table = doc.entry(section).or_insert(toml_edit::table());
        let table = table.as_table_like_mut().ok_or_else(|| format!("[{section}] in kratos.toml is not a table"))?;
        // the owner's comment behind the value stays
        if let (Some(old), Some(new)) = (table.get(key).and_then(|o| o.as_value()), item.as_value_mut()) {
            *new.decor_mut() = old.decor().clone();
        }
        table.insert(key, item);
        Ok(())
    };
    let mode = match (prefs.wake_word, current.voice.voice_mode.as_str()) {
        (true, _) => "wake_word",
        (false, "wake_word") => "push_to_talk",
        (false, other) => other,
    };
    set("voice", "voice_mode", value(mode))?;
    set("general", "wake_word", value(prefs.phrase.as_str()))?;
    set("voice", "wake_sensitivity", value(prefs.sensitivity.as_str()))?;
    // keep `openai_stt` (a hosted Whisper) when the sheet shows it as the Whisper route
    let keep_openai = prefs.stt_provider == "whisper" && current.voice.stt_provider == "openai_stt";
    if !keep_openai {
        set("voice", "stt_provider", value(prefs.stt_provider.as_str()))?;
    }
    // an emptied address is written too, or the old one would come back
    if !prefs.whisper_url.trim().is_empty() || !current.voice.whisper_url.trim().is_empty() {
        set("voice", "whisper_url", value(prefs.whisper_url.trim()))?;
    }
    set("general", "startup", value(prefs.start_with_windows))?;
    set("general", "startup_briefing", value(prefs.startup_briefing))?;
    set("general", "activity_log", value(prefs.activity_log))?;
    set("hud", "wake_animation", value(prefs.wake_animation))?;
    set("hud", "reduce_motion", value(prefs.reduce_motion))?;
    let text = doc.to_string();
    KratosConfig::from_toml(&text).map_err(|e| format!("the new settings do not validate: {e}"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_config_defaults() {
        let p = WakePrefs::default();
        assert!(!p.wake_word && p.startup_briefing && !p.activity_log && p.wake_animation && !p.reduce_motion && !p.start_with_windows);
        assert_eq!((p.phrase.as_str(), p.sensitivity.as_str(), p.stt_provider.as_str()), ("kratos", "normal", "gemini_live"));
        assert_eq!(p.stt_index(), 0);
        let cfg = KratosConfig::default();
        assert!(cfg.general.startup_briefing && !cfg.general.activity_log && cfg.hud.wake_animation && !cfg.hud.reduce_motion);
        assert_eq!(cfg.voice.wake_sensitivity, "normal");
    }

    #[test]
    fn phrases_and_routes_are_validated() {
        assert!(valid_phrase("KRATOS") && valid_phrase("hey kratos") && valid_phrase("Jarvis"));
        for hindi in ["क्रेटोस", "कृष्णा", "ज़ारा", "हे कृष्णा"] {
            assert!(valid_phrase(hindi), "{hindi}");
        }
        assert!(!valid_phrase("कृष्णा।") && !valid_phrase("कृष्णा १"));
        assert!(
            !valid_phrase("")
                && !valid_phrase("k")
                && !valid_phrase("one two three four")
                && !valid_phrase("kratos!")
                && !valid_phrase("r2d2")
        );
        let mut p = WakePrefs { phrase: "  hey   kratos ".into(), sensitivity: "RELAXED".into(), ..WakePrefs::default() };
        p.validate().unwrap();
        assert_eq!((p.phrase.as_str(), p.sensitivity.as_str()), ("hey kratos", "relaxed"));
        let mut bad = WakePrefs { stt_provider: "telepathy".into(), ..WakePrefs::default() };
        assert!(bad.validate().is_err());
        let mut no_url = WakePrefs { stt_provider: "whisper".into(), whisper_url: "".into(), ..WakePrefs::default() };
        assert!(no_url.validate().unwrap_err().contains("Whisper server URL"));
    }

    #[test]
    fn writes_toml_in_place_and_round_trips() {
        let existing = "# my config\n[general]\nuser_name = \"Dex\"\n\n[voice]\nvoice_mode = \"continuous\"\n";
        let prefs = WakePrefs {
            wake_word: true,
            phrase: "KRATOS".into(),
            stt_provider: "windows_speech".into(),
            start_with_windows: true,
            activity_log: false,
            reduce_motion: true,
            ..WakePrefs::default()
        };
        let text = apply_to_toml(Some(existing), &prefs).unwrap();
        assert!(text.starts_with("# my config"), "comments kept");
        let cfg = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(cfg.general.user_name, "Dex");
        assert_eq!(cfg.voice.voice_mode, "wake_word");
        assert_eq!(cfg.general.wake_word, "KRATOS");
        assert_eq!(cfg.voice.stt_provider, "windows_speech");
        assert!(cfg.general.startup && !cfg.general.activity_log && cfg.hud.reduce_motion);
        let mut back = WakePrefs::from_config(&cfg);
        assert_eq!((back.wake_word, back.stt_index()), (true, 1));
        // turning the wake word off returns to push-to-talk; another mode is left alone
        back.wake_word = false;
        let off = KratosConfig::from_toml(&apply_to_toml(Some(&text), &back).unwrap()).unwrap();
        assert_eq!(off.voice.voice_mode, "push_to_talk");
        let cont = KratosConfig::from_toml(&apply_to_toml(Some(existing), &WakePrefs::default()).unwrap()).unwrap();
        assert_eq!(cont.voice.voice_mode, "continuous");
        // a hosted Whisper (openai_stt) stays as it is
        let hosted = "[voice]\nstt_provider = \"openai_stt\"\n";
        let p = WakePrefs { stt_provider: "whisper".into(), ..WakePrefs::from_config(&KratosConfig::from_toml(hosted).unwrap()) };
        let kept = KratosConfig::from_toml(&apply_to_toml(Some(hosted), &p).unwrap()).unwrap();
        assert_eq!(kept.voice.stt_provider, "openai_stt");
        assert!(apply_to_toml(None, &WakePrefs::default()).is_ok());
    }

    #[test]
    fn comments_behind_values_stay_and_an_emptied_address_is_gone() {
        let existing =
            "[voice]\nvoice_mode = \"push_to_talk\" # my note\nwhisper_url = \"http://127.0.0.1:9000/v1/audio/transcriptions\" # old box\n";
        let mut prefs = WakePrefs::from_config(&KratosConfig::from_toml(existing).unwrap());
        prefs.wake_word = true;
        prefs.whisper_url = String::new();
        let text = apply_to_toml(Some(existing), &prefs).unwrap();
        assert!(text.contains("voice_mode = \"wake_word\" # my note"), "{text}");
        assert!(text.contains("whisper_url = \"\" # old box"), "{text}");
        assert!(KratosConfig::from_toml(&text).unwrap().voice.whisper_url.is_empty());
        // the built-in address can be cleared as well
        let none = apply_to_toml(None, &WakePrefs { whisper_url: String::new(), ..WakePrefs::default() }).unwrap();
        assert!(KratosConfig::from_toml(&none).unwrap().voice.whisper_url.is_empty());
    }

    #[test]
    fn config_validation_covers_the_new_fields() {
        let mut cfg = KratosConfig::default();
        cfg.voice.voice_mode = "wake_word".into();
        assert!(cfg.validate().is_ok());
        cfg.voice.voice_mode = "auto".into();
        assert!(cfg.validate().is_ok(), "auto is an alias of continuous");
        cfg.voice.wake_sensitivity = "paranoid".into();
        assert!(cfg.validate().is_err());
        cfg.voice.wake_sensitivity = "strict".into();
        cfg.voice.voice_mode = "wake_word".into();
        cfg.general.wake_word = "x".into();
        assert!(cfg.validate().is_err(), "a one-letter wake phrase cannot be enrolled");
        let parsed = KratosConfig::from_toml(
            "[general]\nstartup_briefing = false\nactivity_log = false\n[voice]\nvoice_mode = \"wake_word\"\nwake_sensitivity = \"relaxed\"\n[hud]\nwake_animation = false\nreduce_motion = true\n",
        )
        .unwrap();
        assert!(!parsed.general.startup_briefing && !parsed.general.activity_log && !parsed.hud.wake_animation && parsed.hud.reduce_motion);
        assert_eq!((parsed.voice.voice_mode.as_str(), parsed.voice.wake_sensitivity.as_str()), ("wake_word", "relaxed"));
    }
}
