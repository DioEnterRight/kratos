//! The saved UI connector: what KRATOS learned about one app's UI.
//!
//! A connector is a small graph. **Views** are the distinct screens of the
//! app (identified by a [`Sig`]: window title pattern, the interactive
//! controls and the headline texts), **controls** are what each view offers
//! (with a [`Locator`] to find them again), **edges** say which control leads
//! from one view to another, and **actions** are the app-pack style entries
//! generated from that graph ("open settings", "search", "new note") that
//! `app_action` can run. It is versioned JSON, stored in Cerebro's key/value
//! table (`uiconn.<id>`), and holds no secrets: control names only, OCR hints
//! redacted.

use crate::uia::{normalize, Locator, MapKey, UiWindow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

/// Schema version written to every connector; a newer one is not loaded.
pub const SCHEMA_VERSION: u32 = 1;
/// Cerebro key/value prefix of saved connectors.
pub const KV_PREFIX: &str = "uiconn.";
/// Default and maximum number of exploration attempts (and views).
pub const DEFAULT_MAX_STEPS: usize = 150;
pub const MAX_STEPS_CAP: usize = 1000;
/// Default and maximum exploration time budget in seconds.
pub const DEFAULT_BUDGET_SECS: u64 = 240;
pub const MAX_BUDGET_SECS: u64 = 1800;
/// Controls kept per view, actions kept per connector.
pub const MAX_CONTROLS_PER_VIEW: usize = 80;
pub const MAX_ACTIONS: usize = 200;

/// What a control is, for exploration and for action generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Button,
    Tab,
    Menu,
    Link,
    Field,
    Toggle,
    Item,
    Other,
}

impl ControlKind {
    pub fn of_role(role: &str) -> Self {
        match role {
            "button" | "splitbutton" => Self::Button,
            "tabitem" => Self::Tab,
            "menuitem" => Self::Menu,
            "link" => Self::Link,
            "edit" | "document" => Self::Field,
            "checkbox" | "radio" => Self::Toggle,
            "listitem" | "treeitem" | "dataitem" => Self::Item,
            _ => Self::Other,
        }
    }
}

/// One control of a view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    pub label: String,
    pub role: String,
    pub kind: ControlKind,
    pub locator: Locator,
    /// Why exploration never pressed it (destructive or consequential).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    /// The view pressing it led to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leads_to: Option<String>,
}

/// One screen of the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub id: String,
    /// Spoken name: the label of the control that first led here.
    pub name: String,
    /// Window title pattern.
    pub title: String,
    /// Interactive-control keys (`role:normalised name`), the structure signature.
    pub keys: Vec<String>,
    /// Headline texts, which tell apart views with the same controls.
    #[serde(default)]
    pub texts: Vec<String>,
    pub controls: Vec<Control>,
    /// OCR hint (redacted), kept only for views whose UI Automation tree is sparse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr: Option<String>,
}

/// "Pressing `label` in view `from` leads to view `to`."
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub label: String,
    pub role: String,
    pub locator: Locator,
}

/// A path to a named view, as shown to the user ("home › Settings › Privacy").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flow {
    pub name: String,
    pub view: String,
    pub labels: Vec<String>,
}

/// What a generated action does once it has reached its view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// Just get to the view.
    Open,
    /// Type `{q}` into the control and press Enter.
    Search,
    /// Press the control (a "New …" / "Add …" button).
    New,
    /// Flip a checkbox or switch.
    Toggle,
}

/// A control an action ends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRef {
    pub label: String,
    pub role: String,
    pub locator: Locator,
}

/// One generated, app-pack style action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedAction {
    pub id: String,
    pub label: String,
    /// Extra spoken phrases (lower-case), as in the app pack.
    pub say: Vec<String>,
    /// Parameter names (`q` for search).
    #[serde(default)]
    pub params: Vec<String>,
    pub kind: ActionKind,
    /// The view the action works in.
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<ControlRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// What a build did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildStats {
    pub views: usize,
    pub edges: usize,
    pub controls: usize,
    /// Controls recorded but never pressed (destructive or consequential).
    pub skipped: usize,
    /// Candidate controls pressed to see where they lead.
    pub attempts: usize,
    /// Every input sent (attempts, navigation, back).
    pub inputs: usize,
    pub ms: u64,
    /// Why it stopped: `complete`, `max steps`, `time budget`, `stopped`, `lost`, `left the app window`…
    pub stopped: String,
    pub returned_to_start: bool,
}

