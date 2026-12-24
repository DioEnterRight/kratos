//! The explorer: a bounded breadth-first walk over an app's views.
//!
//! For every view it takes the controls that only *navigate* (buttons, tabs,
//! menu items, links, navigation-tree items), presses one at a time, looks at
//! what appeared (a new view signature), records the edge, and returns to the
//! view before the next branch. It never presses anything destructive or
//! consequential (those are recorded, with the reason, and left alone), never
//! types, stays inside the approved app's window, and stops on the Stop fence,
//! the step budget or the time budget. All input and all reading go through a
//! [`Driver`], so the graph logic is pure and tested against a mock app.

use super::model::*;
use crate::uia::{destructive_label, normalize, pat, similarity, MapKey, SnapItem, UiWindow, MATCH_THRESHOLD};
use std::collections::{BTreeSet, VecDeque};

/// How to step back one level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// Esc: closes dialogs, menus and flyouts.
    Escape,
    /// Alt+Left: browser-style history in pages.
    AltLeft,
}

/// Why a driver call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverError {
    /// The foreground belongs to another program (or the app is gone).
    OutOfApp(String),
    /// Stop fence, hard stop or the user taking over.
    Stopped(String),
    /// Anything else (the control vanished, UIA refused).
    Failed(String),
}

pub type DResult<T> = std::result::Result<T, DriverError>;

/// What the explorer sees of the app's current window.
#[derive(Debug, Clone, Default)]
pub struct Observation {
    pub window: UiWindow,
    pub items: Vec<SnapItem>,
}

/// The only way the explorer touches the outside world.
pub trait Driver {
    /// Read the approved app's current window. `OutOfApp` when the foreground is another program.
    fn observe(&mut self) -> DResult<Observation>;
    /// Press a navigation control of `window`. Must refuse when `window` is not the approved
    /// app's foreground window (checked again right before the input).
    fn press(&mut self, window: &UiWindow, locator: &crate::uia::Locator, label: &str) -> DResult<()>;
    fn back(&mut self, kind: Back) -> DResult<()>;
    /// Bring the approved app's window forward again.
    fn refocus(&mut self) -> DResult<()>;
    /// OCR of the screen, for views whose UI Automation tree is sparse.
    fn ocr(&mut self) -> Option<String>;
    /// Why exploration must stop right now (Stop fence, hard stop), if it must.
    fn stopped(&self) -> Option<String>;
    fn elapsed_ms(&self) -> u64;
    /// Give the UI a moment to settle after an input.
    fn settle(&mut self);
}

/// Limits of one exploration.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub max_steps: usize,
    pub budget_ms: u64,
}

impl Options {
    pub fn new(max_steps: Option<usize>, budget_secs: Option<u64>) -> Self {
        Self {
            max_steps: max_steps.unwrap_or(DEFAULT_MAX_STEPS).clamp(1, MAX_STEPS_CAP),
            budget_ms: budget_secs.unwrap_or(DEFAULT_BUDGET_SECS).clamp(1, MAX_BUDGET_SECS) * 1000,
        }
    }
}

/// The graph an exploration found.
#[derive(Debug, Clone)]
pub struct Explored {
    pub start: String,
    pub views: Vec<View>,
    pub edges: Vec<Edge>,
    pub stats: BuildStats,
}

/// Labels never pressed while exploring: they do something instead of going somewhere.
const EXACT_SKIP: &[&str] = &[
    "save",
    "save as",
    "ok",
    "apply",
    "yes",
    "no",
    "accept",
    "agree",
    "i agree",
    "confirm",
    "continue",
    "next",
    "finish",
    "done",
    "retry",
    "install",
    "update",
    "upgrade",
    "download",
    "upload",
    "run",
    "close",
    "exit",
    "quit",
    "minimize",
    "maximize",
    "restore",
    "restore down",
    "cancel",
    "back",
    "forward",
    "refresh",
    "reload",
    "stop",
    "connect",
    "disconnect",
    "sync",
    "share",
    "export",
    "import",
    "print",
    "lock",
    "enable",
    "disable",
    "time date",
    "date time",
    "word wrap",
    // "yes" and "go on" in the display languages the label gate covers
    "ja",
    "weiter",
    "si",
    "continuar",
    "aceptar",
    "oui",
    "continuer",
    "accepter",
    "avanti",
];

