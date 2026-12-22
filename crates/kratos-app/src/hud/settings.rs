//! The SETTINGS panel model: what the Liquid Glass sheet shows and edits.
//!
//! Opened by the gear chip in the command capsule, by typing `settings`, and
//! by [`HudCommand::OpenSettings`] (the orb menu). Four sections:
//!
//! * **Keys** — Gemini (with the "free at aistudio.google.com/apikey" hint),
//!   OpenAI, Brave Search and Home Assistant. Typed or pasted values are kept
//!   only until SAVE, drawn as bullets ([`mask`]) and sent once as
//!   [`kratos_core::SecretValue`] for the DPAPI vault; the panel only ever
//!   shows "set ✓" / "not set" for stored keys.
//! * **Voice** — push-to-talk / auto, spoken replies, the Gemini Live voice,
//!   the Windows voice with rate and pitch, the hold-to-talk keys (captured by
//!   pressing them) and TEST VOICE, and the voice lock (owner-only voice:
//!   switch, sensitivity, also-in-push-to-talk, RE-ENROLL, RESET; switching it
//!   on without a voiceprint opens the enrollment sheet, [`super::voicelock`]).
//! * **Brain** — reply style (caveman / brief / normal), the provider chain and
//!   the Ollama URL.
//! * **Appearance** — orb colour swatches (applied live).
//!
//! Everything here is pure state (unit-tested); drawing lives in
//! `ui/settings_view.rs`, keyboard and pointer routing in `input.rs`.

use super::instructions::{InstrHit, InstructionsSheet};
use super::learned::{LearnHit, LearnedSheet};
use super::memory::{MemHit, MemorySheet};
use super::routines::{RoutinesHit, RoutinesSheet};
use super::state::Spring;
use super::voicelock::{EnrollHit, EnrollSheet};
use super::wake::{WakeHit, WakeSheet};
use crate::link::HudCommand;
use kratos_core::config::{PATIENCE_DEFAULT_MS, PATIENCE_MAX_MS, PATIENCE_MIN_MS};
use kratos_core::moments::{MomentKind, MomentToggles};
use kratos_core::persona::STYLES;
use kratos_core::settings::{
    mask, validate_update, SettingsSnapshot, SettingsUpdate, VoiceLockUpdate, GEMINI_VOICES, KEY_SLOTS, ORB_SWATCHES, VOICE_MODES,
};
use kratos_core::voicelock::{EnrollPhase, VoiceLockView, SENSITIVITIES};
use kratos_core::SecretValue;

/// Number of key fields (Gemini, OpenAI, Brave, Home Assistant).
pub const KEY_FIELDS: usize = KEY_SLOTS.len();
/// The Patience slider's notches (ms of pause before a sentence counts as done).
pub const PATIENCE_STOPS: [u32; 9] = [600, 750, 900, 1000, 1100, 1200, 1400, 1700, 2000];

/// The notch nearest `ms` (the slider's knob).
pub fn patience_notch(ms: u32) -> usize {
    PATIENCE_STOPS.iter().enumerate().min_by_key(|(_, s)| s.abs_diff(ms)).map_or(0, |(i, _)| i)
}

/// Longest text accepted in one field.
pub const FIELD_CAP: usize = 512;

/// Editable text fields, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Key(u8),
    Ollama,
    Ptt,
}

impl Field {
    pub const ORDER: [Field; KEY_FIELDS + 2] = [Field::Key(0), Field::Key(1), Field::Key(2), Field::Key(3), Field::Ollama, Field::Ptt];

    fn next(self, back: bool) -> Field {
        let i = Self::ORDER.iter().position(|f| *f == self).unwrap_or(0);
        let n = Self::ORDER.len();
        Self::ORDER[if back { (i + n - 1) % n } else { (i + 1) % n }]
    }
}

