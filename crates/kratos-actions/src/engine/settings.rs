//! `kratos_settings`: KRATOS reads and changes its own settings.
//!
//! * `get` (read lane) returns what the SETTINGS panel shows — never a key
//!   value, only whether each key is set — plus Autopilot, the confirmation
//!   tier and the memory mode.
//! * `set` (effect lane) goes through the same path as the panel: the app
//!   installs a [`SettingsPort`] that validates, edits kratos.toml in place,
//!   hot-reloads and refreshes the HUD. Without the app (an embedded engine)
//!   the change is written to kratos.toml and applies at the next start.
//!
//! Never: reading or writing a secret, switching off the voice lock, or
//! pointing the brain at another endpoint. Turning Autopilot on or lowering
//! the confirmation tier needs the local HUD hold, is refused for anything
//! but a local directive (MCP, relay and routines never can) and is refused
//! from inside a skill or macro. Turning Autopilot off is always allowed.

use super::{outcome, Args, CapabilityEngine, DEPTH};
use kratos_core::autopilot::{self, Origin, SETTINGS_TOOL};
use kratos_core::settings::{validate_update, SettingsSnapshot, SettingsUpdate, GEMINI_VOICES, KEY_SLOTS};
use kratos_core::{CapabilityOutcome, FeedKind, KratosError, Result, ToastLevel};
use serde_json::{json, Value};
use std::cell::Cell;
use std::sync::atomic::Ordering;

/// The app's side of the settings tool: the SETTINGS panel's own save path.
pub trait SettingsPort: Send + Sync {
    /// What the SETTINGS panel would show now (live configuration).
    fn snapshot(&self) -> SettingsSnapshot;
    /// Validate, write kratos.toml, hot-reload and refresh the HUD. Returns the voice route.
    fn apply(&self, update: SettingsUpdate) -> std::result::Result<String, String>;
    /// Edit kratos.toml (current text in, new text out), serialized with every other save.
    fn edit_config(&self, edit: &dyn Fn(Option<&str>) -> std::result::Result<String, String>) -> std::result::Result<(), String>;
}

/// Keys `set` accepts (canonical names).
pub const SETTABLE: &[&str] = &[
    "autopilot",
    "confirm_destructive",
    "memory_mode",
    "orb_color",
    "voice",
    "tts_voice",
    "gemini_voice",
    "voice_mode",
    "speak_replies",
    "style",
    "tts_rate",
    "tts_pitch",
    "ptt_hotkey",
    "agent_cursor",
    "patience_ms",
    "rewind_history",
    "receipts",
    "pointer_trail",
    // [sense]
    "natural_pause",
    "sounds",
    "sound_volume",
    "etas",
    "habit_offers",
    "away_card",
    "away_after_mins",
    "clipboard_guard",
    "throw_window",
];

/// Orb colour names → `#RRGGBB` (the panel's swatches plus everyday names).
const COLOURS: &[(&str, &str)] = &[
    ("cyan", "#00E5FF"),
    ("aqua", "#00E5FF"),
    ("red", "#FF3B1F"),
    ("green", "#34FF7A"),
    ("amber", "#FFC23D"),
    ("gold", "#FFC23D"),
    ("yellow", "#FFC23D"),
    ("purple", "#A66BFF"),
    ("violet", "#A66BFF"),
    ("white", "#F4F8FF"),
    ("blue", "#2F7BFF"),
    ("orange", "#FF7A1A"),
    ("pink", "#FF4FA3"),
    ("magenta", "#FF3BD4"),
    ("teal", "#00C2A8"),
];

/// `blue` → `#2F7BFF`; a `#RRGGBB` value passes through.
pub fn colour_hex(name: &str) -> Option<String> {
    let n = name.trim().to_ascii_lowercase();
    if let Some((_, hex)) = COLOURS.iter().find(|(c, _)| *c == n) {
        return Some((*hex).to_string());
    }
    kratos_core::config::parse_hex_color(&n).map(|_| format!("#{}", n.trim_start_matches('#').to_ascii_uppercase()))
}

