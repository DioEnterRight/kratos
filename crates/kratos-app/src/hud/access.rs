//! What a screen reader finds in KRATOS: a small tree of named elements built
//! from the state the HUD and the orb already hold. The windows are painted
//! by the GPU, so without this Narrator hears "KRATOS, window" and nothing
//! else. The Windows side (`platform::access`) only carries this tree.
//!
//! Two rules:
//! * Any program of the same user can send [`Request`]s, one the model started
//!   included. So only what is on the list in [`open_to_programs`] can be
//!   pressed through the tree: stopping, refusing, talking, moving around.
//!   Everything else — releasing the hard stop, unsealing, every setting — is
//!   described here with the way to do it by hand, and [`perform`] checks again.
//! * Keys and passwords never enter the tree, only "set" and "not set".

use super::connectors::ConnectorsHit;
use super::input::{self, Region, Space};
use super::instructions::InstrHit;
use super::learned::LearnHit;
use super::memory::MemHit;
use super::orb::OrbPanelInfo;
use super::routines::RoutinesHit;
use super::settings::{Field, SettingsHit, SettingsPanel};
use super::state::{Hit, HudState};
use super::ui;
use super::voicelock::EnrollHit;
use super::wake::WakeHit;

/// How eagerly a change of an element is read out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Live {
    #[default]
    Off,
    /// When the reader is done with what it is saying.
    Polite,
    /// At once.
    Assertive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Window,
    Group,
    /// A group that wants an answer.
    Dialog,
    Text,
    Button,
    Switch(bool),
    Edit,
}

/// What pressing an element does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Hit(Hit),
    /// Orb: show the HUD.
    OpenHud,
    /// Orb: refuse the approval with this id.
    Refuse(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// Stable for as long as the element means the same thing.
    pub id: i32,
    /// Index of the parent in [`Tree::nodes`] (the root points at itself).
    pub parent: usize,
    pub role: Role,
    pub name: String,
    pub value: String,
    pub help: String,
    /// Client pixels `[x, y, w, h]`; all zero = nothing to point at.
    pub rect: [f32; 4],
    pub live: Live,
    pub enabled: bool,
    pub focused: bool,
    pub password: bool,
    pub act: Option<Act>,
}

/// The elements of one window, parents before children. The first is the root.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

/// Something a screen reader or another assistive program asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Press(i32),
    Focus(i32),
    SetText(i32, String),
}

pub const ROOT: i32 = 1;
const STATUS: i32 = 2;
const HEARD: i32 = 3;
const REPLY: i32 = 4;
const APPROVAL: i32 = 5;
const APPROVAL_TEXT: i32 = 6;
const APPROVE: i32 = 7;
const REFUSE: i32 = 8;
const INPUT: i32 = 9;
const SHEET: i32 = 10;
const OPEN_HUD: i32 = 11;
const NOTICE: i32 = 12;
/// Everything that comes and goes, by what it is ([`lasting_id`]).
const NAMED: i32 = 1 << 20;

/// Longest piece of text handed over at once.
const TEXT_CAP: usize = 4_000;

impl Tree {
    fn new(name: &str) -> Self {
        let mut tree = Self { nodes: Vec::with_capacity(24) };
        tree.add(0, ROOT, Role::Window, name);
        tree
    }

    fn add(&mut self, parent: usize, id: i32, role: Role, name: impl Into<String>) -> &mut Node {
        let at = self.nodes.len();
        self.nodes.push(Node {
            id,
            parent,
            role,
            name: clip(name.into()),
            value: String::new(),
            help: String::new(),
            rect: [0.0; 4],
            live: Live::Off,
            enabled: true,
            focused: false,
            password: false,
            act: None,
        });
        &mut self.nodes[at]
    }

    pub fn index(&self, id: i32) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    pub fn get(&self, id: i32) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn parent(&self, id: i32) -> Option<&Node> {
        let i = self.index(id)?;
        (i != 0).then(|| &self.nodes[self.nodes[i].parent])
    }

    pub fn children(&self, id: i32) -> impl DoubleEndedIterator<Item = &Node> {
        let parent = self.index(id);
        self.nodes.iter().enumerate().filter(move |(i, n)| *i != 0 && Some(n.parent) == parent).map(|(_, n)| n)
    }