/// Clickable parts of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsHit {
    /// The sheet itself (absorbs clicks between controls).
    Sheet,
    Close,
    Save,
    Field(Field),
    /// Voice mode segment (index into [`VOICE_MODES`]).
    Mode(u8),
    Speak,
    /// `[hud].agent_cursor` (the ghost cursor).
    AgentCursor,
    /// `[brain].local_model` (a model on this PC).
    LocalModel,
    /// `[hud].effects`: the moment effects master switch.
    Effects,
    /// One moment effect's switch (index into [`MomentKind::ALL`]).
    Effect(u8),
    /// `[hud].auto_draw` (KRATOS draws on screen by itself).
    AutoDraw,
    /// Full access: run KRATOS as administrator (applies at once, one UAC prompt).
    FullAccess,
    /// Gemini voice stepper: `true` = next.
    GeminiVoice(bool),
    /// Windows voice stepper: `true` = next.
    TtsVoice(bool),
    /// Rate: `true` = faster.
    Rate(bool),
    /// Pitch: `true` = higher.
    Pitch(bool),
    /// Patience slider notch (index into [`PATIENCE_STOPS`]).
    Patience(u8),
    TestVoice,
    /// Reply style segment (index into [`STYLES`]).
    Style(u8),
    /// Orb colour swatch (index into [`ORB_SWATCHES`]).
    Swatch(u8),
    /// Voice lock switch.
    VoiceLock,
    /// Voice lock sensitivity segment (index into [`SENSITIVITIES`]).
    LockSensitivity(u8),
    /// Voice lock also in push-to-talk.
    LockPtt,
    ReEnroll,
    ResetLock,
    /// Something on the enrollment sheet.
    Enroll(EnrollHit),
    /// Open the CONNECTORS sheet.
    Connectors,
    /// WAKE · STARTUP › (opens the wake & startup sheet).
    OpenWake,
    /// Something on the wake & startup sheet.
    Wake(WakeHit),
    /// The MEMORY button: opens the memory sheet.
    OpenMemory,
    /// Something on the memory sheet.
    Memory(MemHit),
    /// Something on the ROUTINES & ALERTS sheet.
    Routines(RoutinesHit),
    /// Something on the INSTRUCTIONS sheet (its open button included).
    Instructions(InstrHit),
    /// Something on the LEARNED sheet (its open button included).
    Learned(LearnHit),
}

/// What a panel interaction asks the HUD shell to do.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelAction {
    Command(HudCommand),
    /// Re-tint the HUD, the orb and the cursors right away (`#RRGGBB`).
    OrbColor(String),
    Close,
}

/// Panel state.
pub struct SettingsPanel {
    pub open: bool,
    /// Sheet visibility 0..1 (spring).
    pub appear: Spring,
    pub snapshot: SettingsSnapshot,
    /// Values typed into the key fields since the panel opened (sent on SAVE, then wiped).
    keys: [String; KEY_FIELDS],
    pub ollama: String,
    pub ptt: String,
    /// Waiting for the user to press the new hold-to-talk combination.
    pub capturing_ptt: bool,
    pub voice_mode: usize,
    pub speak: bool,
    /// Show the ghost cursor while KRATOS drives the mouse and keyboard.
    pub agent_cursor: bool,
    /// `[brain].local_model`.
    pub local_model: bool,
    /// Moment effect switches (`[hud].effects`, `[hud].effect_*`).
    pub effects: MomentToggles,
    /// KRATOS circles what it is about to click and sketches while it explains.
    pub auto_draw: bool,
    /// Full access (KRATOS runs as administrator); switched at once, not on SAVE.
    pub full_access: bool,
    pub gemini_voice: usize,
    /// `None` = automatic (best installed voice).
    pub tts_voice: Option<usize>,
    pub tts_rate: f32,
    pub tts_pitch: f32,
    /// `[voice].patience_ms`: the pause that ends a spoken sentence.
    pub patience_ms: u32,
    pub style: usize,
    pub orb: usize,
    pub focus: Option<Field>,
    /// Shown under SAVE: a validation error or the last save result.
    pub status: Option<(String, bool)>,
    pub saving: bool,
    pub voice_lock: bool,
    /// Index into [`SENSITIVITIES`].
    pub lock_sensitivity: usize,
    pub lock_ptt: bool,
    /// The voice lock enrollment sheet (also shown when the panel is closed).
    pub enroll: EnrollSheet,
    /// The WAKE · STARTUP sheet (modal over the panel).
    pub wake: WakeSheet,
    /// The memory sheet (Settings › Memory; also opened by typing `memory`).
    pub memory: MemorySheet,
    /// The ROUTINES & ALERTS sheet (opened from SETTINGS).
    pub routines: RoutinesSheet,
    /// The INSTRUCTIONS sheet (opened from SETTINGS; also by typing `instructions`).
    pub instructions: InstructionsSheet,
    /// The LEARNED sheet: self-learn lessons (opened from SETTINGS).
    pub learned: LearnedSheet,
}

