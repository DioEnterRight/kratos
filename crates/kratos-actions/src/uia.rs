//! UI Automation grounding: the pure half.
//!
//! KRATOS clicks and types by element *name* instead of pixels. The Windows
//! backend (`kratos-app/src/platform/windows/uia.rs`) walks the foreground
//! window once through an `IUIAutomationCacheRequest` (one cross-process
//! call), hands back a flat [`RawTree`], and performs actions through UIA
//! control patterns. Everything that decides *what* to show and *which*
//! element a spoken name means lives here, free of `cfg(windows)`, so it is
//! unit tested on every OS against mock trees:
//!
//! * [`compact`] ranks and trims a raw walk to a numbered [`UiSnapshot`]
//!   (≤ ~150 interactive elements, ids stable within the snapshot) and
//!   [`render`] prints it in a few tokens per element;
//! * [`normalize`] / [`similarity`] / [`resolve`] do the fuzzy name matching
//!   (case, diacritics, accelerators, Hinglish words and spelling tolerant;
//!   prefers enabled, on-screen elements closest to the last focus);
//! * [`destructive_label`] flags buttons such as Delete, Send, Pay, Buy,
//!   Uninstall or Format that need the local HUD confirmation;
//! * [`MapKey`] / [`UiMap`] are the per-app UI maps persisted in Cerebro's
//!   operational key/value table so repeat actions skip the tree walk;
//! * [`Verifier`] is the cheap post-action verification state machine
//!   (WinEvent counters and property read-back, 300 ms deadline).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

/// Control-pattern availability bits carried by [`RawElement::patterns`].
pub mod pat {
    pub const INVOKE: u16 = 1;
    pub const VALUE: u16 = 1 << 1;
    pub const TOGGLE: u16 = 1 << 2;
    pub const SELECTION_ITEM: u16 = 1 << 3;
    pub const EXPAND_COLLAPSE: u16 = 1 << 4;
    pub const SCROLL: u16 = 1 << 5;
    pub const SCROLL_ITEM: u16 = 1 << 6;
    pub const RANGE_VALUE: u16 = 1 << 7;
    /// Patterns that make an element worth offering to the model.
    pub const ACTIONABLE: u16 = INVOKE | VALUE | TOGGLE | SELECTION_ITEM | EXPAND_COLLAPSE | RANGE_VALUE;
}

/// Default number of elements in a snapshot.
pub const DEFAULT_MAX_ITEMS: usize = 150;
/// Hard cap on elements the backend returns from one walk.
pub const MAX_RAW_ELEMENTS: usize = 4000;
/// How long the verifier waits for evidence after an action.
pub const VERIFY_DEADLINE: Duration = Duration::from_millis(300);
/// Below this score a name does not match any element.
pub const MATCH_THRESHOLD: f32 = 0.62;
/// Entries kept per app map (least useful evicted first).
pub const MAP_CAPACITY: usize = 200;
/// Cerebro key/value prefix of the per-app UI maps.
pub const MAP_KV_PREFIX: &str = "uia.map.";

/// UIA control type ids (`UIA_*ControlTypeId`) and the short role names
/// KRATOS shows the model. Index = id − 50000.
const ROLES: [&str; 41] = [
    "button",
    "calendar",
    "checkbox",
    "combobox",
    "edit",
    "link",
    "image",
    "listitem",
    "list",
    "menu",
    "menubar",
    "menuitem",
    "progressbar",
    "radio",
    "scrollbar",
    "slider",
    "spinner",
    "statusbar",
    "tab",
    "tabitem",
    "text",
    "toolbar",
    "tooltip",
    "tree",
    "treeitem",
    "custom",
    "group",
    "thumb",
    "datagrid",
    "dataitem",
    "document",
    "splitbutton",
    "window",
    "pane",
    "header",
    "headeritem",
    "table",
    "titlebar",
    "separator",
    "semanticzoom",
    "appbar",
];

/// Role name of a UIA control type id (`50000` → `button`).
pub fn role_from_control_type(id: i32) -> &'static str {
    usize::try_from(id - 50_000).ok().and_then(|i| ROLES.get(i)).copied().unwrap_or("custom")
}

/// UIA control type id of a role name (`button` → `50000`).
pub fn control_type_for_role(role: &str) -> Option<i32> {
    ROLES.iter().position(|r| *r == role).map(|i| 50_000 + i as i32)
}

/// The window a walk or action targets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiWindow {
    pub hwnd: i64,
    pub pid: u32,
    #[serde(default)]
    pub process: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    /// left, top, width, height (virtual-desktop pixels).
    #[serde(default)]
    pub rect: [i32; 4],
}

/// One element of a raw walk, in pre-order (document order).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RawElement {
    /// Position in the walk; the backend keeps the live element under it.
    pub index: u32,
    #[serde(default)]
    pub parent: Option<u32>,
    #[serde(default)]
    pub depth: u16,
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub automation_id: String,
    #[serde(default)]
    pub class_name: String,
    /// left, top, width, height.
    #[serde(default)]
    pub rect: [i32; 4],
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub offscreen: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub focusable: bool,
    #[serde(default)]
    pub password: bool,
    #[serde(default)]
    pub patterns: u16,
    #[serde(default)]
    pub value: Option<String>,
    /// 0 off, 1 on, 2 indeterminate.
    #[serde(default)]
    pub toggle: Option<i32>,
    /// 0 collapsed, 1 expanded, 2 partially expanded, 3 leaf.
    #[serde(default)]
    pub expanded: Option<i32>,
    #[serde(default)]
    pub selected: Option<bool>,
}

fn yes() -> bool {
    true
}

/// What the backend returns for one walk of the target window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RawTree {
    /// Backend walk sequence; acting with `(seq, index)` reuses the live element.
    pub seq: u64,
    pub window: UiWindow,
    pub elements: Vec<RawElement>,
    /// WinEvent structure generation of the window's process at walk time.
    #[serde(default)]
    pub structure_gen: u64,
    #[serde(default)]
    pub walk_ms: f64,
    #[serde(default)]
    pub truncated: bool,
}

/// Snapshot request for the backend.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRequest {
    /// Walk this window instead of the foreground target.
    #[serde(default)]
    pub hwnd: Option<i64>,
    #[serde(default)]
    pub max_raw: usize,
}

/// How to find an element again without a tree walk: the backend runs one
/// provider-side `FindAll` with these properties (AutomationId or Name, plus
/// ControlType, IsControlElement, not offscreen) and takes the `ordinal`-th
/// match in document order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Locator {
    #[serde(default)]
    pub automation_id: String,
    #[serde(default)]
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub ordinal: u32,
}

impl Locator {
    /// Whether `el` satisfies the search conditions (not the ordinal).
    pub fn matches(&self, el: &RawElement) -> bool {
        if el.role != self.role {
            return false;
        }
        if !self.automation_id.is_empty() {
            el.automation_id == self.automation_id
        } else {
            el.name.eq_ignore_ascii_case(&self.name)
        }
    }

    pub fn is_usable(&self) -> bool {
        !self.role.is_empty() && (!self.automation_id.is_empty() || !self.name.trim().is_empty())
    }
}

/// Locator of element `idx` in `elements`: conditions plus its ordinal among
/// earlier elements that satisfy the same conditions.
pub fn locator_for(elements: &[RawElement], idx: usize) -> Locator {
    let el = &elements[idx];
    let mut loc = Locator { automation_id: el.automation_id.clone(), name: el.name.clone(), role: el.role.clone(), ordinal: 0 };
    // Generated ids ("42", GUIDs) are not stable across launches; fall back to the name.
    if looks_generated(&loc.automation_id) && !loc.name.trim().is_empty() {
        loc.automation_id.clear();
    }
    loc.ordinal = elements[..idx].iter().filter(|e| loc.matches(e)).count() as u32;
    loc
}

