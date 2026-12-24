//! Skills: named multi-step routines built from pack actions.
//!
//! A skill is a small TOML file (`%APPDATA%\Kratos\skills\<name>.toml`, or
//! one of the built-ins embedded from `apppack/skills/`):
//!
//! ```toml
//! name = "work mode"
//! aliases = ["kaam mode"]
//! description = "VS Code, GitHub and Spotify web"
//! confirm = false          # true: one local confirmation before it runs
//!
//! [[step]]                 # a pack action
//! app = "vscode"
//! action = "open"
//!
//! [[step]]                 # wait until the app has a window (no fixed sleeps)
//! wait_window = "vscode"
//! timeout_ms = 10000
//!
//! [[step]]                 # type into an app's window (focus is verified)
//! app = "notepad"
//! text = "hello"
//!
//! [[step]]                 # any capability
//! cap = "media_controller"
//! args = { op = "stop" }
//!
//! [[step]]
//! wait_ms = 300            # a short pause (at most 5 s)
//! ```
//!
//! Every step runs through the capability engine, so launch limits, the
//! hard stop, soft stops and confirmation gates hold inside skills too. A
//! step that needs a confirmation pauses the skill with one HUD card and the
//! skill resumes at that step once confirmed (and only if it is unchanged).

use super::{fill, pack, router, Step};
use crate::engine::{is_probe_pending, outcome, probe, Args, CapabilityEngine};
use kratos_core::{CapabilityOutcome, KratosError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

const BUILTIN: &[(&str, &str)] = &[
    ("work_mode.toml", include_str!("../../apppack/skills/work_mode.toml")),
    ("study_mode.toml", include_str!("../../apppack/skills/study_mode.toml")),
    ("shutdown_routine.toml", include_str!("../../apppack/skills/shutdown_routine.toml")),
];

/// Longest pause a `wait_ms` step may ask for.
pub const MAX_WAIT_MS: u64 = 5_000;
/// Longest `wait_window` timeout.
pub const MAX_WINDOW_WAIT_MS: u64 = 15_000;
/// Steps in one skill.
pub const MAX_STEPS: usize = 24;
/// One argument on a confirmation card: longer ones keep their head and tail.
const CARD_ARG: usize = 90;
/// What a confirmation card can show without cutting anything out of the middle.
pub(crate) const CARD_LIMIT: usize = 600;

/// One step of a skill. Exactly one kind: a pack action (`app` + `action`),
/// `wait_window`, `wait_ms`, `text` (with `app`) or `cap`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
}