/// Words that change the document, the window or a call, alone or as the first
/// word of a label ("Paste", "Save all", "Close window"), in English and in
/// the display languages the label gate covers.
const ACT_WORDS: &[&str] = &[
    "save",
    "close",
    "exit",
    "quit",
    "undo",
    "redo",
    "cut",
    "copy",
    "paste",
    "replace",
    "select",
    "duplicate",
    "rename",
    "move",
    "rotate",
    "flip",
    "crop",
    "bold",
    "italic",
    "underline",
    "strikethrough",
    "reply",
    "forward",
    "call",
    "join",
    "hang",
    "answer",
    "mute",
    "unmute",
    "play",
    "pause",
    "archive",
    "mark",
    "pin",
    "unpin",
    "print",
    "apply",
    "restore",
    "install",
    "download",
    "upload",
    "enable",
    "disable",
    "turn",
    "connect",
    "disconnect",
    "import",
    "export", // German
    "speichern",
    "schließen",
    "beenden",
    "rückgängig",
    "wiederholen",
    "ausschneiden",
    "kopieren",
    "einfügen",
    "ersetzen",
    "drucken",
    "antworten",
    "anrufen",
    "abbrechen",
    "übernehmen", // Spanish
    "guardar",
    "cerrar",
    "salir",
    "deshacer",
    "rehacer",
    "cortar",
    "copiar",
    "pegar",
    "reemplazar",
    "imprimir",
    "responder",
    "llamar",
    "cancelar",
    "aplicar", // French
    "enregistrer",
    "fermer",
    "quitter",
    "annuler",
    "rétablir",
    "couper",
    "copier",
    "coller",
    "remplacer",
    "imprimer",
    "répondre",
    "appeler",
    "appliquer", // Italian
    "salva",
    "chiudi",
    "esci",
    "annulla",
    "ripeti",
    "taglia",
    "copia",
    "incolla",
    "sostituisci",
    "stampa",
    "rispondi",
    "chiama",
    "applica",
    // Hindi
    "सहेजें",
    "बंद",
    "पूर्ववत",
    "दोहराएँ",
    "काटें",
    "कॉपी",
    "चिपकाएँ",
    "बदलें",
    "प्रिंट",
    "उत्तर",
    "जवाब",
];