/// Numeric or GUID-like automation ids change between runs.
fn looks_generated(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty()
        && (id.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.')
            || (id.len() >= 32 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-' || c == '{' || c == '}')))
}

/// The actions `ui_act` performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAction {
    Click,
    Invoke,
    Type,
    SetValue,
    Toggle,
    Select,
    Expand,
    Collapse,
    Scroll,
    Focus,
}

impl UiAction {
    pub const ALL: [UiAction; 10] = [
        Self::Click,
        Self::Invoke,
        Self::Type,
        Self::SetValue,
        Self::Toggle,
        Self::Select,
        Self::Expand,
        Self::Collapse,
        Self::Scroll,
        Self::Focus,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Invoke => "invoke",
            Self::Type => "type",
            Self::SetValue => "set_value",
            Self::Toggle => "toggle",
            Self::Select => "select",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
            Self::Scroll => "scroll",
            Self::Focus => "focus",
        }
    }

    /// Parse loose spellings ("press", "fill", "check", "open").
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        Some(match s.as_str() {
            "click" | "press" | "tap" | "left_click" => Self::Click,
            "invoke" | "activate" | "run" | "do" | "default" => Self::Invoke,
            "type" | "write" | "enter_text" | "append" => Self::Type,
            "set_value" | "set" | "fill" | "value" | "replace" | "set_text" => Self::SetValue,
            "toggle" | "check" | "uncheck" | "switch" => Self::Toggle,
            "select" | "choose" | "pick" => Self::Select,
            "expand" | "open" | "drop_down" | "dropdown" | "show" => Self::Expand,
            "collapse" | "fold" | "hide" => Self::Collapse,
            "scroll" | "scroll_down" | "scroll_up" => Self::Scroll,
            "focus" | "focus_on" => Self::Focus,
            _ => return None,
        })
    }

    /// Actions that commit something when aimed at a destructive control.
    pub fn commits(self) -> bool {
        matches!(self, Self::Click | Self::Invoke | Self::Toggle | Self::Select)
    }

    /// Actions that need text.
    pub fn needs_text(self) -> bool {
        matches!(self, Self::Type | Self::SetValue)
    }

    /// Roles this action usually targets, best first.
    pub fn preferred_roles(self) -> &'static [&'static str] {
        match self {
            Self::Type | Self::SetValue => &["edit", "combobox", "document", "spinner"],
            Self::Toggle => &["checkbox", "button", "radio", "menuitem"],
            Self::Select => &["listitem", "tabitem", "treeitem", "radio", "dataitem", "menuitem"],
            Self::Expand | Self::Collapse => &["combobox", "treeitem", "menuitem", "splitbutton", "group"],
            Self::Scroll => &["list", "document", "pane", "tree", "datagrid", "table"],
            Self::Click | Self::Invoke => &["button", "link", "menuitem", "tabitem", "splitbutton", "listitem", "checkbox", "radio"],
            Self::Focus => &[],
        }
    }
}

/// Backend request: act on (or probe) one element of window `hwnd`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementRequest {
    pub hwnd: i64,
    /// `(seq, index)` of a snapshot element the backend may still hold.
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub index: Option<u32>,
    pub locator: Locator,
    #[serde(default)]
    pub action: Option<UiAction>,
    #[serde(default)]
    pub text: Option<String>,
    /// Probe: compare the field's whole value with this text
    /// ([`Probe::value_is`], [`Probe::value_has`]).
    #[serde(default)]
    pub expect: Option<String>,
    /// Probe: also tell the row the element belongs to and whether something
    /// inside it has the keyboard.
    #[serde(default)]
    pub context: bool,
}

/// [`ActReply::method`] when the pattern call was under way and the app never answered.
pub const NO_ANSWER: &str = "pattern (no answer yet)";

/// What the backend did for an [`ElementRequest`] with an action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActReply {
    /// `true` when a control pattern carried the action; `false` asks the
    /// engine for the input fallback named by `method`.
    pub performed: bool,
    /// `invoke`, `toggle`, `select`, `expand`, `collapse`, `set_value`,
    /// `scroll`, `scroll_into_view`, `focus`, or the fallback: `pointer`
    /// (click the centre), `keyboard` (element focused, type with SendInput),
    /// `wheel` (scroll at the centre).
    pub method: String,
    #[serde(default)]
    pub rect: [i32; 4],
}

/// Live state of one element plus the WinEvent counters, for verification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub exists: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub password: bool,
    #[serde(default)]
    pub patterns: u16,
    #[serde(default)]
    /// The start of the value, for showing it.
    pub value: Option<String>,
    /// The whole value equals / contains [`ElementRequest::expect`].
    #[serde(default)]
    pub value_is: Option<bool>,
    #[serde(default)]
    pub value_has: Option<bool>,
    /// Name of the list row or table line the element stands in.
    #[serde(default)]
    pub row: String,
    #[serde(default)]
    pub toggle: Option<i32>,
    #[serde(default)]
    pub expanded: Option<i32>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub rect: [i32; 4],
    #[serde(default)]
    pub process_id: u32,
    #[serde(flatten)]
    pub events: UiEvents,
}

/// WinEvent counters and the current target window (cheap: no COM call).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiEvents {
    /// Process whose object events are counted.
    #[serde(default)]
    pub hooked_pid: u32,
    /// Create/destroy/show/hide/reorder events in that process.
    #[serde(default)]
    pub structure_gen: u64,
    /// Focus/selection/state/name/value/invoked events in that process.
    #[serde(default)]
    pub change_gen: u64,
    /// Foreground switches anywhere.
    #[serde(default)]
    pub foreground_gen: u64,
    #[serde(default)]
    pub foreground_hwnd: i64,
}

/// `ui_target` reply: the window KRATOS would act on and the counters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTarget {
    pub window: UiWindow,
    #[serde(flatten)]
    pub events: UiEvents,
}

// ---------------------------------------------------------------------------
// Text normalisation and fuzzy matching
// ---------------------------------------------------------------------------

/// Fold one Latin letter with a diacritic to ASCII.
fn fold_char(c: char) -> Option<&'static str> {
    const TABLE: &[(&str, &str)] = &[
        ("ÀÁÂÃÄÅàáâãäåĀāĂăĄą", "a"),
        ("Ææ", "ae"),
        ("ÇçĆćĈĉĊċČč", "c"),
        ("ĎďĐđÐð", "d"),
        ("ÈÉÊËèéêëĒēĔĕĖėĘęĚě", "e"),
        ("ĜĝĞğĠġĢģ", "g"),
        ("ĤĥĦħ", "h"),
        ("ÌÍÎÏìíîïĨĩĪīĬĭĮįİı", "i"),
        ("Ĵĵ", "j"),
        ("Ķķ", "k"),
        ("ĹĺĻļĽľĿŀŁł", "l"),
        ("ÑñŃńŅņŇň", "n"),
        ("ÒÓÔÕÖØòóôõöøŌōŎŏŐő", "o"),
        ("Œœ", "oe"),
        ("ŔŕŖŗŘř", "r"),
        ("ŚśŜŝŞşŠš", "s"),
        ("ß", "ss"),
        ("ŢţŤťŦŧ", "t"),
        ("ÙÚÛÜùúûüŨũŪūŬŭŮůŰűŲų", "u"),
        ("Ŵŵ", "w"),
        ("ÝýÿŶŷŸ", "y"),
        ("ŹźŻżŽž", "z"),
    ];
    TABLE.iter().find(|(set, _)| set.contains(c)).map(|(_, out)| *out)
}