impl Default for SettingsPanel {
    fn default() -> Self {
        let mut panel = Self {
            open: false,
            appear: Spring::new(0.0, 0.28, 0.86),
            snapshot: SettingsSnapshot::default(),
            keys: Default::default(),
            ollama: String::new(),
            ptt: String::new(),
            capturing_ptt: false,
            voice_mode: 0,
            speak: true,
            agent_cursor: true,
            local_model: false,
            effects: MomentToggles::default(),
            auto_draw: true,
            full_access: false,
            gemini_voice: 0,
            tts_voice: None,
            tts_rate: 1.05,
            tts_pitch: 0.9,
            patience_ms: PATIENCE_DEFAULT_MS,
            style: 0,
            orb: 1,
            focus: None,
            status: None,
            saving: false,
            voice_lock: false,
            lock_sensitivity: 1,
            lock_ptt: false,
            enroll: EnrollSheet::default(),
            wake: WakeSheet::default(),
            memory: MemorySheet::default(),
            routines: RoutinesSheet::default(),
            instructions: InstructionsSheet::default(),
            learned: LearnedSheet::default(),
        };
        panel.load(&SettingsSnapshot::default());
        panel
    }
}

fn index_of(list: &[&str], value: &str) -> Option<usize> {
    list.iter().position(|v| v.eq_ignore_ascii_case(value.trim()))
}

impl SettingsPanel {
    pub fn new(snapshot: SettingsSnapshot) -> Self {
        let mut panel = Self::default();
        panel.apply_snapshot(snapshot);
        panel
    }

    /// Copy the editable values from a snapshot.
    fn load(&mut self, snap: &SettingsSnapshot) {
        self.ollama = snap.ollama_url.clone();
        self.ptt = snap.ptt_hotkey.clone();
        self.voice_mode = index_of(&VOICE_MODES, &snap.voice_mode).unwrap_or(0);
        self.speak = snap.speak_replies;
        self.agent_cursor = snap.agent_cursor;
        self.local_model = snap.local_model;
        self.effects = snap.effects;
        self.auto_draw = snap.auto_draw;
        self.full_access = snap.full_access;
        self.gemini_voice = index_of(&GEMINI_VOICES, &snap.gemini_voice).unwrap_or(0);
        let wanted = snap.tts_voice.trim().to_ascii_lowercase();
        self.tts_voice = (!wanted.is_empty()).then(|| snap.voices.iter().position(|v| v.to_ascii_lowercase().contains(&wanted))).flatten();
        self.tts_rate = if snap.tts_rate > 0.0 { snap.tts_rate } else { 1.05 };
        self.tts_pitch = if snap.tts_pitch > 0.0 { snap.tts_pitch } else { 0.9 };
        self.patience_ms = snap.patience_ms.clamp(PATIENCE_MIN_MS, PATIENCE_MAX_MS);
        self.style = index_of(&STYLES, &snap.style).unwrap_or(0);
        self.orb = index_of(&ORB_SWATCHES, &snap.orb_color).unwrap_or(1);
        self.voice_lock = snap.voice_lock && snap.voiceprint;
        self.lock_sensitivity = index_of(&SENSITIVITIES, &snap.voice_lock_sensitivity).unwrap_or(1);
        self.lock_ptt = snap.voice_lock_ptt;
    }

    /// Voice lock enrollment progress from the runtime. Returns true when the
    /// sheet just opened (the HUD comes forward).
    pub fn apply_voice_lock(&mut self, view: VoiceLockView) -> bool {
        if view.kind == kratos_core::voicelock::EnrollKind::WakeWord {
            self.wake.apply_enroll(&view);
            return self.enroll.apply(view);
        }
        match view.phase {
            EnrollPhase::Done => self.voice_lock = true,
            // nothing new was enrolled: the switch shows whether a voiceprint exists
            EnrollPhase::Cancelled | EnrollPhase::Failed => self.voice_lock = self.voice_lock && self.snapshot.voiceprint,
            EnrollPhase::Idle => self.voice_lock = false,
            _ => {}
        }
        self.enroll.apply(view)
    }

