//! App knowledge pack: pre-built profiles for apps, sites and Windows system
//! surfaces, so KRATOS acts through a known launch target, deep link or
//! keyboard shortcut instead of working an app out from the screen.
//!
//! The pack is data (`crates/kratos-actions/apppack/*.toml`) embedded in the
//! binary and parsed + validated once on first use. Each app has an id,
//! spoken aliases (English and Hinglish), how to launch it, how to recognise
//! its windows and a list of actions. An action is exactly one step:
//!
//! - `url` — a web deep link; `{name}` placeholders are required parameters,
//!   `{name?}` optional ones and `{name=default}` ones with a default;
//! - `uri` — a URI / shell target (`ms-settings:bluetooth`, `shell:Downloads`,
//!   `spotify:search:{q}`) handed to `ShellExecute`;
//! - `run` + `args` — a program with arguments (`%SystemRoot%\System32\control.exe /name …`);
//! - `keys` — one key chord (`"ctrl+shift+n"`) or a sequence of chords
//!   (`["ctrl+k", "ctrl+s"]`), sent only to the app's own window;
//! - `text` — text typed into the app's window (`"{expr}="` for Calculator).
//!
//! Every app that has a `home`, `launch` or `aumid` also gets an implicit
//! `open` action. `inherit = "chrome"` copies another app's actions (Brave,
//! Edge, Cursor). Routing (`router`) maps everyday sentences onto actions;
//! `exec` runs them through the capability engine (launch guard, confirmation
//! gate, foreground check); `skills` chains them into named macros.

#[cfg(test)]
mod engine_tests;
pub mod exec;
pub mod router;
pub mod skills;

use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

/// The pack files, embedded at compile time.
const FILES: &[(&str, &str)] = &[
    ("windows.toml", include_str!("../../apppack/windows.toml")),
    ("settings.toml", include_str!("../../apppack/settings.toml")),
    ("system_tools.toml", include_str!("../../apppack/system_tools.toml")),
    ("browsers.toml", include_str!("../../apppack/browsers.toml")),
    ("office.toml", include_str!("../../apppack/office.toml")),
    ("dev.toml", include_str!("../../apppack/dev.toml")),
    ("apps.toml", include_str!("../../apppack/apps.toml")),
    ("sites.toml", include_str!("../../apppack/sites.toml")),
];

/// Executables of the browsers a site's window can live in.
pub const BROWSER_EXES: &[&str] = &["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe"];