/// Hinglish (romanised Hindi) words for common UI verbs and nouns.
const HINGLISH: &[(&str, &str)] = &[
    ("bhejo", "send"),
    ("bhej", "send"),
    ("bhejna", "send"),
    ("kholo", "open"),
    ("khol", "open"),
    ("kholna", "open"),
    ("band", "close"),
    ("bandh", "close"),
    ("khojo", "search"),
    ("khoj", "search"),
    ("dhoondo", "search"),
    ("dhundo", "search"),
    ("dhundho", "search"),
    ("sahejo", "save"),
    ("sambhalo", "save"),
    ("mitao", "delete"),
    ("hatao", "remove"),
    ("aage", "next"),
    ("agla", "next"),
    ("peeche", "back"),
    ("piche", "back"),
    ("pichla", "previous"),
    ("naya", "new"),
    ("nayi", "new"),
    ("chalao", "play"),
    ("chala", "play"),
    ("roko", "stop"),
    ("ruko", "pause"),
    ("haan", "yes"),
    ("ha", "yes"),
    ("nahi", "no"),
    ("nahin", "no"),
    ("theek", "ok"),
    ("thik", "ok"),
    ("radd", "cancel"),
    ("upar", "up"),
    ("neeche", "down"),
    ("niche", "down"),
    ("likho", "type"),
    ("kharido", "buy"),
    ("bhugtan", "pay"),
    ("jodo", "add"),
    ("badlo", "edit"),
    ("sab", "all"),
    ("sabhi", "all"),
    ("madad", "help"),
    ("sandesh", "message"),
    ("sangeet", "music"),
    ("chhavi", "image"),
    ("photo", "photo"),
];

/// Filler words dropped from spoken element names.
const FILLER: &[&str] =
    &["the", "a", "an", "on", "please", "karo", "kar", "kardo", "do", "de", "dena", "pe", "par", "wala", "wali", "vala", "ko", "ka", "ki"];

/// Lower-case, diacritic-free, accelerator- and shortcut-free words.
pub fn normalize(text: &str) -> String {
    // "&Save\tCtrl+S", "Save (Ctrl+S)", "Open…" → "save" / "open"
    let head = text.split('\t').next().unwrap_or("");
    let mut cleaned = String::with_capacity(head.len());
    let mut depth = 0usize;
    let mut paren = String::new();
    for c in head.chars() {
        match c {
            '(' => {
                depth += 1;
                if depth == 1 {
                    paren.clear();
                }
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let lower = paren.to_ascii_lowercase();
                    let shortcut = ["ctrl", "alt", "shift", "win", "cmd"].iter().any(|k| lower.contains(k)) && lower.contains('+');
                    if !shortcut {
                        cleaned.push(' ');
                        cleaned.push_str(&paren);
                        cleaned.push(' ');
                    }
                }
            }
            _ if depth > 0 => paren.push(c),
            '&' => {}
            _ => cleaned.push(c),
        }
    }
    let mut out = String::with_capacity(cleaned.len());
    let mut last_space = true;
    for c in cleaned.chars() {
        let mapped: Option<String> = if c.is_ascii_alphanumeric() {
            Some(c.to_ascii_lowercase().to_string())
        } else if let Some(f) = fold_char(c) {
            Some(f.to_string())
        } else if c.is_alphanumeric() {
            Some(c.to_lowercase().collect())
        } else {
            None
        };
        match mapped {
            Some(s) => {
                out.push_str(&s);
                last_space = false;
            }
            None if !last_space => {
                out.push(' ');
                last_space = true;
            }
            None => {}
        }
    }
    out.trim().to_string()
}

/// Split camelCase / snake_case automation ids into words ("SearchBox" → "search box").
pub fn split_identifier(id: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in id.chars() {
        if c == '_' || c == '-' || c == '.' {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        out.push(c);
    }
    normalize(&out)
}

/// Role words people say with a name ("search box", "send button").
const ROLE_WORDS: &[(&str, &str)] = &[
    ("button", "button"),
    ("btn", "button"),
    ("box", "edit"),
    ("field", "edit"),
    ("textbox", "edit"),
    ("input", "edit"),
    ("link", "link"),
    ("tab", "tabitem"),
    ("checkbox", "checkbox"),
    ("dropdown", "combobox"),
    ("combo", "combobox"),
    ("menu", "menuitem"),
    ("item", "listitem"),
];

/// A spoken element query: the words to match and an optional role hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub words: String,
    pub role: Option<&'static str>,
}

/// Normalise a spoken query: Hinglish words translated, filler dropped,
/// a trailing/leading role word turned into a role hint.
pub fn parse_query(text: &str) -> Query {
    let norm = normalize(text);
    let mut words: Vec<&str> = Vec::new();
    for w in norm.split(' ').filter(|w| !w.is_empty()) {
        let w = HINGLISH.iter().find(|(h, _)| *h == w).map(|(_, en)| *en).unwrap_or(w);
        if !FILLER.contains(&w) {
            words.push(w);
        }
    }
    let mut role = None;
    if words.len() > 1 {
        if let Some((_, r)) = ROLE_WORDS.iter().find(|(word, _)| words.last() == Some(word)) {
            role = Some(*r);
            words.pop();
        } else if let Some((_, r)) = ROLE_WORDS.iter().find(|(word, _)| words.first() == Some(word)) {
            role = Some(*r);
            words.remove(0);
        }
    }
    Query { words: words.join(" "), role }
}

/// Phonetic key tolerant of romanised-Hindi spelling ("dhoondo"/"dhundo",
/// "phir"/"fir", "kholo"/"kolo").
pub fn phonetic(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let replaced = lower
        .replace("ph", "f")
        .replace("kh", "k")
        .replace("gh", "g")
        .replace("bh", "b")
        .replace("dh", "d")
        .replace("th", "t")
        .replace("ch", "c")
        .replace("sh", "s")
        .replace("ck", "k")
        .replace('q', "k")
        .replace('w', "v")
        .replace('z', "j")
        .replace("ee", "i")
        .replace("oo", "u")
        .replace("aa", "a");
    let mut out = String::with_capacity(replaced.len());
    for c in replaced.chars() {
        if out.ends_with(c) && c != ' ' {
            continue;
        }
        out.push(c);
    }
    if out.ends_with('y') {
        out.pop();
        out.push('i');
    }
    out
}

/// Levenshtein distance over chars (small strings only).
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn ratio(a: &str, b: &str) -> f32 {
    let longest = a.chars().count().max(b.chars().count());
    if longest == 0 {
        return 0.0;
    }
    1.0 - edit_distance(a, b) as f32 / longest as f32
}

/// Similarity in `0..=1` between two *normalised* strings.
pub fn similarity(query: &str, name: &str) -> f32 {
    if query.is_empty() || name.is_empty() {
        return 0.0;
    }
    if query == name {
        return 1.0;
    }
    let (pq, pn) = (phonetic(query), phonetic(name));
    if pq == pn {
        return 0.97;
    }
    let padded = format!(" {name} ");
    let mut best: f32 = 0.0;
    if padded.contains(&format!(" {query} ")) {
        // whole-word containment: closer to 1 the more of the name it covers
        let cover = query.len() as f32 / name.len() as f32;
        best = best.max(0.80 + 0.15 * cover);
    } else if name.starts_with(query) && query.len() >= 3 {
        best = best.max(0.72 + 0.15 * (query.len() as f32 / name.len() as f32));
    }
    best = best.max(ratio(query, name)).max(ratio(&pq, &pn) * 0.97);
    // token level: every query word finds its best name word
    let q_tokens: Vec<&str> = pq.split(' ').filter(|t| !t.is_empty()).collect();
    let n_tokens: Vec<&str> = pn.split(' ').filter(|t| !t.is_empty()).collect();
    if !q_tokens.is_empty() && !n_tokens.is_empty() {
        let sum: f32 = q_tokens.iter().map(|q| n_tokens.iter().map(|n| ratio(q, n)).fold(0.0, f32::max)).sum();
        let avg = sum / q_tokens.len() as f32;
        // unmatched name words dilute the score a little
        let extra = n_tokens.len().saturating_sub(q_tokens.len()) as f32;
        best = best.max(avg * 0.93 - 0.03 * extra);
    }
    best.clamp(0.0, 1.0)
}