/// What a step does, once validated.
#[derive(Debug, Clone, PartialEq)]
pub enum StepKind<'a> {
    Action { app: Option<&'a str>, action: &'a str },
    WaitWindow { app: &'a str, timeout: Duration },
    Wait(Duration),
    Text { app: &'a str, text: &'a str },
    Cap { id: &'a str },
}

impl SkillStep {
    pub fn kind(&self) -> std::result::Result<StepKind<'_>, String> {
        let kinds = [
            self.action.is_some() || (self.app.is_some() && self.text.is_none() && self.wait_window.is_none()),
            self.wait_window.is_some(),
            self.wait_ms.is_some(),
            self.text.is_some(),
            self.cap.is_some(),
        ];
        match kinds.iter().filter(|k| **k).count() {
            1 => {}
            0 => return Err("a step needs one of: app/action, wait_window, wait_ms, text, cap".into()),
            _ => return Err("a step does exactly one thing (app/action, wait_window, wait_ms, text or cap)".into()),
        }
        if self.args.is_some() && self.cap.is_none() {
            return Err("`args` only go with `cap`".into());
        }
        if !self.params.is_empty() && self.action.is_none() && self.app.is_none() {
            return Err("`params` only go with an app action".into());
        }
        if self.timeout_ms.is_some() && self.wait_window.is_none() {
            return Err("`timeout_ms` only goes with `wait_window`".into());
        }
        if let Some(app) = &self.wait_window {
            let ms = self.timeout_ms.unwrap_or(8_000);
            if ms == 0 || ms > MAX_WINDOW_WAIT_MS {
                return Err(format!("`timeout_ms` must be 1-{MAX_WINDOW_WAIT_MS}"));
            }
            return Ok(StepKind::WaitWindow { app, timeout: Duration::from_millis(ms) });
        }
        if let Some(ms) = self.wait_ms {
            if ms == 0 || ms > MAX_WAIT_MS {
                return Err(format!("`wait_ms` must be 1-{MAX_WAIT_MS}"));
            }
            return Ok(StepKind::Wait(Duration::from_millis(ms)));
        }
        if let Some(text) = &self.text {
            let app = self.app.as_deref().ok_or("a `text` step names the `app` to type into")?;
            if text.is_empty() || text.chars().count() > 2_000 {
                return Err("`text` must be 1-2000 characters".into());
            }
            return Ok(StepKind::Text { app, text });
        }
        if let Some(id) = &self.cap {
            if crate::registry::find(id).is_none() || id == "macro_protocol" {
                return Err(format!("unknown or recursive capability `{id}`"));
            }
            return Ok(StepKind::Cap { id });
        }
        Ok(StepKind::Action { app: self.app.as_deref(), action: self.action.as_deref().unwrap_or("open") })
    }

    /// One-line description for confirmation cards and listings.
    pub fn describe(&self) -> String {
        match self.kind() {
            Ok(StepKind::Action { app, action }) => {
                let p = pack();
                let label = app
                    .and_then(|a| p.app(a))
                    .and_then(|a| a.find_action(action).map(|x| (a, x)))
                    .map(|(a, x)| if x.id == "open" { x.label.clone() } else { format!("{}: {}", a.name, x.label) })
                    .unwrap_or_else(|| format!("{} {action}", app.unwrap_or("front app")));
                if self.params.is_empty() {
                    label
                } else {
                    let ps: Vec<String> = self.params.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    format!("{label} ({})", ps.join(", "))
                }
            }
            Ok(StepKind::WaitWindow { app, timeout }) => format!("wait for {app} (up to {} s)", timeout.as_secs_f32()),
            Ok(StepKind::Wait(d)) => format!("wait {} ms", d.as_millis()),
            Ok(StepKind::Text { app, text }) => format!("type \"{}\" into {app}", crate::host::truncate(text, 40)),
            Ok(StepKind::Cap { id }) => {
                // every argument is on the card: a blind hold must not be possible
                let args = self.args.as_ref().and_then(Value::as_object);
                let op = args.and_then(|a| a.get("op")).and_then(Value::as_str).unwrap_or("");
                let shown: Vec<String> = args
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| k.as_str() != "op")
                    .map(|(k, v)| {
                        let v = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
                        let line = kratos_core::safety::redact_secrets(&format!("{k}={v}"));
                        kratos_core::safety::display_for_confirmation(&line, CARD_ARG)
                    })
                    .collect();
                let head = format!("{id} {op}").trim().to_string();
                if shown.is_empty() {
                    head
                } else {
                    format!("{head} ({})", shown.join(", "))
                }
            }
            Err(e) => format!("invalid step: {e}"),
        }
    }
}

/// A named routine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirm: bool,
    #[serde(rename = "step", default)]
    pub steps: Vec<SkillStep>,
    #[serde(skip)]
    pub builtin: bool,
}

