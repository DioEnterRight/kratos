//! What each section of Settings shows: plain data, no drawing. The view, the
//! keyboard and the search all read the same rows, so they cannot disagree.

use super::{Section, SettingsPanel};
use crate::link::HudCommand;
use kratos_core::connectors::{ConnState, ConnectorRequest, ConnectorStatus};
use kratos_core::memview::MemoryRequest;
use kratos_core::moments::MomentKind;
use kratos_core::phone::PhoneCommand;
use kratos_core::proactive::{AlertKind, RoutinesCommand};
use kratos_core::settings::{
    setting, LearnRequest, Place, SettingKind, SettingValue, GEMINI_VOICES, INSTRUCTIONS_KEY, OLLAMA_URL_KEY, ORB_SWATCHES,
};

/// Kind of a connector built from a website's API.
pub const CUSTOM_API_KIND: &str = "custom-api";
/// Pointer and typing pace has a key but nothing reads it yet, so no control.
const PACE_ROW: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Good,
    Warn,
    Error,
}

/// What a text field edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Key(&'static str),
    Ids(&'static str),
    Hotkey(&'static str),
    Phrase,
    /// A credential, by its vault name.
    Secret(String),
    MemorySearch,
    Instructions,
    Lesson(i64),
    ServerName,
    ServerAddress,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Enrol {
    Voice,
    Wake(String),
}

/// What one control does.
#[derive(Debug, Clone, PartialEq)]
pub enum Do {
    Set(&'static str, SettingValue),
    Send(Box<HudCommand>),
    Colour(&'static str),
    Jump(Section, u32),
    Edit(Target),
    Enrol(Enrol),
    More,
    Fill(String),
    Forget(i64),
    Commit(Target),
    Discard(Target),
    Clear(Target),
    AddServer,
}

/// How a row looks.
#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    /// A group title.
    Heading,
    /// Words only.
    Info,
    Toggle(bool),
    Segments {
        options: Vec<String>,
        selected: Option<usize>,
    },
    Stepper(String),
    Slider {
        text: String,
        notches: usize,
        at: usize,
    },
    /// One line of text, then buttons. `secret` = length of a hidden value.
    Field {
        text: String,
        placeholder: String,
        secret: Option<usize>,
        path: bool,
        editing: bool,
        buttons: Vec<String>,
    },
    Multiline {
        text: String,
        placeholder: String,
        editing: bool,
        counter: String,
        offset: usize,
        buttons: Vec<String>,
    },
    Buttons(Vec<String>),
    Swatches {
        colors: Vec<[u8; 3]>,
        names: Vec<String>,
        selected: Option<usize>,
    },
    /// Many switches as one grid.
    Chips {
        labels: Vec<String>,
        on: Vec<bool>,
    },
    /// A search result: the whole row opens it.
    Link,
    /// The pairing code as a QR picture.
    Qr(String),
    /// The "More" disclosure.
    Disclosure(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    None,
    /// One action per part.
    Parts(Vec<Do>),
    /// A slider: one value per notch.
    Notches {
        key: &'static str,
        values: Vec<SettingValue>,
    },
    /// Part 0 edits; `then[i]` is part `i + 1`.
    Edit {
        target: Target,
        then: Vec<Do>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: u32,
    pub label: String,
    pub desc: String,
    pub control: Control,
    pub act: Act,
    /// Bit `p` set = part `p` must be held.
    pub holds: u64,
    /// Bit `p` set = part `p` is a link, not a button.
    pub links: u64,
    /// Bit `p` set = part `p` deletes with a press (its second one).
    pub dangers: u64,
    /// Part 0 is the screen's main action.
    pub primary: bool,
    /// Read only: nothing here can be changed.
    pub quiet: bool,
    pub note: Option<(Tone, String)>,
    pub enabled: bool,
}

/// Stable row id (FNV-1a of its name).
pub fn id(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

impl Row {
    pub fn held(&self, part: u8) -> bool {
        part < 64 && self.holds & (1 << part) != 0
    }

    pub fn action(&self, part: u8) -> Option<Do> {
        match &self.act {
            Act::Parts(parts) => parts.get(usize::from(part)).cloned(),
            Act::Edit { target, then } => match part {
                0 => Some(Do::Edit(target.clone())),
                n => then.get(usize::from(n) - 1).cloned(),
            },
            Act::None | Act::Notches { .. } => None,
        }
    }

    /// The parts the keyboard can stop on. A slider is one stop.
    pub fn stops(&self) -> impl Iterator<Item = u8> {
        let (first, count) = match (&self.control, &self.act) {
            (_, Act::None) => (0, 0),
            (Control::Slider { at, .. }, _) => (*at, 1),
            (_, Act::Parts(p)) => (0, p.len()),
            (_, Act::Edit { then, .. }) => (0, then.len() + 1),
            (_, Act::Notches { values, .. }) => (0, values.len()),
        };
        (first..first + count).map(|p| p as u8)
    }

    /// The part that shows the current value.
    pub fn selected(&self) -> Option<u8> {
        match &self.control {
            Control::Segments { selected, .. } | Control::Swatches { selected, .. } => selected.map(|s| s as u8),
            Control::Slider { at, .. } => Some(*at as u8),
            _ => None,
        }
    }

    fn new(name: &str, label: &str, desc: &str, control: Control, act: Act) -> Self {
        Self {
            id: id(name),
            label: label.into(),
            desc: desc.into(),
            control,
            act,
            holds: 0,
            links: 0,
            dangers: 0,
            primary: false,
            quiet: false,
            note: None,
            enabled: true,
        }
    }

    fn info(name: &str, label: &str, desc: &str) -> Self {
        Self::new(name, label, desc, Control::Info, Act::None)
    }

    fn heading(name: &str, label: &str) -> Self {
        Self::new(name, label, "", Control::Heading, Act::None)
    }

    fn buttons(name: &str, label: &str, desc: &str, buttons: Vec<(&str, Do)>) -> Self {
        let (labels, acts): (Vec<&str>, Vec<Do>) = buttons.into_iter().unzip();
        Self::new(name, label, desc, Control::Buttons(labels.into_iter().map(String::from).collect()), Act::Parts(acts))
    }

    /// Mark part `p` as hold-to-confirm.
    fn hold(mut self, part: u8) -> Self {
        self.holds |= 1 << part.min(63);
        self
    }

    fn danger(mut self, part: u8, on: bool) -> Self {
        self.dangers |= u64::from(on) << part.min(63);
        self
    }

    /// Does part `part` delete something?
    pub fn dangerous(&self, part: u8) -> bool {
        part < 64 && (self.holds | self.dangers) & (1 << part) != 0
    }

    fn main(mut self) -> Self {
        self.primary = true;
        self
    }

    fn link(mut self, part: u8) -> Self {
        self.links |= 1 << part.min(63);
        self
    }

    fn read_only(mut self) -> Self {
        self.quiet = true;
        self
    }

    pub fn linked(&self, part: u8) -> bool {
        part < 64 && self.links & (1 << part) != 0
    }

    fn dim(mut self, off: bool) -> Self {
        self.enabled &= !off;
        self
    }

    fn note(mut self, tone: Tone, text: impl Into<String>) -> Self {
        self.note = Some((tone, text.into()));
        self
    }
}

fn send(command: HudCommand) -> Do {
    Do::Send(Box::new(command))
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn nearest(values: &[f64], v: f64) -> usize {
    values.iter().enumerate().min_by(|a, b| (a.1 - v).abs().total_cmp(&(b.1 - v).abs())).map_or(0, |(i, _)| i)
}

fn plural(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// "ollama · llama3.2 → gemini · flash → offline" in plain words.
fn plain_chain(chain: &str) -> String {
    let parts: Vec<&str> = chain
        .split('\u{2192}')
        .filter_map(|p| p.split('\u{b7}').next())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(provider_name)
        .collect();
    let mut out = parts.join(", then ");
    if let Some(first) = out.get(..1) {
        let upper = first.to_uppercase();
        out.replace_range(..1, &upper);
    }
    out
}

fn provider_name(p: &str) -> &str {
    match p {
        "gemini" | "gemini_live" => "Gemini",
        "openai" => "OpenAI",
        "ollama" | "lmstudio" | "local" => "local model",
        "offline" => "offline commands",
        "deepseek" => "DeepSeek",
        "openrouter" => "OpenRouter",
        "groq" => "Groq",
        "cerebras" => "Cerebras",
        "qwen" => "Qwen",
        other => other,
    }
}

fn plain_route(route: &str) -> String {
    match route.split('\u{b7}').next().unwrap_or_default().trim() {
        "gemini_live" => "Gemini live voice.".into(),
        "qwen_live" => "Qwen live voice.".into(),
        "windows_speech" | "windows_sapi" | "onecore" => "Windows speech on this PC.".into(),
        "whisper" => "Your own speech server.".into(),
        "openai_tts" => "OpenAI voice.".into(),
        "" => "Voice is off.".into(),
        _ => format!("{route}."),
    }
}

/// Words people type that the labels do not contain.
fn keywords(row: u32) -> &'static str {
    const WORDS: [(&str, &str); 22] = [
        ("general.hotkey", "shortcut hotkey open"),
        ("general.startup", "boot login autostart"),
        ("voice.ptt_hotkey", "shortcut hotkey push to talk ptt"),
        ("voice.input_device", "mic input device"),
        ("voice.output_device", "output headphones device"),
        ("voice.tts_rate", "rate faster slower"),
        ("hud.agent_cursor", "mouse pointer ghost"),
        ("orb.system_cursor", "mouse pointer"),
        ("orb.color", "color theme accent"),
        ("hud.reduce_motion", "animation accessibility"),
        ("safety.confirm_destructive", "confirm approval confirmation"),
        ("gemini", "api key token password"),
        ("openai", "api key token password"),
        ("groq", "api key token password"),
        ("cerebras", "api key token password"),
        ("openrouter", "api key token password"),
        ("qwen", "api key token password alibaba dashscope"),
        ("memory.wipe", "delete clear history"),
        ("sense.sounds", "beep cue audio mute"),
        ("sense.away_card", "summary back idle"),
        ("sense.clipboard_guard", "copy paste payment wallet bank"),
        ("phone.pair", "qr code scan link android iphone"),
    ];
    WORDS.iter().find(|(name, _)| id(name) == row).map_or("", |(_, w)| *w)
}

impl SettingsPanel {
    /// The rows on screen: the current section, or what the search finds.
    pub fn rows(&self) -> Vec<Row> {
        let query = self.search.trim().to_lowercase();
        if query.is_empty() {
            return self.section_rows(self.section, self.more[self.section.index()]);
        }
        let words: Vec<&str> = query.split_whitespace().collect();
        let all: Vec<(Section, Vec<Row>)> = Section::ALL.into_iter().map(|s| (s, self.section_rows(s, true))).collect();
        // names and everyday words first; descriptions only when nothing else matches
        let found = |deep: bool| {
            let mut rows: Vec<Row> = Vec::new();
            for (section, items) in &all {
                let mut head = false;
                for row in items {
                    if matches!(row.control, Control::Heading | Control::Disclosure(_) | Control::Qr(_)) || row.label.is_empty() {
                        continue;
                    }
                    let mut text = format!("{} {} {}", row.label, section.title(), keywords(row.id));
                    if deep {
                        text.push_str(&row.desc);
                    }
                    let text = text.to_lowercase();
                    if !words.iter().all(|w| text.contains(w)) || rows.iter().any(|r| r.id == row.id) {
                        continue;
                    }
                    if !head {
                        rows.push(Row::heading(&format!("search.{}", section.id()), section.title()));
                        head = true;
                    }
                    let desc = if row.desc.chars().count() <= 90 { row.desc.clone() } else { String::new() };
                    let mut hit = Row::new("", &row.label, &desc, Control::Link, Act::Parts(vec![Do::Jump(*section, row.id)]));
                    hit.id = row.id;
                    rows.push(hit);
                }
            }
            rows
        };
        let mut rows = found(false);
        if rows.is_empty() {
            rows = found(true);
        }
        if rows.is_empty() {
            rows.push(Row::info(
                "search.none",
                "Nothing matches.",
                "Try another word, such as \u{201c}key\u{201d} or \u{201c}voice\u{201d}.",
            ));
        }
        rows
    }

    /// The rows of `section`; `more` includes what the disclosure hides.
    pub fn section_rows(&self, section: Section, more: bool) -> Vec<Row> {
        let mut b = Build { panel: self, rows: Vec::new(), more, extra: false };
        match section {
            Section::General => b.general(),
            Section::Voice => b.voice(),
            Section::Brain => b.brain(),
            Section::Accounts => b.accounts(),
            Section::Connectors => b.connectors(),
            Section::Memory => b.memory(),
            Section::Routines => b.routines(),
            Section::Phone => b.phone(),
            Section::Privacy => b.privacy(),
            Section::Appearance => b.appearance(),
            Section::About => b.about(),
        }
        let extra = b.extra;
        let mut rows = b.rows;
        if extra {
            rows.push(Row::new("more", "More", "", Control::Disclosure(more), Act::Parts(vec![Do::More])));
        }
        for row in &mut rows {
            if let Some(note) = self.notes.get(&row.id) {
                row.note = Some(note.clone());
            }
        }
        rows
    }
}

/// Which connectors a group shows.
type Belongs = fn(&ConnectorStatus) -> bool;

struct Build<'a> {
    panel: &'a SettingsPanel,
    rows: Vec<Row>,
    more: bool,
    /// The section has something behind "More".
    extra: bool,
}

impl Build<'_> {
    fn push(&mut self, row: Row) {
        self.rows.push(row);
    }

    /// True when the hidden rows should be built.
    fn disclosed(&mut self) -> bool {
        self.extra = true;
        self.more
    }

    /// Add the restart note to a key that was changed and is not live.
    fn timed(&self, key: &str, row: Row) -> Row {
        if !self.panel.later_keys.contains(key) {
            return row;
        }
        match setting(key).map(|s| s.apply) {
            Some(kratos_core::settings::Apply::Restart) => row.note(Tone::Warn, "Restart KRATOS to apply."),
            _ => row.note(Tone::Info, "Applies next time KRATOS starts."),
        }
    }

    fn toggle(&mut self, key: &'static str, label: &str, desc: &str) {
        let on = self.panel.on(key);
        let row = Row::new(key, label, desc, Control::Toggle(on), Act::Parts(vec![Do::Set(key, SettingValue::Bool(!on))]));
        let row = self.timed(key, row);
        self.push(row);
    }

    fn toggle_if(&mut self, enabled: bool, key: &'static str, label: &str, desc: &str) {
        self.toggle(key, label, desc);
        if let Some(row) = self.rows.last_mut() {
            row.enabled = enabled;
        }
    }

    fn segments(&mut self, key: &'static str, label: &str, desc: &str, options: &[(SettingValue, &str)]) {
        let current = self.panel.value(key);
        let selected = options.iter().position(|(v, _)| current == Some(v));
        let labels = options.iter().map(|(_, l)| (*l).to_string()).collect();
        let acts = options.iter().map(|(v, _)| Do::Set(key, v.clone())).collect();
        let row = Row::new(key, label, desc, Control::Segments { options: labels, selected }, Act::Parts(acts));
        let row = self.timed(key, row);
        self.push(row);
    }

    fn choices(&mut self, key: &'static str, label: &str, desc: &str, options: &[(&str, &str)]) {
        let values: Vec<(SettingValue, &str)> = options.iter().map(|(v, l)| (SettingValue::text(*v), *l)).collect();
        self.segments(key, label, desc, &values);
    }

    /// Previous / value / next over a list.
    fn picker(&mut self, key: &'static str, label: &str, desc: &str, options: &[(String, String)]) {
        let current = self.panel.string(key);
        let at = options.iter().position(|(v, _)| v.eq_ignore_ascii_case(&current));
        let n = options.len().max(1);
        let shown = at.map_or_else(|| if current.is_empty() { "System default".into() } else { current.clone() }, |i| options[i].1.clone());
        let step = |d: usize| {
            let i = at.map_or(0, |i| (i + d) % n);
            Do::Set(key, SettingValue::text(options.get(i).map(|o| o.0.clone()).unwrap_or_default()))
        };
        let row = Row::new(key, label, desc, Control::Stepper(shown), Act::Parts(vec![step(n - 1), step(1)]));
        let row = self.timed(key, row);
        self.push(row);
    }

    /// Previous / value / next over a number.
    fn number(&mut self, key: &'static str, label: &str, desc: &str, step: f64, unit: &str) {
        let (min, max, int) = match setting(key).map(|s| s.kind) {
            Some(SettingKind::Int { min, max }) => (min as f64, max as f64, true),
            Some(SettingKind::Float { min, max }) => (f64::from(min as f32), f64::from(max as f32), false),
            _ => return,
        };
        let n = self.panel.number(key);
        let value = |v: f64| {
            let v = round2(v.clamp(min, max));
            if int {
                SettingValue::Int(v as i64)
            } else {
                SettingValue::Float(v)
            }
        };
        let shown = format!("{}{unit}", round2(n));
        let row = Row::new(
            key,
            label,
            desc,
            Control::Stepper(shown),
            Act::Parts(vec![Do::Set(key, value(n - step)), Do::Set(key, value(n + step))]),
        );
        let row = self.timed(key, row);
        self.push(row);
    }

    fn slider(&mut self, key: &'static str, label: &str, desc: &str, notches: &[f64], int: bool, show: fn(f64) -> String) {
        let n = self.panel.number(key);
        let at = nearest(notches, n);
        let values = notches.iter().map(|v| if int { SettingValue::Int(*v as i64) } else { SettingValue::Float(*v) }).collect();
        let control = Control::Slider { text: show(n), notches: notches.len(), at };
        let row = Row::new(key, label, desc, control, Act::Notches { key, values });
        let row = self.timed(key, row);
        self.push(row);
    }

    fn field(&mut self, target: Target, name: &str, label: &str, desc: &str, shown: String, placeholder: &str) {
        let editing = self.panel.editing(&target);
        let text = self.panel.draft(&target).map_or(shown, str::to_string);
        let control = Control::Field { text, placeholder: placeholder.into(), secret: None, path: false, editing, buttons: Vec::new() };
        self.push(Row::new(name, label, desc, control, Act::Edit { target, then: Vec::new() }));
    }

    fn text(&mut self, key: &'static str, label: &str, desc: &str, placeholder: &str) {
        let shown = self.panel.string(key);
        self.field(Target::Key(key), key, label, desc, shown, placeholder);
        let path = key.ends_with("url");
        if let Some(mut row) = self.rows.pop() {
            if let Control::Field { path: p, .. } = &mut row.control {
                *p = path;
            }
            let row = self.timed(key, row);
            self.push(row);
        }
    }

    fn hotkey(&mut self, key: &'static str, label: &str, desc: &str) {
        let target = Target::Hotkey(key);
        let shown = if self.panel.editing(&target) { String::new() } else { self.panel.string(key).replace('+', " + ") };
        let editing = self.panel.editing(&target);
        let control =
            Control::Field { text: shown, placeholder: "Press the keys".into(), secret: None, path: false, editing, buttons: Vec::new() };
        let row = Row::new(key, label, desc, control, Act::Edit { target, then: Vec::new() });
        let row = self.timed(key, row);
        self.push(row);
    }

    // ----- sections ----------------------------------------------------------------------------

    fn general(&mut self) {
        self.toggle("general.startup", "Start with Windows", "Opens quietly when you sign in.");
        self.toggle("general.startup_briefing", "Morning briefing", "A short summary when KRATOS starts.");
        self.hotkey("general.hotkey", "Summon keys", "Opens KRATOS from anywhere.");
        self.text("general.honorific", "What to call you", "Used in spoken and written replies.", "No title");
        self.toggle("sense.sounds", "Sounds", "Short cues for listening, done and needs you.");
        if PACE_ROW {
            self.choices(
                "hud.pace",
                "Pace",
                "How fast KRATOS moves the pointer and types.",
                &[("calm", "Calm"), ("normal", "Normal"), ("fast", "Fast")],
            );
        }
        if self.disclosed() {
            self.text("general.user_name", "Your name", "For greetings and messages.", "Not set");
            self.toggle("general.greet_on_start", "Greet me on start", "Says hello when it opens.");
            let greet = self.panel.on("general.greet_on_start");
            self.toggle_if(greet, "general.speak_on_start", "Say the greeting aloud", "Uses your chosen voice.");
            self.text(
                "weather.place",
                "Weather location",
                "A city, or \u{201c}auto\u{201d} to look it up from your internet address.",
                "Not set",
            );
            self.toggle("general.briefing_projects", "Projects in the briefing", "Mentions folders with unsaved Git work.");
            self.toggle("general.update_check", "Look for updates", "Asks GitHub once a day. Nothing about you is sent.");
            if self.panel.on("sense.sounds") {
                let volume: Vec<f64> = (0..=20).map(|i| round2(f64::from(i) * 0.05)).collect();
                self.slider("sense.sound_volume", "Sound volume", "", &volume, false, |v| format!("{:.0}%", v * 100.0));
            }
            self.toggle("sense.etas", "Time estimates", "Says how long a task usually takes.");
            self.toggle("sense.habit_offers", "Suggest short phrases", "Offers a phrase for something you ask often.");
        }
    }

    fn voice(&mut self) {
        let p = self.panel;
        let s = &p.snapshot;
        let voice = p.on("voice.enabled");
        if s.input_devices.is_empty() {
            self.push(Row::buttons(
                "voice.nomic",
                "No microphone found.",
                "Plug one in, or keep typing.",
                vec![("Open Windows sound settings", send(HudCommand::OpenPlace(Place::SoundSettings)))],
            ));
        }
        self.toggle("voice.enabled", "Voice", "Talk to KRATOS and hear it answer.");
        let mode = p.string("voice.voice_mode");
        let selected = match mode.as_str() {
            "push_to_talk" => Some(0),
            "continuous" | "auto" => Some(1),
            "wake_word" => Some(2),
            _ => None,
        };
        let phrase = p.string("general.wake_word");
        let wake = if s.wake.enrolled {
            Do::Set("voice.voice_mode", SettingValue::text("wake_word"))
        } else {
            Do::Enrol(Enrol::Wake(phrase.clone()))
        };
        self.push(
            Row::new(
                "voice.voice_mode",
                "How you talk to KRATOS",
                "When the microphone listens.",
                Control::Segments { options: vec!["Hold a key".into(), "Open mic".into(), "Wake word".into()], selected },
                Act::Parts(vec![
                    Do::Set("voice.voice_mode", SettingValue::text("push_to_talk")),
                    Do::Set("voice.voice_mode", SettingValue::text("continuous")),
                    wake,
                ]),
            )
            .dim(!voice),
        );
        if mode == "wake_word" {
            self.field(
                Target::Phrase,
                "general.wake_word",
                "Wake phrase",
                "One to three words. Say it any way you like.",
                phrase.clone(),
                "kratos",
            );
            self.choices(
                "voice.wake_sensitivity",
                "Wake sensitivity",
                "Strict ignores more, Relaxed catches more.",
                &[("strict", "Strict"), ("normal", "Normal"), ("relaxed", "Relaxed")],
            );
            let label = if s.wake.enrolled { "Record again" } else { "Record" };
            self.push(Row::buttons(
                "voice.wake_record",
                "Record wake phrase",
                "Say it four times. Stays on this PC.",
                vec![(label, Do::Enrol(Enrol::Wake(phrase)))],
            ));
        }
        self.hotkey("voice.ptt_hotkey", "Hold-to-talk keys", "Works in every listening mode.");
        self.dim_last(!voice);

        for (key, label, devices) in
            [("voice.input_device", "Microphone", &s.input_devices), ("voice.output_device", "Speaker", &s.output_devices)]
        {
            let mut options = vec![(String::new(), "System default".to_string())];
            for name in devices {
                let seen = options.iter().filter(|(v, _)| v == name).count();
                let shown = if seen == 0 { name.clone() } else { format!("{name} ({})", seen + 1) };
                options.push((name.clone(), shown));
            }
            self.picker(key, label, "", &options);
            self.dim_last(!voice);
        }

        let gemini = s.accounts.iter().any(|a| a.id == "gemini" && a.set);
        if gemini {
            let voices: Vec<(String, String)> = GEMINI_VOICES.iter().map(|v| (v.to_string(), v.to_string())).collect();
            self.picker("voice.gemini_voice", "Live voice", "The voice used with a Gemini key.", &voices);
        } else {
            self.push(Row::buttons(
                "voice.gemini_voice",
                "Live voice",
                "The voice used with a Gemini key.",
                vec![("Add a Gemini key", Do::Jump(Section::Accounts, id("gemini")))],
            ));
        }
        let mut offline = vec![(String::new(), "System default".to_string())];
        offline.extend(s.voices.iter().map(|v| (v.clone(), v.clone())));
        self.picker("voice.onecore_voice", "Offline voice", "The Windows voice used without a key.", &offline);
        self.push(Row::buttons("voice.test", "Test voice", "Plays one sentence.", vec![("Test", send(HudCommand::TestVoice))]).dim(!voice));
        self.toggle_if(voice, "voice.speak_replies", "Speak typed replies", "Also answer aloud when you type.");
        self.choices(
            "voice.stt_provider",
            "Speech to text",
            "What turns your speech into text.",
            &[("gemini_live", "Gemini"), ("qwen_live", "Qwen"), ("windows_speech", "Windows"), ("whisper", "Own server")],
        );
        if let Some(row) = self.rows.last_mut() {
            row.desc = match p.string("voice.stt_provider").as_str() {
                "windows_speech" => "Built in, no key. Turn on online speech recognition in Windows.",
                "whisper" => "Uses a Whisper server you run.",
                "qwen_live" => "Live voice from Alibaba Cloud. Needs a Model Studio key and workspace ID.",
                _ => "Best quality. Needs a free Gemini key.",
            }
            .into();
        }
        if p.string("voice.stt_provider") == "gemini_live" {
            self.choices(
                "voice.gemini_model",
                "Live model",
                "Live 1 acts fastest. Duplex 1 listens while it talks, but acts many seconds later.",
                &[("models/gemini-live-1", "Live 1"), ("models/gemini-4-live", "4 Live"), ("models/gemini-live-duplex-1", "Duplex 1")],
            );
        }
        if p.string("voice.stt_provider") == "whisper" {
            self.text("voice.whisper_url", "Server address", "A Whisper-compatible server you run.", "http://");
        }

        self.push(Row::heading("voice.lock_head", "Who can talk to KRATOS"));
        let locked = p.on("voice.voice_lock");
        let status = if locked {
            "On. Checked on this PC before audio is sent."
        } else if s.voiceprint {
            "Your voice is recorded. Turn this on to use it."
        } else {
            "Only your voice gets through. Works offline."
        };
        let turn =
            if !locked && !s.voiceprint { Do::Enrol(Enrol::Voice) } else { Do::Set("voice.voice_lock", SettingValue::Bool(!locked)) };
        self.push(Row::new("voice.voice_lock", "Only my voice", status, Control::Toggle(locked), Act::Parts(vec![turn])));
        if locked {
            self.choices(
                "voice.voice_lock_sensitivity",
                "How strict",
                "Strict refuses more often.",
                &[("strict", "Strict"), ("normal", "Normal"), ("relaxed", "Relaxed")],
            );
        }
        let record = if s.voiceprint { "Record again" } else { "Record" };
        self.push(Row::buttons("voice.enroll", "Record your voice", "Six short sentences.", vec![(record, Do::Enrol(Enrol::Voice))]));

        if self.disclosed() {
            if locked {
                self.toggle("voice.voice_lock_ptt", "Check hold-to-talk too", "");
            }
            if s.voiceprint {
                self.push(
                    Row::buttons(
                        "voice.lock_delete",
                        "Delete voiceprint",
                        "Removes your voice recording from this PC.",
                        vec![("Hold to delete", send(HudCommand::VoiceLockReset))],
                    )
                    .hold(0),
                );
            }
            if s.wake.enrolled {
                self.push(
                    Row::buttons(
                        "voice.wake_delete",
                        "Delete wake recording",
                        "Goes back to hold-to-talk.",
                        vec![("Hold to delete", send(HudCommand::WakeReset))],
                    )
                    .hold(0),
                );
            }
            self.slider(
                "voice.patience_ms",
                "Pause before replying",
                "Longer waits while you think mid-sentence.",
                &[600.0, 750.0, 900.0, 1000.0, 1100.0, 1200.0, 1400.0, 1700.0, 2000.0],
                true,
                |v| format!("{} s", round2(v / 1000.0)),
            );
            let rate: Vec<f64> = (0..=50).map(|i| round2(0.5 + f64::from(i) * 0.05)).collect();
            self.slider("voice.tts_rate", "Speaking speed", "", &rate, false, |v| format!("{:.2}\u{d7}", v));
            let pitch: Vec<f64> = (0..=40).map(|i| round2(f64::from(i) * 0.05)).collect();
            self.slider("voice.tts_pitch", "Pitch", "", &pitch, false, |v| format!("{v:.2}"));
            self.toggle("voice.barge_in", "Interrupt by talking", "Stops speaking when you start.");
            self.choices(
                "voice.tts_provider",
                "Spoken replies use",
                "Leave on Automatic unless you need one.",
                &[("auto", "Automatic"), ("gemini_live", "Gemini"), ("windows_sapi", "Windows"), ("openai_tts", "OpenAI")],
            );
            self.toggle("voice.jarvis_fx", "Spatial voice effect", "Adds a little depth to the offline voice.");
            if p.on("voice.jarvis_fx") {
                let amount: Vec<f64> = (0..=20).map(|i| round2(f64::from(i) * 0.05)).collect();
                self.slider("voice.fx_amount", "Effect strength", "", &amount, false, |v| format!("{:.0}%", v * 100.0));
            }
        }
    }

    fn dim_last(&mut self, off: bool) {
        if let Some(row) = self.rows.last_mut() {
            row.enabled &= !off;
        }
    }

    fn brain(&mut self) {
        let p = self.panel;
        let s = &p.snapshot;
        let brains = ["gemini", "openai", "groq", "cerebras", "openrouter", "qwen"];
        let key = s.accounts.iter().any(|a| brains.contains(&a.id.as_str()) && a.set);
        if !key && !p.on("brain.local_model") {
            self.push(Row::buttons(
                "brain.none",
                "No model is set up.",
                "Add a free key or turn on a local model.",
                vec![("Add a key", Do::Jump(Section::Accounts, id("gemini")))],
            ));
        }
        let style = p.string("persona.style");
        let line = match style.as_str() {
            "caveman" => "Up to 12 words, facts first.",
            "normal" => "Full, courteous sentences.",
            _ => "Two short sentences.",
        };
        self.choices("persona.style", "Reply length", line, &[("caveman", "Tiny"), ("brief", "Short"), ("normal", "Full")]);
        let target = Target::Instructions;
        let saved = p.string(INSTRUCTIONS_KEY);
        let text = p.draft(&target).map_or_else(|| saved.clone(), str::to_string);
        let dirty = text != saved;
        let editing = p.editing(&target);
        let mut buttons = Vec::new();
        let mut then = Vec::new();
        if dirty {
            buttons.push("Save".to_string());
            then.push(Do::Commit(Target::Instructions));
            buttons.push("Undo changes".to_string());
            then.push(Do::Discard(Target::Instructions));
        }
        if !text.is_empty() {
            buttons.push("Clear".to_string());
            then.push(Do::Clear(Target::Instructions));
        }
        let counter = format!("{} / {}", text.chars().count(), kratos_core::config::MAX_INSTRUCTIONS_CHARS);
        let mut row = Row::new(
            INSTRUCTIONS_KEY,
            "Your instructions",
            "KRATOS follows these in every reply. They never switch off approvals, Stop or voice lock. Don\u{2019}t put passwords here.",
            Control::Multiline {
                text,
                placeholder: "For example: Always answer in Hindi.".into(),
                editing,
                counter,
                offset: p.area.get(),
                buttons,
            },
            Act::Edit { target, then },
        );
        if dirty {
            row = row.note(Tone::Warn, "Not saved yet. Ctrl + Enter saves.");
        }
        self.push(row);
        let chain = plain_chain(&s.brain_chain);
        let many = chain.contains(", then ");
        let chain = if chain.is_empty() { "Offline commands".to_string() } else { chain };
        let line = if many { format!("{chain}. The first that is reachable answers.") } else { format!("{chain}.") };
        self.push(Row::info("brain.chain", "Answers come from", &line).read_only());
        self.push(Row::info("brain.route", "Voice goes through", &plain_route(&s.voice_route)).read_only());
        self.toggle("brain.local_model", "Use a local model", "Runs on this PC with Ollama. KRATOS never downloads models.");
        if self.disclosed() {
            if p.on("brain.local_model") {
                self.text("brain.local_model_name", "Local model name", "A model you already installed in Ollama.", "model name");
                self.text(OLLAMA_URL_KEY, "Ollama address", "Usually http://localhost:11434.", "http://");
            }
            let providers: Vec<(String, String)> = [
                ("auto", "Automatic"),
                ("gemini", "Gemini"),
                ("gemini_live", "Gemini Live"),
                ("openai", "OpenAI"),
                ("deepseek", "DeepSeek"),
                ("openrouter", "OpenRouter"),
                ("groq", "Groq"),
                ("cerebras", "Cerebras"),
                ("qwen", "Qwen"),
                ("ollama", "Ollama"),
                ("lmstudio", "LM Studio"),
                ("offline", "Offline only"),
            ]
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect();
            self.picker("brain.provider", "Provider", "Leave on Automatic unless you need one service.", &providers);
        }
    }

    /// A stored credential: hidden field, Save, then Replace and Remove.
    fn secret(&mut self, slot: &str, label: &str, desc: &str) {
        let p = self.panel;
        let Some(account) = p.snapshot.accounts.iter().find(|a| a.id == slot) else { return };
        let target = Target::Secret(account.env.clone());
        let typed = p.draft(&target).map_or(0, |d| d.chars().count());
        let editing = p.editing(&target);
        let row = if account.set && !editing && typed == 0 {
            Row::buttons(
                slot,
                label,
                desc,
                vec![
                    ("Replace", Do::Edit(target.clone())),
                    ("Hold to remove", send(HudCommand::Secret { name: account.env.clone(), value: None })),
                ],
            )
            .hold(1)
            .note(Tone::Good, "Saved")
        } else {
            let mut buttons = Vec::new();
            let mut then = Vec::new();
            if typed > 0 {
                buttons.push("Save".to_string());
                then.push(Do::Commit(target.clone()));
            }
            let placeholder =
                if account.set { "Paste the new key, then press Enter" } else { "Not added. Click and paste, then press Enter" };
            let page = match slot {
                "gemini" => Some(("Get a free key", Place::GeminiKeys)),
                "google_id" => Some(("Open Google Cloud console", Place::GoogleConsole)),
                "github" => Some(("Create a token on GitHub", Place::GithubTokens)),
                "spotify" => Some(("Open the Spotify dashboard", Place::SpotifyApps)),
                _ => None,
            };
            let mut link = None;
            if let Some((text, place)) = page.filter(|_| !account.set) {
                link = Some(buttons.len() as u8 + 1);
                buttons.push(text.to_string());
                then.push(send(HudCommand::OpenPlace(place)));
            }
            let control =
                Control::Field { text: String::new(), placeholder: placeholder.into(), secret: Some(typed), path: false, editing, buttons };
            let row = Row::new(slot, label, desc, control, Act::Edit { target, then });
            match link {
                Some(part) => row.link(part),
                None => row,
            }
        };
        self.push(row);
    }

    fn accounts(&mut self) {
        let p = self.panel;
        if p.back {
            self.push(Row::buttons(
                "accounts.back",
                "",
                "",
                vec![("Back to Connectors", Do::Jump(Section::Connectors, id("connectors.header")))],
            ));
        }
        self.push(Row::info("accounts.header", "", "Keys are stored encrypted by Windows on this PC, never in the settings file."));
        if !p.snapshot.accounts.iter().any(|a| a.set) {
            self.push(
                Row::buttons(
                    "accounts.none",
                    "No keys yet.",
                    "KRATOS works for basic commands without one.",
                    vec![("Paste Gemini key", Do::Jump(Section::Accounts, id("gemini")))],
                )
                .main(),
            );
        }
        self.secret("gemini", "Gemini key", "Live voice and the cloud brain. What you say then goes to Google.");
        self.secret("openai", "OpenAI key", "Optional. OpenAI voice and brain.");
        self.secret("groq", "Groq key", "Optional. Answers when Gemini is used up. From console.groq.com.");
        self.secret("cerebras", "Cerebras key", "Optional. Another fast backup. From cloud.cerebras.ai.");
        self.secret("openrouter", "OpenRouter key", "Optional. Free backup models. From openrouter.ai.");
        self.secret("qwen", "Model Studio key", "Optional. Qwen backup voice. From modelstudio.console.alibabacloud.com.");
        self.text("voice.qwen_workspace", "Model Studio workspace ID", "Needed for the Qwen voice.", "Workspace ID");
        self.secret("brave", "Brave Search key", "Optional. Better web search.");
        self.push(Row::heading("accounts.services", "Services"));
        self.secret("google_id", "Google client ID", "For Gmail, Calendar and Drive. Create a free desktop OAuth client.");
        self.secret("google_secret", "Google client secret", "From the same OAuth client.");
        self.secret("github", "GitHub token", "For repositories and issues.");
        self.secret("spotify", "Spotify client ID", "From your app in the Spotify dashboard.");
        if self.disclosed() {
            self.push(Row::heading("accounts.home", "Home Assistant"));
            self.secret("home_assistant", "Home Assistant token", "A long-lived token from your Home Assistant profile.");
            self.text("iot.home_assistant_url", "Home Assistant address", "", "http://");
            self.toggle("iot.enabled", "Smart home", "Control Home Assistant scenes and devices.");
            self.push(Row::heading("accounts.telegram", "Telegram"));
            self.secret("telegram", "Telegram bot token", "Lets KRATOS message you, and take commands if you turn that on.");
            let shown = p.string("alerts.allowed_telegram_users");
            self.field(
                Target::Ids("alerts.allowed_telegram_users"),
                "alerts.allowed_telegram_users",
                "Who can send commands",
                "Only these Telegram users are obeyed.",
                shown,
                "User IDs, separated by commas",
            );
            self.toggle(
                "alerts.relay_enabled",
                "Telegram commands",
                "Accept commands from the users above. Approvals still happen on this PC.",
            );
        }
    }

    fn connector(&mut self, item: &ConnectorStatus) {
        let custom = item.kind == CUSTOM_API_KIND;
        let id_of = item.id.clone();
        let (label, act): (&str, Do) = if custom {
            if item.state == ConnState::Connected {
                ("Turn off", send(HudCommand::Connector(ConnectorRequest::SetCustomEnabled { name: id_of, enabled: false })))
            } else {
                ("Turn on", send(HudCommand::Connector(ConnectorRequest::SetCustomEnabled { name: id_of, enabled: true })))
            }
        } else {
            let connect = |label| (label, send(HudCommand::Connector(ConnectorRequest::Connect(item.id.clone()))));
            let learned = item.kind == "ui";
            match item.state {
                ConnState::Connected => {
                    (if learned { "Turn off" } else { "Disconnect" }, send(HudCommand::Connector(ConnectorRequest::Disconnect(id_of))))
                }
                ConnState::Connecting => ("Working", send(HudCommand::Connector(ConnectorRequest::Refresh))),
                ConnState::NeedsSignIn => ("Sign in", send(HudCommand::Connector(ConnectorRequest::SignIn(id_of)))),
                ConnState::Error => connect("Try again"),
                ConnState::Available | ConnState::Disabled => connect(if learned { "Turn on" } else { "Connect" }),
                ConnState::NeedsSetup => match item.id.as_str() {
                    "google" => ("Set up", Do::Jump(Section::Accounts, id("google_id"))),
                    "github" => ("Set up", Do::Jump(Section::Accounts, id("github"))),
                    "spotify" => ("Set up", Do::Jump(Section::Accounts, id("spotify"))),
                    _ => connect("Try again"),
                },
            }
        };
        let state = match item.state {
            ConnState::Connected => "Connected",
            ConnState::Connecting => "Connecting",
            ConnState::NeedsSignIn => "Sign in needed",
            ConnState::NeedsSetup => "Setup needed",
            ConnState::Error => "Not working",
            ConnState::Disabled => "Off",
            ConnState::Available => "Available",
        };
        let mut desc = state.to_string();
        if item.tools > 0 {
            desc.push_str(&format!(", {}", plural(item.tools as u64, "tool", "tools")));
        }
        if item.state == ConnState::Error {
            // the raw reason is under About, not in the list
            desc = "Not working. Try again, or see About.".into();
        } else if matches!(item.state, ConnState::Available | ConnState::NeedsSetup) && !item.needs.is_empty() {
            if item.needs == "sign-in is optional" {
                desc.push_str(". Sign-in is optional.");
            } else {
                desc.push_str(&format!(". Needs {}.", item.needs));
            }
        }
        let mut buttons = vec![(label, act)];
        let removable = matches!(item.kind.as_str(), "stdio" | "http") || custom;
        if removable {
            buttons.push(("Hold to remove", send(HudCommand::Connector(ConnectorRequest::Remove(item.id.clone())))));
        }
        let mut row = Row::buttons(&format!("connector.{}", item.id), &item.name, &desc, buttons);
        if removable {
            row = row.hold(1);
        }
        // one request at a time: a press now would be ignored
        self.push(row.dim(self.panel.busy));
    }

    fn connectors(&mut self) {
        let p = self.panel;
        self.push(Row::info("connectors.header", "", "Anything that sends or changes data asks you first."));
        let Some(snapshot) = &p.connectors else {
            self.push(Row::info("connectors.wait", "Working", "Reading your connectors."));
            return;
        };
        if let Some((message, ok)) = &snapshot.message {
            let tone = if *ok { Tone::Good } else { Tone::Error };
            self.push(Row::info("connectors.message", "", "").note(tone, message.clone()));
        }
        if p.busy {
            self.push(Row::info("connectors.busy", "Working", "Finish signing in in your browser if a page opened."));
        }
        let groups: [(&str, &str, Belongs); 5] = [
            ("connectors.on", "Connected", |c| {
                c.kind != "catalog" && c.kind != "ui" && matches!(c.state, ConnState::Connected | ConnState::Connecting)
            }),
            ("connectors.attention", "Needs attention", |c| {
                c.kind != "catalog" && c.kind != "ui" && matches!(c.state, ConnState::Error | ConnState::NeedsSignIn)
            }),
            ("connectors.off", "Off", |c| {
                c.kind != "catalog" && c.kind != "ui" && matches!(c.state, ConnState::Disabled | ConnState::Available)
            }),
            ("connectors.learned", "Apps KRATOS learned", |c| c.kind == "ui"),
            // never set up is not a problem to look at, only something to pick
            ("connectors.available", "Available", |c| c.kind == "catalog" || (c.kind != "ui" && c.state == ConnState::NeedsSetup)),
        ];
        if !snapshot.items.iter().any(|c| c.state == ConnState::Connected) {
            self.push(Row::info("connectors.none", "Nothing connected yet.", "Pick one below."));
        }
        for (name, title, belongs) in groups {
            let mut items = snapshot.items.iter().filter(|c| belongs(c)).peekable();
            if items.peek().is_none() {
                continue;
            }
            self.push(Row::heading(name, title));
            for item in items {
                self.connector(item);
            }
        }
        if !snapshot.items.iter().any(|c| c.kind == "catalog" || c.state == ConnState::NeedsSetup) {
            self.push(Row::heading("connectors.available", "Available"));
            self.push(Row::info("connectors.all", "", "Everything here is connected."));
        }
        if self.disclosed() {
            self.push(Row::heading("connectors.add", "Add a server"));
            let name = p.draft(&Target::ServerName).unwrap_or_default().to_string();
            self.field(Target::ServerName, "connectors.name", "Name", "", name.clone(), "my-server");
            let target = p.draft(&Target::ServerAddress).unwrap_or_default().to_string();
            self.field(
                Target::ServerAddress,
                "connectors.target",
                "Command or address",
                "A program to run, or an https:// address.",
                target.clone(),
                "https://",
            );
            self.push(Row::buttons("connectors.addbutton", "", "", vec![("Add and connect", Do::AddServer)]).dim(p.busy));
        }
    }

    fn memory(&mut self) {
        let p = self.panel;
        let mode = p.string("memory.mode");
        let off = mode == "off";
        let line = match mode.as_str() {
            "short_term" => "Remembers until you quit. Nothing is written to disk.",
            "off" => "Memory is off. Nothing is stored.",
            _ => "Remembers across restarts, kept on this PC.",
        };
        self.choices("memory.mode", "Memory", line, &[("long_term", "Long-term"), ("short_term", "This session"), ("off", "Off")]);
        let footnote = Row::info("memory.footnote", "", "Reminders, timers, routines and clipboard history are always saved.");
        if off {
            self.push(footnote);
            return;
        }
        let Some(view) = &p.memory else {
            self.push(Row::info("memory.wait", "Working", "Reading what KRATOS remembers."));
            return;
        };
        let mut stored = format!("{}, {} pinned.", plural(view.memories, "memory", "memories"), view.pinned);
        if view.reminders_open > 0 {
            stored.push_str(&format!(" {}.", plural(view.reminders_open, "open reminder", "open reminders")));
        }
        // on a new PC the empty line below says it all
        if view.memories > 0 || view.reminders_open > 0 {
            self.push(Row::info("memory.stored", "What is stored", &stored));
        }
        if view.memories > 0 || !view.query.is_empty() {
            self.field(Target::MemorySearch, "memory.search", "Search memories", "", view.query.clone(), "Type, then press Enter");
        }
        if !view.message.is_empty() {
            let tone = if view.ok { Tone::Good } else { Tone::Error };
            self.rows.last_mut().into_iter().for_each(|r| r.note = Some((tone, view.message.clone())));
        }
        if view.items.is_empty() {
            let text = if !view.query.is_empty() {
                format!("No memory matches \u{201c}{}\u{201d}.", view.query)
            } else if mode == "short_term" {
                "Nothing remembered this session.".into()
            } else {
                "Nothing learned yet. Say \u{201c}remember that \u{2026}\u{201d}.".into()
            };
            self.push(Row::info("memory.empty", "", &text));
        }
        for item in &view.items {
            let desc = if item.pinned { "Pinned" } else { "" };
            let forget = if p.armed == Some(item.id) { "Forget this?" } else { "Forget" };
            let pin = if item.pinned { "Unpin" } else { "Pin" };
            let mut row = Row::buttons(
                "",
                &item.content,
                desc,
                vec![
                    (pin, send(HudCommand::Memory(MemoryRequest::Pin { id: item.id, pinned: !item.pinned }))),
                    (forget, Do::Forget(item.id)),
                ],
            )
            .danger(1, p.armed == Some(item.id));
            row.id = id(&format!("memory.{}", item.id));
            self.push(row);
        }
        self.push(Row::heading("learned.head", "Things KRATOS learned"));
        if p.snapshot.learnings.is_empty() {
            self.push(Row::info("learned.empty", "", "Nothing learned about your apps yet."));
        }
        for lesson in &p.snapshot.learnings {
            let target = Target::Lesson(lesson.id);
            let from = if lesson.source == "user" { "from you" } else { "from KRATOS" };
            let used = format!("Used {}, {from}.", plural(u64::from(lesson.uses), "time", "times"));
            let name = format!("learned.{}", lesson.id);
            if p.editing(&target) {
                let text = p.draft(&target).unwrap_or_default().to_string();
                let control = Control::Field {
                    text,
                    placeholder: String::new(),
                    secret: None,
                    path: false,
                    editing: true,
                    buttons: vec!["Save".into()],
                };
                let act = Act::Edit { target: target.clone(), then: vec![Do::Commit(target)] };
                self.push(Row::new(&name, &lesson.subject, &used, control, act));
            } else {
                let row = Row::buttons(
                    &name,
                    &lesson.subject,
                    &format!("{}\n{used}", lesson.lesson),
                    vec![("Edit", Do::Edit(target)), ("Hold to delete", send(HudCommand::Learn(LearnRequest::Delete(lesson.id))))],
                )
                .hold(1);
                self.push(row);
            }
        }
        if !p.snapshot.learnings.is_empty() {
            self.push(
                Row::buttons(
                    "learned.clear",
                    "Clear learned",
                    "Forgets every lesson.",
                    vec![("Hold to clear all", send(HudCommand::Learn(LearnRequest::Clear)))],
                )
                .hold(0),
            );
        }
        let (title, button) =
            if mode == "short_term" { ("Forget this session", "Hold to forget") } else { ("Forget everything", "Hold to forget") };
        self.push(
            Row::buttons(
                "memory.wipe",
                title,
                "Deletes every memory and the conversation log. Reminders stay.",
                vec![(button, send(HudCommand::Memory(MemoryRequest::ForgetEverything)))],
            )
            .hold(0),
        );
        self.push(footnote);
        if self.disclosed() {
            self.toggle("memory.auto_capture", "Learn from conversations", "Saves facts you mention without being asked.");
        }
    }

    fn routines(&mut self) {
        let p = self.panel;
        let on = p.on("proactive.enabled");
        self.push(Row::heading("routines.head", "Routines"));
        match &p.routines {
            None => self.push(Row::info("routines.wait", "Working", "Reading your routines.")),
            Some(view) => {
                if !view.status.is_empty() {
                    let tone = if view.ok { Tone::Good } else { Tone::Error };
                    self.push(Row::info("routines.status", "", "").note(tone, view.status.clone()));
                }
                if view.routines.is_empty() {
                    let chips = [
                        "every morning at 9 brief me",
                        "every day at 6 pm remind me to stretch",
                        "every Monday at 10 open my calendar",
                        "every hour check the weather",
                    ];
                    self.push(Row::buttons(
                        "routines.empty",
                        "No routines yet.",
                        "Try \u{201c}every morning at 9 brief me\u{201d}, or pick one.",
                        chips.map(|chip| (chip, Do::Fill(chip.into()))).to_vec(),
                    ));
                }
                for r in &view.routines {
                    let next = r.next_run.as_ref().map_or_else(String::new, |t| format!(" Next: {t}."));
                    let desc = format!("{}: {}.{next}", r.trigger, r.steps);
                    let pause = if r.enabled { "Pause" } else { "Resume" };
                    let row = Row::buttons(
                        &format!("routine.{}", r.id),
                        &r.name,
                        &desc,
                        vec![
                            ("Run now", send(HudCommand::Routines(RoutinesCommand::Run(r.id)))),
                            (pause, send(HudCommand::Routines(RoutinesCommand::SetEnabled { id: r.id, on: !r.enabled }))),
                            ("Hold to delete", send(HudCommand::Routines(RoutinesCommand::Delete(r.id)))),
                        ],
                    )
                    .hold(2);
                    self.push(row);
                }
                self.push(Row::info("routines.note", "", "Saved on this PC. Risky steps still ask you."));
            }
        }
        self.push(Row::heading("alerts.head", "Alerts"));
        self.toggle("proactive.enabled", "Alerts on", "KRATOS tells you when something needs you.");
        self.toggle_if(on, "proactive.speak", "Say alerts aloud", "Off shows them silently.");
        if let Some(view) = &p.routines {
            let dnd = view.dnd;
            self.push(
                Row::new(
                    "proactive.dnd",
                    "Do not disturb",
                    "Holds alerts until you turn this off.",
                    Control::Toggle(dnd),
                    Act::Parts(vec![send(HudCommand::Routines(RoutinesCommand::Dnd(!dnd)))]),
                )
                .dim(!on),
            );
        }
        self.toggle_if(on, "sense.natural_pause", "Wait for a pause", "Alerts hold until you stop typing. Critical ones never wait.");
        self.toggle("sense.away_card", "While you were away", "One summary when you come back.");
        let shown = p.string("proactive.quiet_hours");
        let target = Target::Key("proactive.quiet_hours");
        let editing = p.editing(&target);
        let text = p.draft(&target).map_or_else(|| shown.clone(), str::to_string);
        let clear = !shown.is_empty() && !editing;
        let buttons = if clear { vec!["Turn off".to_string()] } else { Vec::new() };
        let then = if clear { vec![Do::Set("proactive.quiet_hours", SettingValue::text(""))] } else { Vec::new() };
        let control = Control::Field { text, placeholder: "Off".into(), secret: None, path: false, editing, buttons };
        let desc = "No spoken alerts in this window, such as 23:00-07:00.";
        self.push(Row::new("proactive.quiet_hours", "Quiet hours", desc, control, Act::Edit { target, then }).dim(!on));
        self.push(Row::heading("alerts.types", "Alert types"));
        for kind in AlertKind::ALL {
            // AlertKind ids are the `proactive.alert_<id>` keys
            let Some(s) = setting(&format!("proactive.alert_{}", kind.id())) else { continue };
            let label = match kind.id() {
                "battery" => "Battery low or critical",
                "disk" => "Disk nearly full",
                "thermal" => "CPU or GPU temperature",
                "network" => "Network lost or back",
                "headset" => "Headset battery",
                "meeting" => "Upcoming meetings",
                "process" => "Long task finished",
                "heartbeat" => "Check-ins",
                "routine" => "Routine results",
                _ => kind.label(),
            };
            self.toggle_if(on, s.key, label, "");
        }
        if self.disclosed() {
            self.segments(
                "proactive.heartbeat_minutes",
                "Check in every",
                "",
                &[
                    (SettingValue::Int(0), "Off"),
                    (SettingValue::Int(15), "15 min"),
                    (SettingValue::Int(30), "30 min"),
                    (SettingValue::Int(60), "60 min"),
                ],
            );
            self.number("proactive.max_alerts_per_10min", "Most alerts in 10 minutes", "", 1.0, "");
            self.push(Row::heading("levels.head", "Alert levels"));
            self.number("proactive.battery_low", "Low battery", "", 5.0, "%");
            self.number("proactive.battery_critical", "Critical battery", "", 1.0, "%");
            self.number("proactive.disk_free_percent", "Free disk below", "", 1.0, "%");
            self.number("proactive.cpu_temp_c", "CPU temperature", "", 5.0, " \u{b0}C");
            self.number("proactive.gpu_temp_c", "GPU temperature", "", 5.0, " \u{b0}C");
            self.number("proactive.headset_battery", "Headset battery", "", 5.0, "%");
            self.number("proactive.meeting_lead_minutes", "Meeting notice", "", 5.0, " min before");
            self.number("proactive.process_min_secs", "Long task means over", "", 30.0, " s");
        }
    }

    fn phone(&mut self) {
        let p = self.panel;
        let now = kratos_core::unix_ms();
        let Some(view) = &p.phone else {
            self.push(Row::info("phone.wait", "Working", "Checking the phone link."));
            return;
        };
        self.push(Row::new(
            "phone.enabled",
            "Phone link",
            "Use your phone with this PC on the same network.",
            Control::Toggle(view.enabled),
            Act::Parts(vec![send(HudCommand::Phone(PhoneCommand::Enable(!view.enabled)))]),
        ));
        if let Some(row) = self.rows.last_mut() {
            // said once: the paired list and the error say the rest
            if !view.enabled {
                row.desc = "Phone link is off. Turn it on to use your phone with this PC. Both need the same network.".into();
            } else if view.error.is_none() && view.phones.is_empty() {
                row.desc = format!("{}.", view.headline(now));
            }
            row.note = view.error.clone().map(|e| (Tone::Error, e));
        }
        if view.enabled {
            match &view.pairing {
                Some(code) if code.seconds_left(now) > 0 => {
                    let left = code.seconds_left(now);
                    let clock = format!("Code expires in {}:{:02}", left / 60, left % 60);
                    self.push(Row::new("phone.qr", "", "", Control::Qr(code.link.expose().to_string()), Act::None));
                    self.push(Row::buttons(
                        "phone.pair",
                        &clock,
                        "Open KRATOS on your phone and scan the code. It works once.",
                        vec![
                            ("Copy link", send(HudCommand::Phone(PhoneCommand::CopyLink))),
                            ("Cancel", send(HudCommand::Phone(PhoneCommand::EndPairing))),
                        ],
                    ));
                }
                expired => {
                    let title = if expired.is_some() { "Code expired, make a new one" } else { "Add a phone" };
                    // without an open port there is nothing to pair with
                    let desc = match (view.listening, &view.error) {
                        (true, _) if expired.is_none() && view.phones.is_empty() => view.hint(now),
                        (false, None) => "Starting the phone link.".into(),
                        (false, Some(_)) => "Pairing works once the link is running.".into(),
                        _ => String::new(),
                    };
                    let pair = vec![("Pair a phone", send(HudCommand::Phone(PhoneCommand::Pair)))];
                    self.push(Row::buttons("phone.pair", title, &desc, pair).main().dim(!view.listening));
                }
            }
        }
        if !view.phones.is_empty() {
            self.push(Row::heading("phone.list", "Paired phones"));
        }
        for phone in &view.phones {
            let desc = format!("{}, {}", phone.kind(), phone.status());
            self.push(
                Row::buttons(
                    &format!("phone.{}", phone.id),
                    &phone.name,
                    &desc,
                    vec![("Hold to unpair", send(HudCommand::Phone(PhoneCommand::Remove(phone.id.clone()))))],
                )
                .hold(0),
            );
        }
        if view.enabled {
            for (name, label, desc, on, command) in [
                (
                    "phone.screen",
                    "Phones can see the screen",
                    "Off unless you turn it on.",
                    view.allow_screen,
                    PhoneCommand::AllowScreen(!view.allow_screen),
                ),
                (
                    "phone.clipboard",
                    "Phones can use the clipboard",
                    "Read and write this PC\u{2019}s clipboard.",
                    view.allow_clipboard,
                    PhoneCommand::AllowClipboard(!view.allow_clipboard),
                ),
            ] {
                self.push(Row::new(name, label, desc, Control::Toggle(on), Act::Parts(vec![send(HudCommand::Phone(command))])));
            }
        }
        self.push(Row::info("phone.footnote", "", "Approvals always happen on this PC."));
        if view.enabled && self.disclosed() {
            let shown = format!("{}", p.number("phone.port"));
            self.field(Target::Key("phone.port"), "phone.port", "Port", "Change only if another app uses 47815.", shown, "47815");
        }
    }

    /// A switch that goes through the safety gate: lowering it files the hold card.
    fn safety(&mut self, name: &str, key: &str, on: bool, label: &str, desc: &str) {
        let act = send(HudCommand::SafetySwitch { key: key.into(), on: !on });
        self.push(Row::new(name, label, desc, Control::Toggle(on), Act::Parts(vec![act])));
    }

    fn privacy(&mut self) {
        let p = self.panel;
        self.push(Row::info("privacy.brakes", "", "Touch the mouse and KRATOS pauses. Press Esc twice to stop everything."));
        self.safety(
            "safety.confirm_destructive",
            "confirm_destructive",
            p.on("safety.confirm_destructive"),
            "Ask before risky changes",
            "Moving files and closing windows wait for your hold. Turning this off takes a hold.",
        );
        self.safety(
            "safety.autopilot",
            "autopilot",
            p.autopilot,
            "Autopilot",
            "Turning it on takes a hold. Then tasks you start run without asking; payments, permanent deletion and security still ask. Off after a hard stop or restart.",
        );
        let full = p.snapshot.full_access;
        self.push(
            Row::new(
                "safety.full_access",
                "Full access",
                "Lets KRATOS control administrator windows from a protected copy. Windows asks once, and again after an update. Payments and deletes still ask.",
                Control::Toggle(full),
                Act::Parts(vec![send(HudCommand::FullAccess(!full))]),
            )
            .note(Tone::Warn, "A program already running under your account could still steer KRATOS. Use it only on a PC you trust."),
        );
        self.toggle(
            "general.activity_log",
            "Remember my activity",
            "A 7-day log of the front app and window title, kept on this PC for your briefing. Off deletes it.",
        );
        self.toggle(
            "chronos.enabled",
            "Notice what I am working on",
            "Looks at what is in front right now to suggest help. The log above is separate.",
        );
        self.safety(
            "sense.clipboard_guard",
            "clipboard_guard",
            p.on("sense.clipboard_guard"),
            "Clipboard guard",
            "Warns when a copied payment address is swapped. Nothing is stored. Turning it off takes a hold.",
        );
        if self.disclosed() {
            self.toggle("hud.lock_on_start", "Start locked", "Wake it with the keys or a click.");
            self.segments(
                "hud.relock_after_secs",
                "Lock after",
                "",
                &[
                    (SettingValue::Int(0), "Never"),
                    (SettingValue::Int(60), "1 min"),
                    (SettingValue::Int(300), "5 min"),
                    (SettingValue::Int(900), "15 min"),
                    (SettingValue::Int(3600), "60 min"),
                ],
            );
            self.number("safety.confirm_ttl_secs", "Approval expires after", "", 10.0, " s");
            self.toggle("safety.excluded_from_capture", "Hide from screen recording", "KRATOS does not appear in captures.");
            self.toggle("eyes.enabled", "Look at the screen", "While I work, the voice model gets a picture after each step.");
            self.toggle("gesture.enabled", "Camera gestures", "The camera opens only when you ask.");
            self.toggle("sentry.enabled", "Camera sentry", "Watches for movement when you arm it.");
            self.toggle("prometheus.enabled", "Custom tools", "Lets KRATOS run tools it writes, in a sandbox.");
        }
    }

    fn appearance(&mut self) {
        let p = self.panel;
        let current = p.string("orb.color");
        let colors = ORB_SWATCHES
            .iter()
            .map(|h| {
                let v = u32::from_str_radix(h.trim_start_matches('#'), 16).unwrap_or(0);
                [(v >> 16) as u8, (v >> 8) as u8, v as u8]
            })
            .collect();
        let selected = ORB_SWATCHES.iter().position(|h| h.eq_ignore_ascii_case(&current));
        const NAMES: [&str; 6] = ["Cyan", "Red", "Green", "Amber", "Violet", "White"];
        let shown = selected.map_or_else(|| format!("Custom {current}"), |i| format!("{} {}", NAMES[i], ORB_SWATCHES[i]));
        self.push(Row::new(
            "orb.color",
            "Colour",
            &format!("{shown}. One accent for the core, orb, cursor and phone."),
            Control::Swatches { colors, names: NAMES.iter().map(|n| n.to_string()).collect(), selected },
            Act::Parts(ORB_SWATCHES.iter().map(|h| Do::Colour(h)).collect()),
        ));
        self.choices("hud.density", "Detail", "Full adds instrument readouts around the edges.", &[("calm", "Calm"), ("full", "Full")]);
        self.toggle("hud.agent_cursor", "KRATOS cursor", "A second pointer shows where KRATOS is clicking.");
        self.toggle("hud.auto_draw", "Draw on screen to explain", "Circles and arrows over the thing it means.");
        self.toggle("hud.reduce_motion", "Reduce motion", "Fades replace movement.");
        let still = p.on("hud.reduce_motion");
        self.toggle_if(!still, "hud.wake_animation", "Wake animation", "");
        self.toggle("hud.effects", "Screen effects", "A short light cue at the screen edge when something changes.");
        self.toggle("orb.enabled", "Desktop orb", "A small orb that stays on your desktop.");
        if self.disclosed() {
            if p.on("hud.effects") {
                const EFFECTS: [&str; 10] =
                    ["Listening", "Thinking", "Working", "Done", "Problem", "Approval", "Drawing", "Hard stop", "Autopilot", "Watching"];
                let (mut labels, mut on, mut acts) = (Vec::new(), Vec::new(), Vec::new());
                for (at, kind) in MomentKind::ALL.into_iter().enumerate() {
                    let Some(s) = setting(&format!("hud.{}", kind.key())) else { continue };
                    let lit = p.on(s.key);
                    labels.push(EFFECTS.get(at).copied().unwrap_or_else(|| kind.label()).to_string());
                    on.push(lit);
                    acts.push(Do::Set(s.key, SettingValue::Bool(!lit)));
                }
                let control = Control::Chips { labels, on };
                self.push(Row::new("hud.effect_grid", "Which effects", "", control, Act::Parts(acts)));
            }
            if p.on("orb.enabled") {
                self.push(Row::heading("orb.head", "Desktop orb"));
                self.choices("orb.show", "Show the orb", "", &[("auto", "Automatically"), ("always", "Always"), ("never", "Never")]);
                let sizes: Vec<f64> = (0..=14).map(|i| f64::from(64 + i * 32)).collect();
                self.slider("orb.size", "Orb size", "", &sizes, true, |v| format!("{v:.0} px"));
                self.choices(
                    "orb.corner",
                    "Orb corner",
                    "",
                    &[
                        ("bottom-right", "Bottom right"),
                        ("bottom-left", "Bottom left"),
                        ("top-right", "Top right"),
                        ("top-left", "Top left"),
                    ],
                );
            }
            self.toggle("orb.system_cursor", "Use the KRATOS pointer everywhere", "Restored when KRATOS quits.");
            if p.on("hud.auto_draw") {
                self.number("hud.auto_draw_secs", "Drawings stay for", "", 1.0, " s");
            }
            self.toggle("hud.always_on_top", "Keep window on top", "");
            self.toggle_if(!still, "hud.parallax", "Depth effect", "The view shifts slightly with the pointer.");
        }
    }

    fn about(&mut self) {
        let p = self.panel;
        let a = &p.about;
        self.push(Row::info("about.version", "Version", &format!("KRATOS {}", a.version)));
        let mut what = plural(a.abilities as u64, "ability", "abilities");
        if a.plugins > 0 {
            what.push_str(&format!(", {}", plural(a.plugins as u64, "custom tool", "custom tools")));
        }
        self.push(Row::buttons("about.abilities", "What KRATOS can do", &what, vec![("Show list", Do::Fill("what can you do".into()))]));
        let checked = if p.snapshot.diagnostics.is_empty() { "Not checked yet." } else { "" };
        let mut buttons = vec![("Run checks", send(HudCommand::Diagnostics { copy: false }))];
        if !p.snapshot.diagnostics.is_empty() {
            buttons.push(("Copy report", send(HudCommand::Diagnostics { copy: true })));
        }
        self.push(Row::buttons("about.diagnostics", "Diagnostics", checked, buttons));
        for (i, d) in p.snapshot.diagnostics.iter().enumerate() {
            let tone = match d.level {
                0 => Tone::Good,
                1 => Tone::Warn,
                _ => Tone::Error,
            };
            let mut row = Row::info("", &d.label, "").note(tone, d.detail.clone());
            row.id = id(&format!("about.check{i}"));
            self.push(row);
        }
        for c in p.connectors.iter().flat_map(|s| &s.items).filter(|c| c.state == ConnState::Error && !c.detail.is_empty()) {
            let mut row = Row::info("", &c.name, "").note(Tone::Error, c.detail.clone());
            row.id = id(&format!("about.connector.{}", c.id));
            self.push(row);
        }
        if self.disclosed() {
            self.push(Row::info("about.host", "This PC", &a.host));
            self.push(Row::buttons(
                "about.files",
                "For advanced use",
                "",
                vec![
                    ("Open settings file", send(HudCommand::OpenPlace(Place::Settings))),
                    ("Open logs", send(HudCommand::OpenPlace(Place::Logs))),
                ],
            ));
        }
    }
}