/// The colour names a sentence may use ("make the orb blue").
pub fn colour_names() -> impl Iterator<Item = &'static str> {
    COLOURS.iter().map(|(c, _)| *c)
}

fn canonical(key: &str) -> String {
    let k = key.trim().to_ascii_lowercase().replace([' ', '-', '.'], "_");
    match k.as_str() {
        "orb" | "orb_colour" | "orb_colour_hex" | "color" | "colour" => "orb_color".into(),
        "memory" | "memory_on" | "mode_memory" => "memory_mode".into(),
        "confirmations" | "confirm" => "confirm_destructive".into(),
        "reply_style" | "persona_style" => "style".into(),
        "hotkey" | "push_to_talk_hotkey" => "ptt_hotkey".into(),
        "onecore_voice" | "windows_voice" => "tts_voice".into(),
        "ghost_cursor" | "cursor" => "agent_cursor".into(),
        "rewind" | "undo_history" => "rewind_history".into(),
        "receipt" | "receipt_history" => "receipts".into(),
        "pointing" | "this_and_there" => "pointer_trail".into(),
        "sound" | "cues" => "sounds".into(),
        "volume_of_sounds" | "cue_volume" => "sound_volume".into(),
        _ => k,
    }
}

/// Why a key is off limits for the tool, if it is.
fn forbidden(key: &str) -> Option<String> {
    let k = key.trim().to_ascii_lowercase().replace([' ', '-', '.'], "_");
    // `gemini_voice` names a voice, not the Gemini key
    if SETTABLE.contains(&canonical(&k).as_str()) {
        return None;
    }
    // `hotkey` is the push-to-talk shortcut, not a credential
    let plain = k.replace("hotkey", "");
    let secret = KEY_SLOTS.iter().any(|s| k == s.id || k.starts_with(&format!("{}_", s.id)))
        || ["key", "token", "secret", "password", "passwd", "credential", "vault", "login"].iter().any(|w| plain.contains(w));
    if secret {
        return Some("Secrets are never read or set by my tools. Enter keys in the SETTINGS panel; they go straight to the vault.".into());
    }
    if k.contains("voice_lock") || k.contains("voicelock") || k == "voiceprint" {
        return Some("The voice lock is changed only in the SETTINGS panel, never by a tool.".into());
    }
    if k.contains("ollama") || k.contains("base_url") || k.contains("brain") || k.contains("endpoint") || k.contains("provider") {
        return Some(
            "The brain endpoint is changed only in the SETTINGS panel: pointing it elsewhere would send your conversation there.".into(),
        );
    }
    if k.contains("safety") || k.contains("deadband") || k.contains("double_esc") || k.contains("pause_on") || k.contains("stop") {
        return Some("Safety brakes are not adjustable by a tool.".into());
    }
    None
}