/// Best similarity of a query against an element's name or automation id.
pub fn element_similarity(query: &str, el: &RawElement) -> f32 {
    let by_name = similarity(query, &normalize(&el.name));
    let by_id = if el.automation_id.is_empty() { 0.0 } else { similarity(query, &split_identifier(&el.automation_id)) * 0.9 };
    by_name.max(by_id)
}

// ---------------------------------------------------------------------------
// Snapshot compaction, ranking and rendering
// ---------------------------------------------------------------------------

/// One numbered element of a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapItem {
    /// 1-based id shown to the model; stable within the snapshot.
    pub id: u32,
    /// Index of the element in the raw walk.
    pub raw: u32,
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<String>,
    pub rect: [i32; 4],
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub patterns: u16,
    pub locator: Locator,
}

/// A compact, numbered view of the target window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub seq: u64,
    pub window: UiWindow,
    pub items: Vec<SnapItem>,
    /// Elements in the raw walk.
    pub total: usize,
    pub structure_gen: u64,
    pub walk_ms: f64,
    /// Bounding box of the focused element, if any.
    #[serde(default)]
    pub focus_rect: Option<[i32; 4]>,
}

impl UiSnapshot {
    pub fn item(&self, id: u32) -> Option<&SnapItem> {
        self.items.iter().find(|i| i.id == id)
    }

    /// Whether ids of this snapshot still describe the live window: same
    /// window, its process is the one being watched, and no structure event
    /// arrived since the walk.
    pub fn is_fresh(&self, target: &UiTarget) -> bool {
        self.window.hwnd == target.window.hwnd
            && target.events.hooked_pid == self.window.pid
            && target.events.structure_gen == self.structure_gen
    }
}

/// Roles shown even without an actionable pattern.
const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "checkbox",
    "combobox",
    "edit",
    "link",
    "listitem",
    "menuitem",
    "radio",
    "slider",
    "spinner",
    "tabitem",
    "treeitem",
    "dataitem",
    "splitbutton",
    "headeritem",
];

fn role_weight(role: &str) -> f32 {
    match role {
        "edit" => 1.0,
        "button" | "combobox" => 0.9,
        "checkbox" | "radio" | "tabitem" | "splitbutton" => 0.85,
        "link" | "menuitem" => 0.8,
        "slider" | "spinner" => 0.7,
        "listitem" | "treeitem" => 0.6,
        "dataitem" | "document" => 0.5,
        "headeritem" => 0.4,
        _ => 0.45,
    }
}

fn has_area(rect: &[i32; 4]) -> bool {
    rect[2] > 1 && rect[3] > 1
}

fn intersects(a: &[i32; 4], b: &[i32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// Centre of a rect.
pub fn center(rect: &[i32; 4]) -> (i32, i32) {
    (rect[0] + rect[2] / 2, rect[1] + rect[3] / 2)
}

fn distance(a: &[i32; 4], b: &[i32; 4]) -> f32 {
    let (ax, ay) = center(a);
    let (bx, by) = center(b);
    (((ax - bx) as f32).powi(2) + ((ay - by) as f32).powi(2)).sqrt()
}

/// Whether an element is worth offering for interaction.
pub fn is_interactive(el: &RawElement) -> bool {
    INTERACTIVE_ROLES.contains(&el.role.as_str())
        || el.patterns & pat::ACTIONABLE != 0
        || (el.role == "document" && el.patterns & pat::VALUE != 0)
}

/// Whether an element is visible enough to act on inside `window`.
pub fn is_visible(el: &RawElement, window: &[i32; 4]) -> bool {
    !el.offscreen && has_area(&el.rect) && (!has_area(window) || intersects(&el.rect, window))
}

fn rank(el: &RawElement, focus: Option<&[i32; 4]>) -> f32 {
    let mut score = role_weight(&el.role);
    if !el.name.trim().is_empty() {
        score += 0.3;
    } else if el.role == "edit" {
        score += 0.1;
    }
    if el.enabled {
        score += 0.2;
    }
    if el.focused {
        score += 0.5;
    }
    score -= 0.01 * f32::from(el.depth.min(30));
    if let Some(f) = focus {
        score += 0.2 * (1.0 - distance(&el.rect, f) / 1500.0).max(0.0);
    }
    score
}

fn state_of(el: &RawElement) -> Vec<String> {
    let mut s = Vec::new();
    if !el.enabled {
        s.push("disabled".to_string());
    }
    if el.focused {
        s.push("focused".to_string());
    }
    match el.toggle {
        Some(1) => s.push("checked".to_string()),
        Some(0) if el.patterns & pat::TOGGLE != 0 => s.push("unchecked".to_string()),
        Some(2) => s.push("mixed".to_string()),
        _ => {}
    }
    match el.expanded {
        Some(1) | Some(2) => s.push("expanded".to_string()),
        Some(0) => s.push("collapsed".to_string()),
        _ => {}
    }
    if el.selected == Some(true) {
        s.push("selected".to_string());
    }
    s
}

fn clip(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// Rank a raw walk and keep at most `max` interactive, visible elements,
/// numbered 1..n in document order (top-to-bottom reading order).
pub fn compact(tree: &RawTree, max: usize) -> UiSnapshot {
    let max = max.clamp(1, 400);
    let focus_rect = tree.elements.iter().find(|e| e.focused && has_area(&e.rect)).map(|e| e.rect);
    let mut seen = std::collections::HashSet::new();
    let mut candidates: Vec<(f32, usize)> = tree
        .elements
        .iter()
        .enumerate()
        .filter(|(_, e)| is_interactive(e) && is_visible(e, &tree.window.rect))
        .filter(|(_, e)| seen.insert((e.role.clone(), e.name.clone(), e.rect)))
        .map(|(i, e)| (rank(e, focus_rect.as_ref()), i))
        .collect();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    candidates.truncate(max);
    let mut keep: Vec<usize> = candidates.into_iter().map(|(_, i)| i).collect();
    keep.sort_unstable();
    let items = keep
        .into_iter()
        .enumerate()
        .map(|(n, i)| {
            let el = &tree.elements[i];
            let value = el.value.as_ref().filter(|v| !v.trim().is_empty() && el.patterns & pat::VALUE != 0).map(|v| {
                if el.password {
                    "•••".to_string()
                } else {
                    clip(v, 40)
                }
            });
            SnapItem {
                id: n as u32 + 1,
                raw: el.index,
                role: el.role.clone(),
                name: clip(&el.name, 60),
                value,
                state: state_of(el),
                rect: el.rect,
                enabled: el.enabled,
                focused: el.focused,
                patterns: el.patterns,
                locator: locator_for(&tree.elements, i),
            }
        })
        .collect();
    UiSnapshot {
        seq: tree.seq,
        window: tree.window.clone(),
        items,
        total: tree.elements.len(),
        structure_gen: tree.structure_gen,
        walk_ms: tree.walk_ms,
        focus_rect,
    }
}

/// One line per element: `7 edit "Search" ="rust" [focused]`.
pub fn render(snap: &UiSnapshot) -> String {
    let mut out = format!(
        "window \"{}\" ({}) · {} of {} elements · ids valid until the window changes\n",
        clip(&snap.window.title, 70),
        snap.window.process.trim_end_matches(".exe"),
        snap.items.len(),
        snap.total
    );
    for it in &snap.items {
        out.push_str(&format!("{} {}", it.id, it.role));
        if !it.name.is_empty() {
            out.push_str(&format!(" \"{}\"", it.name));
        }
        if let Some(v) = &it.value {
            out.push_str(&format!(" =\"{v}\""));
        }
        if !it.state.is_empty() {
            out.push_str(&format!(" [{}]", it.state.join(",")));
        }
        out.push('\n');
    }
    out
}

/// A resolved name: the snapshot item and its match score.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved<'a> {
    pub item: &'a SnapItem,
    pub score: f32,
}

/// Pick the element a spoken `name` means for `action`: best fuzzy match,
/// preferring the action's roles, enabled and focused elements, and the
/// one closest to `last_focus`. `None` when nothing clears the threshold.
pub fn resolve<'a>(snap: &'a UiSnapshot, name: &str, action: UiAction, last_focus: Option<[i32; 4]>) -> Option<Resolved<'a>> {
    ranked_matches(snap, name, action, last_focus).into_iter().next().filter(|r| r.score >= MATCH_THRESHOLD)
}