    /// Voice lock status under the switches.
    pub fn lock_hint(&self) -> &'static str {
        match (self.voice_lock, self.snapshot.voiceprint) {
            (true, true) => "On · free · checked on this PC before any audio is sent",
            (false, true) => "Voiceprint enrolled · switch on to use it",
            (_, false) => "Only your voice reaches the model · free · offline",
        }
    }

    /// A fresh snapshot from the runtime. While the panel is closed (or right
    /// after a save) the editable values follow it; typed keys are never kept.
    pub fn apply_snapshot(&mut self, snapshot: SettingsSnapshot) {
        let reload = !self.open || self.saving;
        if self.saving {
            self.saving = false;
            self.status = Some(("Saved ✓".into(), true));
        }
        self.wake.sync(&snapshot.wake);
        self.instructions.sync(&snapshot.instructions);
        self.learned.sync(&snapshot.learnings);
        if reload {
            self.load(&snapshot);
        } else if self.tts_voice.is_none() && !snapshot.tts_voice.trim().is_empty() {
            let wanted = snapshot.tts_voice.trim().to_ascii_lowercase();
            self.tts_voice = snapshot.voices.iter().position(|v| v.to_ascii_lowercase().contains(&wanted));
        }
        self.snapshot = snapshot;
    }

    pub fn show(&mut self) {
        if !self.open {
            self.open = true;
            self.status = None;
            self.focus = if self.snapshot.key("gemini").is_some_and(|k| k.set) { None } else { Some(Field::Key(0)) };
            self.load(&self.snapshot.clone());
        }
        self.appear.set(1.0);
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.wake.hide();
        self.capturing_ptt = false;
        self.focus = None;
        self.wipe_keys();
        self.appear.set(0.0);
        self.routines.hide();
        self.instructions.hide();
        self.learned.hide();
    }

    fn wipe_keys(&mut self) {
        for k in self.keys.iter_mut() {
            // overwrite before freeing so the key does not linger in the heap
            let len = k.len();
            k.clear();
            k.extend(std::iter::repeat_n('\0', len));
            k.clear();
        }
    }

    /// Characters typed into a key field (the text itself is never exposed for drawing).
    pub fn key_chars(&self, i: usize) -> usize {
        self.keys.get(i).map(|k| k.chars().count()).unwrap_or(0)
    }

    /// What a key field shows: bullets for typed text, else the stored state.
    pub fn key_display(&self, i: usize) -> (String, Option<bool>) {
        let typed = self.key_chars(i);
        if typed > 0 {
            return (mask(typed), None);
        }
        let set = KEY_SLOTS.get(i).and_then(|slot| self.snapshot.key(slot.id)).is_some_and(|k| k.set);
        (if set { "set ✓".to_string() } else { "not set".to_string() }, Some(set))
    }

    pub fn gemini_voice_name(&self) -> &'static str {
        GEMINI_VOICES.get(self.gemini_voice).copied().unwrap_or("Charon")
    }

    pub fn tts_voice_name(&self) -> String {
        match self.tts_voice.and_then(|i| self.snapshot.voices.get(i)) {
            Some(name) => name.clone(),
            None if self.snapshot.voices.is_empty() => "Auto · system voice".into(),
            None => format!("Auto · {}", self.snapshot.voices[0]),
        }
    }

    fn field_mut(&mut self, field: Field) -> &mut String {
        match field {
            Field::Key(i) => &mut self.keys[usize::from(i).min(KEY_FIELDS - 1)],
            Field::Ollama => &mut self.ollama,
            Field::Ptt => &mut self.ptt,
        }
    }

    /// Typed or pasted text into the focused field (pasted keys arrive with
    /// newlines and spaces stripped).
    pub fn insert(&mut self, text: &str) {
        let Some(field) = self.focus else { return };
        if field == Field::Ptt {
            return; // captured by pressing the keys, not typed
        }
        let clean: String = match field {
            Field::Key(_) => text.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect(),
            _ => text.chars().filter(|c| !c.is_control()).collect(),
        };
        let target = self.field_mut(field);
        let room = FIELD_CAP.saturating_sub(target.chars().count());
        target.extend(clean.chars().take(room));
        self.status = None;
    }

    pub fn backspace(&mut self, word: bool) {
        let Some(field) = self.focus else { return };
        let target = self.field_mut(field);
        if word {
            target.clear();
        } else {
            target.pop();
        }
    }

    pub fn tab(&mut self, back: bool) {
        self.capturing_ptt = false;
        self.focus = Some(self.focus.map(|f| f.next(back)).unwrap_or(Field::Key(0)));
    }

    /// The hold-to-talk combo pressed while capturing (`None` = ignored key).
    pub fn capture_ptt(&mut self, combo: Option<String>) -> bool {
        if !self.capturing_ptt {
            return false;
        }
        if let Some(combo) = combo {
            self.ptt = combo;
            self.capturing_ptt = false;
            self.status = None;
        }
        true
    }

    /// Escape: stop capturing, else close the panel. Returns true when it closed.
    pub fn escape(&mut self) -> bool {
        if self.capturing_ptt {
            self.capturing_ptt = false;
            return false;
        }
        self.hide();
        true
    }

    /// Build and validate the update (typed keys only; everything else as shown).
    pub fn build_update(&self) -> Result<SettingsUpdate, String> {
        let mut keys = Vec::new();
        for (i, slot) in KEY_SLOTS.iter().enumerate() {
            let typed = self.keys[i].trim();
            if typed.is_empty() {
                continue;
            }
            let env = self.snapshot.key(slot.id).map(|k| k.env.clone()).unwrap_or_default();
            keys.push((env, SecretValue::new(typed)));
        }
        let mut update = SettingsUpdate {
            keys,
            voice_mode: VOICE_MODES[self.voice_mode.min(VOICE_MODES.len() - 1)].to_string(),
            speak_replies: self.speak,
            gemini_voice: self.gemini_voice_name().to_string(),
            ollama_url: self.ollama.clone(),
            orb_color: ORB_SWATCHES[self.orb.min(ORB_SWATCHES.len() - 1)].to_string(),
            style: STYLES[self.style.min(STYLES.len() - 1)].to_string(),
            tts_voice: self.tts_voice.and_then(|i| self.snapshot.voices.get(i)).cloned().unwrap_or_default(),
            tts_rate: self.tts_rate,
            tts_pitch: self.tts_pitch,
            ptt_hotkey: self.ptt.clone(),
            agent_cursor: self.agent_cursor,
            local_model: Some(self.local_model),
            effects: Some(self.effects),
            auto_draw: Some(self.auto_draw),
            patience_ms: Some(self.patience_ms),
            // the INSTRUCTIONS sheet saves its own text
            instructions: None,
            // never switched on without a voiceprint (enrollment turns it on itself)
            voice_lock: Some(Box::new(VoiceLockUpdate {
                enabled: self.voice_lock && self.snapshot.voiceprint,
                sensitivity: SENSITIVITIES[self.lock_sensitivity.min(SENSITIVITIES.len() - 1)].to_string(),
                push_to_talk: self.lock_ptt,
            })),
        };
        validate_update(&mut update)?;
        Ok(update)
    }

    /// SAVE: validated update for the runtime, typed keys wiped.
    pub fn save(&mut self) -> Option<PanelAction> {
        match self.build_update() {
            Ok(update) => {
                self.wipe_keys();
                self.saving = true;
                self.capturing_ptt = false;
                self.status = Some(("Saving…".into(), true));
                Some(PanelAction::Command(HudCommand::SaveSettings(Box::new(update))))
            }
            Err(e) => {
                self.status = Some((e, false));
                None
            }
        }
    }

    /// A click on part of the sheet.
    pub fn click(&mut self, hit: SettingsHit) -> Option<PanelAction> {
        if !matches!(hit, SettingsHit::Field(Field::Ptt)) {
            self.capturing_ptt = false;
        }
        match hit {
            SettingsHit::Routines(h) => self.routines.click(h),
            SettingsHit::Instructions(h) => self.instructions.click(h),
            SettingsHit::Learned(h) => self.learned.click(h),
            SettingsHit::Sheet => {
                self.focus = None;
                None
            }
            SettingsHit::Close => {
                self.hide();
                Some(PanelAction::Close)
            }
            SettingsHit::Save => self.save(),
            SettingsHit::Field(field) => {
                self.focus = Some(field);
                if field == Field::Ptt {
                    self.capturing_ptt = true;
                }
                None
            }
            SettingsHit::Mode(i) => {
                self.voice_mode = usize::from(i).min(VOICE_MODES.len() - 1);
                None
            }
            SettingsHit::Speak => {
                self.speak = !self.speak;
                None
            }
            SettingsHit::AgentCursor => {
                self.agent_cursor = !self.agent_cursor;
                None
            }
            SettingsHit::LocalModel => {
                self.local_model = !self.local_model;
                None
            }
            SettingsHit::Effects => {
                self.effects.enabled = !self.effects.enabled;
                None
            }
            SettingsHit::Effect(i) => {
                if let Some(kind) = MomentKind::ALL.get(usize::from(i)) {
                    let on = self.effects.get(*kind);
                    self.effects.set(*kind, !on);
                }
                None
            }
            SettingsHit::AutoDraw => {
                self.auto_draw = !self.auto_draw;
                None
            }
            SettingsHit::FullAccess => {
                self.full_access = !self.full_access;
                Some(PanelAction::Command(HudCommand::FullAccess(self.full_access)))
            }
            SettingsHit::GeminiVoice(next) => {
                let n = GEMINI_VOICES.len();
                self.gemini_voice = if next { (self.gemini_voice + 1) % n } else { (self.gemini_voice + n - 1) % n };
                None
            }
            SettingsHit::TtsVoice(next) => {
                // None (auto) → 0 → 1 … → last → None
                let n = self.snapshot.voices.len();
                self.tts_voice = match (self.tts_voice, next) {
                    (_, _) if n == 0 => None,
                    (None, true) => Some(0),
                    (None, false) => Some(n - 1),
                    (Some(i), true) if i + 1 < n => Some(i + 1),
                    (Some(_), true) => None,
                    (Some(0), false) => None,
                    (Some(i), false) => Some(i - 1),
                };
                None
            }
            SettingsHit::Rate(up) => {
                self.tts_rate = ((self.tts_rate + if up { 0.05 } else { -0.05 }) * 100.0).round().clamp(50.0, 300.0) / 100.0;
                None
            }
            SettingsHit::Pitch(up) => {
                self.tts_pitch = ((self.tts_pitch + if up { 0.05 } else { -0.05 }) * 100.0).round().clamp(0.0, 200.0) / 100.0;
                None
            }
            SettingsHit::Patience(i) => {
                self.patience_ms = PATIENCE_STOPS[usize::from(i).min(PATIENCE_STOPS.len() - 1)];
                None
            }
            SettingsHit::TestVoice => Some(PanelAction::Command(HudCommand::TestVoice)),
            SettingsHit::Style(i) => {
                self.style = usize::from(i).min(STYLES.len() - 1);
                None
            }
            SettingsHit::Swatch(i) => {
                self.orb = usize::from(i).min(ORB_SWATCHES.len() - 1);
                Some(PanelAction::OrbColor(ORB_SWATCHES[self.orb].to_string()))
            }
            SettingsHit::VoiceLock => {
                if !self.voice_lock && !self.snapshot.voiceprint {
                    // switching on without a voiceprint starts enrollment
                    self.voice_lock = true;
                    return self.enroll.begin();
                }
                self.voice_lock = !self.voice_lock;
                None
            }
            SettingsHit::LockSensitivity(i) => {
                self.lock_sensitivity = usize::from(i).min(SENSITIVITIES.len() - 1);
                None
            }
            SettingsHit::LockPtt => {
                self.lock_ptt = !self.lock_ptt;
                None
            }
            SettingsHit::ReEnroll => self.enroll.begin(),
            SettingsHit::ResetLock => {
                self.voice_lock = false;
                self.status = Some(("Voice lock reset · voiceprint deleted".into(), true));
                Some(PanelAction::Command(HudCommand::VoiceLockReset))
            }
            SettingsHit::Enroll(hit) => self.enroll.click(hit),
            SettingsHit::Connectors => Some(PanelAction::Command(HudCommand::OpenConnectors)),
            SettingsHit::OpenWake => self.wake.show(&self.snapshot.wake),
            SettingsHit::Wake(hit) => super::wake::route(&mut self.wake, &mut self.enroll, hit),
            SettingsHit::OpenMemory => self.memory.show(),
            SettingsHit::Memory(hit) => self.memory.click(hit),
        }
    }

    /// The masked / plain text a field shows.
    pub fn field_text(&self, field: Field) -> String {
        match field {
            Field::Key(i) => self.key_display(usize::from(i)).0,
            Field::Ollama => self.ollama.clone(),
            Field::Ptt if self.capturing_ptt => "press the keys…".into(),
            Field::Ptt => self.ptt.clone(),
        }
    }
}

