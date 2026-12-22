//! The seam between the runtime (brain, voice, watchers) and the native HUD.
//!
//! The HUD never calls the brain, the engine or the platform directly: it
//! renders [`KratosEvent`]s and sends [`HudCommand`]s. Audio levels are read
//! lock-free from `bus.levels` every frame.

use kratos_core::connectors::ConnectorRequest;
use kratos_core::{AssistantMode, EventBus, KratosConfig, KratosEvent, SafetyGate, SettingsSnapshot, SettingsUpdate};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

/// Requests from the HUD to the runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum HudCommand {
    /// A directive typed into the command bar.
    Directive(String),
    /// Mic button: start listening, or stop if already listening.
    VoiceToggle,
    /// Stop listening and speaking immediately (barge-in).
    VoiceInterrupt,
    /// The local hold-to-confirm gesture completed for this confirmation id.
    Confirm(String),
    /// Dismiss the pending confirmation (`None` = whatever is pending).
    Cancel(Option<String>),
    /// Release a latched hard stop (local keyboard/mouse only).
    Resume,
    /// The HUD STOP control.
    HardStop,
    /// Speak replies to typed directives aloud.
    SpeakReplies(bool),
    /// Compose and show (and speak) a fresh briefing.
    Briefing,
    /// Open the SETTINGS panel (gear chip, typed "settings", the orb menu's Settings petal).
    /// The HUD opens the panel itself; the runtime answers with a fresh
    /// [`KratosEvent::Settings`] snapshot (key presence re-read from the vault).
    OpenSettings,
    /// Apply the SETTINGS panel: keys to the DPAPI vault, the rest to kratos.toml,
    /// then hot-reload secrets, the brain chain and the voice engine.
    SaveSettings(Box<SettingsUpdate>),
    /// Speak a short sample with the configured voice (Settings › Voice › Test voice).
    TestVoice,
    /// Voice lock enrollment sheet: begin, record, stop or cancel (audio stays on this PC).
    VoiceLockEnroll(kratos_core::voicelock::EnrollStep),
    /// Settings › Voice › Reset: delete the voiceprint and switch the voice lock off.
    VoiceLockReset,
    /// Open the CONNECTORS sheet; the runtime answers with a fresh
    /// [`KratosEvent::Connectors`] snapshot.
    OpenConnectors,
    /// A CONNECTORS sheet action (connect, sign in, credentials, custom server).
    Connector(ConnectorRequest),
    /// WAKE · STARTUP sheet: save wake word, speech-to-text, Start with Windows, briefing, animation.
    SaveWake(Box<kratos_core::wakeprefs::WakePrefs>),
    /// Wake word enrollment sheet: begin (recording `phrase`), record, stop or cancel (audio stays on this PC).
    WakeEnroll { step: kratos_core::voicelock::EnrollStep, phrase: String },
    /// Delete the wake word templates and leave wake word mode.
    WakeReset,
    /// The memory sheet: open, search, switch mode, pin, delete, forget everything.
    Memory(kratos_core::memview::MemoryRequest),
    /// Settings › LEARNED: edit, delete or clear self-learn lessons.
    Learn(kratos_core::settings::LearnRequest),
    /// Settings › INSTRUCTIONS: save the owner instructions (`[persona].instructions`).
    SaveInstructions(String),
    /// Settings › ROUTINES & ALERTS.
    Routines(kratos_core::proactive::RoutinesCommand),
    /// The PHONE sheet: open, switches, pairing and paired phones.
    #[allow(dead_code)] // sent by the PHONE sheet
    Phone(kratos_core::phone::PhoneCommand),
    /// SETTINGS: the Full access switch (true = run as administrator, false = normally).
    FullAccess(bool),
    /// One Settings row: write this key to kratos.toml (read fresh, so nothing
    /// changed elsewhere is lost) and apply it.
    SetSetting { key: String, value: kratos_core::settings::SettingValue },
    /// Store (`Some`) or remove (`None`) one credential in the Windows vault.
    Secret { name: String, value: Option<kratos_core::SecretValue> },
    /// Autopilot or "Ask before risky changes". Lowering either one files the
    /// usual hold-to-approve card; this command never approves anything.
    SafetySwitch { key: String, on: bool },
    /// Settings › About: run the health checks, or copy the last report.
    Diagnostics { copy: bool },
    /// Open the settings folder, the log folder or Windows sound settings.
    OpenPlace(kratos_core::settings::Place),
    /// The HUD window is closing.
    Quit,
}

/// Static facts the HUD shows in its chrome; live values arrive as events.
#[derive(Debug, Clone, Default)]
pub struct HudInfo {
    pub version: String,
    /// "ollama · llama3.2 → gemini · gemini-flash-latest → offline"
    pub brain: String,
    /// "gemini_live · Charon", "local_stt", "unavailable · reason"
    pub voice_route: String,
    pub capabilities: usize,
    pub plugins: usize,
    pub memories: u64,
    pub host: String,
    /// What the SETTINGS panel shows at start-up (updated by [`KratosEvent::Settings`]).
    pub settings: SettingsSnapshot,
}

/// Everything `hud::run` needs.
pub struct HudLink {
    pub events: Receiver<KratosEvent>,
    /// For `set_waker` (wake the event loop on new events) and `levels`.
    pub bus: EventBus,
    pub gate: Arc<SafetyGate>,
    pub commands: Sender<HudCommand>,
    pub config: Arc<KratosConfig>,
    pub info: HudInfo,
    pub initial_mode: AssistantMode,
    /// Start minimized (sign-in startup entry).
    pub minimized: bool,
    /// Initial state of the spoken-replies toggle.
    pub speak_replies: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_types_are_send_where_needed() {
        fn assert_send<T: Send>() {}
        assert_send::<HudCommand>();
        assert_send::<Sender<HudCommand>>();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(HudCommand::Directive("status".into())).unwrap();
        assert_eq!(rx.recv().unwrap(), HudCommand::Directive("status".into()));
    }
}