/// Every element scored against `name`, best first.
pub fn ranked_matches<'a>(snap: &'a UiSnapshot, name: &str, action: UiAction, last_focus: Option<[i32; 4]>) -> Vec<Resolved<'a>> {
    let query = parse_query(name);
    if query.words.is_empty() {
        return Vec::new();
    }
    let focus = last_focus.or(snap.focus_rect);
    let preferred = action.preferred_roles();
    let mut scored: Vec<(f32, f32, &SnapItem)> = snap
        .items
        .iter()
        .map(|it| {
            let el = RawElement {
                role: it.role.clone(),
                name: it.name.clone(),
                automation_id: it.locator.automation_id.clone(),
                ..RawElement::default()
            };
            let base = element_similarity(&query.words, &el);
            let mut bonus = 0.0;
            if let Some(pos) = preferred.iter().position(|r| *r == it.role) {
                bonus += 0.06 - 0.005 * pos as f32;
            }
            if query.role == Some(role_alias(&it.role)) {
                bonus += 0.08;
            }
            if it.enabled {
                bonus += 0.04;
            }
            if let Some(f) = focus.as_ref() {
                bonus += 0.03 * (1.0 - distance(&it.rect, f) / 2000.0).max(0.0);
            }
            (base, base + bonus, it)
        })
        .filter(|(base, _, _)| *base > 0.0)
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.2.id.cmp(&b.2.id)));
    scored.into_iter().map(|(base, total, item)| Resolved { item, score: if base >= 1.0 { 1.0 } else { total.min(0.999) } }).collect()
}

/// Role-hint family of a role (`edit`, `document` and `combobox` answer to "box").
fn role_alias(role: &str) -> &'static str {
    match role {
        "edit" | "document" => "edit",
        "button" | "splitbutton" => "button",
        "link" => "link",
        "tabitem" => "tabitem",
        "checkbox" => "checkbox",
        "combobox" => "combobox",
        "menuitem" => "menuitem",
        "listitem" | "treeitem" | "dataitem" => "listitem",
        _ => "other",
    }
}

// ---------------------------------------------------------------------------
// Destructive controls
// ---------------------------------------------------------------------------

/// Why clicking a control named `name` needs the local confirmation, or
/// `None`. The words live in the safety gate, in every display language.
pub fn destructive_label(name: &str) -> Option<String> {
    kratos_core::gate::label_hold(name).map(|hold| hold.reason)
}

// ---------------------------------------------------------------------------
// Per-app UI maps
// ---------------------------------------------------------------------------

/// Which app a UI map belongs to: process + window class + title pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MapKey {
    pub process: String,
    pub class: String,
    pub title_pattern: String,
}

impl MapKey {
    /// "README.md - Visual Studio Code" → pattern "visual studio code";
    /// digits are wildcarded so counters ("Inbox (3)") do not split maps.
    pub fn for_window(window: &UiWindow) -> Self {
        let title = window.title.trim();
        let suffix = [" - ", " — ", " – ", " | "]
            .iter()
            .filter_map(|sep| title.rfind(sep).map(|i| &title[i + sep.len()..]))
            .min_by_key(|s| s.len())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(title);
        let pattern: String = normalize(suffix).chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).take(48).collect();
        Self { process: window.process.to_ascii_lowercase(), class: window.class.clone(), title_pattern: pattern }
    }

    /// Cerebro key/value key.
    pub fn kv_key(&self) -> String {
        format!("{MAP_KV_PREFIX}{}|{}|{}", self.process, self.class, self.title_pattern)
    }
}

/// One remembered element: how to find it again and how often it worked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapEntry {
    pub locator: Locator,
    #[serde(default)]
    pub hits: u32,
    #[serde(default)]
    pub last_ok: i64,
}

/// Remembered elements of one app, keyed by normalised name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiMap {
    pub entries: BTreeMap<String, MapEntry>,
    /// Structure generation the map was last validated against (in memory only).
    #[serde(skip)]
    pub validated_gen: Option<u64>,
}

impl UiMap {
    /// Entry for a spoken name (normalised, Hinglish-translated).
    pub fn lookup(&self, name: &str) -> Option<&MapEntry> {
        let q = parse_query(name);
        self.entries.get(&q.words).filter(|e| q.role.is_none_or(|r| role_alias(&e.locator.role) == r))
    }

    /// Record a successful action under the element's name and the alias used.
    pub fn record(&mut self, alias: &str, locator: &Locator, now: i64) {
        let mut keys = vec![normalize(&locator.name)];
        let alias = parse_query(alias).words;
        if !alias.is_empty() {
            keys.push(alias);
        }
        keys.retain(|k| !k.is_empty());
        keys.dedup();
        for key in keys {
            let entry = self.entries.entry(key).or_insert_with(|| MapEntry { locator: locator.clone(), hits: 0, last_ok: now });
            if entry.locator != *locator {
                entry.locator = locator.clone();
                entry.hits = 0;
            }
            entry.hits = entry.hits.saturating_add(1);
            entry.last_ok = now;
        }
        self.evict();
    }

    /// Forget every entry pointing at `locator` (it failed to resolve or act).
    pub fn invalidate(&mut self, locator: &Locator) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, e| e.locator != *locator);
        before - self.entries.len()
    }

    /// A structure change makes cached ordinals suspect: entries are kept
    /// (they are re-validated by the backend's search) but the map must be
    /// revalidated. Returns whether the generation moved.
    pub fn note_structure(&mut self, gen: u64) -> bool {
        let moved = self.validated_gen.is_some_and(|g| g != gen);
        self.validated_gen = Some(gen);
        moved
    }

    fn evict(&mut self) {
        while self.entries.len() > MAP_CAPACITY {
            let Some(worst) = self.entries.iter().min_by_key(|(_, e)| (e.hits, e.last_ok)).map(|(k, _)| k.clone()) else { break };
            self.entries.remove(&worst);
        }
    }
}

// ---------------------------------------------------------------------------
// Post-action verification
// ---------------------------------------------------------------------------

/// What would prove the action worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// The value reads back as the text (set_value).
    Value(String),
    /// The value now contains the text (type).
    ValueContains(String),
    /// The toggle state differs from before.
    ToggleFlip(Option<i32>),
    /// Expanded (true) or collapsed (false).
    Expanded(bool),
    Selected,
    Focused,
    /// Any observable change: WinEvents in the app, the element gone or
    /// changed, a foreground switch (click, invoke, scroll).
    Change,
}

/// The verifier's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pending,
    Verified(String),
    Failed(String),
    /// Nothing contradicts the action but nothing confirmed it either
    /// (many buttons change nothing observable).
    Unverified,
}

impl Verdict {
    pub fn is_final(&self) -> bool {
        !matches!(self, Verdict::Pending)
    }
}

fn loose(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Longest value a backend sends back for showing; comparing needs all of it.
pub const SHOWN_VALUE_CHARS: usize = 200;

/// Does a field's whole value equal / contain the text that was entered?
/// Line ends, spacing and case are the app's business.
pub fn compare_value(want: &str, value: &str) -> (bool, bool) {
    let (want, value) = (loose(want), loose(value));
    (want == value, value.contains(&want))
}

/// The same control by name: counters ("Inbox (3)") and case may change.
pub fn same_name(a: &str, b: &str) -> bool {
    let key = |t: &str| t.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_lowercase).collect::<String>();
    key(a) == key(b)
}