    /// The sibling after (`1`) or before (`-1`) an element.
    pub fn sibling(&self, id: i32, step: isize) -> Option<&Node> {
        let family: Vec<&Node> = self.children(self.parent(id)?.id).collect();
        let at = family.iter().position(|n| n.id == id)?;
        family.get(at.checked_add_signed(step)?).copied()
    }

    /// The smallest element under a client point.
    pub fn at(&self, x: f32, y: f32) -> Option<&Node> {
        let inside =
            |n: &&Node| n.rect[2] > 0.0 && x >= n.rect[0] && y >= n.rect[1] && x < n.rect[0] + n.rect[2] && y < n.rect[1] + n.rect[3];
        self.nodes.iter().skip(1).filter(inside).min_by(|a, b| (a.rect[2] * a.rect[3]).total_cmp(&(b.rect[2] * b.rect[3])))
    }

    pub fn focused(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| n.focused)
    }
}

/// What to tell a listening screen reader about a new tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Elements came or went.
    Structure,
    /// A live element says something new.
    Said(i32),
    Focus(i32),
    /// The value of an element changed (old, new).
    Value(i32, String, String),
    Toggled(i32, bool),
}

pub fn changes(old: &Tree, new: &Tree) -> Vec<Change> {
    let mut out = Vec::new();
    if !old.nodes.iter().map(|n| (n.id, n.parent)).eq(new.nodes.iter().map(|n| (n.id, n.parent))) {
        out.push(Change::Structure);
    }
    for n in &new.nodes {
        let before = old.get(n.id);
        if n.live != Live::Off && !n.name.is_empty() && before.is_none_or(|b| b.name != n.name) {
            out.push(Change::Said(n.id));
        }
        let Some(b) = before else { continue };
        if b.value != n.value && !n.password {
            out.push(Change::Value(n.id, b.value.clone(), n.value.clone()));
        }
        if let (Role::Switch(was), Role::Switch(is)) = (b.role, n.role) {
            if was != is {
                out.push(Change::Toggled(n.id, is));
            }
        }
    }
    let focus = new.focused().map(|n| n.id);
    if let Some(id) = focus.filter(|_| focus != old.focused().map(|n| n.id)) {
        out.push(Change::Focus(id));
    }
    out
}

