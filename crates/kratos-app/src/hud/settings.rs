//! Settings: one place, a rail of light with eleven sections and one scrolling
//! column. Opened by the gear, by typing `settings`, and by
//! [`HudCommand::OpenSettings`].
//!
//! Changes apply at once: every control writes one `kratos.toml` key
//! ([`HudCommand::SetSetting`]), so nothing changed by voice is ever reverted.
//! Only secrets and Your instructions have an explicit Save. Anything that
//! deletes is held for a second, with a physical press.
//!
//! This file is the state and the input; [`rows`] says what a section shows,
//! [`layout`] where it goes, and `ui/settings_view.rs` draws it. All pure.

#[path = "settings_layout.rs"]
pub mod layout;
#[path = "settings_rows.rs"]
pub mod rows;

use super::state::Spring;
use super::voicelock::{EnrollHit, EnrollSheet};
use crate::link::HudCommand;
use kratos_core::connectors::{ConnectorRequest, ConnectorsSnapshot};
use kratos_core::memview::{MemoryRequest, MemoryView};
use kratos_core::phone::{PhoneCommand, PhoneView};
use kratos_core::proactive::{RoutinesCommand, RoutinesView};
use kratos_core::settings::{
    check_setting, setting, validate_key, Apply, LearnRequest, SettingKind, SettingValue, SettingsSnapshot, INSTRUCTIONS_KEY,
};
use kratos_core::voicelock::VoiceLockView;
use kratos_core::SecretValue;
use rows::{Act, Control, Do, Enrol, Row, Target, Tone};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use winit::keyboard::{Key, NamedKey};

/// How long a destructive button must be held.
pub const HOLD_SECS: f64 = 1.0;
/// Sliders and steppers save this long after the last change.
const SETTLE_SECS: f64 = 0.3;
/// Longest text accepted in one single-line field.
pub const FIELD_CAP: usize = 512;
/// Reference px one wheel notch scrolls.
const WHEEL_STEP: f32 = 72.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Section {
    #[default]
    General,
    Voice,
    Brain,
    Accounts,
    Connectors,
    Memory,
    Routines,
    Phone,
    Privacy,
    Appearance,
    About,
}

impl Section {
    pub const ALL: [Section; 11] = [
        Section::General,
        Section::Voice,
        Section::Brain,
        Section::Accounts,
        Section::Connectors,
        Section::Memory,
        Section::Routines,
        Section::Phone,
        Section::Privacy,
        Section::Appearance,
        Section::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Voice => "Voice",
            Section::Brain => "Brain",
            Section::Accounts => "Accounts and keys",
            Section::Connectors => "Connectors",
            Section::Memory => "Memory",
            Section::Routines => "Routines and alerts",
            Section::Phone => "Phone",
            Section::Privacy => "Privacy and safety",
            Section::Appearance => "Appearance",
            Section::About => "About",
        }
    }

    /// The name `kratos snapshot --sheet` takes.
    pub fn id(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Voice => "voice",
            Section::Brain => "brain",
            Section::Accounts => "accounts",
            Section::Connectors => "connectors",
            Section::Memory => "memory",
            Section::Routines => "routines",
            Section::Phone => "phone",
            Section::Privacy => "privacy",
            Section::Appearance => "appearance",
            Section::About => "about",
        }
    }

    pub fn from_id(id: &str) -> Option<Section> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

/// Clickable parts of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsHit {
    /// The sheet itself (absorbs clicks between controls).
    Sheet,
    /// The scrolling column between controls (drag to scroll).
    Column,
    Close,
    Rail(u8),
    Search,
    /// The cross that empties the search.
    Clear,
    /// Control `.1` of the row with id `.0`.
    Row(u32, u8),
    /// Something on the enrollment sheet.
    Enroll(EnrollHit),
}

/// What an interaction asks the shell to do.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelAction {
    Command(HudCommand),
    /// Recolour the HUD now (the save follows).
    OrbColor(String),
    /// Put a phrase into the command bar.
    Fill(String),
    Close,
}

/// One key press or release, already decoded by the shell.
pub struct Press<'a> {
    pub key: &'a Key,
    pub text: Option<&'a str>,
    pub pressed: bool,
    pub repeat: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// [`combo_label`] of this press.
    pub combo: Option<String>,
}

/// The text field being typed into.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub row: u32,
    pub target: Target,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Hold {
    row: u32,
    part: u8,
    since: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    last_y: f32,
    last_t: f64,
    velocity: f32,
    moved: f32,
}

/// Static facts for the About section.
#[derive(Debug, Clone, Default)]
pub struct About {
    pub version: String,
    pub abilities: usize,
    pub plugins: usize,
    pub host: String,
}