/// A saved UI connector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiConnector {
    pub version: u32,
    pub id: String,
    /// Display name ("Notepad").
    pub app: String,
    /// Process image of the app's windows (`notepad.exe`).
    pub process: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title_pattern: String,
    /// Spoken names, normalised.
    pub aliases: Vec<String>,
    pub enabled: bool,
    pub learned_at: i64,
    pub start_view: String,
    pub views: Vec<View>,
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub flows: Vec<Flow>,
    pub actions: Vec<LearnedAction>,
    pub stats: BuildStats,
}

/// Lower-case id words joined by `_`, at most 40 chars.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for w in normalize(text).split(' ').filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push('_');
        }
        out.push_str(w);
    }
    out.chars().take(40).collect::<String>().trim_matches('_').to_string()
}

/// FNV-1a over a string (stable across runs, for signatures).
pub fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The identity of a view: window title pattern, interactive controls and
/// headline texts. Two sightings are the same view when [`Sig::same`] says so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sig {
    pub title: String,
    pub keys: BTreeSet<String>,
    pub texts: BTreeSet<String>,
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f32 {
    let union = a.union(b).count();
    if union == 0 {
        1.0
    } else {
        a.intersection(b).count() as f32 / union as f32
    }
}

impl Sig {
    pub fn of_view(v: &View) -> Self {
        Self { title: v.title.clone(), keys: v.keys.iter().cloned().collect(), texts: v.texts.iter().cloned().collect() }
    }

    /// Stable hash, for logs and tests.
    pub fn hash(&self) -> u64 {
        let mut s = self.title.clone();
        for k in &self.keys {
            s.push('\n');
            s.push_str(k);
        }
        fnv(&s)
    }

    /// The same screen, allowing a couple of volatile controls (a badge, a counter).
    pub fn same(&self, other: &Sig) -> bool {
        let diff = self.keys.union(&other.keys).count() - self.keys.intersection(&other.keys).count();
        let titles = self.title == other.title;
        if diff == 0 {
            // identical controls: headline texts decide (a nav pane that stays while the page
            // changes), and without any the title does (two dialogs with just OK and Cancel)
            let told_apart = !self.texts.is_empty() || !other.texts.is_empty();
            return (titles || told_apart) && jaccard(&self.texts, &other.texts) >= 0.7;
        }
        titles && (diff <= 2 || jaccard(&self.keys, &other.keys) >= 0.9) && jaccard(&self.texts, &other.texts) >= 0.5
    }
}

impl UiConnector {
    pub fn view(&self, id: &str) -> Option<&View> {
        self.views.iter().find(|v| v.id == id)
    }

    /// Whether `name` is one of this connector's spoken names.
    pub fn matches_app(&self, name: &str) -> bool {
        let n = crate::apppack::norm_phrase(name);
        let n = n.trim_start_matches("the ").trim_end_matches(" app").trim();
        !n.is_empty() && (self.aliases.iter().any(|a| a == n) || slug(n) == self.id)
    }

    /// Whether a window belongs to the app: the same process image and, for a
    /// packaged app, the same title, because Windows shows all of those from
    /// one host process.
    pub fn matches_window(&self, w: &UiWindow) -> bool {
        let process = stem(&self.process);
        !process.is_empty()
            && stem(&w.process) == process
            && (process != "applicationframehost" || MapKey::for_window(w).title_pattern == self.title_pattern)
    }

    /// An action by id, label or spoken phrase.
    pub fn find_action(&self, name: &str) -> Option<&LearnedAction> {
        let id = crate::apppack::norm_id(name);
        if let Some(a) = self.actions.iter().find(|a| a.id == id) {
            return Some(a);
        }
        let n = crate::apppack::norm_phrase(name);
        self.actions.iter().find(|a| crate::apppack::norm_phrase(&a.label) == n || a.say.contains(&n))
    }