impl Skill {
    /// Check the skill against the pack and the registry.
    pub fn validate(&self) -> std::result::Result<(), Vec<String>> {
        let mut errors = Vec::new();
        let name = normalize_name(&self.name);
        if name.is_empty() || name.chars().count() > 48 {
            errors.push("a skill name is 1-48 characters".to_string());
        }
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            errors.push(format!("a skill has 1-{MAX_STEPS} steps"));
        }
        let p = pack();
        for (i, s) in self.steps.iter().enumerate() {
            let at = format!("step {}", i + 1);
            match s.kind() {
                Err(e) => errors.push(format!("{at}: {e}")),
                Ok(StepKind::Action { app, action }) => match app {
                    Some(app) => match p.app(app) {
                        None => errors.push(format!("{at}: no app `{app}` in the pack")),
                        Some(profile) => match profile.find_action(action) {
                            None => errors.push(format!("{at}: {} has no action `{action}`", profile.name)),
                            Some(a) => {
                                let template = match &a.step {
                                    Step::Url(t) | Step::Uri(t) | Step::Text(t) => Some(t),
                                    _ => None,
                                };
                                if let Some(t) = template {
                                    if let Err(e) = fill(t, &s.params, false) {
                                        errors.push(format!("{at}: {e}"));
                                    }
                                }
                            }
                        },
                    },
                    None => {
                        if p.apps_with(action).is_empty() {
                            errors.push(format!("{at}: no app has an action `{action}`"));
                        }
                    }
                },
                Ok(StepKind::WaitWindow { app, .. }) | Ok(StepKind::Text { app, .. }) => {
                    if p.app(app).is_none_or(|a| !a.has_window_matcher()) {
                        errors.push(format!("{at}: `{app}` has no window KRATOS can recognise"));
                    }
                }
                Ok(_) => {}
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Stable fingerprint of the steps (a confirmed run resumes only if unchanged).
    pub fn digest(&self) -> String {
        let text = serde_json::to_string(&self.steps).unwrap_or_default();
        let hash = Sha256::digest(format!("{}|{}|{text}", normalize_name(&self.name), self.confirm).as_bytes());
        hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    pub fn to_toml(&self) -> std::result::Result<String, String> {
        toml::to_string(self).map_err(|e| format!("could not serialise the skill: {e}"))
    }

    fn numbered(&self) -> String {
        self.steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, s.describe())).collect::<Vec<_>>().join("; ")
    }
}

/// Lower-case and single spaces.
pub fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn slug(name: &str) -> String {
    normalize_name(name).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>().trim_matches('_').to_string()
}

/// The file of the skill called `name`: the one that holds it already, or a
/// free name for it. A name the plain file name cannot carry (Devanagari, or
/// "work-mode" next to "work mode") gets a short hash.
fn file_for(dir: &std::path::Path, name: &str) -> PathBuf {
    let name = normalize_name(name);
    if let Ok(read) = std::fs::read_dir(dir) {
        for path in read.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")) {
            let held = std::fs::read_to_string(&path).ok().and_then(|t| parse(&t).ok());
            if held.is_some_and(|s| normalize_name(&s.name) == name) {
                return path;
            }
        }
    }
    let plain = slug(&name);
    let path = dir.join(format!("{plain}.toml"));
    if !plain.is_empty() && name.is_ascii() && !path.exists() {
        return path;
    }
    let hash: String = Sha256::digest(name.as_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect();
    dir.join(format!("{}_{hash}.toml", if plain.is_empty() { "skill" } else { &plain }))
}

/// Parse a skill file.
pub fn parse(text: &str) -> std::result::Result<Skill, String> {
    let skill: Skill = toml::from_str(text).map_err(|e| e.to_string())?;
    skill.validate().map_err(|e| e.join("; "))?;
    Ok(skill)
}

/// The embedded example skills.
pub fn builtin() -> Vec<Skill> {
    BUILTIN
        .iter()
        .filter_map(|(file, text)| match parse(text) {
            Ok(s) => Some(Skill { builtin: true, ..s }),
            Err(e) => {
                tracing::error!("built-in skill {file}: {e}");
                None
            }
        })
        .collect()
}

fn dir_override() -> &'static RwLock<Option<PathBuf>> {
    static DIR: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    DIR.get_or_init(|| RwLock::new(None))
}

/// `%APPDATA%\Kratos\skills` (the engine's data folder + `skills`).
pub fn skills_dir() -> PathBuf {
    dir_override().read().ok().and_then(|d| d.clone()).unwrap_or_else(|| kratos_core::config::user_data_dir().join("skills"))
}

/// Point the registry at the engine's skills folder (tests use a temp folder).
fn use_engine_dir(e: &CapabilityEngine) -> PathBuf {
    let dir = e.data_dir().join("skills");
    if let Ok(mut d) = dir_override().write() {
        *d = Some(dir.clone());
    }
    dir
}

fn load_user() -> Vec<Skill> {
    let Ok(read) = std::fs::read_dir(skills_dir()) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| parse(&t)) {
            Ok(s) => out.push(s),
            Err(e) => tracing::warn!("skipping skill {}: {e}", path.display()),
        }
    }
    out
}

fn registry() -> &'static RwLock<Vec<Skill>> {
    static REG: OnceLock<RwLock<Vec<Skill>>> = OnceLock::new();
    REG.get_or_init(|| RwLock::new(merged(load_user())))
}

fn merged(user: Vec<Skill>) -> Vec<Skill> {
    let mut all = builtin();
    for s in user {
        let n = normalize_name(&s.name);
        all.retain(|b| normalize_name(&b.name) != n);
        all.push(s);
    }
    all
}

/// Re-read the skills folder.
pub fn reload() {
    if let Ok(mut reg) = registry().write() {
        *reg = merged(load_user());
    }
}