pub struct SettingsPanel {
    pub open: bool,
    pub appear: Spring,
    pub snapshot: SettingsSnapshot,
    pub section: Section,
    /// The "More" disclosure, per section.
    pub more: [bool; 11],
    /// Keyboard focus: row id and part.
    pub focus: Option<(u32, u8)>,
    pub search: String,
    pub edit: Option<Edit>,
    /// Typed but not yet saved text (secrets, instructions, a new server).
    drafts: Vec<(Target, String)>,
    /// Values sent but not yet confirmed by a snapshot.
    pending: BTreeMap<&'static str, SettingValue>,
    /// A slider or stepper value waiting for the hand to rest.
    later: Option<(&'static str, SettingValue, f64)>,
    hold: Option<Hold>,
    /// A memory whose Forget was pressed once.
    pub armed: Option<i64>,
    /// Inline messages under rows.
    pub notes: BTreeMap<u32, (Tone, String)>,
    /// Keys changed this session that only take effect at the next start.
    pub later_keys: BTreeSet<&'static str>,
    pub memory: Option<MemoryView>,
    pub routines: Option<RoutinesView>,
    pub connectors: Option<ConnectorsSnapshot>,
    /// A connector request is running.
    pub busy: bool,
    /// Autopilot, mirrored from the safety gate (never saved).
    pub autopilot: bool,
    pub phone: Option<PhoneView>,
    /// We asked for the phone view; its reply must not pull the screen back.
    asked_phone: bool,
    pub enroll: EnrollSheet,
    /// A connector's "Set up" jumped to Accounts: offer the way back.
    pub back: bool,
    pub about: About,
    pub rail: Spring,
    // Geometry the view reports back (reference px).
    pub scroll: Cell<f32>,
    pub scroll_to: Cell<f32>,
    pub max_scroll: Cell<f32>,
    /// Physical px per reference px.
    pub unit: Cell<f32>,
    /// Scroll the focused row into view on the next frame.
    pub reveal: Cell<bool>,
    /// First line shown in Your instructions, and how far it can go.
    pub area: Cell<usize>,
    pub area_max: Cell<usize>,
    velocity: f32,
    drag: Option<Drag>,
    out: Vec<PanelAction>,
}

impl Default for SettingsPanel {
    fn default() -> Self {
        Self::new(SettingsSnapshot::default())
    }
}

impl SettingsPanel {
    pub fn new(snapshot: SettingsSnapshot) -> Self {
        Self {
            open: false,
            appear: Spring::new(0.0, 0.26, 1.0),
            snapshot,
            section: Section::General,
            more: [false; 11],
            focus: None,
            search: String::new(),
            edit: None,
            drafts: Vec::new(),
            pending: BTreeMap::new(),
            later: None,
            hold: None,
            armed: None,
            notes: BTreeMap::new(),
            later_keys: BTreeSet::new(),
            memory: None,
            routines: None,
            connectors: None,
            busy: false,
            autopilot: false,
            phone: None,
            asked_phone: false,
            enroll: EnrollSheet::default(),
            back: false,
            about: About::default(),
            rail: Spring::new(0.0, 0.22, 0.9),
            scroll: Cell::new(0.0),
            scroll_to: Cell::new(0.0),
            max_scroll: Cell::new(0.0),
            unit: Cell::new(1.0),
            reveal: Cell::new(false),
            area: Cell::new(0),
            area_max: Cell::new(0),
            velocity: 0.0,
            drag: None,
            out: Vec::new(),
        }
    }

    /// Everything the interaction asked for since the last call.
    pub fn take(&mut self) -> Vec<PanelAction> {
        std::mem::take(&mut self.out)
    }

    fn send(&mut self, command: HudCommand) {
        self.out.push(PanelAction::Command(command));
    }

    // ----- values ------------------------------------------------------------------------------

    /// A setting as the screen shows it: what was just chosen, else the file.
    pub fn value(&self, key: &str) -> Option<&SettingValue> {
        self.pending.get(key).or_else(|| self.snapshot.values.get(key))
    }

    pub fn on(&self, key: &str) -> bool {
        self.value(key).and_then(SettingValue::as_bool).unwrap_or(false)
    }

    pub fn string(&self, key: &str) -> String {
        match self.value(key) {
            Some(SettingValue::Text(t)) => t.clone(),
            Some(SettingValue::List(l)) => l.join(", "),
            _ => String::new(),
        }
    }

    pub fn number(&self, key: &str) -> f64 {
        self.value(key).and_then(SettingValue::as_f64).unwrap_or(0.0)
    }

    /// What a text field shows for `target`, if anything was typed for it.
    pub fn draft(&self, target: &Target) -> Option<&str> {
        match &self.edit {
            Some(e) if e.target == *target => Some(&e.text),
            _ => self.drafts.iter().find(|(t, _)| t == target).map(|(_, v)| v.as_str()),
        }
    }

    pub fn editing(&self, target: &Target) -> bool {
        self.edit.as_ref().is_some_and(|e| e.target == *target)
    }

    fn set_draft(&mut self, target: Target, text: String) {
        self.drop_draft(&target);
        if !text.is_empty() {
            self.drafts.push((target, text));
        }
    }

    fn drop_draft(&mut self, target: &Target) {
        for (t, v) in &mut self.drafts {
            if t == target && matches!(t, Target::Secret(_)) {
                wipe(v);
            }
        }
        self.drafts.retain(|(t, _)| t != target);
    }

    /// Save `value` for `key` now. Invalid values are explained under the row.
    fn set(&mut self, row: u32, key: &'static str, value: SettingValue) {
        let checked = match check_setting(key, &value) {
            Ok(v) => v,
            Err(e) => {
                self.notes.insert(row, (Tone::Error, e));
                return;
            }
        };
        self.notes.remove(&row);
        if self.later.as_ref().is_some_and(|(k, ..)| *k == key) {
            self.later = None;
        } else if self.value(key) == Some(&checked) {
            return;
        }
        self.save(key, checked);
    }