/// The label starts with a word that acts.
fn acts(norm: &str) -> bool {
    ACT_WORDS.iter().any(|word| norm.strip_prefix(normalize(word).as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
}

/// First words that create something.
const CREATE_WORDS: &[&str] = &["new", "create", "add", "compose", "write", "start", "record", "insert", "attach"];

/// A password, passcode or PIN field: never read, never typed into.
pub fn is_secret(item: &SnapItem) -> bool {
    let norm = normalize(&item.name);
    item.value.as_deref() == Some("•••") || norm.contains("password") || norm.contains("passcode") || norm.contains("pin code")
}

/// Why a control is recorded but never pressed, or `None` when it is a navigation candidate.
pub fn skip_reason(item: &SnapItem) -> Option<String> {
    let label = item.name.trim();
    let norm = normalize(label);
    if is_secret(item) {
        return Some("secret field (never read or typed)".into());
    }
    if !item.enabled {
        return Some("disabled".into());
    }
    if let Some(why) = destructive_label(label) {
        return Some(why);
    }
    let kind = ControlKind::of_role(&item.role);
    match kind {
        ControlKind::Field => return Some("field (never typed into while exploring)".into()),
        ControlKind::Toggle => return Some("changes a setting".into()),
        ControlKind::Other => return Some("not a navigation control".into()),
        ControlKind::Item if item.role != "treeitem" => return Some("data row".into()),
        _ => {}
    }
    // a button or menu item that is really a switch ("Bold", "Word wrap")
    if item.patterns & pat::TOGGLE != 0 || item.state.iter().any(|s| matches!(s.as_str(), "checked" | "unchecked" | "mixed")) {
        return Some("changes a setting".into());
    }
    if norm.is_empty() {
        return Some("no name".into());
    }
    if EXACT_SKIP.contains(&norm.as_str()) || acts(&norm) {
        return Some(format!("\"{label}\" acts instead of navigating"));
    }
    if norm.split(' ').next().is_some_and(|w| CREATE_WORDS.contains(&w)) {
        return Some(format!("\"{label}\" creates something"));
    }
    None
}

/// The controls of one observation, in reading order.
pub fn controls_of(obs: &Observation) -> Vec<Control> {
    obs.items
        .iter()
        .filter(|i| !i.name.trim().is_empty() || i.role == "edit")
        .take(MAX_CONTROLS_PER_VIEW)
        .map(|i| Control {
            label: if i.name.trim().is_empty() { "text field".to_string() } else { i.name.trim().to_string() },
            role: i.role.clone(),
            kind: ControlKind::of_role(&i.role),
            locator: i.locator.clone(),
            skipped: skip_reason(i),
            leads_to: None,
        })
        .collect()
}

/// The signature of an observation (plus OCR lines when the tree is sparse).
pub fn signature(obs: &Observation, ocr: Option<&str>) -> Sig {
    let mut keys = BTreeSet::new();
    let mut texts = BTreeSet::new();
    for i in &obs.items {
        if matches!(i.role.as_str(), "listitem" | "dataitem") {
            continue;
        }
        let n = normalize(&i.name);
        if n.is_empty() && i.role != "edit" {
            continue;
        }
        keys.insert(format!("{}:{n}", i.role));
        if i.state.iter().any(|s| s == "selected") && !n.is_empty() {
            texts.insert(n);
        }
    }
    if keys.len() < 3 {
        for line in ocr.unwrap_or("").lines().map(normalize).filter(|l| l.len() > 2).take(6) {
            texts.insert(line);
        }
    }
    let k = MapKey::for_window(&obs.window);
    Sig { title: format!("{}#{}", k.title_pattern, obs.window.class), keys, texts }
}

/// The recorded control itself: the same locator, else the same name and role.
pub fn find_exact<'a>(obs: &'a Observation, label: &str, role: &str, locator: &crate::uia::Locator) -> Option<&'a SnapItem> {
    let want = normalize(label);
    let mut same_role = obs.items.iter().filter(|i| i.role == role);
    same_role.clone().find(|i| i.locator == *locator).or_else(|| same_role.find(|i| normalize(&i.name) == want))
}

/// The item of `obs` that a recorded control refers to: the control itself, else the closest
/// name of the same role. Only for navigation, where the view that follows is checked.
pub fn find_item<'a>(obs: &'a Observation, label: &str, role: &str, locator: &crate::uia::Locator) -> Option<&'a SnapItem> {
    if let Some(i) = find_exact(obs, label, role, locator) {
        return Some(i);
    }
    let want = normalize(label);
    obs.items
        .iter()
        .filter(|i| i.role == role)
        .map(|i| (similarity(&want, &normalize(&i.name)), i))
        .filter(|(s, _)| *s >= MATCH_THRESHOLD)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, i)| i)
}

struct Run<'a> {
    d: &'a mut dyn Driver,
    opts: Options,
    views: Vec<View>,
    sigs: Vec<Sig>,
    edges: Vec<Edge>,
    stats: BuildStats,
    stop: Option<String>,
    /// The first view it could not get back to with controls still untried.
    cut_off: Option<String>,
    /// Returning to the start view after the budget ran out: only Stop still counts.
    cleanup: bool,
}