/// Every skill (built-ins overridden by user files of the same name).
pub fn all() -> Vec<Skill> {
    registry().read().map(|r| r.clone()).unwrap_or_default()
}

/// The canonical name of the skill `spoken` names (name or alias).
pub fn resolve_name(spoken: &str) -> Option<String> {
    let n = normalize_name(spoken);
    if n.is_empty() {
        return None;
    }
    let reg = registry().read().ok()?;
    reg.iter().find(|s| normalize_name(&s.name) == n || s.aliases.iter().any(|a| normalize_name(a) == n)).map(|s| normalize_name(&s.name))
}

pub fn find(name: &str) -> Option<Skill> {
    let canonical = resolve_name(name)?;
    all().into_iter().find(|s| normalize_name(&s.name) == canonical)
}

/// Capabilities a spoken step may map to without the model.
const SPOKEN_CAPS: &[&str] = &[
    "open_app",
    "browser_control",
    "youtube_video",
    "audio_matrix",
    "media_controller",
    "computer_settings",
    "quick_timer",
    "workspace_matrix",
];

/// Turn a spoken list ("open gmail, then open youtube, then wait 2 seconds")
/// into steps. Every clause must be understood locally; otherwise the list
/// of clauses that were not is returned (the model can then send structured
/// steps through the `skill` tool).
pub fn parse_spoken(text: &str) -> std::result::Result<Vec<SkillStep>, Vec<String>> {
    let mut joined = format!(" {} ", text.trim().to_lowercase());
    for sep in [" and then ", ", and then ", ", then ", ", and ", " aur phir ", " aur fir ", " then ", " phir ", ", ", "; "] {
        joined = joined.replace(sep, " | ");
    }
    let clauses: Vec<&str> = joined.split('|').map(str::trim).filter(|c| !c.is_empty()).collect();
    if clauses.is_empty() {
        return Err(vec!["no steps".into()]);
    }
    let mut steps = Vec::new();
    let mut failed = Vec::new();
    for c in clauses {
        match spoken_step(c) {
            Some(s) => steps.push(s),
            None => failed.push(c.to_string()),
        }
    }
    if failed.is_empty() && steps.len() <= MAX_STEPS {
        Ok(steps)
    } else {
        Err(failed)
    }
}