    fn save(&mut self, key: &'static str, value: SettingValue) {
        if setting(key).is_some_and(|s| s.apply != Apply::Live) {
            self.later_keys.insert(key);
        }
        self.pending.insert(key, value.clone());
        self.send(HudCommand::SetSetting { key: key.into(), value });
    }

    /// Show `value` now and save it once the hand rests.
    fn set_soon(&mut self, key: &'static str, value: SettingValue, now: f64) {
        if self.later.as_ref().is_some_and(|(k, ..)| *k != key) {
            self.flush();
        }
        self.pending.insert(key, value.clone());
        self.later = Some((key, value, now + SETTLE_SECS));
    }

    /// Send a waiting slider value at once.
    fn flush(&mut self) {
        if let Some((key, value, _)) = self.later.take() {
            self.save(key, value);
        }
    }

    // ----- open, close, navigate ---------------------------------------------------------------

    pub fn show(&mut self) {
        if !self.open {
            self.open = true;
            self.notes.clear();
            self.search.clear();
            self.back = false;
            self.rail = Spring::new(self.section.index() as f32, 0.22, 0.9);
            self.request();
        }
        self.appear.set(1.0);
    }

    pub fn hide(&mut self) {
        self.blur();
        self.flush();
        self.end_pairing();
        self.open = false;
        self.search.clear();
        self.focus = None;
        self.hold = None;
        self.armed = None;
        self.drag = None;
        self.velocity = 0.0;
        let secrets: Vec<Target> = self.drafts.iter().filter(|(t, _)| matches!(t, Target::Secret(_))).map(|(t, _)| t.clone()).collect();
        for target in secrets {
            self.drop_draft(&target);
        }
        self.appear.set(0.0);
    }

    /// Ask for the live data the current section shows.
    fn request(&mut self) {
        match self.section {
            Section::Connectors => self.send(HudCommand::Connector(ConnectorRequest::Refresh)),
            Section::Memory => {
                let query = self.memory.as_ref().map(|m| m.query.clone()).unwrap_or_default();
                self.send(HudCommand::Memory(MemoryRequest::Search(query)));
            }
            Section::Routines => self.send(HudCommand::Routines(RoutinesCommand::Refresh)),
            Section::Phone => {
                self.asked_phone = true;
                self.send(HudCommand::Phone(PhoneCommand::Open));
            }
            _ => {}
        }
    }

    fn end_pairing(&mut self) {
        if self.section == Section::Phone && self.phone.as_ref().is_some_and(|p| p.pairing.is_some()) {
            if let Some(p) = self.phone.as_mut() {
                p.pairing = None;
            }
            self.send(HudCommand::Phone(PhoneCommand::EndPairing));
        }
    }

    pub fn go(&mut self, section: Section) {
        self.blur();
        self.flush();
        if section != self.section {
            self.end_pairing();
            self.section = section;
            self.focus = None;
            self.scroll.set(0.0);
            self.scroll_to.set(0.0);
            self.area.set(0);
            self.velocity = 0.0;
            self.armed = None;
            self.hold = None;
            self.back = false;
            self.rail.set(section.index() as f32);
            self.request();
        }
        self.search.clear();
    }

    /// Open `section` with the row `row` focused and in view.
    pub fn jump(&mut self, section: Section, row: u32) {
        self.go(section);
        if !self.rows().iter().any(|r| r.id == row) {
            self.more[section.index()] = true;
        }
        self.focus = Some((row, 0));
        self.reveal.set(true);
    }

    // ----- runtime events ----------------------------------------------------------------------

    pub fn apply_snapshot(&mut self, snapshot: SettingsSnapshot) {
        self.pending.clear();
        if let Some((key, value, _)) = &self.later {
            self.pending.insert(key, value.clone());
        }
        self.snapshot = snapshot;
    }

    pub fn apply_voice_lock(&mut self, view: VoiceLockView) -> bool {
        self.enroll.apply(view)
    }

    /// Returns true when the screen should come forward.
    pub fn apply_memory(&mut self, view: MemoryView) -> bool {
        let open = view.open;
        self.memory = Some(view);
        if open {
            self.show();
            self.go(Section::Memory);
        }
        open
    }

    pub fn apply_routines(&mut self, view: RoutinesView) -> bool {
        let open = view.open;
        self.routines = Some(view);
        if open {
            self.show();
            self.go(Section::Routines);
        }
        open
    }

    pub fn apply_connectors(&mut self, snapshot: ConnectorsSnapshot, open: bool) {
        self.busy = false;
        self.connectors = Some(snapshot);
        if open {
            self.show();
            self.go(Section::Connectors);
        }
    }

    /// Returns true when the screen should come forward.
    pub fn apply_phone(&mut self, view: PhoneView, open: bool) -> bool {
        self.phone = Some(view);
        // the answer to our own request arrives with `open` set too
        let forward = open && !std::mem::take(&mut self.asked_phone);
        if forward {
            self.show();
            self.go(Section::Phone);
        }
        forward
    }

    // ----- time --------------------------------------------------------------------------------