fn bool_of(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => Some(n.as_f64().unwrap_or(0.0) != 0.0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "enable" | "enabled" | "1" => Some(true),
            "false" | "off" | "no" | "disable" | "disabled" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn is_cycle(word: &str) -> bool {
    matches!(word.trim().to_ascii_lowercase().as_str(), "" | "next" | "cycle" | "another" | "different" | "other" | "change" | "switch")
}

/// The pairs a `set` call asks for: `{key, value}` and/or `{changes: {...}}` / `{settings: {...}}`.
fn requested(a: &Args) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    if let Some(key) = a.str("key").or_else(|| a.str("setting")).or_else(|| a.str("name")) {
        out.push((key, a.0.get("value").cloned().unwrap_or(Value::Null)));
    }
    for field in ["changes", "settings", "values"] {
        if let Some(Value::Object(map)) = a.0.get(field) {
            out.extend(map.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    out
}

impl CapabilityEngine {
    /// Install (or remove) the app's settings save path.
    pub fn set_settings_port(&self, port: Option<std::sync::Arc<dyn SettingsPort>>) {
        if let Ok(mut slot) = self.settings_port.write() {
            *slot = port;
        }
    }

    fn settings_port(&self) -> Option<std::sync::Arc<dyn SettingsPort>> {
        self.settings_port.read().ok().and_then(|p| p.clone())
    }

    /// The live `[safety].confirm_destructive` (the settings tool changes it without a restart).
    pub fn confirm_destructive(&self) -> bool {
        self.confirm_destructive.load(Ordering::SeqCst)
    }

    fn settings_snapshot(&self) -> SettingsSnapshot {
        if let Some(port) = self.settings_port() {
            return port.snapshot();
        }
        let cfg = &self.ctx.config;
        let mut snap = SettingsSnapshot::from_config(cfg, |n| self.ctx.secrets.has(n), "", "", cfg.voice.speak_replies, "");
        snap.voices = self
            .ctx
            .hooks
            .system_control("voices", &Value::Null)
            .ok()
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
            .unwrap_or_default();
        snap
    }

    /// Edit kratos.toml through the app (serialized, hot reload) or directly.
    pub(crate) fn edit_config(&self, edit: &dyn Fn(Option<&str>) -> std::result::Result<String, String>) -> Result<bool> {
        if let Some(port) = self.settings_port() {
            port.edit_config(edit).map_err(KratosError::Denied)?;
            return Ok(true);
        }
        let path = &self.ctx.config_path;
        let existing = match std::fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(KratosError::Io(e)),
        };
        let text = edit(existing.as_deref()).map_err(KratosError::Denied)?;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text)?;
        Ok(false)
    }

    /// The `kratos_settings` tool.
    pub(crate) fn kratos_settings(&self, args: &Value, confirmed: bool) -> CapabilityOutcome {
        let a = Args(args);
        let op = if a.0.get("value").is_some() || a.0.get("changes").is_some() || a.0.get("settings").is_some() {
            a.op("set")
        } else {
            a.op("get")
        };
        let result = match op.as_str() {
            "get" | "list" | "show" | "read" => self.settings_get(),
            "set" | "change" | "update" | "toggle" if !confirmed && autopilot::current() == Origin::Phone => {
                Err(KratosError::Denied("a phone cannot change my settings; change them on this PC".into()))
            }
            "set" | "change" | "update" | "toggle" => self.settings_set(&a, confirmed),
            other => Err(KratosError::Denied(format!("kratos_settings has no operation `{other}`; operations: get | set {{key, value}}"))),
        };
        match result {
            Ok(out) => out,
            Err(KratosError::Denied(msg)) => CapabilityOutcome {
                ok: false,
                summary: format!("Settings: {msg}"),
                data: json!({ "error": "denied" }),
                needs_confirmation: false,
            },
            Err(err) => CapabilityOutcome::error(format!("Settings: {err}")),
        }
    }

    fn settings_get(&self) -> Result<CapabilityOutcome> {
        let snap = self.settings_snapshot();
        let keys: serde_json::Map<String, Value> = snap.keys.iter().map(|k| (k.id.clone(), json!(k.set))).collect();
        let data = json!({
            "autopilot": self.ctx.gate.autopilot(),
            "confirm_destructive": self.confirm_destructive(),
            "memory_mode": self.mind.mode().as_str(),
            "orb_color": snap.orb_color,
            "voice_route": snap.voice_route,
            "voice_mode": snap.voice_mode,
            "speak_replies": snap.speak_replies,
            "gemini_voice": snap.gemini_voice,
            "tts_voice": snap.tts_voice,
            "voices": snap.voices,
            "style": snap.style,
            "tts_rate": snap.tts_rate,
            "tts_pitch": snap.tts_pitch,
            "ptt_hotkey": snap.ptt_hotkey,
            "agent_cursor": snap.agent_cursor,
            "patience_ms": snap.patience_ms,
            "voice_lock": snap.voice_lock,
            "sense": self.sense.config(),
            "keys_set": keys,
            "rewind_history": self.signature.history().rewind,
            "receipts": self.signature.history().receipts,
            "pointer_trail": self.signature.history().pointer,
            "settable": SETTABLE,
        });
        let summary = format!(
            "Autopilot {}, memory {}, orb {}, voice {}, style {}.",
            if self.ctx.gate.autopilot() { "on" } else { "off" },
            self.mind.mode().as_str().replace('_', "-"),
            snap.orb_color,
            if snap.tts_voice.is_empty() { snap.gemini_voice.as_str() } else { snap.tts_voice.as_str() },
            snap.style
        );
        outcome(summary, data)
    }

    fn settings_set(&self, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
        let pairs = requested(a);
        if pairs.is_empty() {
            return Err(KratosError::Denied(format!("`key` and `value` are required; settable keys: {}", SETTABLE.join(", "))));
        }
        let mut panel: Vec<(String, Value)> = Vec::new();
        let mut said = Vec::new();
        let mut data = serde_json::Map::new();
        for (raw, value) in &pairs {
            if let Some(why) = forbidden(raw) {
                return Err(KratosError::Denied(why));
            }
            let key = canonical(raw);
            match key.as_str() {
                "autopilot" | "confirm_destructive" => {
                    let on = bool_of(value).ok_or_else(|| KratosError::Denied(format!("`{key}` takes on or off")))?;
                    // Pairs are applied one by one; a held one ends the call.
                    if let Some(held) = self.safety_switch(&key, on, confirmed)? {
                        return Ok(held);
                    }
                    data.insert(key.clone(), json!(on));
                    said.push(match (key.as_str(), on) {
                        ("autopilot", true) => "Autopilot is on: I'll skip the hold for tasks you start, but still ask before payments, permanent deletion or switching off antivirus or the firewall.".to_string(),
                        ("autopilot", false) => "Autopilot is off. Every risky step waits for your hold again.".to_string(),
                        (_, true) => "Reversible actions will ask for your hold again.".to_string(),
                        _ => "Reversible actions no longer ask; irreversible ones still do.".to_string(),
                    });
                }
                "memory_mode" => {
                    let mode = match bool_of(value) {
                        Some(true) => "long_term".to_string(),
                        Some(false) => "off".to_string(),
                        None => text_of(value),
                    };
                    let out = self.dispatch("cerebro_memory", &json!({ "op": "mode", "mode": mode }), confirmed)?;
                    if !out.ok {
                        return Ok(out);
                    }
                    data.insert(key.clone(), json!(self.mind.mode().as_str()));
                    said.push(out.summary);
                }
                "rewind_history" | "receipts" | "pointer_trail" => {
                    let on = bool_of(value).ok_or_else(|| KratosError::Denied(format!("`{key}` takes on or off")))?;
                    // switching the record of what was done off is the owner's call alone
                    if !on && key != "pointer_trail" {
                        // a held card runs without an origin: the hold itself was local
                        if !confirmed && !autopilot::current().is_local_user() {
                            return Err(KratosError::Denied(format!("only you, at this PC, can turn {key} off")));
                        }
                        let card = json!({ "op": "set", "key": key, "value": false });
                        let summary = format!("Turn {} off", key.replace('_', " "));
                        let reason = "What I do from then on can't be undone or shown.".to_string();
                        if let Some(p) = self.confirm_always(confirmed, kratos_core::autopilot::SETTINGS_TOOL, &card, summary, reason) {
                            return Ok(p);
                        }
                    }
                    said.push(self.history_switch(&key, on)?);
                    data.insert(key.clone(), json!(on));
                }
                k if kratos_core::sense::KEYS.contains(&k) => {
                    if let Some(held) = self.sense_hold(k, value, confirmed)? {
                        return Ok(held);
                    }
                    said.push(self.sense_setting(k, value)?);
                    data.insert(key.clone(), value.clone());
                }
                _ if SETTABLE.contains(&key.as_str()) => panel.push((key, value.clone())),
                _ => {
                    return Err(KratosError::Denied(format!(
                        "`{raw}` is not a setting I can change; settable keys: {}",
                        SETTABLE.join(", ")
                    )));
                }
            }
        }
        if !panel.is_empty() {
            let snap = self.settings_snapshot();
            let mut update = SettingsUpdate::from_snapshot(&snap);
            for (key, value) in &panel {
                said.push(patch(&mut update, &snap, key, value).map_err(KratosError::Denied)?);
                data.insert(key.clone(), value.clone());
            }
            validate_update(&mut update).map_err(KratosError::Denied)?;
            match self.settings_port() {
                Some(port) => {
                    port.apply(update).map_err(KratosError::Denied)?;
                }
                None => {
                    self.edit_config(&|existing| kratos_core::settings::apply_to_toml(existing, &update))?;
                    said.push("Saved to kratos.toml; it applies at the next start.".into());
                }
            }
        }
        let summary = said.join(" ");
        self.ctx.bus.feed(FeedKind::Info, "Settings", kratos_core::safety::redact_secrets(&summary), Some(true), None);
        outcome(summary, Value::Object(data))
    }

    /// Autopilot and the confirmation tier. Lowering either needs a local
    /// directive and the HUD hold; raising either is always allowed.
    fn safety_switch(&self, key: &str, on: bool, confirmed: bool) -> Result<Option<CapabilityOutcome>> {
        let lowers = (key == "autopilot" && on) || (key == "confirm_destructive" && !on);
        // depth 0 = called directly (or from the HUD ticket), not from a skill / macro step
        if lowers && DEPTH.with(Cell::get) > 0 {
            return Err(KratosError::Denied("my confirmations cannot be lowered from inside a skill or macro".into()));
        }
        if lowers && !confirmed {
            let origin = autopilot::current();
            if !origin.is_local_user() {
                let who = match origin {
                    Origin::Mcp => "an MCP client",
                    Origin::Relay => "the remote relay",
                    Origin::Routine => "a routine",
                    _ => "an unknown source",
                };
                return Err(KratosError::Denied(format!(
                    "this request came from {who}. Only you, locally by voice or in the HUD, can lower my confirmations"
                )));
            }
            let summary =
                if key == "autopilot" { "Turn Autopilot on".to_string() } else { "Stop asking before reversible actions".to_string() };
            let reason = if key == "autopilot" {
                "Autopilot skips your hold for tasks you start (payments, permanent deletion and switching off antivirus or the firewall still ask). It switches off on any hard stop.".to_string()
            } else {
                "Reversible actions (moving files, closing windows, forgetting a memory) would run without your hold.".to_string()
            };
            let pinned = json!({ "op": "set", "key": key, "value": on });
            // Straight to the gate: Autopilot itself never approves this.
            return Ok(Some(self.file_confirmation(SETTINGS_TOOL, &pinned, summary, reason)));
        }
        if key == "autopilot" {
            let was = self.ctx.gate.set_autopilot(on);
            if was != on {
                let (level, title) = if on { (ToastLevel::Warning, "Autopilot ON") } else { (ToastLevel::Info, "Autopilot off") };
                self.ctx.bus.toast(level, title);
                self.ctx.bus.feed(
                    FeedKind::Safety,
                    title,
                    if on {
                        "Holds skipped for your own tasks; money, permanent deletion and security switches still ask."
                    } else {
                        "Every risky step asks again."
                    },
                    Some(true),
                    None,
                );
            }
        } else {
            self.edit_config(&|existing| kratos_core::settings::set_confirm_destructive_in_toml(existing, on))?;
            self.confirm_destructive.store(on, Ordering::SeqCst);
        }
        Ok(None)
    }
}

/// Apply one panel setting to `update`; returns the sentence to say.
fn patch(update: &mut SettingsUpdate, snap: &SettingsSnapshot, key: &str, value: &Value) -> std::result::Result<String, String> {
    let text = text_of(value);
    match key {
        "orb_color" => {
            let hex = colour_hex(&text).ok_or_else(|| {
                format!("`{text}` is not a colour I know; try {} or #RRGGBB", colour_names().collect::<Vec<_>>().join(", "))
            })?;
            update.orb_color = hex.clone();
            Ok(format!("Orb colour set to {}.", if text.starts_with('#') { hex } else { text.to_ascii_lowercase() }))
        }
        "voice" | "tts_voice" | "gemini_voice" => {
            let gemini = match key {
                "gemini_voice" => true,
                "tts_voice" => false,
                _ => snap.voice_route.to_ascii_lowercase().contains("gemini"),
            };
            let (list, current): (Vec<String>, &str) = if gemini {
                (GEMINI_VOICES.iter().map(|v| v.to_string()).collect(), snap.gemini_voice.as_str())
            } else {
                (snap.voices.clone(), snap.tts_voice.as_str())
            };
            let chosen = if is_cycle(&text) {
                if list.is_empty() {
                    return Err("no installed voices to switch between".into());
                }
                let at = list.iter().position(|v| v.eq_ignore_ascii_case(current));
                list[at.map_or(0, |i| (i + 1) % list.len())].clone()
            } else {
                let want = text.to_ascii_lowercase();
                list.iter()
                    .find(|v| v.to_ascii_lowercase() == want)
                    .or_else(|| list.iter().find(|v| v.to_ascii_lowercase().contains(&want)))
                    .cloned()
                    .ok_or_else(|| format!("no voice named `{text}`; voices: {}", list.join(", ")))?
            };
            if gemini {
                update.gemini_voice = chosen.clone();
            } else {
                update.tts_voice = chosen.clone();
            }
            Ok(format!("Voice changed to {chosen}."))
        }
        "voice_mode" => {
            update.voice_mode = text.to_ascii_lowercase().replace([' ', '-'], "_");
            Ok(format!("Voice mode set to {}.", update.voice_mode.replace('_', " ")))
        }
        "speak_replies" | "agent_cursor" => {
            let on = bool_of(value).ok_or_else(|| format!("`{key}` takes on or off"))?;
            if key == "speak_replies" {
                update.speak_replies = on;
            } else {
                update.agent_cursor = on;
            }
            Ok(format!("{} {}.", if key == "speak_replies" { "Spoken replies" } else { "Ghost cursor" }, if on { "on" } else { "off" }))
        }
        "style" => {
            update.style = text.to_ascii_lowercase();
            Ok(format!("Reply style set to {}.", update.style))
        }
        "tts_rate" | "tts_pitch" => {
            let n = value.as_f64().or_else(|| text.parse::<f64>().ok()).ok_or_else(|| format!("`{key}` takes a number"))? as f32;
            if key == "tts_rate" {
                update.tts_rate = n;
            } else {
                update.tts_pitch = n;
            }
            Ok(format!("{} set to {n}.", if key == "tts_rate" { "Speech rate" } else { "Speech pitch" }))
        }
        "ptt_hotkey" => {
            update.ptt_hotkey = text.clone();
            Ok(format!("Push-to-talk hotkey set to {text}."))
        }
        "patience_ms" => {
            let ms = value.as_u64().or_else(|| text.parse::<u64>().ok()).ok_or("`patience_ms` takes milliseconds")?;
            update.patience_ms = Some(u32::try_from(ms).map_err(|_| "too long".to_string())?);
            Ok(format!("I'll wait {ms} ms before I treat a pause as the end of a sentence."))
        }
        other => Err(format!("`{other}` is not a panel setting")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{mock_engine, mock_engine_with};
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Stands in for the app: records what the SETTINGS save path received.
    struct Port {
        snap: Mutex<SettingsSnapshot>,
        applied: Mutex<Vec<SettingsUpdate>>,
        toml: Mutex<Option<String>>,
    }

    impl Port {
        fn new() -> Arc<Self> {
            let cfg = kratos_core::KratosConfig::default();
            let mut snap = SettingsSnapshot::from_config(&cfg, |_| false, "offline", "windows_speech", true, "kratos.toml");
            snap.voices = vec!["Microsoft David".into(), "Microsoft Zira".into(), "Microsoft Mark".into()];
            snap.tts_voice = "Microsoft Zira".into();
            Arc::new(Self { snap: Mutex::new(snap), applied: Mutex::new(Vec::new()), toml: Mutex::new(None) })
        }
    }

    impl SettingsPort for Port {
        fn snapshot(&self) -> SettingsSnapshot {
            self.snap.lock().unwrap().clone()
        }
        fn apply(&self, update: SettingsUpdate) -> std::result::Result<String, String> {
            let mut snap = self.snap.lock().unwrap();
            snap.orb_color = update.orb_color.clone();
            snap.tts_voice = update.tts_voice.clone();
            snap.gemini_voice = update.gemini_voice.clone();
            self.applied.lock().unwrap().push(update);
            Ok("windows_speech".into())
        }
        fn edit_config(&self, edit: &dyn Fn(Option<&str>) -> std::result::Result<String, String>) -> std::result::Result<(), String> {
            let mut toml = self.toml.lock().unwrap();
            *toml = Some(edit(toml.as_deref())?);
            Ok(())
        }
    }

    fn set(e: &CapabilityEngine, key: &str, value: Value) -> CapabilityOutcome {
        e.invoke(SETTINGS_TOOL, &json!({ "op": "set", "key": key, "value": value }))
    }

    #[test]
    fn get_reads_settings_without_any_secret_value() {
        let (_d, e, _m) = mock_engine();
        let out = e.invoke(SETTINGS_TOOL, &json!({ "op": "get" }));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(out.data["autopilot"], false);
        assert!(out.data["keys_set"].as_object().unwrap().values().all(Value::is_boolean), "key presence only: {}", out.data);
        assert_eq!(kratos_core::tool_lane::lane(SETTINGS_TOOL, &json!({ "op": "get" })), kratos_core::tool_lane::Lane::Read);
    }

    #[test]
    fn secret_keys_voice_lock_and_brain_endpoint_are_refused() {
        let (_d, e, _m) = mock_engine();
        e.set_settings_port(Some(Port::new()));
        let fake = ["sk", "-", "x".repeat(20).as_str()].concat();
        for key in ["gemini", "gemini_api_key", "openai", "brave", "home_assistant", "api_key", "token", "secret", "password"] {
            let out = set(&e, key, json!(fake));
            assert!(!out.ok && out.summary.contains("Secrets are never"), "{key}: {}", out.summary);
            assert!(!out.summary.contains(&fake));
        }
        for key in ["voice_lock", "voice_lock_ptt", "voice_lock_sensitivity"] {
            let out = set(&e, key, json!(false));
            assert!(!out.ok && out.summary.contains("voice lock"), "{key}: {}", out.summary);
        }
        assert!(!set(&e, "ollama_url", json!("http://evil.example/v1")).ok);
        assert!(!set(&e, "double_esc_ms", json!(5000)).ok);
    }

    #[test]
    fn panel_settings_go_through_the_settings_save_path() {
        let (_d, e, _m) = mock_engine();
        let port = Port::new();
        e.set_settings_port(Some(port.clone()));
        let out = set(&e, "orb_color", json!("blue"));
        assert!(out.ok, "{}", out.summary);
        assert_eq!(port.applied.lock().unwrap().last().unwrap().orb_color, "#2F7BFF");
        // cycle the Windows voice: Zira → Mark → David
        let out = set(&e, "voice", json!("next"));
        assert!(out.summary.contains("Microsoft Mark"), "{}", out.summary);
        assert!(set(&e, "voice", json!("next")).summary.contains("Microsoft David"));
        assert!(set(&e, "voice", json!("zira")).summary.contains("Microsoft Zira"));
        assert!(!set(&e, "voice", json!("hal 9000")).ok);
        assert!(!set(&e, "orb_color", json!("plaid")).ok);
        assert!(!set(&e, "warp_drive", json!(true)).ok);
        let gemini = set(&e, "gemini_voice", json!("kore"));
        assert!(gemini.summary.contains("Kore"), "{}", gemini.summary);
        assert_eq!(port.applied.lock().unwrap().len(), 5);
    }

    #[test]
    fn without_the_app_a_change_is_written_to_kratos_toml() {
        let (_d, e, _m) = mock_engine();
        let out = set(&e, "orb", json!("green"));
        assert!(out.ok, "{}", out.summary);
        let cfg = kratos_core::KratosConfig::from_toml(&std::fs::read_to_string(&e.ctx.config_path).unwrap()).unwrap();
        assert_eq!(cfg.orb.color, "#34FF7A");
    }

    #[test]
    fn turning_autopilot_on_needs_a_local_directive_and_the_hold() {
        let (_d, e, _m) = mock_engine();
        // unknown origin and MCP are refused outright, nothing is filed
        for origin in [Origin::Unknown, Origin::Mcp, Origin::Relay, Origin::Routine] {
            let _o = autopilot::enter(origin);
            let out = set(&e, "autopilot", json!(true));
            assert!(!out.ok && !out.needs_confirmation, "{origin:?}: {}", out.summary);
            assert!(e.ctx.gate.pending().is_none());
        }
        assert!(!e.ctx.gate.autopilot());
        // a local directive files the hold; only the confirmed ticket switches it on
        let _o = autopilot::enter(Origin::Voice);
        let held = set(&e, "autopilot", json!("on"));
        assert!(held.needs_confirmation, "{}", held.summary);
        assert!(!e.ctx.gate.autopilot(), "nothing changes before the hold");
        let pending = e.ctx.gate.pending().unwrap();
        let ticket = e.ctx.gate.confirm_local(&pending.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        assert!(e.ctx.gate.autopilot());
        // with Autopilot on, a second lowering request still asks (Autopilot never approves itself)
        assert!(set(&e, "confirm_destructive", json!(false)).needs_confirmation);
        e.ctx.gate.cancel_local(None);
        // off is always allowed, from anywhere
        drop(_o);
        let _mcp = autopilot::enter(Origin::Mcp);
        let off = set(&e, "autopilot", json!(false));
        assert!(off.ok && !off.needs_confirmation, "{}", off.summary);
        assert!(!e.ctx.gate.autopilot());
    }

    #[test]
    fn lowering_confirmations_needs_the_hold_and_raising_them_does_not() {
        let (_d, e, _m) = mock_engine_with(|c| c.safety.confirm_destructive = true);
        let port = Port::new();
        e.set_settings_port(Some(port.clone()));
        {
            let _o = autopilot::enter(Origin::Mcp);
            assert!(!set(&e, "confirm_destructive", json!(false)).needs_confirmation, "MCP is refused, not asked");
        }
        let _o = autopilot::enter(Origin::Hud);
        assert!(set(&e, "confirmations", json!(false)).needs_confirmation);
        let ticket = e.ctx.gate.confirm_local(&e.ctx.gate.pending().unwrap().id).unwrap();
        assert!(e.execute_ticket_action(ticket.action()).unwrap().ok);
        assert!(!e.confirm_destructive());
        assert!(port.toml.lock().unwrap().as_deref().unwrap().contains("confirm_destructive = false"));
        let up = set(&e, "confirm_destructive", json!(true));
        assert!(up.ok && !up.needs_confirmation, "{}", up.summary);
        assert!(e.confirm_destructive());
    }

    #[test]
    fn memory_on_and_off_switch_the_memory_mode() {
        let (_d, e, _m) = mock_engine();
        assert!(set(&e, "memory", json!("off")).ok);
        assert_eq!(e.mind.mode(), kratos_memory::MemoryMode::Off);
        assert!(set(&e, "memory", json!(true)).ok);
        assert_eq!(e.mind.mode(), kratos_memory::MemoryMode::LongTerm);
    }

    #[test]
    fn colour_names_resolve() {
        assert_eq!(colour_hex("Blue").as_deref(), Some("#2F7BFF"));
        assert_eq!(colour_hex("#00e5ff").as_deref(), Some("#00E5FF"));
        assert!(colour_hex("plaid").is_none());
    }
}