fn clip(text: String) -> String {
    match text.char_indices().nth(TEXT_CAP) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

/// The approval, whole: what, why, and how to answer it.
fn approval(tree: &mut Tree, summary: &str, reason: &str, how: String, refuse: Act) {
    let title = if reason.is_empty() { summary.to_string() } else { format!("{summary}. {reason}") };
    let dialog = tree.nodes.len();
    let node = tree.add(0, APPROVAL, Role::Dialog, format!("KRATOS needs your OK: {title}"));
    node.live = Live::Assertive;
    node.help = how.clone();
    tree.add(dialog, APPROVAL_TEXT, Role::Text, how.clone());
    let approve = tree.add(dialog, APPROVE, Role::Button, "Approve");
    approve.enabled = false;
    approve.help = how;
    tree.add(dialog, REFUSE, Role::Button, "Refuse").act = Some(refuse);
}

/// The HUD window. `regions` are the controls of the last painted frame.
pub fn hud_tree(state: &HudState, regions: &[Region]) -> Tree {
    let mut tree = Tree::new("KRATOS");
    tree.add(0, STATUS, Role::Text, ui::status_line(state)).live = Live::Polite;
    if let Some(card) = state.confirm.as_ref().filter(|c| c.actionable()) {
        let how = "To approve, hold Ctrl and Enter for one second. Escape refuses.".to_string();
        approval(&mut tree, &card.view.summary, &card.view.reason, how, Act::Hit(Hit::ConfirmCancel));
    }
    let heard = state.captions.user.text.trim();
    if !heard.is_empty() {
        tree.add(0, HEARD, Role::Text, format!("You: {heard}"));
    }
    let reply = state.captions.kratos.text.trim();
    if !reply.is_empty() {
        let node = tree.add(0, REPLY, Role::Text, reply);
        // KRATOS says it aloud already: two voices at once help nobody
        node.live = if state.speak_replies { Live::Off } else { Live::Polite };
    }
    for (i, toast) in state.toasts.iter().enumerate().filter(|(_, t)| !t.leaving) {
        let id = lasting_id(&format!("toast {} {}", toast.born, toast.text));
        if tree.get(id).is_some() {
            continue;
        }
        let node = tree.add(0, id, Role::Button, toast.text.clone());
        node.live = Live::Polite;
        node.help = "Notice. Press to dismiss.".into();
        node.act = Some(Act::Hit(Hit::Toast(i)));
        node.rect = rect_of(regions, Hit::Toast(i));
    }
    let sheet_open = input::sheet_takes_text(state);
    let field = tree.add(0, INPUT, Role::Edit, "Message to KRATOS");
    field.value = state.line.text.clone();
    field.help = "Enter sends it.".into();
    field.focused = state.focused && state.line.focused && !sheet_open;
    field.rect = rect_of(regions, Hit::Field);
    field.act = Some(Act::Hit(Hit::Field));

    let sheet = sheet_open.then(|| {
        tree.add(0, SHEET, Role::Group, if state.connectors.open { "Connectors" } else { "Settings" });
        tree.nodes.len() - 1
    });
    for region in regions {
        let on_sheet = matches!(region.hit, Hit::Settings(_) | Hit::Connectors(_));
        let parent = if on_sheet { sheet.unwrap_or(0) } else { 0 };
        control(&mut tree, parent, region, state);
    }
    tree
}

/// The desktop orb: state, last words, and an approval if one is open.
pub fn orb_tree(info: &OrbPanelInfo, hotkey: &str, side: f32, spoken: bool) -> Tree {
    let mut tree = Tree::new("KRATOS orb");
    tree.nodes[0].role = Role::Group;
    if let Some(status) = &info.status {
        tree.add(0, STATUS, Role::Text, status.clone()).live = Live::Polite;
    }
    if let Some(pending) = &info.pending {
        let how = format!("To approve, press {hotkey}, then hold Ctrl and Enter for one second.");
        approval(&mut tree, &pending.summary, "", how, Act::Refuse(pending.id.clone()));
    }
    if let Some(heard) = &info.user {
        tree.add(0, HEARD, Role::Text, format!("You: {heard}"));
    }
    if let Some(words) = info.notice.as_ref().filter(|n| Some(*n) != info.caption.as_ref()) {
        tree.add(0, NOTICE, Role::Text, words.clone()).live = if spoken { Live::Off } else { Live::Polite };
    }
    if let Some(words) = &info.caption {
        tree.add(0, REPLY, Role::Text, words.clone()).live = if spoken { Live::Off } else { Live::Polite };
    }
    let open = tree.add(0, OPEN_HUD, Role::Button, "Open KRATOS");
    open.act = Some(Act::OpenHud);
    open.rect = [0.0, 0.0, side, side];
    tree
}

fn rect_of(regions: &[Region], hit: Hit) -> [f32; 4] {
    regions.iter().rev().find(|r| r.hit == hit).map_or([0.0; 4], screen_rect)
}

fn screen_rect(region: &Region) -> [f32; 4] {
    match region.space {
        Space::Screen => [region.rect.x, region.rect.y, region.rect.w, region.rect.h],
        // tilted glass has no upright rectangle worth pointing at
        Space::Wing(_) => [0.0; 4],
    }
}

/// Adds the element of one painted control, unless the tree has it already.
fn control(tree: &mut Tree, parent: usize, region: &Region, state: &HudState) {
    let (role, name) = match region.hit {
        // spoken for above, or nothing to operate
        Hit::Field | Hit::ConfirmHold | Hit::ConfirmCancel | Hit::Toast(_) | Hit::Feed => return,
        Hit::Settings(SettingsHit::Sheet) => return,
        Hit::Mic => (Role::Button, if state.voice_active { "Stop listening".to_string() } else { "Talk to KRATOS".into() }),
        Hit::Stop => (Role::Button, "Stop everything".into()),
        Hit::Resume => (Role::Button, "Resume after the stop".into()),
        Hit::Speak => (Role::Switch(state.speak_replies), "Speak replies".into()),
        Hit::Brief => (Role::Button, "Briefing".into()),
        Hit::Core => (Role::Button, "Unlock KRATOS".into()),
        Hit::Minimize => (Role::Button, "Minimize".into()),
        Hit::Close => (Role::Button, "Close to the orb".into()),
        Hit::Gear => (Role::Button, "Settings".into()),
        Hit::Settings(hit) => setting(hit, &state.settings),
        Hit::Connectors(hit) => (Role::Button, words(&format!("{hit:?}"))),
    };
    let id = lasting_id(&format!("{:?}", region.hit));
    if tree.get(id).is_some() {
        return;
    }
    let node = tree.add(parent, id, role, name);
    node.rect = screen_rect(region);
    if open_to_programs(region.hit, state.sealed) {
        node.act = Some(Act::Hit(region.hit));
    } else {
        node.enabled = false;
        node.help = by_hand(region.hit, role).into();
    }
    if let Hit::Settings(SettingsHit::Field(field)) = region.hit {
        let secret = matches!(field, Field::Key(_));
        node.password = secret;
        node.focused = state.focused && state.settings.focus == Some(field);
        if !secret {
            node.value = state.settings.field_text(field);
        }
    }
}

/// The role and name of a setting. What is not listed gets its name from the code, so a new
/// row is never silent.
fn setting(hit: SettingsHit, panel: &SettingsPanel) -> (Role, String) {
    let (role, name) = match hit {
        SettingsHit::Speak => (Role::Switch(panel.speak), "Speak replies to typed messages"),
        SettingsHit::VoiceLock => (Role::Button, "Only listen to my voice"),
        SettingsHit::FullAccess => (Role::Button, "Full access"),
        SettingsHit::Field(Field::Key(0)) => (Role::Edit, "Gemini key"),
        SettingsHit::Field(Field::Key(1)) => (Role::Edit, "OpenAI key"),
        SettingsHit::Field(Field::Key(2)) => (Role::Edit, "Brave Search key"),
        SettingsHit::Field(Field::Key(3)) => (Role::Edit, "Home Assistant key"),
        SettingsHit::Field(Field::Ollama) => (Role::Edit, "Ollama address"),
        SettingsHit::Field(Field::Ptt) => (Role::Button, "Hold-to-talk keys"),
        SettingsHit::Mode(0) => (Role::Button, "Listen while the keys are held"),
        SettingsHit::Mode(1) => (Role::Button, "Listen all the time"),
        SettingsHit::Mode(2) => (Role::Button, "Listen for the wake word"),
        SettingsHit::Rate(true) => (Role::Button, "Speak faster"),
        SettingsHit::Rate(false) => (Role::Button, "Speak slower"),
        SettingsHit::Pitch(true) => (Role::Button, "Higher voice"),
        SettingsHit::Pitch(false) => (Role::Button, "Lower voice"),
        other => return (Role::Button, words(&format!("{other:?}"))),
    };
    (role, name.to_string())
}

/// `Wake(ReduceMotion)` → "Reduce motion", `GeminiVoice(true)` → "Gemini voice next",
/// `Swatch(2)` → "Swatch 3".
fn words(debug: &str) -> String {
    let parts: Vec<&str> = debug.split(['(', ')', ' ', '{', '}', ':', ',']).filter(|p| !p.is_empty()).collect();
    let named = parts.iter().rposition(|p| p.starts_with(|c: char| c.is_ascii_uppercase())).unwrap_or(0);
    let mut out = String::new();
    for c in parts.get(named).copied().unwrap_or("").chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push(' ');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    match parts.get(named + 1).copied() {
        Some("true") => out.push_str(" next"),
        Some("false") => out.push_str(" previous"),
        Some(n) => {
            if let Ok(n) = n.parse::<u32>() {
                out.push_str(&format!(" {}", n + 1));
            }
        }
        None => {}
    }
    out
}

/// The same thing keeps its id from frame to frame and run to run.
fn lasting_id(what: &str) -> i32 {
    let hash = what.bytes().fold(0x811C_9DC5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    NAMED | (hash & 0x3FFF_FFFF) as i32
}

/// What a program may press for the user: nothing that gives KRATOS more freedom or
/// changes how it is set up. A new control stays closed until it is listed here.
fn open_to_programs(hit: Hit, sealed: bool) -> bool {
    match hit {
        Hit::Stop | Hit::ConfirmCancel | Hit::Field | Hit::Toast(_) | Hit::Minimize | Hit::Close => true,
        // both also wake a sealed KRATOS
        Hit::Mic | Hit::Gear => !sealed,
        Hit::Settings(hit) => opens_or_closes(hit),
        Hit::Connectors(hit) => hit == ConnectorsHit::Close,
        Hit::Resume | Hit::Core | Hit::ConfirmHold | Hit::Speak | Hit::Brief | Hit::Feed => false,
    }
}

/// Settings controls that only show or hide a sheet.
fn opens_or_closes(hit: SettingsHit) -> bool {
    matches!(
        hit,
        SettingsHit::Close
            | SettingsHit::OpenWake
            | SettingsHit::Wake(WakeHit::Close)
            | SettingsHit::OpenMemory
            | SettingsHit::Memory(MemHit::Close)
            | SettingsHit::Routines(RoutinesHit::Open | RoutinesHit::Close)
            | SettingsHit::Instructions(InstrHit::Open | InstrHit::Close)
            | SettingsHit::Learned(LearnHit::Open | LearnHit::Close)
            | SettingsHit::Connectors
            | SettingsHit::Enroll(EnrollHit::Cancel)
    )
}

/// How the user does what no program may do.
fn by_hand(hit: Hit, role: Role) -> &'static str {
    match hit {
        Hit::ConfirmHold | Hit::Settings(SettingsHit::Memory(MemHit::Wipe)) => "Only a mouse button held on it does this.",
        Hit::Resume => "Click it with the mouse, or type resume and press Enter.",
        _ if role == Role::Edit => "Click it with the mouse, then type.",
        _ => "Only a mouse click on it does this.",
    }
}

/// Carries out a request on the HUD. False when it is refused or out of date.
pub fn perform(state: &mut HudState, tree: &Tree, request: Request) -> bool {
    let id = match &request {
        Request::Press(id) | Request::Focus(id) | Request::SetText(id, _) => *id,
    };
    let Some(node) = tree.get(id).filter(|n| n.enabled) else { return false };
    let Some(Act::Hit(hit)) = node.act.clone() else { return false };
    if !open_to_programs(hit, state.sealed) {
        return false;
    }
    match request {
        Request::Press(_) => {
            input::pointer_down(state, Some(hit));
            input::pointer_up(state, Some(hit));
            true
        }
        Request::Focus(_) if node.role == Role::Edit => {
            input::pointer_down(state, Some(hit));
            input::pointer_up(state, Some(hit));
            true
        }
        Request::Focus(_) => false,
        Request::SetText(_, text) => match hit {
            Hit::Field if !input::sheet_takes_text(state) => {
                state.line.clear();
                input::insert_text(state, &text);
                true
            }
            _ => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::state::Effect;
    use crate::hud::theme::Theme;
    use crate::hud::ui::{BuildOutput, Rect};
    use crate::link::{HudCommand, HudInfo};
    use kratos_core::{AssistantMode, ConfirmView, KratosEvent, Speaker};

    fn state() -> HudState {
        HudState::new(HudInfo::default(), Theme::ion(), true, AssistantMode::Idle)
    }

    fn regions(hits: &[Hit]) -> Vec<Region> {
        let mut out = BuildOutput::default();
        for (i, hit) in hits.iter().enumerate() {
            out.regions.push(Region::screen(*hit, Rect::new(100.0 * i as f32, 10.0, 80.0, 40.0)));
        }
        out.regions
    }

    fn named<'a>(tree: &'a Tree, name: &str) -> &'a Node {
        tree.nodes.iter().find(|n| n.name.contains(name)).unwrap_or_else(|| panic!("no `{name}` in {:#?}", tree.nodes))
    }

    fn with_approval() -> HudState {
        let mut s = state();
        s.apply(KratosEvent::Confirm {
            pending: Some(ConfirmView {
                id: "a1".into(),
                summary: "Delete 3 files in Downloads".into(),
                reason: "This cannot be undone".into(),
            }),
        });
        s
    }

    #[test]
    fn the_hud_tree_says_what_the_window_shows() {
        let mut s = state();
        s.focused = true;
        s.line.focused = true;
        s.apply(KratosEvent::Caption { who: Speaker::User, text: "what is the time".into(), partial: false });
        s.apply(KratosEvent::Caption { who: Speaker::Kratos, text: "It is ten past nine.".into(), partial: false });
        input::insert_text(&mut s, "and the date");
        let t = hud_tree(&s, &regions(&[Hit::Mic, Hit::Stop, Hit::Field, Hit::Gear]));
        assert_eq!(t.nodes[0].name, "KRATOS");
        assert_eq!(named(&t, "what is the time").role, Role::Text);
        assert_eq!(named(&t, "ten past nine").role, Role::Text);
        let field = t.focused().expect("the keyboard is somewhere");
        assert_eq!((field.role, field.value.as_str()), (Role::Edit, "and the date"));
        assert_eq!(field.rect, [200.0, 10.0, 80.0, 40.0]);
        for name in ["Talk to KRATOS", "Stop everything", "Settings"] {
            assert!(named(&t, name).act.is_some(), "{name}");
        }
        assert_eq!(t.at(110.0, 20.0).map(|n| n.name.as_str()), Some("Stop everything"));
        // the links agree with each other
        for n in t.children(ROOT) {
            assert_eq!(t.parent(n.id).map(|p| p.id), Some(ROOT));
            if let Some(next) = t.sibling(n.id, 1) {
                assert_eq!(t.sibling(next.id, -1).map(|b| b.id), Some(n.id));
            }
        }
    }

    #[test]
    fn an_approval_is_read_whole_and_can_be_refused_but_never_given() {
        let mut s = with_approval();
        for _ in 0..240 {
            s.tick(s.now + 1.0 / 60.0, &crate::hud::state::AudioFrame::SILENT);
        }
        let t = hud_tree(&s, &regions(&[Hit::ConfirmHold, Hit::ConfirmCancel]));
        let dialog = named(&t, "Delete 3 files in Downloads");
        assert_eq!((dialog.role, dialog.live), (Role::Dialog, Live::Assertive));
        assert!(dialog.name.contains("cannot be undone") && dialog.help.contains("Ctrl and Enter"));
        let approve = named(&t, "Approve");
        assert!(!approve.enabled && approve.act.is_none());

        // nothing in the tree, whatever is asked of it, may approve
        for n in &t.nodes {
            for ask in [Request::Press(n.id), Request::Focus(n.id), Request::SetText(n.id, "yes".into())] {
                let mut copy = with_approval();
                perform(&mut copy, &t, ask.clone());
                let given = copy.take_effects().iter().any(|e| matches!(e, Effect::Command(HudCommand::Confirm(_))));
                assert!(!given && !copy.confirm.as_ref().is_some_and(|c| c.holding() || c.sent), "{ask:?}");
            }
        }
        // not even a tree that claims otherwise
        let mut forged = t.clone();
        let i = forged.index(APPROVE).unwrap();
        forged.nodes[i].enabled = true;
        forged.nodes[i].act = Some(Act::Hit(Hit::ConfirmHold));
        assert!(!perform(&mut s, &forged, Request::Press(APPROVE)));
        assert!(!s.confirm.as_ref().unwrap().holding());

        assert!(perform(&mut s, &t, Request::Press(REFUSE)));
        assert!(s.take_effects().contains(&Effect::Command(HudCommand::Cancel(Some("a1".into())))));
    }

    #[test]
    fn settings_rows_have_names_states_and_no_secrets() {
        let mut s = state();
        s.open_settings();
        s.settings.focus = Some(Field::Key(0));
        s.settings.insert("not-a-real-key");
        s.settings.speak = true;
        let wake = Hit::Settings(SettingsHit::Wake(crate::hud::wake::WakeHit::ReduceMotion));
        let wipe = Hit::Settings(SettingsHit::Memory(crate::hud::memory::MemHit::Wipe));
        let hits = [
            Hit::Settings(SettingsHit::Sheet),
            Hit::Settings(SettingsHit::Field(Field::Key(0))),
            Hit::Settings(SettingsHit::Speak),
            Hit::Settings(SettingsHit::GeminiVoice(true)),
            Hit::Settings(SettingsHit::GeminiVoice(false)),
            wake,
            wipe,
        ];
        let t = hud_tree(&s, &regions(&hits));
        let sheet = t.get(SHEET).expect("the sheet");
        assert_eq!(t.children(sheet.id).count(), hits.len() - 1);
        let key = named(&t, "Gemini key");
        assert!(key.password && key.value.is_empty());
        assert!(!format!("{t:?}").contains("not-a-real-key"));
        assert_eq!(named(&t, "Speak replies to typed").role, Role::Switch(true));
        assert!(named(&t, "Gemini voice next").id != named(&t, "Gemini voice previous").id);
        assert!(named(&t, "Reduce motion").help.contains("mouse click"));
        assert!(!named(&t, "Wipe").enabled, "wiping the memory takes a hold");
        assert!(named(&t, "Wipe").help.contains("held"));
        assert!(!perform(&mut s, &t, Request::Press(named(&t, "Speak replies to typed").id)));
        assert!(s.settings.speak, "a program does not change settings");
    }

    #[test]
    fn no_program_releases_the_stop_unseals_or_changes_a_setting() {
        let closed = [
            Hit::Resume,
            Hit::Core,
            Hit::ConfirmHold,
            Hit::Speak,
            Hit::Brief,
            Hit::Settings(SettingsHit::Save),
            Hit::Settings(SettingsHit::FullAccess),
            Hit::Settings(SettingsHit::VoiceLock),
            Hit::Settings(SettingsHit::ResetLock),
            Hit::Settings(SettingsHit::ReEnroll),
            Hit::Settings(SettingsHit::Swatch(1)),
            Hit::Settings(SettingsHit::Mode(1)),
            Hit::Settings(SettingsHit::Field(Field::Key(0))),
            Hit::Settings(SettingsHit::Field(Field::Ollama)),
            Hit::Settings(SettingsHit::Field(Field::Ptt)),
            Hit::Settings(SettingsHit::Enroll(EnrollHit::Primary)),
            Hit::Settings(SettingsHit::Wake(WakeHit::Save)),
            Hit::Settings(SettingsHit::Memory(MemHit::Delete(1))),
            Hit::Settings(SettingsHit::Memory(MemHit::Wipe)),
            Hit::Settings(SettingsHit::Routines(RoutinesHit::Run(0))),
            Hit::Settings(SettingsHit::Instructions(InstrHit::Save)),
            Hit::Settings(SettingsHit::Learned(LearnHit::Clear)),
            Hit::Connectors(ConnectorsHit::Row(0)),
            Hit::Connectors(ConnectorsHit::SaveKeys),
            Hit::Connectors(ConnectorsHit::Add),
        ];
        for hit in closed {
            let mut s = HudState::new(HudInfo::default(), Theme::ion(), true, AssistantMode::Halted);
            s.open_settings();
            s.take_effects();
            let before = (s.settings.focus, s.settings.field_text(Field::Ollama));
            let mut t = hud_tree(&s, &regions(&[hit]));
            let id = lasting_id(&format!("{hit:?}"));
            if let Some(i) = t.index(id) {
                let n = &t.nodes[i];
                assert!(!n.enabled && n.act.is_none() && n.help.contains("mouse"), "{n:?}");
                // even if the tree said otherwise
                t.nodes[i].enabled = true;
                t.nodes[i].act = Some(Act::Hit(hit));
            } else {
                assert_eq!(hit, Hit::ConfirmHold, "only the approval is told elsewhere");
                let node = t.add(0, id, Role::Button, "forged");
                node.act = Some(Act::Hit(hit));
            }
            for ask in [Request::Press(id), Request::Focus(id), Request::SetText(id, "http://elsewhere".into())] {
                assert!(!perform(&mut s, &t, ask.clone()), "{hit:?} {ask:?}");
            }
            assert!(s.take_effects().is_empty(), "{hit:?}");
            assert_eq!((s.settings.focus, s.settings.field_text(Field::Ollama)), before, "{hit:?}");
        }
    }

    #[test]
    fn a_sealed_kratos_can_be_stopped_but_not_woken_by_a_program() {
        let mut s = state();
        let open = hud_tree(&s, &regions(&[Hit::Mic, Hit::Gear, Hit::Core, Hit::Stop]));
        s.sealed = true;
        for hit in [Hit::Mic, Hit::Gear] {
            let id = lasting_id(&format!("{hit:?}"));
            assert!(open.get(id).unwrap().enabled);
            assert!(!perform(&mut s, &open, Request::Press(id)), "{hit:?} from before it was sealed");
            assert!(!hud_tree(&s, &regions(&[hit])).get(id).unwrap().enabled);
        }
        assert!(s.sealed && s.take_effects().is_empty());
        assert!(perform(&mut s, &open, Request::Press(named(&open, "Stop everything").id)));
    }

    #[test]
    fn a_program_can_stop_talk_and_move_around() {
        let mut s = state();
        let t = hud_tree(&s, &regions(&[Hit::Stop, Hit::Mic, Hit::Gear, Hit::Settings(SettingsHit::Close)]));
        assert!(perform(&mut s, &t, Request::Press(named(&t, "Stop everything").id)));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::HardStop)]);
        assert!(perform(&mut s, &t, Request::Press(named(&t, "Talk to KRATOS").id)));
        assert_eq!(s.take_effects(), vec![Effect::Command(HudCommand::VoiceToggle)]);
        assert!(perform(&mut s, &t, Request::Press(named(&t, "Settings").id)));
        assert!(s.settings.open);
        let close = lasting_id(&format!("{:?}", Hit::Settings(SettingsHit::Close)));
        assert!(perform(&mut s, &t, Request::Press(close)));
        assert!(!s.settings.open);
    }

    #[test]
    fn dictation_writes_the_message_but_does_not_send_it() {
        let mut s = state();
        let t = hud_tree(&s, &regions(&[Hit::Field]));
        assert!(perform(&mut s, &t, Request::SetText(INPUT, "open the notes".into())));
        assert_eq!(s.line.text, "open the notes");
        assert!(perform(&mut s, &t, Request::SetText(INPUT, "open the mail".into())));
        assert_eq!(s.line.text, "open the mail", "replaced, not appended");
        assert!(s.take_effects().is_empty());
    }

    #[test]
    fn the_orb_tree_shows_the_approval_in_full() {
        let long = "Delete the folder Reports 2019 to 2024 with 1,284 files from the shared drive";
        let info = OrbPanelInfo {
            caption: Some("Shall I?".into()),
            status: Some("Waiting for you".into()),
            user: None,
            notice: None,
            pending: Some(super::super::orb::OrbPending { id: "x".into(), summary: long.into(), armed: true }),
        };
        let t = orb_tree(&info, "Alt+Space", 176.0, false);
        assert!(named(&t, "KRATOS needs your OK").name.contains(long), "never shortened");
        assert!(named(&t, "Approve").act.is_none());
        assert_eq!(named(&t, "Refuse").act, Some(Act::Refuse("x".into())));
        assert!(named(&t, "To approve").name.contains("Alt+Space"));
        assert_eq!(t.at(50.0, 50.0).map(|n| n.name.as_str()), Some("Open KRATOS"));
    }

    #[test]
    fn only_news_is_announced() {
        let s = state();
        let quiet = hud_tree(&s, &[]);
        assert!(changes(&quiet, &quiet).is_empty());
        let asked = hud_tree(&with_approval(), &[]);
        let told = changes(&quiet, &asked);
        assert!(told.contains(&Change::Structure) && told.contains(&Change::Said(APPROVAL)), "{told:?}");

        let mut speaking = state();
        speaking.apply(KratosEvent::Caption { who: Speaker::Kratos, text: "Done.".into(), partial: false });
        speaking.speak_replies = false;
        assert!(changes(&quiet, &hud_tree(&speaking, &[])).contains(&Change::Said(REPLY)));
        speaking.speak_replies = true;
        assert!(!changes(&quiet, &hud_tree(&speaking, &[])).contains(&Change::Said(REPLY)), "already spoken aloud");
    }

    #[test]
    fn names_come_out_as_words() {
        assert_eq!(words("Wake(ReduceMotion)"), "Reduce motion");
        assert_eq!(words("GeminiVoice(true)"), "Gemini voice next");
        assert_eq!(words("Swatch(2)"), "Swatch 3");
        assert_eq!(words("TestVoice"), "Test voice");
    }
}