fn spoken_step(clause: &str) -> Option<SkillStep> {
    let c = clause.trim();
    for pre in ["wait for ", "wait "] {
        if let Some(rest) = c.strip_prefix(pre) {
            let secs: f64 = rest
                .trim_end_matches(" seconds")
                .trim_end_matches(" second")
                .trim_end_matches(" secs")
                .trim_end_matches(" sec")
                .trim()
                .replace("one", "1")
                .replace("two", "2")
                .replace("three", "3")
                .parse()
                .ok()?;
            let ms = (secs * 1000.0).round() as u64;
            return (1..=MAX_WAIT_MS).contains(&ms).then(|| SkillStep { wait_ms: Some(ms), ..Default::default() });
        }
    }
    if let Some(rest) = c.strip_prefix("type ") {
        for sep in [" into ", " in "] {
            if let Some((text, app)) = rest.rsplit_once(sep) {
                if let Some(app) = pack().app(app).filter(|a| a.has_window_matcher()) {
                    return Some(SkillStep { app: Some(app.id.clone()), text: Some(text.trim().to_string()), ..Default::default() });
                }
            }
        }
    }
    match router::route(c) {
        Some(router::Routed::Action(r)) => {
            return Some(SkillStep { app: r.app, action: Some(r.action), params: r.params, ..Default::default() });
        }
        Some(_) => return None,
        None => {}
    }
    if let crate::intent::Intent::Capability { id, args } = crate::intent::parse(c, &crate::intent::IntentContext::default()) {
        if SPOKEN_CAPS.contains(&id) {
            return Some(SkillStep { cap: Some(id.to_string()), args: Some(args), ..Default::default() });
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Engine entry points (`macro_protocol` ops)
// ---------------------------------------------------------------------------

fn skill_from_args(a: &Args) -> Result<Skill> {
    let name = a.req("name")?;
    let steps: Vec<SkillStep> = match a.0.get("steps") {
        Some(Value::Array(list)) => list
            .iter()
            .map(|v| match v {
                // Gemini sends free-form objects JSON-encoded
                Value::String(s) => serde_json::from_str::<SkillStep>(s).map_err(|e| e.to_string()),
                other => serde_json::from_value::<SkillStep>(other.clone()).map_err(|e| e.to_string()),
            })
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| KratosError::Denied(format!("bad step: {e}")))?,
        Some(Value::String(spoken)) => parse_spoken(spoken)
            .map_err(|bad| KratosError::Denied(format!("I could not map these steps to pack actions: {}", bad.join(" | "))))?,
        _ => match a.str("text") {
            Some(spoken) => parse_spoken(&spoken)
                .map_err(|bad| KratosError::Denied(format!("I could not map these steps to pack actions: {}", bad.join(" | "))))?,
            None => return Err(KratosError::Denied("`steps` (a list of step objects or a spoken list) is required".into())),
        },
    };
    let confirm = a.bool("confirm").unwrap_or(false) || steps.iter().any(|s| s.cap.as_deref() == Some("power_controls"));
    let skill = Skill {
        name: normalize_name(&name),
        aliases: a.list("aliases").iter().map(|x| normalize_name(x)).collect(),
        description: a.str("description").unwrap_or_default(),
        confirm,
        steps,
        builtin: false,
    };
    skill.validate().map_err(|e| KratosError::Denied(e.join("; ")))?;
    Ok(skill)
}

/// `skill_teach` / `skill_save`: a new skill is written only after the
/// user confirms the exact steps on the HUD.
pub fn teach(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let skill = match a.str("toml") {
        Some(text) => parse(&text).map_err(KratosError::Denied)?,
        None => skill_from_args(a)?,
    };
    let toml_text = skill.to_toml().map_err(KratosError::Backend)?;
    let save = json!({ "op": "skill_save", "name": skill.name, "toml": toml_text });
    let card = format!("Save skill \"{}\": {}", skill.name, skill.numbered());
    if skill.steps.iter().any(|s| s.cap.is_some()) && card.chars().count() > CARD_LIMIT {
        return Err(KratosError::Denied("that skill is too long to show in full on a confirmation card; make it shorter".into()));
    }
    if let Some(p) =
        e.confirm_always(confirmed, "macro_protocol", &save, card, "A skill runs these steps whenever you say its name.".into())
    {
        return Ok(p);
    }
    let dir = use_engine_dir(e);
    std::fs::create_dir_all(&dir)?;
    let path = file_for(&dir, &skill.name);
    let existed = path.exists();
    std::fs::write(&path, format!("# KRATOS skill — say \"{}\" to run it.\n{toml_text}", skill.name))?;
    reload();
    outcome(
        format!(
            "Skill \"{}\" {} with {} step(s). Say \"{}\" to run it.",
            skill.name,
            if existed { "updated" } else { "saved" },
            skill.steps.len(),
            skill.name
        ),
        json!({ "name": skill.name, "path": path, "steps": skill.steps.len() }),
    )
}

pub fn list() -> Result<CapabilityOutcome> {
    let skills = all();
    let rows: Vec<Value> = skills
        .iter()
        .map(|s| json!({ "name": s.name, "aliases": s.aliases, "description": s.description, "steps": s.steps.len(), "confirm": s.confirm, "builtin": s.builtin }))
        .collect();
    let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
    outcome(format!("{} skill(s): {}.", names.len(), names.join(", ")), json!(rows))
}

pub fn show(a: &Args) -> Result<CapabilityOutcome> {
    let name = a.req("name")?;
    let s = find(&name).ok_or_else(|| KratosError::Denied(format!("no skill called \"{name}\"")))?;
    outcome(format!("Skill \"{}\": {}.", s.name, s.numbered()), json!({ "name": s.name, "steps": s.steps, "confirm": s.confirm }))
}

pub fn delete(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let name = a.req("name")?;
    let s = find(&name).ok_or_else(|| KratosError::Denied(format!("no skill called \"{name}\"")))?;
    let path = file_for(&use_engine_dir(e), &s.name);
    if !path.exists() {
        return Err(KratosError::Denied(format!("\"{}\" is a built-in skill; save your own version to override it", s.name)));
    }
    if let Some(p) =
        e.confirm(confirmed, "macro_protocol", a.0, format!("Delete skill \"{}\"", s.name), "Deleting a skill removes its file.".into())
    {
        return Ok(p);
    }
    std::fs::remove_file(&path)?;
    reload();
    outcome(format!("Skill \"{}\" deleted.", s.name), json!({ "name": s.name }))
}

fn step_call(s: &SkillStep) -> Option<(&'static str, Value)> {
    match s.kind().ok()? {
        StepKind::Action { app, action } => {
            let mut args = json!({ "op": "app_action", "action": action });
            if let Some(app) = app {
                args["app"] = json!(app);
            }
            if !s.params.is_empty() {
                args["params"] = json!(s.params);
            }
            Some(("desktop_control", args))
        }
        StepKind::Text { app, text } => Some(("desktop_control", json!({ "op": "app_type", "app": app, "text": text }))),
        StepKind::Cap { .. } => {
            let id = crate::registry::find(s.cap.as_deref()?)?.id;
            Some((id, s.args.clone().unwrap_or_else(|| json!({}))))
        }
        StepKind::WaitWindow { .. } | StepKind::Wait(_) => None,
    }
}

/// `skill_run`: run a skill by name.
pub fn run(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let name = a.req("name")?;
    let skill = find(&name).ok_or_else(|| {
        let names: Vec<String> = all().into_iter().map(|s| s.name).collect();
        KratosError::Denied(format!("no skill called \"{name}\"; known skills: {}", names.join(", ")))
    })?;
    let digest = skill.digest();
    if confirmed {
        if a.str("digest").as_deref() != Some(digest.as_str()) {
            return Err(KratosError::Denied(format!(
                "skill \"{}\" changed after you confirmed it; run it again to review the new steps",
                skill.name
            )));
        }
    } else if skill.confirm {
        let resume = json!({ "op": "skill_run", "name": skill.name, "digest": digest, "all": true });
        if let Some(p) = e.confirm_always(
            false,
            "macro_protocol",
            &resume,
            format!("Run skill \"{}\": {}", skill.name, skill.numbered()),
            "This skill changes your system.".into(),
        ) {
            return Ok(p);
        }
    }
    // A confirmed whole-skill card approves every step it listed; a resume
    // card approves only the step it named.
    let approve_all = confirmed && a.bool("all") == Some(true);
    let resume_at = if confirmed && !approve_all { a.u64("resume_at").map(|i| i as usize) } else { None };
    if resume_at.is_some_and(|i| i >= skill.steps.len()) {
        return Err(KratosError::Denied("the confirmed step is out of range".into()));
    }
    let started = Instant::now();
    let stops = e.guard.stop_generation();
    let mut log = Vec::new();
    for (i, s) in skill.steps.iter().enumerate().skip(resume_at.unwrap_or(0)) {
        if e.guard.stop_generation() != stops || e.ctx.gate.mode() == kratos_core::SafetyMode::Stopped {
            return Ok(CapabilityOutcome {
                ok: false,
                summary: format!("Skill \"{}\" stopped before step {}.", skill.name, i + 1),
                data: json!({ "log": log }),
                needs_confirmation: false,
            });
        }
        let out = match s.kind() {
            Ok(StepKind::Wait(d)) => {
                let until = Instant::now() + d;
                while Instant::now() < until && e.guard.stop_generation() == stops {
                    std::thread::sleep(Duration::from_millis(25).min(until.saturating_duration_since(Instant::now())));
                }
                CapabilityOutcome {
                    ok: true,
                    summary: format!("waited {} ms", d.as_millis()),
                    data: Value::Null,
                    needs_confirmation: false,
                }
            }
            Ok(StepKind::WaitWindow { app, timeout }) => match super::exec::wait_for_window(e, app, timeout, stops) {
                Ok(w) => {
                    CapabilityOutcome { ok: true, summary: format!("{} is up", w.title), data: Value::Null, needs_confirmation: false }
                }
                Err(err) => CapabilityOutcome::error(err.to_string()),
            },
            Ok(_) => match step_call(s) {
                Some((id, args)) => {
                    if approve_all || resume_at == Some(i) {
                        e.invoke_confirmed(id, &args)
                    } else {
                        let probed = probe(|| e.invoke(id, &args));
                        // Autopilot: a step you started that is not on the still-asks list runs on
                        if e.autopilot_approves_step(&probed) {
                            e.invoke_confirmed(id, &args)
                        } else {
                            probed
                        }
                    }
                }
                None => CapabilityOutcome::error("step has nothing to run"),
            },
            Err(err) => CapabilityOutcome::error(err),
        };
        log.push(json!({ "step": i + 1, "what": s.describe(), "ok": out.ok, "summary": out.summary }));
        if is_probe_pending(&out) || out.needs_confirmation {
            let step_summary = out.data.get("summary").and_then(Value::as_str).unwrap_or(&out.summary).to_string();
            let reason = out.data.get("reason").and_then(Value::as_str).unwrap_or("This step changes your system.").to_string();
            let resume = json!({ "op": "skill_run", "name": skill.name, "resume_at": i, "digest": digest });
            if let Some(mut pending) = e.confirm_always(
                false,
                "macro_protocol",
                &resume,
                format!("Skill \"{}\" step {} of {}: {step_summary}", skill.name, i + 1, skill.steps.len()),
                reason,
            ) {
                pending.summary =
                    format!("Skill \"{}\" paused at step {}: {step_summary}. Confirm on the HUD to continue.", skill.name, i + 1);
                if let Some(obj) = pending.data.as_object_mut() {
                    obj.insert("log".into(), json!(log));
                }
                return Ok(pending);
            }
        }
        if !out.ok {
            return Ok(CapabilityOutcome {
                ok: false,
                summary: format!("Skill \"{}\" stopped at step {}: {}", skill.name, i + 1, out.summary),
                data: json!({ "log": log }),
                needs_confirmation: false,
            });
        }
    }
    let ms = started.elapsed().as_millis();
    outcome(format!("Skill \"{}\" done: {} step(s) in {ms} ms.", skill.name, log.len()), json!({ "log": log, "ms": ms }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_skills_parse_and_validate() {
        let b = builtin();
        assert_eq!(b.len(), BUILTIN.len(), "every built-in skill parses");
        let shutdown = b.iter().find(|s| s.name == "shutdown routine").unwrap();
        assert!(shutdown.confirm, "the shutdown routine always asks first");
        assert!(resolve_name("Kaam Mode").as_deref() == Some("work mode"));
    }

    #[test]
    fn every_skill_name_gets_its_own_loadable_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut taken = std::collections::HashSet::new();
        for name in ["work mode", "work-mode", "काम मोड", "घर मोड"] {
            let path = file_for(dir.path(), name);
            assert_eq!(path.extension().and_then(|e| e.to_str()), Some("toml"), "{name}: {}", path.display());
            assert!(taken.insert(path.clone()), "{name} would replace another skill");
            std::fs::write(&path, format!("name = \"{name}\"\n[[step]]\nwait_ms = 300\n")).unwrap();
            assert_eq!(file_for(dir.path(), name), path, "saved again, it is the same file");
        }
    }

    #[test]
    fn skill_toml_round_trips_and_bad_steps_are_rejected() {
        let s = parse(
            "name = \"Demo\"\n[[step]]\napp = \"youtube\"\naction = \"search\"\nparams = { q = \"lofi\" }\n[[step]]\nwait_ms = 200\n",
        )
        .unwrap();
        let again = parse(&s.to_toml().unwrap()).unwrap();
        assert_eq!(s, again);
        assert_eq!(s.digest(), again.digest());
        for bad in [
            "name = \"x\"\n[[step]]\napp = \"youtube\"\naction = \"search\"\n",
            "name = \"x\"\n[[step]]\nwait_ms = 60000\n",
            "name = \"x\"\n[[step]]\ncap = \"macro_protocol\"\n",
            "name = \"x\"\n[[step]]\napp = \"nosuchapp\"\n",
            "name = \"x\"\n[[step]]\nwait_ms = 10\ntext = \"hi\"\napp = \"notepad\"\n",
            "name = \"x\"\n",
        ] {
            assert!(parse(bad).is_err(), "should reject:\n{bad}");
        }
    }

    #[test]
    fn spoken_lists_become_steps() {
        let steps = parse_spoken("open gmail, then search amazon for earbuds, then wait 2 seconds, then type hello into notepad").unwrap();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].app.as_deref(), Some("gmail"));
        assert_eq!(steps[1].params.get("q").map(String::as_str), Some("earbuds"));
        assert_eq!(steps[2].wait_ms, Some(2000));
        assert_eq!(steps[3].text.as_deref(), Some("hello"));
        let err = parse_spoken("open gmail then compose a sonnet about my cat").unwrap_err();
        assert_eq!(err, vec!["compose a sonnet about my cat".to_string()]);
    }
}