/// What kind of thing an app profile describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A website or web app, opened in the browser.
    Site,
    /// A classic desktop program.
    Desktop,
    /// A Microsoft Store (packaged) app.
    Store,
    /// A Windows shell surface or system tool.
    System,
    /// Windows Settings pages.
    Settings,
    /// Known folders.
    Folder,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Site => "site",
            Kind::Desktop => "desktop",
            Kind::Store => "store",
            Kind::System => "system",
            Kind::Settings => "settings",
            Kind::Folder => "folder",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawKeys {
    One(String),
    Seq(Vec<String>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAction {
    id: String,
    label: String,
    #[serde(default)]
    say: Vec<String>,
    url: Option<String>,
    uri: Option<String>,
    run: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    keys: Option<RawKeys>,
    text: Option<String>,
    confirm: Option<String>,
    group: Option<String>,
    note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    id: String,
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    kind: Kind,
    #[serde(default)]
    launch: Vec<String>,
    #[serde(default)]
    launch_args: Vec<String>,
    aumid: Option<String>,
    home: Option<String>,
    #[serde(default)]
    exe: Vec<String>,
    #[serde(default)]
    title: Vec<String>,
    #[serde(default)]
    global: bool,
    inherit: Option<String>,
    #[serde(default)]
    actions: Vec<RawAction>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    app: Vec<RawApp>,
}

/// The single step an action performs.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Open the app: try each launch target in order.
    Launch { targets: Vec<String>, args: Vec<String> },
    /// Open a web URL template in the browser.
    Url(String),
    /// Hand a URI / shell target template to the shell.
    Uri(String),
    /// Run a program with arguments.
    Run { program: String, args: Vec<String> },
    /// Key chords (each a list of canonical key names), sent in order.
    Keys(Vec<Vec<String>>),
    /// Text template typed into the app window.
    Text(String),
}

impl Step {
    pub fn kind(&self) -> &'static str {
        match self {
            Step::Launch { .. } => "launch",
            Step::Url(_) => "url",
            Step::Uri(_) => "uri",
            Step::Run { .. } => "run",
            Step::Keys(_) => "keys",
            Step::Text(_) => "text",
        }
    }

    /// Steps that send input to a window (they need the right foreground).
    pub fn is_input(&self) -> bool {
        matches!(self, Step::Keys(_) | Step::Text(_))
    }

    /// Placeholder names of a templated step.
    pub fn params(&self) -> Vec<Placeholder> {
        match self {
            Step::Url(t) | Step::Uri(t) | Step::Text(t) => placeholders(t).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Short human description of the step ("ctrl+shift+n", the URL...).
    pub fn describe(&self) -> String {
        match self {
            Step::Launch { targets, .. } => format!("launch {}", targets.first().map(String::as_str).unwrap_or("")),
            Step::Url(t) | Step::Uri(t) => t.clone(),
            Step::Run { program, args } => format!("{program} {}", args.join(" ")).trim().to_string(),
            Step::Keys(seq) => seq.iter().map(|c| c.join("+")).collect::<Vec<_>>().join(", "),
            Step::Text(t) => format!("type \"{t}\""),
        }
    }
}

/// One pre-built action.
#[derive(Debug, Clone)]
pub struct AppAction {
    pub id: String,
    pub label: String,
    /// Extra spoken phrases (lower-case) beyond the label.
    pub say: Vec<String>,
    pub step: Step,
    /// Why this action needs a local confirmation (deleting, sending...).
    pub confirm: Option<String>,
    pub group: Option<String>,
    pub note: Option<String>,
    /// Copied from the app named by `inherit`.
    pub inherited: bool,
}

/// One app, site or system surface.
#[derive(Debug, Clone)]
pub struct AppProfile {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub kind: Kind,
    pub launch: Vec<String>,
    pub launch_args: Vec<String>,
    pub aumid: Option<String>,
    pub home: Option<String>,
    /// Process images whose windows belong to this app.
    pub exe: Vec<String>,
    /// Window-title markers (any one must appear in the title).
    pub title: Vec<String>,
    /// Shortcuts go to whatever window is in front (Windows shell chords).
    pub global: bool,
    pub actions: Vec<AppAction>,
}

impl AppProfile {
    pub fn action(&self, id: &str) -> Option<&AppAction> {
        let wanted = norm_id(id);
        self.actions.iter().find(|a| a.id == wanted)
    }

    /// An action by id, label or spoken phrase.
    pub fn find_action(&self, name: &str) -> Option<&AppAction> {
        if let Some(a) = self.action(name) {
            return Some(a);
        }
        let n = norm_phrase(name);
        self.actions.iter().find(|a| norm_phrase(&a.label) == n || a.say.contains(&n))
    }

    /// True when shortcuts of this app can be aimed at one of its windows.
    pub fn has_window_matcher(&self) -> bool {
        !self.exe.is_empty() || !self.title.is_empty()
    }
}

/// The parsed, validated pack.
#[derive(Debug)]
pub struct Pack {
    pub apps: Vec<AppProfile>,
    by_name: HashMap<String, usize>,
}

/// Counts reported by `kratos capabilities` and `kratos bench`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct PackStats {
    pub apps: usize,
    pub actions: usize,
    pub sites: usize,
    pub settings_pages: usize,
    pub shortcuts: usize,
    pub deep_links: usize,
    pub files: usize,
}

impl Pack {
    /// An app by id, alias or display name (case and filler words ignored).
    pub fn app(&self, name: &str) -> Option<&AppProfile> {
        let n = norm_phrase(name);
        let full = n.trim_start_matches("the ").trim();
        // "phone app" is a name of its own; "spotify app" is Spotify
        let short = full.trim_end_matches(" app").trim_end_matches(" website").trim_end_matches(" site").trim();
        [full, short].iter().find_map(|n| self.by_name.get(*n).or_else(|| self.by_name.get(&norm_id(n)))).map(|&i| &self.apps[i])
    }

    /// Apps that define an action with this id.
    pub fn apps_with(&self, action: &str) -> Vec<&AppProfile> {
        let id = norm_id(action);
        self.apps.iter().filter(|a| a.actions.iter().any(|x| x.id == id)).collect()
    }

    pub fn stats(&self) -> PackStats {
        let all = || self.apps.iter().flat_map(|a| a.actions.iter());
        PackStats {
            apps: self.apps.len(),
            actions: all().count(),
            sites: self.apps.iter().filter(|a| a.kind == Kind::Site).count(),
            settings_pages: self.apps.iter().filter(|a| a.kind == Kind::Settings).map(|a| a.actions.len()).sum(),
            shortcuts: all().filter(|x| matches!(x.step, Step::Keys(_))).count(),
            deep_links: all().filter(|x| matches!(x.step, Step::Url(_) | Step::Uri(_))).count(),
            files: FILES.len(),
        }
    }
}

/// The embedded pack, parsed once. Invalid pack data is a build defect
/// caught by the unit tests; at runtime a broken action is skipped (and
/// logged) rather than taking the assistant down.
pub fn pack() -> &'static Pack {
    static PACK: OnceLock<Pack> = OnceLock::new();
    PACK.get_or_init(|| {
        let (pack, errors) = build(FILES);
        for e in &errors {
            tracing::error!("app pack: {e}");
        }
        pack
    })
}