    pub fn tick(&mut self, now: f64, dt: f32, motion: bool) {
        self.appear.step(dt, motion);
        self.enroll.appear.step(dt, motion);
        self.rail.step(dt, motion);
        if self.later.as_ref().is_some_and(|(.., due)| now >= *due) {
            self.flush();
        }
        if let Some(hold) = self.hold {
            if now - hold.since >= HOLD_SECS {
                self.hold = None;
                if let Some(action) = self.part_action(hold.row, hold.part) {
                    self.run(hold.row, action);
                }
            }
        }
        if self.velocity != 0.0 {
            let next = self.scroll_to.get() + self.velocity * dt;
            let clamped = next.clamp(0.0, self.max_scroll.get());
            self.scroll_to.set(clamped);
            self.scroll.set(clamped);
            self.velocity *= (-4.5 * dt).exp();
            if clamped != next || self.velocity.abs() < 24.0 || !motion {
                self.velocity = 0.0;
            }
        }
        let (at, to) = (self.scroll.get(), self.scroll_to.get());
        if at != to {
            let next = if motion { at + (to - at) * (1.0 - (-18.0 * dt).exp()) } else { to };
            self.scroll.set(if (next - to).abs() < 0.5 { to } else { next });
        }
    }

    pub fn animating(&self) -> bool {
        !self.appear.settled()
            || (self.open
                && (self.edit.is_some()
                    || self.hold.is_some()
                    || self.later.is_some()
                    || self.velocity != 0.0
                    || self.scroll.get() != self.scroll_to.get()
                    || self.reveal.get()
                    || !self.rail.settled()
                    || self.busy
                    || (self.section == Section::Phone && self.phone.as_ref().is_some_and(|p| p.pairing.is_some()))))
    }

    /// Is `hit` a text field (for the pointer shape)?
    pub fn is_text(&self, hit: SettingsHit) -> bool {
        match hit {
            SettingsHit::Search => true,
            SettingsHit::Row(row, 0) => self.rows().iter().any(|r| r.id == row && matches!(r.act, Act::Edit { .. })),
            _ => false,
        }
    }

    /// Would Enter or Space start a hold?
    pub fn focus_is_hold(&self) -> bool {
        self.open && self.edit.is_none() && self.focus.is_some_and(|(row, part)| self.is_hold(SettingsHit::Row(row, part)))
    }

    // ----- holding -----------------------------------------------------------------------------

    /// Is `hit` a control that must be held?
    pub fn is_hold(&self, hit: SettingsHit) -> bool {
        let SettingsHit::Row(row, part) = hit else { return false };
        self.rows().iter().find(|r| r.id == row).is_some_and(|r| r.held(part))
    }

    pub fn holding(&self) -> bool {
        self.hold.is_some()
    }

    pub fn hold_release(&mut self) {
        self.hold = None;
    }

    /// 0..1 progress of the hold on `(row, part)`.
    pub fn hold_progress(&self, row: u32, part: u8, now: f64) -> f32 {
        match self.hold {
            Some(h) if h.row == row && h.part == part => ((now - h.since) / HOLD_SECS).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        }
    }

    // ----- pointer -----------------------------------------------------------------------------

    /// A press on `hit` at pointer height `y` (physical px).
    pub fn press(&mut self, hit: SettingsHit, y: f32, now: f64) {
        // inertia stops the moment anything is touched
        self.velocity = 0.0;
        self.scroll_to.set(self.scroll.get());
        match hit {
            SettingsHit::Row(row, part) if self.is_hold(hit) => {
                self.hold = Some(Hold { row, part, since: now });
                self.focus = Some((row, part));
            }
            SettingsHit::Column => self.drag = Some(Drag { last_y: y, last_t: now, velocity: 0.0, moved: 0.0 }),
            _ => {}
        }
    }