/// Cheap local verification: feed it probes until it returns a final verdict.
#[derive(Debug, Clone)]
pub struct Verifier {
    pub expect: Expect,
    before: Probe,
    deadline: Duration,
}

impl Verifier {
    pub fn new(action: UiAction, text: Option<&str>, before: Probe) -> Self {
        let text = text.unwrap_or("").to_string();
        let readable = !before.password && before.patterns & pat::VALUE != 0;
        let expect = match action {
            UiAction::SetValue if readable => Expect::Value(text),
            UiAction::Type if readable && !text.trim().is_empty() => Expect::ValueContains(text),
            UiAction::Toggle if before.toggle.is_some() => Expect::ToggleFlip(before.toggle),
            UiAction::Expand if before.expanded.is_some_and(|e| e != 3) => Expect::Expanded(true),
            UiAction::Collapse if before.expanded.is_some_and(|e| e != 3) => Expect::Expanded(false),
            UiAction::Select if before.selected.is_some() => Expect::Selected,
            UiAction::Focus => Expect::Focused,
            _ => Expect::Change,
        };
        Self { expect, before, deadline: VERIFY_DEADLINE }
    }

    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn deadline(&self) -> Duration {
        self.deadline
    }

    fn changed(&self, now: &Probe) -> Option<&'static str> {
        let b = &self.before;
        if !now.exists {
            return Some("the element closed");
        }
        if now.events.foreground_hwnd != b.events.foreground_hwnd || now.events.foreground_gen != b.events.foreground_gen {
            return Some("the foreground window changed");
        }
        if now.events.hooked_pid == b.events.hooked_pid && now.events.structure_gen != b.events.structure_gen {
            return Some("the window's layout changed");
        }
        if now.name != b.name || now.enabled != b.enabled || now.value != b.value || now.toggle != b.toggle {
            return Some("the element's state changed");
        }
        if now.expanded != b.expanded || now.selected != b.selected || now.focused != b.focused {
            return Some("the element's state changed");
        }
        if now.events.hooked_pid == b.events.hooked_pid && now.events.change_gen != b.events.change_gen {
            return Some("the app reported a UI change");
        }
        None
    }

    /// Judge one probe taken `elapsed` after the action.
    pub fn observe(&self, elapsed: Duration, now: &Probe) -> Verdict {
        let late = elapsed >= self.deadline;
        match &self.expect {
            Expect::Value(want) | Expect::ValueContains(want) => {
                let got = now.value.clone().unwrap_or_default();
                let (is, has) = compare_value(want, &got);
                let ok = match &self.expect {
                    Expect::Value(_) => now.value_is.unwrap_or(is),
                    _ => now.value_has.unwrap_or(has),
                };
                // without the backend's own comparison a cut value proves nothing
                let cut = now.value_is.is_none() && got.chars().count() >= SHOWN_VALUE_CHARS;
                if ok {
                    Verdict::Verified("the value reads back as typed".into())
                } else if !now.exists {
                    Verdict::Failed("the field disappeared before its value could be read".into())
                } else if late && (cut || now.value.is_none()) {
                    Verdict::Unverified
                } else if late {
                    Verdict::Failed(format!("the field reads \"{}\"", clip(&got, 60)))
                } else {
                    Verdict::Pending
                }
            }
            Expect::ToggleFlip(before) => {
                if now.toggle.is_some() && now.toggle != *before {
                    Verdict::Verified(format!("now {}", if now.toggle == Some(1) { "checked" } else { "unchecked" }))
                } else if late {
                    Verdict::Failed("the toggle state did not change".into())
                } else {
                    Verdict::Pending
                }
            }
            Expect::Expanded(want) => {
                let is = matches!(now.expanded, Some(1) | Some(2));
                if now.expanded.is_some() && is == *want {
                    Verdict::Verified(if *want { "expanded".into() } else { "collapsed".into() })
                } else if late {
                    Verdict::Failed(format!("it is still {}", if is { "expanded" } else { "collapsed" }))
                } else {
                    Verdict::Pending
                }
            }
            Expect::Selected => {
                if now.selected == Some(true) {
                    Verdict::Verified("selected".into())
                } else if late {
                    Verdict::Failed("the item is not selected".into())
                } else {
                    Verdict::Pending
                }
            }
            Expect::Focused => {
                if now.focused {
                    Verdict::Verified("focused".into())
                } else if late {
                    Verdict::Failed("the element did not take focus".into())
                } else {
                    Verdict::Pending
                }
            }
            Expect::Change => match self.changed(now) {
                Some(why) => Verdict::Verified(why.into()),
                None if late => Verdict::Unverified,
                None => Verdict::Pending,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(index: u32, role: &str, name: &str, rect: [i32; 4]) -> RawElement {
        RawElement { index, role: role.into(), name: name.into(), rect, enabled: true, ..RawElement::default() }
    }

    /// A mock Notepad-like window with a toolbar, a text area and noise.
    fn mock_tree() -> RawTree {
        let mut els = vec![
            el(0, "window", "Untitled - Notepad", [0, 0, 1200, 800]),
            el(1, "menuitem", "&File", [10, 30, 40, 20]),
            el(2, "menuitem", "Edit", [60, 30, 40, 20]),
            el(3, "button", "Save (Ctrl+S)", [110, 30, 60, 20]),
            el(4, "button", "Delete", [180, 30, 60, 20]),
            el(5, "edit", "Text editor", [0, 60, 1200, 700]),
            el(6, "text", "Ln 1, Col 1", [10, 770, 80, 20]),
            el(7, "button", "Hidden", [10, 2000, 10, 10]),
            el(8, "button", "Send", [250, 30, 60, 20]),
            el(9, "button", "", [320, 30, 20, 20]),
            el(10, "checkbox", "Word wrap", [400, 30, 90, 20]),
            el(11, "button", "Send", [900, 760, 60, 20]),
        ];
        els[5].focused = true;
        els[5].patterns = pat::VALUE;
        els[5].value = Some("hello".into());
        els[7].offscreen = true;
        els[10].patterns = pat::TOGGLE;
        els[10].toggle = Some(0);
        els[11].enabled = false;
        RawTree {
            seq: 7,
            window: UiWindow {
                hwnd: 42,
                pid: 100,
                process: "notepad.exe".into(),
                class: "Notepad".into(),
                title: "Untitled - Notepad".into(),
                rect: [0, 0, 1200, 800],
            },
            elements: els,
            structure_gen: 3,
            walk_ms: 12.0,
            truncated: false,
        }
    }

    #[test]
    fn control_types_round_trip() {
        assert_eq!(role_from_control_type(50000), "button");
        assert_eq!(role_from_control_type(50004), "edit");
        assert_eq!(role_from_control_type(50040), "appbar");
        assert_eq!(role_from_control_type(12), "custom");
        for (i, r) in ROLES.iter().enumerate() {
            assert_eq!(control_type_for_role(r), Some(50_000 + i as i32));
        }
        assert_eq!(control_type_for_role("nope"), None);
    }

    #[test]
    fn normalisation_folds_case_diacritics_accelerators_and_shortcuts() {
        assert_eq!(normalize("&Save\tCtrl+S"), "save");
        assert_eq!(normalize("Save (Ctrl+S)"), "save");
        assert_eq!(normalize("Open…"), "open");
        assert_eq!(normalize("Café Résumé"), "cafe resume");
        assert_eq!(normalize("  Größe   ändern "), "grosse andern");
        assert_eq!(normalize("Inbox (3)"), "inbox 3");
        assert_eq!(split_identifier("SearchBox_Input"), "search box input");
    }

    #[test]
    fn queries_translate_hinglish_and_pull_role_hints() {
        assert_eq!(parse_query("bhejo button"), Query { words: "send".into(), role: Some("button") });
        assert_eq!(parse_query("search box"), Query { words: "search".into(), role: Some("edit") });
        assert_eq!(parse_query("the Save button please"), Query { words: "save".into(), role: Some("button") });
        assert_eq!(parse_query("khojo"), Query { words: "search".into(), role: None });
        assert_eq!(parse_query("button"), Query { words: "button".into(), role: None });
    }

    #[test]
    fn fuzzy_similarity_is_tolerant_but_discriminating() {
        assert_eq!(similarity("save", "save"), 1.0);
        assert!(similarity("save", "save as") > 0.8);
        assert!(similarity("sav", "save") > 0.7, "typo/prefix");
        assert!(similarity("dhundo", "dhoondo") > 0.9, "romanisation variants");
        assert!(similarity("new tab", "open new tab") > 0.8);
        assert!(similarity("save", "delete") < 0.4);
        assert!(similarity("send", "settings") < MATCH_THRESHOLD);
        assert_eq!(similarity("", "x"), 0.0);
    }

    #[test]
    fn compaction_keeps_visible_interactive_elements_in_document_order() {
        let snap = compact(&mock_tree(), 150);
        let names: Vec<&str> = snap.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["&File", "Edit", "Save (Ctrl+S)", "Delete", "Text editor", "Send", "", "Word wrap", "Send"]);
        assert!(!names.contains(&"Hidden"), "offscreen dropped");
        assert!(!names.contains(&"Ln 1, Col 1"), "static text dropped");
        let ids: Vec<u32> = snap.items.iter().map(|i| i.id).collect();
        assert_eq!(ids, (1..=9).collect::<Vec<_>>());
        let editor = snap.items.iter().find(|i| i.role == "edit").unwrap();
        assert_eq!(editor.value.as_deref(), Some("hello"));
        assert_eq!(editor.state, vec!["focused"]);
        assert_eq!(snap.focus_rect, Some([0, 60, 1200, 700]));
        let text = render(&snap);
        assert!(text.contains("5 edit \"Text editor\" =\"hello\" [focused]"), "{text}");
        assert!(text.contains("8 checkbox \"Word wrap\" [unchecked]"), "{text}");
        assert!(text.contains("9 button \"Send\" [disabled]"), "{text}");
        assert!(text.lines().next().unwrap().contains("(notepad)"));
    }

    #[test]
    fn compaction_ranks_when_over_budget() {
        let mut tree = mock_tree();
        for i in 0..300u32 {
            let mut item = el(100 + i, "listitem", &format!("Row {i}"), [0, 100 + i as i32, 200, 18]);
            item.depth = 6;
            tree.elements.push(item);
        }
        let snap = compact(&tree, 20);
        assert_eq!(snap.items.len(), 20);
        assert!(snap.items.iter().any(|i| i.role == "edit"), "the focused editor always survives");
        assert!(snap.items.iter().any(|i| i.name == "Save (Ctrl+S)"));
        assert!(snap.items.windows(2).all(|w| w[0].raw < w[1].raw), "document order");
    }

    #[test]
    fn locators_carry_ordinals_and_skip_generated_ids() {
        let tree = mock_tree();
        let first = locator_for(&tree.elements, 8);
        let second = locator_for(&tree.elements, 11);
        assert_eq!((first.ordinal, second.ordinal), (0, 1));
        assert_eq!(second.role, "button");
        let mut els = tree.elements.clone();
        els[3].automation_id = "SaveButton".into();
        els[4].automation_id = "12345".into();
        assert_eq!(locator_for(&els, 3).automation_id, "SaveButton");
        assert!(locator_for(&els, 4).automation_id.is_empty(), "numeric ids are not stable");
        assert!(locator_for(&els, 4).is_usable());
    }

    #[test]
    fn names_resolve_fuzzily_preferring_enabled_and_role() {
        let snap = compact(&mock_tree(), 150);
        let r = resolve(&snap, "save", UiAction::Click, None).unwrap();
        assert_eq!(r.item.name, "Save (Ctrl+S)");
        let r = resolve(&snap, "bhejo", UiAction::Click, None).unwrap();
        assert_eq!((r.item.name.as_str(), r.item.enabled), ("Send", true), "the enabled Send wins over the disabled one");
        let r = resolve(&snap, "text box", UiAction::Type, None).unwrap();
        assert_eq!(r.item.role, "edit");
        let r = resolve(&snap, "wordwrap", UiAction::Toggle, None).unwrap();
        assert_eq!(r.item.name, "Word wrap");
        let r = resolve(&snap, "FILE", UiAction::Click, None).unwrap();
        assert_eq!(r.item.name, "&File");
        assert!(resolve(&snap, "quantum flux capacitor", UiAction::Click, None).is_none());
    }

    #[test]
    fn ties_go_to_the_element_nearest_the_last_focus() {
        let mut tree = mock_tree();
        tree.elements[11].enabled = true;
        let snap = compact(&tree, 150);
        let near_bottom = resolve(&snap, "send", UiAction::Click, Some([880, 740, 40, 20])).unwrap();
        assert_eq!(near_bottom.item.rect, [900, 760, 60, 20]);
        let near_top = resolve(&snap, "send", UiAction::Click, Some([240, 20, 40, 20])).unwrap();
        assert_eq!(near_top.item.rect, [250, 30, 60, 20]);
    }

    #[test]
    fn destructive_names_need_confirmation() {
        for name in [
            "Delete",
            "Send",
            "Pay now",
            "Buy",
            "Uninstall",
            "Format",
            "Format drive",
            "Empty Recycle Bin",
            "Place order",
            "Don't Save",
            "End task",
            "Permanently delete",
            "Submit",
            "Remove account",
            "Bhejo",
            "Sign out",
            "Log out of account",
            "Logout",
            "Clear history",
            "Unsubscribe",
            "Close without saving",
        ] {
            assert!(destructive_label(name).is_some(), "{name} must be gated");
        }
        for name in ["Save", "Open", "Format Painter", "Formatting", "Sort order", "Settings", "Sender details", "Search", ""] {
            assert!(destructive_label(name).is_none(), "{name} must not be gated");
        }
    }

    #[test]
    fn a_long_text_is_not_reported_as_failed_because_the_value_was_cut() {
        let long = "word ".repeat(120);
        let cut: String = long.chars().take(SHOWN_VALUE_CHARS).collect();
        let before = Probe { exists: true, patterns: pat::VALUE, ..Probe::default() };
        let late = Duration::from_secs(1);
        for action in [UiAction::SetValue, UiAction::Type] {
            let v = Verifier::new(action, Some(&long), before.clone());
            let now = Probe { value: Some(cut.clone()), ..before.clone() };
            assert_eq!(v.observe(late, &now), Verdict::Unverified);
            let (is, has) = compare_value(&long, &long.replace(' ', "\r\n"));
            let now = Probe { value_is: Some(is), value_has: Some(has), ..now };
            assert!(matches!(v.observe(late, &now), Verdict::Verified(_)));
            let wrong = Probe { value_is: Some(false), value_has: Some(false), value: Some("other".into()), ..before.clone() };
            assert!(matches!(v.observe(late, &wrong), Verdict::Failed(_)));
        }
        assert!(same_name("Inbox (3)", "inbox (12)") && !same_name("Delete", "Archive"));
    }

    #[test]
    fn map_keys_use_process_class_and_a_stable_title_pattern() {
        let w = |title: &str| UiWindow {
            process: "Code.exe".into(),
            class: "Chrome_WidgetWin_1".into(),
            title: title.into(),
            ..Default::default()
        };
        let a = MapKey::for_window(&w("main.rs - kratos - Visual Studio Code"));
        let b = MapKey::for_window(&w("README.md - other - Visual Studio Code"));
        assert_eq!(a, b);
        assert_eq!(a.title_pattern, "visual studio code");
        assert_eq!(a.kv_key(), "uia.map.code.exe|Chrome_WidgetWin_1|visual studio code");
        let inbox = MapKey::for_window(&UiWindow { title: "Inbox (12)".into(), ..w("") });
        let inbox2 = MapKey::for_window(&UiWindow { title: "Inbox (3)".into(), ..w("") });
        assert_eq!(inbox.title_pattern, "inbox ##");
        assert_ne!(inbox, inbox2, "only counters of equal width share a map");
    }

    #[test]
    fn maps_record_lookup_invalidate_and_evict() {
        let loc = Locator { automation_id: "SendButton".into(), name: "Send".into(), role: "button".into(), ordinal: 0 };
        let mut map = UiMap::default();
        map.record("bhejo button", &loc, 10);
        assert_eq!(map.lookup("send").map(|e| e.hits), Some(1));
        assert_eq!(map.lookup("Bhejo").map(|e| &e.locator), Some(&loc), "the alias resolves too");
        assert!(map.lookup("send box").is_none(), "role hint must agree");
        map.record("send", &loc, 11);
        assert_eq!(map.lookup("send").unwrap().hits, 2);
        assert!(!map.note_structure(5));
        assert!(!map.note_structure(5));
        assert!(map.note_structure(6), "a structure change is noticed");
        assert_eq!(map.invalidate(&loc), 1, "name and alias share one key here");
        assert!(map.lookup("send").is_none());
        for i in 0..(MAP_CAPACITY + 20) {
            let l = Locator { name: format!("Item {i}"), role: "button".into(), ..Default::default() };
            map.record(&l.name.clone(), &l, i as i64);
        }
        assert!(map.entries.len() <= MAP_CAPACITY);
        let json = serde_json::to_value(&map).unwrap();
        let back: UiMap = serde_json::from_value(json).unwrap();
        assert_eq!(back.entries, map.entries);
    }

    #[test]
    fn freshness_follows_window_and_structure_generation() {
        let snap = compact(&mock_tree(), 150);
        let mut target =
            UiTarget { window: snap.window.clone(), events: UiEvents { hooked_pid: 100, structure_gen: 3, ..Default::default() } };
        assert!(snap.is_fresh(&target));
        target.events.structure_gen = 4;
        assert!(!snap.is_fresh(&target));
        target.events.structure_gen = 3;
        target.window.hwnd = 43;
        assert!(!snap.is_fresh(&target));
    }

    fn probe() -> Probe {
        Probe { exists: true, name: "x".into(), role: "edit".into(), enabled: true, patterns: pat::VALUE, ..Default::default() }
    }

    #[test]
    fn verifier_reads_values_back_within_the_deadline() {
        let v = Verifier::new(UiAction::SetValue, Some("Hello, World"), probe());
        assert_eq!(v.expect, Expect::Value("Hello, World".into()));
        let mut now = probe();
        assert_eq!(v.observe(Duration::from_millis(20), &now), Verdict::Pending);
        now.value = Some("hello world".into());
        assert!(matches!(v.observe(Duration::from_millis(40), &now), Verdict::Verified(_)), "loose comparison");
        now.value = Some("nope".into());
        assert!(matches!(v.observe(Duration::from_millis(301), &now), Verdict::Failed(m) if m.contains("nope")));
        let typed = Verifier::new(UiAction::Type, Some("abc"), Probe { value: Some("x".into()), ..probe() });
        assert!(matches!(typed.observe(Duration::ZERO, &Probe { value: Some("xabc".into()), ..probe() }), Verdict::Verified(_)));
        let secret = Verifier::new(UiAction::SetValue, Some("pw"), Probe { password: true, ..probe() });
        assert_eq!(secret.expect, Expect::Change, "password fields are never read back");
    }

    #[test]
    fn verifier_tracks_toggle_expand_select_focus() {
        let before = Probe { toggle: Some(0), expanded: Some(0), selected: Some(false), ..probe() };
        let t = Verifier::new(UiAction::Toggle, None, before.clone());
        assert!(
            matches!(t.observe(Duration::ZERO, &Probe { toggle: Some(1), ..before.clone() }), Verdict::Verified(m) if m.contains("checked"))
        );
        assert!(matches!(t.observe(Duration::from_millis(400), &before), Verdict::Failed(_)));
        let e = Verifier::new(UiAction::Expand, None, before.clone());
        assert!(matches!(e.observe(Duration::ZERO, &Probe { expanded: Some(1), ..before.clone() }), Verdict::Verified(_)));
        let c = Verifier::new(UiAction::Collapse, None, Probe { expanded: Some(1), ..before.clone() });
        assert!(matches!(c.observe(Duration::ZERO, &before), Verdict::Verified(m) if m == "collapsed"));
        let s = Verifier::new(UiAction::Select, None, before.clone());
        assert!(matches!(s.observe(Duration::ZERO, &Probe { selected: Some(true), ..before.clone() }), Verdict::Verified(_)));
        let f = Verifier::new(UiAction::Focus, None, before.clone());
        assert_eq!(f.observe(Duration::from_millis(10), &before), Verdict::Pending);
        assert!(matches!(f.observe(Duration::from_millis(10), &Probe { focused: true, ..before }), Verdict::Verified(_)));
    }

    #[test]
    fn verifier_accepts_any_change_for_clicks_and_reports_silence_honestly() {
        let before = Probe {
            events: UiEvents { hooked_pid: 1, structure_gen: 5, change_gen: 9, foreground_gen: 2, foreground_hwnd: 42 },
            ..probe()
        };
        let v = Verifier::new(UiAction::Click, None, before.clone());
        assert_eq!(v.expect, Expect::Change);
        assert_eq!(v.observe(Duration::from_millis(100), &before), Verdict::Pending);
        assert_eq!(v.observe(Duration::from_millis(300), &before), Verdict::Unverified);
        let mut moved = before.clone();
        moved.events.change_gen = 10;
        assert!(matches!(v.observe(Duration::from_millis(30), &moved), Verdict::Verified(m) if m.contains("UI change")));
        let gone = Probe { exists: false, ..before.clone() };
        assert!(matches!(v.observe(Duration::from_millis(30), &gone), Verdict::Verified(m) if m.contains("closed")));
        let mut fg = before.clone();
        fg.events.foreground_hwnd = 7;
        assert!(matches!(v.observe(Duration::from_millis(30), &fg), Verdict::Verified(m) if m.contains("foreground")));
        let mut other_app = before;
        other_app.events.hooked_pid = 2;
        other_app.events.change_gen = 99;
        assert_eq!(v.observe(Duration::from_millis(30), &other_app), Verdict::Pending, "another process's events prove nothing");
    }

    #[test]
    fn actions_parse_loosely() {
        assert_eq!(UiAction::parse("Press"), Some(UiAction::Click));
        assert_eq!(UiAction::parse("set value"), Some(UiAction::SetValue));
        assert_eq!(UiAction::parse("check"), Some(UiAction::Toggle));
        assert_eq!(UiAction::parse("drop-down"), Some(UiAction::Expand));
        assert_eq!(UiAction::parse("dance"), None);
        for a in UiAction::ALL {
            assert_eq!(UiAction::parse(a.as_str()), Some(a));
        }
        assert!(UiAction::Click.commits() && !UiAction::Type.commits());
    }

    #[test]
    fn wire_types_round_trip_through_json() {
        let tree = mock_tree();
        let back: RawTree = serde_json::from_value(serde_json::to_value(&tree).unwrap()).unwrap();
        assert_eq!(back, tree);
        let minimal: RawElement = serde_json::from_value(serde_json::json!({"index": 1, "role": "button"})).unwrap();
        assert!(minimal.enabled, "enabled defaults to true");
        let probe: Probe = serde_json::from_value(serde_json::json!({"exists": true, "structure_gen": 4, "hooked_pid": 9})).unwrap();
        assert_eq!((probe.events.structure_gen, probe.events.hooked_pid), (4, 9));
        let req = ElementRequest {
            hwnd: 1,
            locator: Locator { role: "edit".into(), ..Default::default() },
            action: Some(UiAction::SetValue),
            ..Default::default()
        };
        assert_eq!(serde_json::to_value(&req).unwrap()["action"], "set_value");
    }
}