/// One-line summary for `kratos capabilities` and logs.
pub fn summary() -> String {
    let s = pack().stats();
    format!(
        "App pack: {} apps/sites/system surfaces, {} pre-built actions ({} shortcuts, {} deep links, {} Settings pages), {} built-in skills",
        s.apps,
        s.actions,
        s.shortcuts,
        s.deep_links,
        s.settings_pages,
        skills::builtin().len()
    )
}

/// Lower-case, collapse spaces, `&` → `and`, drop punctuation at the ends.
pub fn norm_phrase(s: &str) -> String {
    let lower = s.trim().to_lowercase().replace('&', " and ").replace(['’', '‘'], "'");
    lower.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(|c: char| matches!(c, '.' | '!' | '?' | ',')).to_string()
}

/// Action / app ids: lower-case words joined by `_`.
pub fn norm_id(s: &str) -> String {
    s.trim().to_lowercase().replace(['-', ' ', '.'], "_")
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

// ---------------------------------------------------------------------------
// Key chords
// ---------------------------------------------------------------------------

const MODIFIERS: &[&str] = &["ctrl", "shift", "alt", "win"];

const NAMED_KEYS: &[&str] = &[
    "enter",
    "tab",
    "esc",
    "space",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "left",
    "right",
    "up",
    "down",
    "printscreen",
    "pause",
    "apps",
    "minus",
    "plus",
    "equals",
    "comma",
    "period",
    "slash",
    "backslash",
    "backtick",
    "semicolon",
    "quote",
    "leftbracket",
    "rightbracket",
];

fn valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return c.is_ascii_lowercase() || c.is_ascii_digit();
    }
    if NAMED_KEYS.contains(&k) {
        return true;
    }
    k.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n))
}