    /// The pointer moved while the button is down.
    pub fn drag_to(&mut self, y: f32, hit: Option<SettingsHit>, now: f64) {
        if let Some(mut d) = self.drag {
            let dy = (d.last_y - y) / self.unit.get().max(0.1);
            let dt = (now - d.last_t).max(1.0 / 240.0) as f32;
            let to = (self.scroll.get() + dy).clamp(0.0, self.max_scroll.get());
            self.scroll.set(to);
            self.scroll_to.set(to);
            d.velocity = 0.6 * (dy / dt) + 0.4 * d.velocity;
            d.moved += dy.abs();
            d.last_y = y;
            d.last_t = now;
            self.drag = Some(d);
        } else if let Some(SettingsHit::Row(row, part)) = hit {
            // sliding along a slider
            if self.rows().iter().any(|r| r.id == row && matches!(r.control, Control::Slider { .. })) {
                self.notch(row, part, now);
            }
        }
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The button was released.
    pub fn release(&mut self, now: f64) {
        self.hold = None;
        if let Some(d) = self.drag.take() {
            if d.moved > 8.0 && now - d.last_t < 0.08 {
                self.velocity = d.velocity.clamp(-4000.0, 4000.0);
            }
        }
    }

    /// Mouse wheel over the screen (`lines` > 0 scrolls up).
    pub fn wheel(&mut self, hit: Option<SettingsHit>, lines: f32) {
        self.velocity = 0.0;
        // a long text area scrolls itself
        if hit == Some(SettingsHit::Row(rows::id(INSTRUCTIONS_KEY), 0)) && self.area_max.get() > 0 {
            let max = self.area_max.get();
            let at = self.area.get().min(max) as f32 - lines * 3.0;
            self.area.set((at.max(0.0) as usize).min(max));
            return;
        }
        self.scroll_to.set((self.scroll_to.get() - lines * WHEEL_STEP).clamp(0.0, self.max_scroll.get()));
    }

    pub fn click(&mut self, hit: SettingsHit, now: f64) {
        if !matches!(hit, SettingsHit::Enroll(_)) {
            let same = matches!((&self.edit, hit), (Some(e), SettingsHit::Row(row, _)) if e.row == row);
            if !same {
                self.blur();
            }
        }
        match hit {
            SettingsHit::Sheet | SettingsHit::Column => {}
            SettingsHit::Search => self.focus = None,
            SettingsHit::Clear => {
                self.search.clear();
                self.focus = None;
                self.scroll.set(0.0);
                self.scroll_to.set(0.0);
            }
            SettingsHit::Close => {
                self.hide();
                self.out.push(PanelAction::Close);
            }
            SettingsHit::Rail(i) => {
                if let Some(section) = Section::ALL.get(usize::from(i)) {
                    self.go(*section);
                }
            }
            SettingsHit::Row(row, part) => {
                self.focus = Some((row, part));
                if !self.is_hold(hit) {
                    self.activate(row, part, now);
                }
            }
            SettingsHit::Enroll(hit) => {
                if let Some(PanelAction::Command(command)) = self.enroll.click(hit) {
                    self.send(command);
                }
            }
        }
    }

    // ----- rows ---------------------------------------------------------------------------------

    fn part_action(&self, row: u32, part: u8) -> Option<Do> {
        self.rows().into_iter().find(|r| r.id == row)?.action(part)
    }

    /// Use control `part` of row `row`.
    fn activate(&mut self, row: u32, part: u8, now: f64) {
        let Some(r) = self.rows().into_iter().find(|r| r.id == row) else { return };
        if !r.enabled {
            return;
        }
        match &r.act {
            Act::Notches { .. } => self.notch(row, part, now),
            Act::Edit { target, .. } if part == 0 => self.start_edit(row, target.clone()),
            _ => match r.action(part) {
                Some(Do::Set(key, value)) if matches!(r.control, Control::Stepper(_)) => self.set_soon(key, value, now),
                Some(action) => self.run(row, action),
                None => {}
            },
        }
    }

    fn notch(&mut self, row: u32, part: u8, now: f64) {
        let Some(r) = self.rows().into_iter().find(|r| r.id == row && r.enabled) else { return };
        let Act::Notches { key, values } = r.act else { return };
        if let Some(value) = values.into_iter().nth(usize::from(part)) {
            if self.value(key) != Some(&value) {
                self.set_soon(key, value, now);
            }
        }
    }

    pub fn start_edit(&mut self, row: u32, target: Target) {
        if self.edit.as_ref().is_some_and(|e| e.row == row && e.target == target) {
            return;
        }
        self.blur();
        let text = match self.drafts.iter().find(|(t, _)| *t == target) {
            Some((_, v)) => v.clone(),
            None => match &target {
                Target::Key(key) | Target::Ids(key) => self.string(key),
                Target::Phrase => self.string("general.wake_word"),
                Target::Instructions => self.string(INSTRUCTIONS_KEY),
                Target::MemorySearch => self.memory.as_ref().map(|m| m.query.clone()).unwrap_or_default(),
                Target::Lesson(id) => self.snapshot.learnings.iter().find(|l| l.id == *id).map(|l| l.lesson.clone()).unwrap_or_default(),
                Target::Hotkey(_) | Target::Secret(_) | Target::ServerName | Target::ServerAddress => String::new(),
            },
        };
        self.notes.remove(&row);
        self.focus = Some((row, 0));
        // typing starts at the end
        self.area.set(usize::MAX);
        self.edit = Some(Edit { row, target, text });
    }

    /// Focus moved away: ordinary fields save, the rest keep their draft.
    pub fn blur(&mut self) {
        match self.edit.as_ref().map(|e| e.target.clone()) {
            Some(Target::Key(_) | Target::Ids(_) | Target::Phrase | Target::MemorySearch) => {
                self.commit();
                // an invalid value is dropped; its message stays under the row
                self.edit = None;
            }
            Some(_) => {
                if let Some(e) = self.edit.take() {
                    if !matches!(e.target, Target::Hotkey(_)) {
                        self.set_draft(e.target, e.text);
                    }
                }
            }
            None => {}
        }
    }

    /// Save the open edit. It stays open when the text is not acceptable.
    pub fn commit(&mut self) {
        let Some(Edit { row, target, text }) = self.edit.clone() else { return };
        match self.accept(row, &target, &text) {
            Ok(()) => {
                if !matches!(target, Target::ServerName | Target::ServerAddress) {
                    self.drop_draft(&target);
                }
                if let Some(mut e) = self.edit.take() {
                    if matches!(e.target, Target::Secret(_)) {
                        wipe(&mut e.text);
                    }
                }
            }
            Err(message) => {
                self.notes.insert(row, (Tone::Error, message));
            }
        }
    }

    fn accept(&mut self, row: u32, target: &Target, text: &str) -> Result<(), String> {
        let trimmed = text.trim();
        match target {
            Target::Key(key) => {
                let value = match setting(key).map(|s| s.kind) {
                    Some(SettingKind::Int { .. }) => SettingValue::Int(trimmed.parse().map_err(|_| "Type a number.".to_string())?),
                    _ => SettingValue::text(trimmed),
                };
                check_setting(key, &value)?;
                self.set(row, key, value);
            }
            Target::Ids(key) => {
                let ids = text.split([',', ' ', ';']).filter(|s| !s.is_empty()).map(str::to_string).collect();
                let value = SettingValue::List(ids);
                check_setting(key, &value)?;
                self.set(row, key, value);
            }
            Target::Hotkey(key) => {
                let value = SettingValue::text(text);
                check_setting(key, &value)?;
                self.set(row, key, value);
            }
            Target::Phrase => {
                let SettingValue::Text(phrase) = check_setting("general.wake_word", &SettingValue::text(trimmed))? else { return Ok(()) };
                if phrase != self.string("general.wake_word") {
                    if self.string("voice.voice_mode") == "wake_word" {
                        // a new phrase has to be recorded before it can be heard
                        self.begin(Enrol::Wake(phrase));
                    } else {
                        self.set(row, "general.wake_word", SettingValue::Text(phrase));
                    }
                }
            }
            Target::Secret(name) => {
                if !trimmed.is_empty() {
                    let clean = validate_key(trimmed).map_err(|e| key_problem(&e).to_string())?;
                    self.send(HudCommand::Secret { name: name.clone(), value: Some(SecretValue::new(clean)) });
                    self.notes.remove(&row);
                }
            }
            Target::MemorySearch => self.send(HudCommand::Memory(MemoryRequest::Search(trimmed.to_string()))),
            Target::Instructions => {
                if text.chars().count() > kratos_core::config::MAX_INSTRUCTIONS_CHARS {
                    return Err("That is over 4000 characters. Shorten it to save.".into());
                }
                self.set(row, INSTRUCTIONS_KEY, SettingValue::text(text));
            }
            Target::Lesson(id) => {
                if trimmed.is_empty() {
                    return Err("Add some text, or use Delete.".into());
                }
                self.send(HudCommand::Learn(LearnRequest::Edit { id: *id, lesson: trimmed.to_string() }));
            }
            Target::ServerName | Target::ServerAddress => self.set_draft(target.clone(), trimmed.to_string()),
        }
        Ok(())
    }

    fn begin(&mut self, what: Enrol) {
        let action = match what {
            Enrol::Voice => self.enroll.begin(),
            Enrol::Wake(phrase) => self.enroll.begin_wake(&phrase),
        };
        if let Some(PanelAction::Command(command)) = action {
            self.send(command);
        }
    }

    /// Run what a control does.
    fn run(&mut self, row: u32, action: Do) {
        if !matches!(action, Do::Forget(_)) {
            self.armed = None;
        }
        match action {
            Do::Set(key, value) => self.set(row, key, value),
            Do::Send(command) => {
                if matches!(&*command, HudCommand::Connector(c) if *c != ConnectorRequest::Refresh) {
                    if self.busy {
                        return;
                    }
                    self.busy = true;
                }
                self.send(*command);
            }
            Do::Colour(hex) => {
                self.out.push(PanelAction::OrbColor(hex.to_string()));
                self.set(row, "orb.color", SettingValue::text(hex));
            }
            Do::Jump(section, target) => {
                let back = self.section == Section::Connectors && section == Section::Accounts;
                self.jump(section, target);
                self.back = back;
                // a jump to a key field starts typing at once
                if let Some(Act::Edit { target: t @ Target::Secret(_), .. }) =
                    self.rows().into_iter().find(|r| r.id == target).map(|r| r.act)
                {
                    self.start_edit(target, t);
                }
            }
            Do::Edit(target) => self.start_edit(row, target),
            Do::Enrol(what) => self.begin(what),
            Do::More => {
                let i = self.section.index();
                self.more[i] = !self.more[i];
            }
            Do::Fill(text) => {
                self.hide();
                self.out.push(PanelAction::Fill(text));
            }
            Do::Forget(id) => {
                if self.armed == Some(id) {
                    self.armed = None;
                    self.send(HudCommand::Memory(MemoryRequest::Delete(id)));
                } else {
                    self.armed = Some(id);
                }
            }
            Do::Commit(target) => {
                if !self.editing(&target) {
                    self.start_edit(row, target);
                }
                self.commit();
            }
            Do::Discard(target) => {
                if self.editing(&target) {
                    self.edit = None;
                }
                self.drop_draft(&target);
                self.notes.remove(&row);
            }
            Do::Clear(target) => {
                self.drop_draft(&target);
                self.edit = Some(Edit { row, target, text: String::new() });
                self.notes.insert(row, (Tone::Info, "Cleared. Save to keep it that way.".into()));
            }
            Do::AddServer => {
                self.blur();
                let name = self.draft(&Target::ServerName).unwrap_or_default().trim().to_string();
                let target = self.draft(&Target::ServerAddress).unwrap_or_default().trim().to_string();
                if name.is_empty() || target.is_empty() {
                    self.notes.insert(row, (Tone::Error, "Give the server a name and a command or address.".into()));
                } else if !self.busy {
                    self.busy = true;
                    self.drop_draft(&Target::ServerName);
                    self.drop_draft(&Target::ServerAddress);
                    self.notes.remove(&row);
                    self.send(HudCommand::Connector(ConnectorRequest::AddCustom { name, target }));
                }
            }
        }
    }

    // ----- keyboard ----------------------------------------------------------------------------

    /// Add typed or pasted text where it belongs: the open field, a focused key
    /// row, else the search.
    pub fn insert(&mut self, text: &str) {
        if self.enroll.open {
            return;
        }
        if self.edit.is_none() {
            let secret = self.focus.and_then(|(row, _)| {
                self.rows().into_iter().find(|r| r.id == row).and_then(|r| match r.act {
                    Act::Edit { target: target @ Target::Secret(_), .. } => Some((row, target)),
                    _ => None,
                })
            });
            match secret {
                Some((row, target)) if text.trim().len() > 1 => self.start_edit(row, target),
                _ => {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        if self.search.chars().count() < 64 {
                            self.search.push(c);
                        }
                    }
                    self.focus = None;
                    self.scroll.set(0.0);
                    self.scroll_to.set(0.0);
                    return;
                }
            }
        }
        let Some(e) = self.edit.as_mut() else { return };
        if matches!(e.target, Target::Hotkey(_)) {
            return;
        }
        let multiline = e.target == Target::Instructions;
        self.area.set(usize::MAX);
        let cap = if multiline { kratos_core::config::MAX_INSTRUCTIONS_CHARS } else { FIELD_CAP };
        let secret = matches!(e.target, Target::Secret(_));
        let mut over = false;
        for c in text.replace("\r\n", "\n").chars() {
            let c = if c == '\t' { ' ' } else { c };
            if (c.is_control() && !(multiline && c == '\n')) || (secret && c.is_whitespace()) {
                continue;
            }
            if e.text.chars().count() >= cap {
                over = true;
                break;
            }
            e.text.push(c);
        }
        let row = e.row;
        if over {
            self.notes.insert(row, (Tone::Error, format!("The limit is {cap} characters. The rest was left out.")));
        } else {
            self.notes.remove(&row);
        }
    }