impl Run<'_> {
    /// Whether exploration may go on; records why not.
    fn alive(&mut self) -> bool {
        if self.stop.is_some() {
            return false;
        }
        if let Some(why) = self.d.stopped() {
            self.stop = Some(format!("stopped: {why}"));
        } else if self.cleanup {
        } else if self.d.elapsed_ms() >= self.opts.budget_ms {
            self.stop = Some("time budget".into());
        } else if self.stats.attempts >= self.opts.max_steps {
            self.stop = Some("max steps".into());
        }
        self.stop.is_none()
    }

    fn fail(&mut self, e: DriverError) {
        let why = match e {
            DriverError::Stopped(w) => format!("stopped: {w}"),
            DriverError::OutOfApp(w) => format!("left the app window: {w}"),
            DriverError::Failed(w) => format!("lost: {w}"),
        };
        self.stop.get_or_insert(why);
    }

    /// Look at the app; when another program has the foreground, try once to bring the app back.
    fn observe(&mut self) -> Option<Observation> {
        if self.stop.is_some() {
            return None;
        }
        match self.d.observe() {
            Ok(o) => Some(o),
            Err(DriverError::OutOfApp(_)) => {
                if let Err(e) = self.d.refocus() {
                    self.fail(e);
                    return None;
                }
                self.stats.inputs += 1;
                self.d.settle();
                match self.d.observe() {
                    Ok(o) => Some(o),
                    Err(e) => {
                        self.fail(e);
                        None
                    }
                }
            }
            Err(e) => {
                self.fail(e);
                None
            }
        }
    }

    fn sig_of(&mut self, obs: &Observation) -> (Sig, Option<String>) {
        let sparse = obs.items.iter().filter(|i| !i.name.trim().is_empty()).count() < 3;
        let ocr = if sparse { self.d.ocr().map(|t| kratos_core::safety::redact_secrets(&t)) } else { None };
        (signature(obs, ocr.as_deref()), ocr)
    }

    fn identify(&self, sig: &Sig) -> Option<usize> {
        self.sigs.iter().position(|s| s.same(sig))
    }

    /// Which known view the app shows now.
    fn at(&mut self) -> Option<(Observation, Option<usize>)> {
        let obs = self.observe()?;
        let (sig, _) = self.sig_of(&obs);
        let at = self.identify(&sig);
        Some((obs, at))
    }

    fn back(&mut self, kind: Back) -> bool {
        if !self.alive() {
            return false;
        }
        match self.d.back(kind) {
            Ok(()) => {
                self.stats.inputs += 1;
                self.d.settle();
                true
            }
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    fn press(&mut self, obs: &Observation, label: &str, role: &str, loc: &crate::uia::Locator) -> bool {
        let Some(item) = find_item(obs, label, role, loc).cloned() else { return false };
        // a name that changed under us may no longer be safe to press
        if skip_reason(&item).is_some() {
            return false;
        }
        match self.d.press(&obs.window, &item.locator, &item.name) {
            Ok(()) => {
                self.stats.inputs += 1;
                self.d.settle();
                true
            }
            Err(DriverError::Failed(_)) => false,
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    /// Back to the start view: Esc a few times, history back a few times, then the start view's
    /// own selected tab or navigation item.
    fn go_start(&mut self) -> bool {
        let home = self.sigs[0].texts.iter().next().cloned();
        for step in 0..7 {
            let Some((obs, at)) = self.at() else { return false };
            if at == Some(0) {
                return true;
            }
            let ok = match step {
                0..=2 => self.back(Back::Escape),
                3..=5 => self.back(Back::AltLeft),
                _ => {
                    // a persistent navigation pane: press the entry the start view had selected
                    let hit = home
                        .as_ref()
                        .and_then(|h| obs.items.iter().find(|i| normalize(&i.name) == *h && skip_reason(i).is_none()).cloned());
                    match hit {
                        Some(i) => {
                            let (label, role, loc) = (i.name.clone(), i.role.clone(), i.locator.clone());
                            self.press(&obs, &label, &role, &loc)
                        }
                        None => false,
                    }
                }
            };
            if !ok {
                return false;
            }
        }
        matches!(self.at(), Some((_, Some(0))))
    }

    fn replay(&mut self, path: &[Edge]) -> bool {
        for e in path {
            let Some((obs, _)) = self.at() else { return false };
            if !self.alive() || !self.press(&obs, &e.label, &e.role, &e.locator) {
                return false;
            }
            let to = self.views.iter().position(|v| v.id == e.to);
            match self.at() {
                Some((_, at)) if at.is_some() && at == to => {}
                _ => return false,
            }
        }
        true
    }

    /// Show view `target` again (from where the app is now, else from the start view).
    fn goto(&mut self, target: usize) -> bool {
        let Some((_, at)) = self.at() else { return false };
        if at == Some(target) {
            return true;
        }
        let tid = self.views[target].id.clone();
        if let Some(a) = at {
            let from = self.views[a].id.clone();
            let path: Option<Vec<Edge>> = shortest_path(&self.edges, &from, &tid).map(|p| p.into_iter().cloned().collect());
            if let Some(p) = path {
                if self.replay(&p) {
                    return true;
                }
            }
        }
        if !self.go_start() {
            return false;
        }
        let start = self.views[0].id.clone();
        let path: Option<Vec<Edge>> = shortest_path(&self.edges, &start, &tid).map(|p| p.into_iter().cloned().collect());
        match path {
            Some(p) => self.replay(&p),
            None => false,
        }
    }

    /// After leaving view `to` by a press: cheap ways back first, then a path from the start.
    fn ret(&mut self, to: usize) -> bool {
        for kind in [Back::Escape, Back::AltLeft] {
            if !self.back(kind) {
                return false;
            }
            if matches!(self.at(), Some((_, Some(a))) if a == to) {
                return true;
            }
        }
        self.goto(to)
    }

    fn add_view(&mut self, obs: &Observation, sig: Sig, ocr: Option<String>, name: &str) -> usize {
        let id = format!("v{}", self.views.len() + 1);
        let controls = controls_of(obs);
        let view = View {
            id,
            name: name.to_string(),
            title: sig.title.clone(),
            keys: sig.keys.iter().cloned().collect(),
            texts: sig.texts.iter().cloned().collect(),
            controls,
            ocr: ocr.map(|t| t.chars().take(300).collect()),
        };
        self.views.push(view);
        self.sigs.push(sig);
        self.views.len() - 1
    }

    fn add_edge(&mut self, from: usize, to: usize, label: &str, role: &str, locator: &crate::uia::Locator) {
        let (f, t) = (self.views[from].id.clone(), self.views[to].id.clone());
        if !self.edges.iter().any(|e| e.from == f && e.to == t && e.label == label) {
            self.edges.push(Edge { from: f, to: t, label: label.to_string(), role: role.to_string(), locator: locator.clone() });
        }
    }

    /// Press every candidate of view `v` once, and note when some were never reached.
    fn expand(&mut self, v: usize, queue: &mut VecDeque<usize>) {
        let todo: Vec<usize> = (0..self.views[v].controls.len()).filter(|&c| self.views[v].controls[c].skipped.is_none()).collect();
        let mut untried = todo.len();
        self.branch(v, &todo, &mut untried, queue);
        if untried > 0 && self.stop.is_none() {
            let name = self.views[v].name.clone();
            self.cut_off.get_or_insert(name);
        }
    }

    /// `untried` counts down as each control gets its turn; an early return leaves the rest in it.
    fn branch(&mut self, v: usize, todo: &[usize], untried: &mut usize, queue: &mut VecDeque<usize>) {
        if !self.goto(v) {
            return;
        }
        for &c in todo {
            if !self.alive() {
                return;
            }
            // be sure to stand on the view before every branch
            let Some((mut obs, at)) = self.at() else { return };
            if at != Some(v) {
                if !self.goto(v) {
                    return;
                }
                let Some((o, _)) = self.at() else { return };
                obs = o;
            }
            *untried -= 1;
            let (label, role, loc) = {
                let ctl = &self.views[v].controls[c];
                (ctl.label.clone(), ctl.role.clone(), ctl.locator.clone())
            };
            let Some(item) = find_item(&obs, &label, &role, &loc).cloned() else { continue };
            if skip_reason(&item).is_some() {
                continue;
            }
            self.stats.attempts += 1;
            if !self.press(&obs, &label, &role, &loc) {
                continue;
            }
            let after = self.d.observe();
            let obs2 = match after {
                Ok(o) => o,
                Err(DriverError::OutOfApp(_)) => {
                    self.views[v].controls[c].skipped = Some("opens another program (left alone)".into());
                    if self.observe().is_none() || !self.ret(v) {
                        return;
                    }
                    continue;
                }
                Err(e) => {
                    self.fail(e);
                    return;
                }
            };
            let (sig2, ocr2) = self.sig_of(&obs2);
            match self.identify(&sig2) {
                Some(i) if i == v => {}
                Some(i) => {
                    self.add_edge(v, i, &label, &role, &loc);
                    self.views[v].controls[c].leads_to = Some(self.views[i].id.clone());
                    if !self.ret(v) {
                        return;
                    }
                }
                None => {
                    if self.views.len() >= self.opts.max_steps {
                        self.stop.get_or_insert_with(|| "max steps".into());
                        return;
                    }
                    let n = self.add_view(&obs2, sig2, ocr2, &label);
                    queue.push_back(n);
                    self.add_edge(v, n, &label, &role, &loc);
                    self.views[v].controls[c].leads_to = Some(self.views[n].id.clone());
                    if !self.ret(v) {
                        return;
                    }
                }
            }
        }
    }
}

/// Explore the approved app from the view it is showing now.
pub fn explore(driver: &mut dyn Driver, opts: Options) -> Explored {
    let mut run = Run {
        d: driver,
        opts,
        views: Vec::new(),
        sigs: Vec::new(),
        edges: Vec::new(),
        stats: BuildStats::default(),
        stop: None,
        cut_off: None,
        cleanup: false,
    };
    let mut queue = VecDeque::new();
    let first = match run.d.observe() {
        Ok(o) => Some(o),
        Err(e) => {
            run.fail(e);
            None
        }
    };
    if let Some(obs) = first {
        let (sig, ocr) = run.sig_of(&obs);
        run.add_view(&obs, sig, ocr, "home");
        queue.push_back(0);
        while let Some(v) = queue.pop_front() {
            if !run.alive() {
                break;
            }
            run.expand(v, &mut queue);
            if run.stop.is_some() {
                break;
            }
        }
    }
    let user_stop = run.stop.as_deref().is_some_and(|s| s.starts_with("stopped"));
    // leave the app the way it was found, unless the user said stop
    let mut returned = false;
    if !run.views.is_empty() && !user_stop {
        let keep = run.stop.take();
        run.cleanup = true;
        returned = run.go_start();
        run.stop = keep.or(run.stop.take());
    }
    let mut stats = run.stats;
    stats.views = run.views.len();
    stats.edges = run.edges.len();
    stats.controls = run.views.iter().map(|v| v.controls.len()).sum();
    stats.skipped = run.views.iter().flat_map(|v| &v.controls).filter(|c| c.skipped.is_some()).count();
    stats.ms = run.d.elapsed_ms();
    let incomplete = run.cut_off.map(|view| format!("incomplete: could not return to {view}"));
    stats.stopped = run.stop.or(incomplete).unwrap_or_else(|| "complete".into());
    stats.returned_to_start = returned;
    Explored { start: "v1".into(), views: run.views, edges: run.edges, stats }
}