/// Parse one chord such as `ctrl+shift+n` into canonical key names. The
/// modifiers come first, each at most once, followed by at most one key; a
/// lone modifier (`win`) is a chord of its own.
pub fn parse_chord(chord: &str) -> Result<Vec<String>, String> {
    let tokens: Vec<String> = chord.split('+').map(|t| t.trim().to_lowercase()).collect();
    if tokens.iter().any(String::is_empty) {
        return Err(format!("chord `{chord}` has an empty key"));
    }
    let mut seen = HashSet::new();
    let mut key: Option<&str> = None;
    for t in &tokens {
        if MODIFIERS.contains(&t.as_str()) {
            if key.is_some() {
                return Err(format!("chord `{chord}`: modifier `{t}` comes after the key"));
            }
            if !seen.insert(t.as_str()) {
                return Err(format!("chord `{chord}` repeats `{t}`"));
            }
        } else if valid_key(t) {
            if key.replace(t).is_some() {
                return Err(format!("chord `{chord}` has more than one non-modifier key"));
            }
        } else {
            return Err(format!("chord `{chord}`: unknown key `{t}`"));
        }
    }
    if key.is_none() && tokens.len() > 1 {
        return Err(format!("chord `{chord}` has modifiers but no key"));
    }
    Ok(tokens)
}

// ---------------------------------------------------------------------------
// Templates
// ---------------------------------------------------------------------------

/// A `{name}`, `{name?}` or `{name=default}` placeholder.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Placeholder {
    pub name: String,
    pub required: bool,
    pub default: Option<String>,
}

/// Placeholders of a template, in order (duplicates once).
pub fn placeholders(template: &str) -> Result<Vec<Placeholder>, String> {
    let mut out: Vec<Placeholder> = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find(['{', '}']) {
        if rest.as_bytes()[open] == b'}' {
            return Err(format!("template `{template}` has an unmatched `}}`"));
        }
        let after = &rest[open + 1..];
        let close = after.find('}').ok_or_else(|| format!("template `{template}` has an unclosed `{{`"))?;
        let inner = &after[..close];
        if inner.contains('{') {
            return Err(format!("template `{template}` nests braces"));
        }
        let (name, required, default) = if let Some(n) = inner.strip_suffix('?') {
            (n, false, None)
        } else if let Some((n, d)) = inner.split_once('=') {
            (n, false, Some(d.to_string()))
        } else {
            (inner, true, None)
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
            return Err(format!("template `{template}` has a bad placeholder `{{{inner}}}`"));
        }
        if !out.iter().any(|p| p.name == name) {
            out.push(Placeholder { name: name.to_string(), required, default });
        }
        rest = &after[close + 1..];
    }
    Ok(out)
}

/// Percent-encode a parameter value (RFC 3986 unreserved characters stay).
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Fill a template. URL / URI values are percent-encoded; typed text is
/// inserted as is. A missing required parameter is an error naming it.
pub fn fill(template: &str, params: &BTreeMap<String, String>, encode_values: bool) -> Result<String, String> {
    let holders = placeholders(template)?;
    let missing: Vec<&str> =
        holders.iter().filter(|p| p.required && params.get(&p.name).is_none_or(|v| v.trim().is_empty())).map(|p| p.name.as_str()).collect();
    if !missing.is_empty() {
        return Err(format!("missing parameter(s): {}", missing.join(", ")));
    }
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after.find('}').unwrap_or(after.len());
        let inner = &after[..close];
        let name = inner.trim_end_matches('?').split('=').next().unwrap_or("");
        let value = params
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
            .map(str::to_string)
            .or_else(|| inner.split_once('=').map(|(_, d)| d.to_string()))
            .unwrap_or_default();
        out.push_str(&if encode_values { encode(&value) } else { value });
        rest = after.get(close + 1..).unwrap_or("");
    }
    out.push_str(rest);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Building + validation
// ---------------------------------------------------------------------------

fn valid_scheme_target(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    if lower.starts_with("shell:") {
        return uri.len() > 6;
    }
    if let Some(rest) = uri.strip_prefix('%') {
        return rest.len() > 1 && rest.contains('%');
    }
    match uri.split_once(':') {
        Some((scheme, _)) => {
            scheme.len() >= 2
                && scheme.as_bytes()[0].is_ascii_alphabetic()
                && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        }
        None => false,
    }
}