    fn backspace(&mut self, word: bool) {
        let text = match self.edit.as_mut() {
            Some(e) => &mut e.text,
            None => &mut self.search,
        };
        if word {
            let keep = text.trim_end().rfind([' ', '\n']).map_or(0, |i| i + 1);
            text.truncate(keep);
        } else {
            text.pop();
        }
    }

    /// Tab: the next control. Up and Down: the next row.
    fn step_focus(&mut self, forward: bool, by_row: bool) {
        let rows = self.rows();
        let stops: Vec<(u32, u8)> = rows.iter().filter(|r| r.enabled).flat_map(|r| r.stops().map(move |p| (r.id, p))).collect();
        if stops.is_empty() {
            return;
        }
        let n = stops.len();
        let advance = |i: usize| if forward { (i + 1) % n } else { (i + n - 1) % n };
        let mut i = match self.focus.and_then(|f| stops.iter().position(|s| *s == f)) {
            Some(here) => {
                let row = stops[here].0;
                let mut i = advance(here);
                while by_row && stops[i].0 == row && i != here {
                    i = advance(i);
                }
                i
            }
            None if forward => 0,
            None => n - 1,
        };
        if by_row {
            let target = stops[i].0;
            i = stops.iter().position(|s| s.0 == target).unwrap_or(i);
        }
        let (row, mut part) = stops[i];
        if by_row {
            if let Some(selected) = rows.iter().find(|r| r.id == row).and_then(Row::selected) {
                part = selected;
            }
        }
        self.focus = Some((row, part));
        self.reveal.set(true);
    }