    /// Shortest chain of edges from view `from` to view `to` (empty when equal).
    pub fn path(&self, from: &str, to: &str) -> Option<Vec<&Edge>> {
        shortest_path(&self.edges, from, to)
    }
}

/// Process image without directory or `.exe`, lower-case.
pub fn stem(process: &str) -> String {
    let file = process.rsplit(['\\', '/']).next().unwrap_or(process).trim().to_ascii_lowercase();
    file.strip_suffix(".exe").map(str::to_string).unwrap_or(file)
}

/// Breadth-first shortest path over `edges` from `from` to `to`.
pub fn shortest_path<'a>(edges: &'a [Edge], from: &str, to: &str) -> Option<Vec<&'a Edge>> {
    if from == to {
        return Some(Vec::new());
    }
    let mut seen: BTreeSet<&str> = BTreeSet::from([from]);
    let mut queue: VecDeque<(&str, Vec<&Edge>)> = VecDeque::from([(from, Vec::new())]);
    while let Some((at, path)) = queue.pop_front() {
        for e in edges.iter().filter(|e| e.from == at) {
            if e.to == to {
                let mut done = path.clone();
                done.push(e);
                return Some(done);
            }
            if seen.insert(e.to.as_str()) {
                let mut next = path.clone();
                next.push(e);
                queue.push_back((e.to.as_str(), next));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(title: &str, keys: &[&str], texts: &[&str]) -> Sig {
        Sig {
            title: title.into(),
            keys: keys.iter().map(|k| k.to_string()).collect(),
            texts: texts.iter().map(|k| k.to_string()).collect(),
        }
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge { from: from.into(), to: to.into(), label: to.into(), role: "button".into(), locator: Locator::default() }
    }

    #[test]
    fn slugs_and_stems() {
        assert_eq!(slug("Windows Update & Security"), "windows_update_security");
        assert_eq!(slug("  "), "");
        assert_eq!(stem("C:\\Windows\\NOTEPAD.EXE"), "notepad");
        assert_eq!(stem("Code"), "code");
    }

    #[test]
    fn views_are_the_same_despite_a_volatile_control_but_not_a_different_page() {
        let base = sig("notes", &["button:a", "button:b", "button:c", "button:d", "button:e", "button:f"], &["home"]);
        let badge = sig("notes", &["button:a", "button:b", "button:c", "button:d", "button:e", "button:f", "button:new #"], &["home"]);
        assert!(base.same(&base) && base.same(&badge));
        let page = sig("notes", &["button:a", "button:b", "button:c", "button:x", "button:y", "button:z"], &["home"]);
        assert!(!base.same(&page));
        let other_title = sig("dialog", &["button:a", "button:b", "button:c", "button:d", "button:e", "button:f", "button:g"], &["home"]);
        assert!(!base.same(&other_title));
        // identical controls, another headline: a different page behind a persistent nav pane
        let nav_a = sig("app", &["tab:one", "tab:two"], &["welcome"]);
        let nav_b = sig("app", &["tab:one", "tab:two"], &["privacy options"]);
        assert!(!nav_a.same(&nav_b));
        // two dialogs with nothing but the usual buttons differ by their title
        let page_setup = sig("page setup", &["button:cancel", "button:ok"], &[]);
        let go_to_line = sig("go to line", &["button:cancel", "button:ok"], &[]);
        assert!(!page_setup.same(&go_to_line) && page_setup.same(&page_setup));
        assert_eq!(base.hash(), base.hash());
        assert_ne!(base.hash(), page.hash());
    }

    #[test]
    fn shortest_paths_follow_edges() {
        let edges = vec![edge("v1", "v2"), edge("v2", "v3"), edge("v1", "v3"), edge("v3", "v4")];
        let p = shortest_path(&edges, "v1", "v4").unwrap();
        assert_eq!(p.iter().map(|e| e.to.as_str()).collect::<Vec<_>>(), ["v3", "v4"]);
        assert!(shortest_path(&edges, "v1", "v1").unwrap().is_empty());
        assert!(shortest_path(&edges, "v4", "v1").is_none());
    }
}