/// A well-formed `ms-settings:` URI (page names are lower-case words and dashes).
pub fn valid_ms_settings(uri: &str) -> bool {
    uri.strip_prefix("ms-settings:").is_some_and(|page| page.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

fn sample_params(template: &str) -> BTreeMap<String, String> {
    placeholders(template).unwrap_or_default().into_iter().map(|p| (p.name, "kratos test".to_string())).collect()
}

/// `None` when anything about the action is wrong: half an action (a key
/// sequence without its unknown chord) must never run.
fn convert_action(app: &RawApp, a: &RawAction, errors: &mut Vec<String>) -> Option<AppAction> {
    let at = format!("{}.{}", app.id, a.id);
    let known = errors.len();
    if !valid_id(&a.id) {
        errors.push(format!("{at}: action id must be lower_snake_case"));
    }
    if a.label.trim().is_empty() {
        errors.push(format!("{at}: empty label"));
    }
    let kinds = [a.url.is_some(), a.uri.is_some(), a.run.is_some(), a.keys.is_some(), a.text.is_some()].iter().filter(|x| **x).count();
    if kinds != 1 {
        errors.push(format!("{at}: needs exactly one of url, uri, run, keys, text (has {kinds})"));
        return None;
    }
    if !a.args.is_empty() && a.run.is_none() {
        errors.push(format!("{at}: `args` only go with `run`"));
    }
    for s in &a.say {
        if s.trim().is_empty() || *s != norm_phrase(s) {
            errors.push(format!("{at}: spoken phrase `{s}` must be lower-case and trimmed"));
        }
    }
    if a.confirm.as_deref().is_some_and(|c| c.trim().is_empty()) {
        errors.push(format!("{at}: empty confirmation reason"));
    }
    let step = if let Some(url) = &a.url {
        if let Err(e) = placeholders(url) {
            errors.push(format!("{at}: {e}"));
        }
        let filled = fill(url, &sample_params(url), true).unwrap_or_default();
        match url::Url::parse(&filled) {
            Ok(u) if u.scheme() == "https" || u.scheme() == "http" => {}
            _ => errors.push(format!("{at}: `{url}` is not an http(s) URL template")),
        }
        Step::Url(url.clone())
    } else if let Some(uri) = &a.uri {
        if let Err(e) = placeholders(uri) {
            errors.push(format!("{at}: {e}"));
        }
        if !valid_scheme_target(uri) {
            errors.push(format!("{at}: `{uri}` is not a URI, shell: target or %VAR% folder"));
        }
        if uri.starts_with("ms-settings:") && !valid_ms_settings(uri) {
            errors.push(format!("{at}: malformed ms-settings URI `{uri}`"));
        }
        Step::Uri(uri.clone())
    } else if let Some(run) = &a.run {
        if run.trim().is_empty() {
            errors.push(format!("{at}: empty program"));
        }
        // the full path of a Windows program: a bare `control.exe` counts as an unknown one
        Step::Run { program: crate::host::expand_env(run), args: a.args.clone() }
    } else if let Some(keys) = &a.keys {
        let seq: Vec<String> = match keys {
            RawKeys::One(k) => vec![k.clone()],
            RawKeys::Seq(v) => v.clone(),
        };
        if seq.is_empty() || seq.len() > 4 {
            errors.push(format!("{at}: a key sequence has 1-4 chords"));
        }
        let mut chords = Vec::new();
        for c in &seq {
            match parse_chord(c) {
                Ok(t) => chords.push(t),
                Err(e) => errors.push(format!("{at}: {e}")),
            }
        }
        if !app.global && app.exe.is_empty() && app.title.is_empty() {
            errors.push(format!("{at}: shortcuts need a window matcher (`exe` or `title`) or `global = true`"));
        }
        if app.kind == Kind::Site && app.title.is_empty() {
            errors.push(format!("{at}: site shortcuts need `title` markers to find the site's browser tab"));
        }
        Step::Keys(chords)
    } else {
        let text = a.text.clone().unwrap_or_default();
        if let Err(e) = placeholders(&text) {
            errors.push(format!("{at}: {e}"));
        }
        if !app.has_matcher_raw() {
            errors.push(format!("{at}: typed text needs a window matcher"));
        }
        Step::Text(text)
    };
    if errors.len() > known {
        return None;
    }
    Some(AppAction {
        id: a.id.clone(),
        label: a.label.trim().to_string(),
        say: a.say.clone(),
        step,
        confirm: a.confirm.clone(),
        group: a.group.clone(),
        note: a.note.clone(),
        inherited: false,
    })
}

impl RawApp {
    fn has_matcher_raw(&self) -> bool {
        !self.exe.is_empty() || !self.title.is_empty()
    }
}

/// Parse and validate pack files. Returns the pack (without actions that have
/// a problem) and every problem found; the tests require the embedded pack to
/// have none.
pub fn build(files: &[(&str, &str)]) -> (Pack, Vec<String>) {
    let mut errors = Vec::new();
    let mut raws: Vec<RawApp> = Vec::new();
    for (name, text) in files {
        match toml::from_str::<RawFile>(text) {
            Ok(f) => raws.extend(f.app),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    let mut apps: Vec<AppProfile> = Vec::with_capacity(raws.len());
    let mut ids = HashSet::new();
    for r in &raws {
        if !valid_id(&r.id) {
            errors.push(format!("app id `{}` must be lower_snake_case", r.id));
        }
        if !ids.insert(r.id.clone()) {
            errors.push(format!("duplicate app id `{}`", r.id));
            continue;
        }
        if r.name.trim().is_empty() {
            errors.push(format!("{}: empty name", r.id));
        }
        if r.kind == Kind::Site && r.home.is_none() {
            errors.push(format!("{}: a site needs `home`", r.id));
        }
        if let Some(home) = &r.home {
            if !url::Url::parse(home).is_ok_and(|u| u.scheme() == "https" || u.scheme() == "http") {
                errors.push(format!("{}: home `{home}` is not an http(s) URL", r.id));
            }
        }
        if let Some(aumid) = &r.aumid {
            let ok = aumid.split_once('!').is_some_and(|(family, app)| family.contains('_') && !app.is_empty() && !aumid.contains(' '));
            if !ok {
                errors.push(format!("{}: AUMID `{aumid}` must look like Family_publisherid!AppId", r.id));
            }
        }
        if !r.launch_args.is_empty() && r.launch.is_empty() {
            errors.push(format!("{}: `launch_args` without `launch`", r.id));
        }
        let mut seen = HashSet::new();
        let mut actions = Vec::new();
        for a in &r.actions {
            if !seen.insert(a.id.clone()) {
                errors.push(format!("{}.{}: duplicate action id", r.id, a.id));
                continue;
            }
            if a.id == "open" {
                errors.push(format!("{}.open: `open` is implicit; use home/launch/aumid", r.id));
                continue;
            }
            if let Some(action) = convert_action(r, a, &mut errors) {
                actions.push(action);
            }
        }
        let mut targets = r.launch.clone();
        if let Some(aumid) = &r.aumid {
            let shell = format!("shell:AppsFolder\\{aumid}");
            if !targets.iter().any(|t| t.eq_ignore_ascii_case(&shell)) {
                targets.push(shell);
            }
        }
        let open = if let Some(home) = &r.home {
            Some(Step::Url(home.clone()))
        } else if !targets.is_empty() {
            Some(Step::Launch { targets, args: r.launch_args.clone() })
        } else {
            None
        };
        if let Some(step) = open {
            actions.insert(
                0,
                AppAction {
                    id: "open".into(),
                    label: format!("Open {}", r.name),
                    say: Vec::new(),
                    step,
                    confirm: None,
                    group: None,
                    note: None,
                    inherited: false,
                },
            );
        }
        apps.push(AppProfile {
            id: r.id.clone(),
            name: r.name.trim().to_string(),
            aliases: r.aliases.iter().map(|a| norm_phrase(a)).collect(),
            kind: r.kind,
            launch: r.launch.clone(),
            launch_args: r.launch_args.clone(),
            aumid: r.aumid.clone(),
            home: r.home.clone(),
            exe: r.exe.clone(),
            title: r.title.clone(),
            global: r.global,
            actions,
        });
    }
    // inheritance (one level)
    for r in &raws {
        let Some(parent_id) = &r.inherit else { continue };
        let Some(parent) = apps.iter().find(|a| a.id == *parent_id).cloned() else {
            errors.push(format!("{}: inherits unknown app `{parent_id}`", r.id));
            continue;
        };
        if raws.iter().any(|p| p.id == *parent_id && p.inherit.is_some()) {
            errors.push(format!("{}: inherits `{parent_id}`, which inherits itself; one level only", r.id));
            continue;
        }
        let Some(child) = apps.iter_mut().find(|a| a.id == r.id) else { continue };
        if !child.has_window_matcher() {
            errors.push(format!("{}: inherited shortcuts need `exe` or `title`", r.id));
        }
        for a in parent.actions.into_iter().filter(|a| a.id != "open") {
            if child.actions.iter().all(|c| c.id != a.id) {
                child.actions.push(AppAction { inherited: true, ..a });
            }
        }
    }
    // names → app index; aliases must be unique across apps
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, app) in apps.iter().enumerate() {
        for alias in &app.aliases {
            if alias.is_empty() {
                errors.push(format!("{}: empty alias", app.id));
                continue;
            }
            if let Some(&other) = by_name.get(alias) {
                if other != i {
                    errors.push(format!("alias `{alias}` names both `{}` and `{}`", apps[other].id, app.id));
                }
                continue;
            }
            by_name.insert(alias.clone(), i);
        }
    }
    for (i, app) in apps.iter().enumerate() {
        by_name.entry(app.id.clone()).or_insert(i);
        by_name.entry(norm_phrase(&app.name)).or_insert(i);
    }
    (Pack { apps, by_name }, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_pack_file_parses_and_validates_cleanly() {
        let (pack, errors) = build(FILES);
        assert!(errors.is_empty(), "app pack problems:\n{}", errors.join("\n"));
        let s = pack.stats();
        assert!(s.apps >= 150, "{s:?}");
        assert!(s.actions >= 1500, "{s:?}");
        assert!(s.settings_pages >= 200, "{s:?}");
    }

    #[test]
    fn every_ms_settings_uri_is_well_formed_and_unique() {
        let p = pack();
        let settings = p.app("settings").expect("settings app");
        let mut seen = HashSet::new();
        for a in settings.actions.iter().filter(|a| a.id != "open") {
            let uri = match &a.step {
                Step::Uri(u) => u.clone(),
                other => panic!("settings.{} is {other:?}", a.id),
            };
            assert!(valid_ms_settings(&uri), "{uri}");
            assert!(seen.insert(uri.clone()), "duplicate {uri}");
        }
        assert!(seen.contains("ms-settings:bluetooth") && seen.contains("ms-settings:windowsupdate-history"));
    }

    #[test]
    fn chords_parse_strictly() {
        assert_eq!(parse_chord("Ctrl+Shift+N").unwrap(), ["ctrl", "shift", "n"]);
        assert_eq!(parse_chord("win").unwrap(), ["win"]);
        assert_eq!(parse_chord("f11").unwrap(), ["f11"]);
        assert_eq!(parse_chord("ctrl+backtick").unwrap(), ["ctrl", "backtick"]);
        for bad in ["ctrl+", "ctrl+shift", "n+ctrl", "ctrl+ctrl+a", "ctrl+a+b", "ctrl+f25", "ctrl+banana", ""] {
            assert!(parse_chord(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn templates_fill_encode_and_report_missing_parameters() {
        let mut p = BTreeMap::new();
        p.insert("q".to_string(), "wireless earbuds & case".to_string());
        assert_eq!(fill("https://www.amazon.in/s?k={q}", &p, true).unwrap(), "https://www.amazon.in/s?k=wireless%20earbuds%20%26%20case");
        assert_eq!(fill("{q}=", &p, false).unwrap(), "wireless earbuds & case=");
        let err = fill("https://x/{owner}/{repo}", &p, true).unwrap_err();
        assert!(err.contains("owner") && err.contains("repo"), "{err}");
        assert_eq!(
            fill("https://m/?d={to}&m={mode=driving}&o={from?}", &[("to".to_string(), "Pune".to_string())].into(), true).unwrap(),
            "https://m/?d=Pune&m=driving&o="
        );
        assert!(placeholders("https://x/{Bad}").is_err());
        assert!(placeholders("https://x/{a").is_err());
        assert!(placeholders("https://x/a}").is_err());
    }

    #[test]
    fn broken_pack_data_is_reported() {
        let bad = r#"
[[app]]
id = "demo"
name = "Demo"
aliases = ["demo"]
kind = "desktop"
actions = [
  { id = "a", label = "A", keys = ["ctrl+k", "ctrl+banana"] },
  { id = "a", label = "dup", keys = "ctrl+a" },
  { id = "b", label = "B", url = "ftp://nope/{q}" },
  { id = "c", label = "C", uri = "ms-settings:Bad Page" },
  { id = "d", label = "D" },
]

[[app]]
id = "demo2"
name = "Demo 2"
aliases = ["demo"]
kind = "site"
"#;
        let (pack, errors) = build(&[("bad.toml", bad)]);
        assert!(pack.apps[0].actions.is_empty(), "a broken action never runs, not even half of it");
        let all = errors.join("\n");
        for needle in [
            "unknown key `banana`",
            "duplicate action id",
            "not an http(s) URL",
            "malformed ms-settings",
            "exactly one of",
            "needs `home`",
            "alias `demo`",
            "window matcher",
        ] {
            assert!(all.contains(needle), "missing `{needle}` in:\n{all}");
        }
    }

    #[test]
    fn every_alias_finds_its_own_app() {
        let p = pack();
        for app in &p.apps {
            for alias in &app.aliases {
                assert_eq!(p.app(alias).map(|a| a.id.as_str()), Some(app.id.as_str()), "alias `{alias}`");
            }
        }
        assert_eq!(p.app("spotify app").unwrap().id, "spotify");
    }

    #[test]
    fn a_word_that_asks_for_one_state_is_never_a_toggle() {
        for app in ["zoom", "discord", "teams"] {
            let mute = pack().app(app).unwrap().action("toggle_mute").unwrap();
            assert!(mute.say.iter().all(|s| s.starts_with("toggle ")), "{app}: {:?}", mute.say);
        }
    }

    #[test]
    fn windows_tools_are_named_by_their_full_path() {
        for app in &pack().apps {
            for act in &app.actions {
                let targets = match &act.step {
                    Step::Launch { targets, .. } => targets.clone(),
                    Step::Run { program, .. } => vec![program.clone()],
                    _ => continue,
                };
                for t in targets {
                    let bare = [".msc", ".exe", ".cpl"].iter().any(|e| t.ends_with(e)) && !t.contains('\\');
                    assert!(!bare, "{}.{}: `{t}` would ask as an unknown program", app.id, act.id);
                }
            }
        }
    }

    #[test]
    fn lookups_by_alias_id_and_inheritance() {
        let p = pack();
        assert_eq!(p.app("YouTube").unwrap().id, "youtube");
        assert_eq!(p.app("insta").unwrap().id, "instagram");
        assert_eq!(p.app("the vs code app").unwrap().id, "vscode");
        let brave = p.app("brave").unwrap();
        assert!(brave.action("next_tab").is_some_and(|a| a.inherited), "brave inherits chrome shortcuts");
        assert_eq!(
            p.app("firefox").unwrap().action("incognito").unwrap().step,
            Step::Keys(vec![vec!["ctrl".into(), "shift".into(), "p".into()]])
        );
        assert!(p.app("calculator").unwrap().action("open").is_some());
        assert!(p.apps_with("incognito").len() >= 4);
        assert!(p.app("whatsapp").is_none(), "WhatsApp is intentionally not in the pack");
    }
}