    /// Left and Right change the focused control's value.
    fn adjust(&mut self, up: bool, now: f64) {
        let Some((row, part)) = self.focus else { return };
        let Some(r) = self.rows().into_iter().find(|r| r.id == row && r.enabled) else { return };
        let step = |i: usize, n: usize| if up { (i + 1).min(n.saturating_sub(1)) } else { i.saturating_sub(1) };
        match &r.control {
            Control::Toggle(on) => {
                if *on != up {
                    self.activate(row, 0, now);
                }
            }
            Control::Segments { options, selected } => {
                let next = step(selected.unwrap_or(0), options.len());
                if Some(next) != *selected {
                    self.focus = Some((row, next as u8));
                    self.activate(row, next as u8, now);
                }
            }
            Control::Swatches { colors, selected, .. } => {
                let next = step(selected.unwrap_or(0), colors.len()) as u8;
                self.focus = Some((row, next));
                self.activate(row, next, now);
            }
            Control::Stepper(_) => self.activate(row, u8::from(up), now),
            Control::Slider { notches, at, .. } => self.notch(row, step(*at, *notches) as u8, now),
            _ => {
                let n = r.stops().count();
                if n > 1 {
                    self.focus = Some((row, step(usize::from(part), n) as u8));
                }
            }
        }
    }