/// Typed directives that open the panel instead of going to the brain.
pub fn opens_settings(directive: &str) -> bool {
    let d = directive.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    matches!(d.as_str(), "settings" | "setting" | "open settings" | "show settings" | "setup" | "preferences" | "config" | "keys")
}

/// `Ctrl+Space`-style label for a key pressed with modifiers (`None` without a
/// modifier or for a bare modifier key).
pub fn combo_label(ctrl: bool, alt: bool, shift: bool, win: bool, key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty()
        || !(ctrl || alt || shift || win)
        || ["ctrl", "control", "alt", "shift", "super", "meta", "win"].contains(&key.to_ascii_lowercase().as_str())
    {
        return None;
    }
    let mut parts = Vec::new();
    for (on, name) in [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift"), (win, "Win")] {
        if on {
            parts.push(name.to_string());
        }
    }
    parts.push(key.to_string());
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::settings::KeyStatus;
    use kratos_core::KratosConfig;

    fn snapshot() -> SettingsSnapshot {
        let mut s = SettingsSnapshot::from_config(
            &KratosConfig::default(),
            |n| n == "BRAVE_SEARCH_API_KEY",
            "offline",
            "windows_speech",
            true,
            "k.toml",
        );
        s.voices = vec!["Microsoft Guy".into(), "Microsoft Aria".into()];
        s
    }

    #[test]
    fn keys_are_masked_and_only_typed_ones_are_sent() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        assert_eq!(p.focus, Some(Field::Key(0)), "no Gemini key yet: its field is focused");
        assert_eq!(p.key_display(0), ("not set".into(), Some(false)));
        assert_eq!(p.key_display(2), ("set ✓".into(), Some(true)));
        p.insert("AIzaSy-test 0123456789\n");
        assert_eq!(p.key_chars(0), 21, "pasted whitespace is dropped");
        assert_eq!(p.field_text(Field::Key(0)), "•".repeat(18) + " 21");
        let Some(PanelAction::Command(HudCommand::SaveSettings(update))) = p.save() else { panic!("save failed: {:?}", p.status) };
        assert_eq!(update.keys.len(), 1);
        assert_eq!(update.keys[0].0, "GEMINI_API_KEY");
        assert_eq!(update.keys[0].1.expose(), "AIzaSy-test0123456789");
        assert!(!format!("{update:?}").contains("AIza"));
        assert_eq!(p.key_chars(0), 0, "typed keys are wiped after save");
        assert!(p.saving);
        p.apply_snapshot(snapshot());
        assert!(!p.saving);
        assert_eq!(p.status, Some(("Saved ✓".into(), true)));
    }

    #[test]
    fn moment_effect_switches_reach_the_update() {
        let mut snap = snapshot();
        snap.effects.set(MomentKind::Error, false);
        let mut p = SettingsPanel::new(snap);
        p.show();
        assert!(!p.effects.get(MomentKind::Error), "loaded from the snapshot");
        p.click(SettingsHit::Effect(MomentKind::Error.index() as u8));
        p.click(SettingsHit::Effect(MomentKind::Listening.index() as u8));
        p.click(SettingsHit::Effects);
        p.click(SettingsHit::Effect(200));
        let update = p.build_update().unwrap();
        let fx = update.effects.unwrap();
        assert!(!fx.enabled && fx.get(MomentKind::Error) && !fx.get(MomentKind::Listening));
    }

    #[test]
    fn invalid_values_are_reported_not_sent() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        p.focus = Some(Field::Ollama);
        p.backspace(true);
        p.insert("not a url");
        assert!(p.save().is_none());
        assert!(p.status.as_ref().is_some_and(|(m, ok)| !ok && m.contains("Ollama")));
    }

    #[test]
    fn controls_cycle_and_clamp() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        assert_eq!(p.gemini_voice_name(), "Charon");
        p.click(SettingsHit::GeminiVoice(true));
        assert_eq!(p.gemini_voice_name(), "Puck");
        p.click(SettingsHit::GeminiVoice(false));
        p.click(SettingsHit::GeminiVoice(false));
        assert_eq!(p.gemini_voice_name(), GEMINI_VOICES[GEMINI_VOICES.len() - 1]);
        assert!(p.tts_voice_name().starts_with("Auto · Microsoft Guy"));
        p.click(SettingsHit::TtsVoice(true));
        assert_eq!(p.tts_voice_name(), "Microsoft Guy");
        p.click(SettingsHit::TtsVoice(true));
        p.click(SettingsHit::TtsVoice(true));
        assert!(p.tts_voice.is_none(), "wraps back to auto");
        for _ in 0..100 {
            p.click(SettingsHit::Rate(true));
            p.click(SettingsHit::Pitch(false));
        }
        assert_eq!(p.tts_rate, 3.0);
        assert_eq!(p.tts_pitch, 0.0);
        p.click(SettingsHit::Mode(1));
        p.click(SettingsHit::Style(2));
        assert_eq!(p.click(SettingsHit::Swatch(0)), Some(PanelAction::OrbColor("#00E5FF".into())));
        let u = p.build_update().unwrap();
        assert_eq!(u.voice_mode, "continuous");
        assert_eq!(u.style, "normal");
        assert_eq!(u.orb_color, "#00E5FF");
        assert_eq!(u.patience_ms, Some(PATIENCE_DEFAULT_MS), "the snapshot's patience is sent back untouched");
        assert_eq!(p.click(SettingsHit::TestVoice), Some(PanelAction::Command(HudCommand::TestVoice)));
    }

    #[test]
    fn the_patience_slider_snaps_to_notches_and_saves() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        assert_eq!(PATIENCE_STOPS[patience_notch(p.patience_ms)], PATIENCE_DEFAULT_MS);
        p.click(SettingsHit::Patience(5));
        assert_eq!(p.patience_ms, 1200);
        p.click(SettingsHit::Patience(200));
        assert_eq!(p.patience_ms, PATIENCE_MAX_MS, "an out-of-range notch clamps to the last one");
        assert_eq!(patience_notch(1_050), 3, "ties snap to the lower notch");
        assert_eq!(patience_notch(10), 0);
        assert!(PATIENCE_STOPS.windows(2).all(|w| w[0] < w[1]));
        assert!(PATIENCE_STOPS[0] >= PATIENCE_MIN_MS && *PATIENCE_STOPS.last().unwrap() == PATIENCE_MAX_MS);
        p.click(SettingsHit::Patience(1));
        assert_eq!(p.build_update().unwrap().patience_ms, Some(750));
    }

    #[test]
    fn hotkey_capture_and_tab_order() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        p.click(SettingsHit::Field(Field::Ptt));
        assert!(p.capturing_ptt);
        assert_eq!(p.field_text(Field::Ptt), "press the keys…");
        assert!(p.capture_ptt(None), "a bare key is ignored while capturing");
        assert!(p.capturing_ptt);
        assert!(p.capture_ptt(combo_label(false, true, true, false, "K")));
        assert_eq!(p.ptt, "Alt+Shift+K");
        assert_eq!(p.build_update().unwrap().ptt_hotkey, "Alt+Shift+K");
        assert_eq!(combo_label(true, false, false, false, "Ctrl"), None);
        assert_eq!(combo_label(false, false, false, false, "K"), None);
        p.focus = Some(Field::Ptt);
        p.tab(false);
        assert_eq!(p.focus, Some(Field::Key(0)));
        p.tab(true);
        assert_eq!(p.focus, Some(Field::Ptt));
        assert!(!p.escape() || !p.open);
    }

    #[test]
    fn voice_lock_switch_enrolls_first_and_saves_only_with_a_voiceprint() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        assert!(!p.voice_lock);
        let begin = p.click(SettingsHit::VoiceLock);
        assert_eq!(begin, Some(PanelAction::Command(HudCommand::VoiceLockEnroll(kratos_core::voicelock::EnrollStep::Begin))));
        assert!(p.enroll.open && p.voice_lock);
        assert!(!p.build_update().unwrap().voice_lock.unwrap().enabled, "no voiceprint yet: not switched on in kratos.toml");
        p.apply_voice_lock(VoiceLockView::at(EnrollPhase::Cancelled, 0, "", false));
        assert!(!p.voice_lock && !p.enroll.open);
        let mut s = snapshot();
        s.voiceprint = true;
        s.voice_lock = true;
        s.voice_lock_sensitivity = "relaxed".into();
        p.hide();
        p.apply_snapshot(s);
        assert!(p.voice_lock);
        assert_eq!(p.lock_sensitivity, 2);
        p.click(SettingsHit::LockSensitivity(0));
        p.click(SettingsHit::LockPtt);
        let lock = p.build_update().unwrap().voice_lock.unwrap();
        assert!(lock.enabled && lock.push_to_talk);
        assert_eq!(lock.sensitivity, "strict");
        assert_eq!(p.click(SettingsHit::VoiceLock), None, "with a voiceprint the switch just toggles");
        assert!(!p.voice_lock);
        assert_eq!(p.click(SettingsHit::ResetLock), Some(PanelAction::Command(HudCommand::VoiceLockReset)));
        assert!(matches!(p.click(SettingsHit::ReEnroll), Some(PanelAction::Command(HudCommand::VoiceLockEnroll(_)))));
    }

    #[test]
    fn typed_settings_words_open_the_panel() {
        assert!(opens_settings("settings"));
        assert!(opens_settings(" Open Settings. "));
        assert!(!opens_settings("open spotify"));
    }

    #[test]
    fn snapshot_reload_respects_open_edits() {
        let mut p = SettingsPanel::new(snapshot());
        p.show();
        p.click(SettingsHit::Mode(1));
        let mut s = snapshot();
        s.keys.push(KeyStatus::default());
        p.apply_snapshot(s);
        assert_eq!(p.voice_mode, 1, "an open panel keeps the user's edits");
        p.hide();
        p.apply_snapshot(snapshot());
        assert_eq!(p.voice_mode, 0);
    }
}