    /// A key while the screen is open. `false` = not ours.
    pub fn key(&mut self, press: Press<'_>, now: f64) -> bool {
        let Press { key, text, pressed, repeat, ctrl, alt, shift, combo } = press;
        if !pressed {
            if matches!(key, Key::Named(NamedKey::Enter | NamedKey::Space)) {
                self.hold = None;
            }
            return true;
        }
        // F11 and Ctrl+Q stay global
        let quit = ctrl && !alt && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("q"));
        if quit || matches!(key, Key::Named(NamedKey::F11)) {
            return false;
        }
        self.velocity = 0.0;
        if self.enroll.open {
            match key {
                Key::Named(NamedKey::Escape) if !repeat => self.click(SettingsHit::Enroll(EnrollHit::Cancel), now),
                Key::Named(NamedKey::Enter | NamedKey::Space) if !repeat => self.click(SettingsHit::Enroll(EnrollHit::Primary), now),
                _ => {}
            }
            return true;
        }
        // capturing a key combination takes everything but Escape
        if matches!(self.edit.as_ref().map(|e| &e.target), Some(Target::Hotkey(_))) && !matches!(key, Key::Named(NamedKey::Escape)) {
            if let (Some(combo), false) = (combo, repeat) {
                if let Some(e) = self.edit.as_mut() {
                    e.text = combo;
                }
                self.commit();
            }
            return true;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                if !repeat {
                    if let Some(e) = self.edit.take() {
                        self.notes.remove(&e.row);
                        self.drop_draft(&e.target);
                    } else if !self.search.is_empty() {
                        self.search.clear();
                        self.focus = None;
                    } else {
                        self.hide();
                        self.out.push(PanelAction::Close);
                    }
                }
            }
            Key::Named(NamedKey::Tab) if ctrl => self.step_section(!shift),
            Key::Named(NamedKey::Tab) => {
                self.blur();
                self.step_focus(!shift, false);
            }
            Key::Named(NamedKey::PageDown) if ctrl => self.step_section(true),
            Key::Named(NamedKey::PageUp) if ctrl => self.step_section(false),
            Key::Named(NamedKey::PageDown) => self.wheel(None, -5.0),
            Key::Named(NamedKey::PageUp) => self.wheel(None, 5.0),
            Key::Named(NamedKey::Enter) if self.edit.is_some() => {
                if self.editing(&Target::Instructions) && !ctrl {
                    self.insert("\n");
                } else if !repeat {
                    self.commit();
                }
            }
            Key::Named(NamedKey::Backspace) if self.edit.is_some() => self.backspace(ctrl),
            Key::Named(NamedKey::Backspace) => {
                self.backspace(ctrl);
                self.focus = None;
            }
            Key::Named(NamedKey::ArrowDown) if self.edit.is_none() => self.step_focus(true, true),
            Key::Named(NamedKey::ArrowUp) if self.edit.is_none() => self.step_focus(false, true),
            Key::Named(NamedKey::ArrowLeft) if self.edit.is_none() => self.adjust(false, now),
            Key::Named(NamedKey::ArrowRight) if self.edit.is_none() => self.adjust(true, now),
            Key::Named(NamedKey::Enter | NamedKey::Space) if self.edit.is_none() && (self.search.is_empty() || self.focus.is_some()) => {
                match self.focus {
                    Some((row, part)) if !repeat => {
                        if self.is_hold(SettingsHit::Row(row, part)) {
                            self.hold = Some(Hold { row, part, since: now });
                        } else {
                            self.activate(row, part, now);
                        }
                    }
                    _ => {}
                }
            }
            // Enter in the search takes the first result
            Key::Named(NamedKey::Enter) if self.edit.is_none() => {
                if let Some(first) = self.rows().iter().find(|r| r.control == Control::Link).map(|r| r.id) {
                    if !repeat {
                        self.activate(first, 0, now);
                    }
                }
            }
            _ => {
                if !(ctrl && !alt) {
                    if let Some(t) = text {
                        if t.chars().any(|c| !c.is_control()) {
                            self.insert(t);
                        }
                    }
                }
            }
        }
        true
    }

    fn step_section(&mut self, forward: bool) {
        let n = Section::ALL.len();
        let i = self.section.index();
        self.go(Section::ALL[if forward { (i + 1) % n } else { (i + n - 1) % n }]);
    }
}

/// Overwrite a secret before freeing it so it does not linger in the heap.
fn wipe(text: &mut String) {
    let len = text.len();
    text.clear();
    text.extend(std::iter::repeat_n('\0', len));
    text.clear();
}

fn key_problem(reason: &str) -> &'static str {
    match reason {
        "keys contain no spaces" => "A key has no spaces.",
        "too short for an API key" => "That key looks too short.",
        r if r.starts_with("longer than") => "That key is over 512 characters.",
        _ => "That does not look like a key.",
    }
}

/// Typed directives that open the screen instead of going to the brain, and
/// the section they open on (`None` = the last one).
pub fn opens(directive: &str) -> Option<Option<Section>> {
    let d = directive.trim().trim_end_matches(['.', '!']).to_ascii_lowercase();
    Some(match d.as_str() {
        "settings" | "setting" | "open settings" | "show settings" | "setup" | "preferences" | "config" => None,
        "keys" => Some(Section::Accounts),
        "connectors" | "connector" | "open connectors" | "show connectors" | "integrations" | "mcp" | "mcp servers" => {
            Some(Section::Connectors)
        }
        "memory" | "memories" | "open memory" | "show memory" | "learned" | "show learned" | "what did you learn" => Some(Section::Memory),
        "instructions" | "my instructions" | "open instructions" | "show instructions" => Some(Section::Brain),
        _ => return None,
    })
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
#[path = "settings_tests.rs"]
pub(crate) mod tests;
