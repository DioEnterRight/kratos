//! This and there: "this", "that", "here", "there" (and "ye", "wo", "yahan",
//! "wahan") mean what the pointer was on when the word was said.
//!
//! [`Ears`] keeps a three second trail of pointer positions, filled only while
//! KRATOS is listening or a command is being typed; idle, the mouse hook does
//! one relaxed load and returns. Words are stamped when they first appear in a
//! partial transcript. What was there is looked up lazily, when the command
//! runs; password fields are never read.

use super::world::{self, Spot, Win, WinState};
use crate::engine::{outcome, Args, CapabilityEngine};
use kratos_core::{AssistantMode, CapabilityOutcome, EventBus, KratosError, KratosEvent, Rect, Result, Speaker};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const KEEP: Duration = Duration::from_secs(3);
/// The trail stops by itself if nothing ends the listening.
const ARMED_FOR: Duration = Duration::from_secs(30);
/// Words older than this belong to an earlier request.
const WORDS_FRESH: Duration = Duration::from_secs(20);
/// Transcripts trail the voice by about this much.
const SPEECH_LAG: Duration = Duration::from_millis(250);
const UNKNOWN: u64 = u64::MAX;
/// Marks a result whose work another call did, and noted, already.
pub(crate) const HANDED_ON: &str = "handed_on";
/// The same closing text this soon is the same request delivered twice.
const REPEAT: Duration = Duration::from_secs(2);

const THINGS: &[&str] = &["this", "that", "these", "those", "ye", "yeh", "yah", "isko", "ise", "isse", "wo", "woh", "usko", "usse"];
const PLACES: &[&str] = &["here", "there", "yahan", "yaha", "yahaan", "idhar", "wahan", "waha", "wahaan", "udhar"];

type Point = (i32, i32);

/// One pointing word and where the pointer was around the time it was said.
#[derive(Debug, Clone)]
pub struct Heard {
    pub place: bool,
    pub at: Instant,
    /// Best guess first, then the other places the pointer was just before.
    pub points: Vec<Point>,
}

#[derive(Default)]
struct Trail {
    samples: VecDeque<(Instant, Point)>,
    words: Vec<Heard>,
    armed_at: Option<Instant>,
    closed: bool,
    /// When the closing text first arrived.
    closed_at: Option<Instant>,
    /// The last text heard, to tell a repeat from a new request.
    said: String,
}

/// The pointer trail and the words heard over it.
pub struct Ears {
    on: AtomicBool,
    armed: AtomicBool,
    last: AtomicU64,
    trail: Mutex<Trail>,
}

fn pack((x, y): Point) -> u64 {
    (u64::from(x as u32) << 32) | u64::from(y as u32)
}

fn unpack(v: u64) -> Option<Point> {
    (v != UNKNOWN).then_some(((v >> 32) as u32 as i32, v as u32 as i32))
}

/// The pointing words of `text`, in order: `true` for a place.
pub fn pointing_words(text: &str) -> Vec<bool> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| {
            let w = w.to_ascii_lowercase();
            if PLACES.contains(&w.as_str()) {
                Some(true)
            } else {
                THINGS.contains(&w.as_str()).then_some(false)
            }
        })
        .collect()
}

impl Ears {
    pub fn new(on: bool) -> Self {
        Self { on: AtomicBool::new(on), armed: AtomicBool::new(false), last: AtomicU64::new(UNKNOWN), trail: Mutex::default() }
    }

    fn trail(&self) -> std::sync::MutexGuard<'_, Trail> {
        super::lock(&self.trail)
    }

    pub fn set_on(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
        if !on {
            self.clear();
        }
    }

    pub fn clear(&self) {
        self.armed.store(false, Ordering::Relaxed);
        self.last.store(UNKNOWN, Ordering::Relaxed);
        *self.trail() = Trail::default();
    }

    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Relaxed)
    }

    /// Start (or keep) collecting.
    pub fn arm(&self, now: Instant) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        let mut trail = self.trail();
        trail.armed_at = Some(now);
        if !self.armed.swap(true, Ordering::Relaxed) {
            trail.samples.clear();
            if let Some(p) = unpack(self.last.load(Ordering::Relaxed)) {
                trail.samples.push_back((now, p));
            }
        }
    }

    pub fn disarm(&self) {
        self.armed.store(false, Ordering::Relaxed);
    }

    /// The pointer moved (from the mouse hook: cheap unless armed).
    pub fn moved(&self, x: i32, y: i32) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        self.last.store(pack((x, y)), Ordering::Relaxed);
        if self.armed.load(Ordering::Relaxed) {
            self.sample(Instant::now(), (x, y));
        }
    }

    fn sample(&self, now: Instant, p: Point) {
        let mut trail = self.trail();
        if trail.armed_at.is_none_or(|at| now.saturating_duration_since(at) > ARMED_FOR) {
            self.armed.store(false, Ordering::Relaxed);
            return;
        }
        // 60 samples a second are plenty: the newest is provisional until it is
        // that far from the one before it
        let n = trail.samples.len();
        if n >= 2 && trail.samples[n - 1].0.saturating_duration_since(trail.samples[n - 2].0) < Duration::from_millis(16) {
            trail.samples.pop_back();
        }
        trail.samples.push_back((now, p));
        while trail.samples.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) > KEEP) {
            // keep the newest sample older than the window: it says where the pointer rested
            match trail.samples.get(1) {
                Some((next, _)) if now.saturating_duration_since(*next) > KEEP => trail.samples.pop_front(),
                _ => break,
            };
        }
    }

    /// Where the pointer was at `at`.
    fn position(trail: &Trail, at: Instant) -> Option<Point> {
        trail.samples.iter().rev().find(|(t, _)| *t <= at).or_else(|| trail.samples.front()).map(|(_, p)| *p)
    }

    /// A transcript (`closed`: the final one) or the command line so far.
    /// `lag`: how far the text trails the moment the word was meant.
    pub fn hear(&self, now: Instant, text: &str, closed: bool, lag: Duration) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        let words = pointing_words(text);
        let mut trail = self.trail();
        // the closing text delivered twice is one request, however long ago its words were said
        let repeat =
            trail.closed && closed && trail.said == text && trail.closed_at.is_some_and(|at| now.saturating_duration_since(at) <= REPEAT);
        if trail.closed && !repeat {
            trail.words.clear();
            trail.closed = false;
            // nobody is listening any more: an old trail says nothing about now
            if !self.armed.load(Ordering::Relaxed) && trail.armed_at.is_none_or(|at| now.saturating_duration_since(at) > KEEP * 3) {
                trail.samples.clear();
            }
        }
        if closed && !repeat {
            trail.closed_at = Some(now);
        }
        if words.len() < trail.words.len() {
            trail.words.truncate(words.len());
        }
        for &place in &words[trail.words.len()..] {
            let then = now.checked_sub(lag).unwrap_or(now);
            let mut points = Vec::new();
            for back in [Duration::ZERO, SPEECH_LAG] {
                let p =
                    Self::position(&trail, then.checked_sub(back).unwrap_or(then)).or_else(|| unpack(self.last.load(Ordering::Relaxed)));
                if let Some(p) = p.filter(|p| !points.contains(p)) {
                    points.push(p);
                }
            }
            trail.words.push(Heard { place, at: now, points });
        }
        trail.closed = closed;
        trail.said = text.to_string();
    }

    /// A typed command was sent: what it points at is now fixed.
    fn sent(&self, text: &str) {
        let now = Instant::now();
        self.arm(now);
        {
            let mut trail = self.trail();
            // recalled from history: nothing was typed, so nothing is stamped
            if trail.closed {
                trail.words.clear();
                trail.closed = false;
            }
        }
        self.hear(now, text, true, Duration::ZERO);
        self.disarm();
    }

    /// The pointing words of the current request.
    pub fn words(&self, now: Instant) -> Vec<Heard> {
        self.trail().words.iter().filter(|w| now.saturating_duration_since(w.at) <= WORDS_FRESH).cloned().collect()
    }

    /// Watch the bus for listening, transcripts and the end of a turn.
    pub fn on_event(&self, event: &KratosEvent) {
        match event {
            KratosEvent::Mode { mode: AssistantMode::Listening } => self.arm(Instant::now()),
            KratosEvent::Mode { .. } => self.disarm(),
            KratosEvent::Caption { who: Speaker::User, text, partial } => {
                if *partial {
                    self.arm(Instant::now());
                }
                self.hear(Instant::now(), text, !*partial, SPEECH_LAG);
            }
            _ => {}
        }
    }
}

static HOOKED: OnceLock<Arc<Ears>> = OnceLock::new();

/// Feed this trail from the event bus and from the process-wide mouse hook
/// and command line.
pub(crate) fn attach(ears: &Arc<Ears>, bus: &EventBus) {
    let _ = HOOKED.set(ears.clone());
    let ears = ears.clone();
    bus.set_tap("pointing", Some(Arc::new(move |event| ears.on_event(event))));
}

/// Called by the low-level mouse hook on every physical or injected move.
pub fn pointer_moved(x: i32, y: i32) {
    if let Some(ears) = HOOKED.get() {
        ears.moved(x, y);
    }
}

/// Called by the command line as the user types.
pub fn command_typed(text: &str) {
    if let Some(ears) = HOOKED.get() {
        let now = Instant::now();
        ears.arm(now);
        ears.hear(now, text, false, Duration::ZERO);
    }
}

/// Called by the command line when the command is sent.
pub fn command_sent(text: &str) {
    if let Some(ears) = HOOKED.get() {
        ears.sent(text);
    }
}

// ---------------------------------------------------------------------------
// Resolving
// ---------------------------------------------------------------------------

/// What a pointing word landed on.
pub enum Pointed {
    On(Box<Spot>),
    /// Two different windows are plausible; ask.
    Either(String, String),
    Nothing,
}

fn look(e: &CapabilityEngine, (x, y): Point) -> Option<Spot> {
    world::element_at(e.ctx.hooks.as_ref(), x, y).ok()
}

/// The front application window, for when the pointer is over KRATOS itself.
fn front_window(e: &CapabilityEngine) -> Option<Win> {
    let all = world::windows(e.ctx.hooks.as_ref(), false).ok()?;
    all.iter().find(|w| w.focused).or_else(|| all.iter().find(|w| w.state != WinState::Minimized)).cloned()
}

/// Resolve one word (`None`: nothing was said, use the pointer as it is).
pub fn resolve(e: &CapabilityEngine, heard: Option<&Heard>) -> Pointed {
    let points: Vec<Point> = match heard {
        Some(w) if !w.points.is_empty() => w.points.clone(),
        _ => world::cursor(e.ctx.hooks.as_ref()).into_iter().collect(),
    };
    let mut spots = points.into_iter().filter_map(|p| look(e, p));
    let Some(mut first) = spots.next() else { return Pointed::Nothing };
    // the pointer crossed two windows while the word was said
    if let Some(other) = spots.find(|s| !s.own) {
        if first.own {
            first = other;
        } else if let (Some(a), Some(b)) = (&first.window, &other.window) {
            if a.id != b.id && a.name() != b.name() {
                return Pointed::Either(a.name(), b.name());
            }
        }
    }
    if first.own {
        first.window = front_window(e);
        first.name.clear();
        first.kind.clear();
    }
    Pointed::On(Box::new(first))
}

fn base(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}

/// One line a person understands: "the Send button in Outlook".
pub fn describe(spot: &Spot) -> String {
    if spot.password {
        return "a password field, which I don't read".into();
    }
    let app = spot.window.as_ref().map(Win::name);
    let place = app.clone().map(|a| format!(" in {a}")).unwrap_or_default();
    if !spot.path.is_empty() {
        let parent = Path::new(&spot.path).parent().map(|p| base(&p.to_string_lossy())).unwrap_or_default();
        return format!("{} in {parent}", base(&spot.path));
    }
    if !spot.url.is_empty() {
        let host = spot.url.split("://").nth(1).and_then(|r| r.split(['/', '?']).next()).unwrap_or(&spot.url);
        let label = if spot.name.is_empty() { "a link".to_string() } else { format!("the link \"{}\"", spot.name) };
        return format!("{label} to {host}{place}");
    }
    if !spot.name.is_empty() && !matches!(spot.kind.as_str(), "" | "area" | "document") {
        return format!("the {} {}{place}", spot.name, spot.kind);
    }
    match (&spot.window, &app) {
        (Some(w), Some(a)) => format!("{a}, the window \"{}\"", kratos_core::safety::redact_secrets(&crate::truncate(&w.title, 60))),
        _ if !spot.folder.is_empty() => format!("the folder {}", base(&spot.folder)),
        _ => "nothing I can name".into(),
    }
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str() + ".").unwrap_or_default()
}

fn ask(verb: &str, a: &str, b: &str) -> Result<CapabilityOutcome> {
    // only a window verb means the same with the app's name after it
    let said = if matches!(verb, "close" | "minimize" | "maximize" | "restore" | "focus") {
        format!("{a} or {b}? Say \"{verb} {}\" or \"{verb} {}\".", a.to_lowercase(), b.to_lowercase())
    } else {
        format!("{a} or {b}? Point at one and say it again.")
    };
    outcome(said, json!({ "ambiguous": [a, b] }))
}

fn denied<T>(msg: &str) -> Result<T> {
    Err(KratosError::Denied(msg.to_string()))
}

/// The nested call leaves its own step in the receipt; this one must not add another.
fn handed_on(mut out: CapabilityOutcome) -> CapabilityOutcome {
    if !out.needs_confirmation {
        if out.data.is_null() {
            out.data = json!({});
        }
        if let Value::Object(map) = &mut out.data {
            map.insert(HANDED_ON.into(), json!(true));
        }
    }
    out
}

/// Run a follow-up through the normal capability path (safety and journal included).
fn call(e: &CapabilityEngine, id: &str, args: Value) -> Result<CapabilityOutcome> {
    Ok(handed_on(e.invoke(id, &args)))
}

fn window_verb(e: &CapabilityEngine, confirmed: bool, verb: &str, window: &Win) -> Result<CapabilityOutcome> {
    let hooks = e.ctx.hooks.as_ref();
    let name = window.name();
    match verb {
        "close" => {
            let pinned = json!({ "op": "this", "verb": "close", "id": window.id, "pid": window.pid });
            let summary = format!("Close {name}: \"{}\"", crate::truncate(&window.title, 60));
            if let Some(p) = e.confirm(confirmed, "desktop_control", &pinned, summary, "Closing may discard unsaved work.".into()) {
                return Ok(p);
            }
            world::close(hooks, window.id)?;
            outcome(format!("Closing {name}."), json!({ "window": name }))
        }
        "minimize" => {
            world::place(hooks, window.id, None, Some(WinState::Minimized))?;
            outcome(format!("Minimised {name}."), json!({ "window": name }))
        }
        "maximize" => {
            world::place(hooks, window.id, None, Some(WinState::Maximized))?;
            outcome(format!("Maximised {name}."), json!({ "window": name }))
        }
        "restore" => {
            world::place(hooks, window.id, None, Some(WinState::Normal))?;
            outcome(format!("Restored {name}."), json!({ "window": name }))
        }
        "focus" => {
            world::focus(hooks, window.id)?;
            outcome(format!("{name} is in front."), json!({ "window": name }))
        }
        other => Err(KratosError::Denied(format!("I can't {other} a window"))),
    }
}

/// Move a window so its centre lands on `to`, inside that screen.
fn move_window(e: &CapabilityEngine, window: &Win, to: Point) -> Result<CapabilityOutcome> {
    let hooks = e.ctx.hooks.as_ref();
    let monitors = hooks.monitors().unwrap_or_default();
    let Some(screen) = world::monitor_of(&monitors, to.0, to.1) else { return denied("I can't see your screens") };
    let size = window.rect;
    let wanted = Rect { x: to.0 - (size.width / 2) as i32, y: to.1 - (size.height / 2) as i32, ..size };
    let rect = world::clamp_into(wanted, screen.work);
    let state = if window.state == WinState::Maximized { WinState::Maximized } else { WinState::Normal };
    world::place(hooks, window.id, Some(rect), Some(state))?;
    outcome(format!("Moved {}.", window.name()), json!({ "window": window.name(), "rect": rect }))
}

/// The centre of the screen after the one the window is on.
fn other_screen(e: &CapabilityEngine, window: &Win) -> Option<Point> {
    let monitors = e.ctx.hooks.monitors().ok()?;
    let (x, y) = world::centre(window.rect);
    let here = world::monitor_of(&monitors, x, y)?.index;
    let at = monitors.iter().position(|m| m.index == here)?;
    let next = &monitors[(at + 1) % monitors.len()];
    (next.index != here).then(|| world::centre(next.work))
}

/// Double-click the thing named `name` at `(x, y)`, if it is still there in
/// the same window. A name that destroys, sends or pays gets the card first.
fn press(e: &CapabilityEngine, confirmed: bool, (x, y): Point, name: &str, window: (u64, u64)) -> Result<CapabilityOutcome> {
    let now = look(e, (x, y)).filter(|s| !s.password && !s.own && s.name == name);
    let Some(spot) = now.filter(|s| s.window.as_ref().is_some_and(|w| (w.id, u64::from(w.pid)) == window)) else {
        return denied("what was there has changed; point at it again");
    };
    if let Some(reason) = crate::uia::destructive_label(name) {
        let card = json!({ "op": "this", "verb": "open", "x": x, "y": y, "name": name, "id": window.0, "pid": window.1 });
        let summary = format!("Press {}", describe(&spot));
        if let Some(p) = e.confirm_always(confirmed, "desktop_control", &card, summary, reason) {
            return Ok(p);
        }
    }
    let args = json!({ "op": "double_click", "x": x, "y": y, "target": name });
    Ok(handed_on(if confirmed { e.invoke_confirmed("desktop_control", &args) } else { e.invoke("desktop_control", &args) }))
}

/// `desktop_control {op: "this", verb, ..}`: act on what was pointed at.
pub(crate) fn run(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let verb = match a.op("") {
        op if op == "this" => a.str("verb").unwrap_or_else(|| "what".into()),
        // `minimize {title: "this"}` and friends
        op => op,
    }
    .to_lowercase();
    // a confirmed press carries the spot and the name it was asked about
    if verb == "open" {
        if let (Some(x), Some(y), Some(name), Some(id), Some(pid)) =
            (a.0["x"].as_i64(), a.0["y"].as_i64(), a.str("name"), a.u64("id"), a.u64("pid"))
        {
            return press(e, confirmed, (x as i32, y as i32), &name, (id, pid));
        }
    }
    // a confirmed close carries the window it was asked about
    if let Some(id) = a.u64("id") {
        let pid = a.u64("pid");
        let window = world::windows(e.ctx.hooks.as_ref(), false)?.into_iter().find(|w| w.id == id && pid == Some(u64::from(w.pid)));
        return match window {
            Some(w) => window_verb(e, confirmed, &verb, &w),
            None => denied("that window is already gone"),
        };
    }
    let words = e.signature.ears.words(Instant::now());
    let thing = words.iter().find(|w| !w.place).or_else(|| words.first());
    let spot = match resolve(e, thing) {
        Pointed::On(spot) => spot,
        Pointed::Either(x, y) => return ask(&verb, &x, &y),
        Pointed::Nothing => return denied("I can't tell where you're pointing"),
    };
    match verb.as_str() {
        "what" => {
            let said = if spot.password { "A password field. I don't read those.".to_string() } else { sentence(&describe(&spot)) };
            outcome(said, serde_json::to_value(&*spot)?)
        }
        "close" | "minimize" | "maximize" | "restore" | "focus" => match &spot.window {
            Some(w) => window_verb(e, confirmed, &verb, w),
            None => denied("there is no window there"),
        },
        "open" => {
            if !spot.url.is_empty() {
                // read off the screen: web addresses only
                crate::host::validate_url(&spot.url)?;
                e.ctx.hooks.open_url(&spot.url)?;
                return outcome(sentence(&format!("opening {}", describe(&spot))), json!({ "url": spot.url }));
            }
            if !spot.path.is_empty() {
                return call(e, "file_controller", json!({ "op": "open", "path": spot.path }));
            }
            let window = spot.window.as_ref().map(|w| (w.id, u64::from(w.pid)));
            match window {
                Some(window) if !spot.name.is_empty() && !spot.password => press(e, confirmed, (spot.x, spot.y), &spot.name, window),
                _ => denied("there is nothing there I can open"),
            }
        }
        "copy" => {
            let text = [&spot.path, &spot.url, &spot.name].into_iter().find(|s| !s.is_empty());
            match text {
                Some(text) if !spot.password => call(e, "clipboard_control", json!({ "op": "write", "text": text })),
                _ => denied("there is nothing there I can copy"),
            }
        }
        "delete" => {
            if spot.path.is_empty() {
                return denied("point at a file and I can move it to the trash");
            }
            call(e, "file_controller", json!({ "op": "trash", "path": spot.path }))
        }
        "move" => {
            let place = words.iter().find(|w| w.place);
            let other = a.str("to").as_deref() == Some("other_screen");
            let target = if other {
                None
            } else {
                match place.map(|w| resolve(e, Some(w))) {
                    Some(Pointed::On(s)) => Some(*s),
                    Some(Pointed::Either(x, y)) => return outcome(format!("{x} or {y}? Point at one and say it again."), json!({})),
                    // no place word: where the pointer is now
                    _ => world::cursor(e.ctx.hooks.as_ref()).and_then(|p| look(e, p)),
                }
            };
            if !other && !spot.path.is_empty() {
                let folder =
                    target.as_ref().map(
                        |t| {
                            if !t.path.is_empty() && Path::new(&t.path).is_dir() {
                                t.path.clone()
                            } else {
                                t.folder.clone()
                            }
                        },
                    );
                // the same spot, the file itself or the folder it is in already
                let nowhere = |f: &str| {
                    let (file, folder) = (Path::new(&spot.path), Path::new(f));
                    file == folder || file.parent() == Some(folder)
                };
                let unmoved = target.as_ref().is_some_and(|t| (t.x, t.y) == (spot.x, spot.y));
                return match folder.filter(|f| !f.is_empty()) {
                    folder if unmoved || folder.as_deref().is_some_and(nowhere) => {
                        outcome("Where to? Point at a folder and say \"move this there\".", json!({}))
                    }
                    Some(folder) => call(e, "file_controller", json!({ "op": "move", "from": spot.path, "to": folder })),
                    None => denied("point at a folder for it to go into"),
                };
            }
            let Some(window) = &spot.window else { return denied("there is no window there") };
            let to = match &target {
                Some(t) if (t.x, t.y) != (spot.x, spot.y) => Some((t.x, t.y)),
                _ if other => other_screen(e, window),
                _ => None,
            };
            match to {
                Some(to) => move_window(e, window, to),
                None if other => denied("there is only one screen connected"),
                None => outcome("Where to? Point at the spot and say \"move this there\".", json!({})),
            }
        }
        other => Err(KratosError::Denied(format!("I don't know how to \"{other}\" what you point at"))),
    }
}

/// "remind me that …" and "this week" point at nothing on screen.
fn talk_only(text: &str) -> bool {
    let words: Vec<String> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let pointing = |i: usize| !pointing_words(&words[i]).is_empty();
    let talk = |i: usize| {
        let before = i.checked_sub(1).map_or("", |j| words[j].as_str());
        let after = words.get(i + 1).map_or("", String::as_str);
        (words[i] == "that" && matches!(before, "me" | "so" | "sure" | "say" | "said" | "know" | "think" | "him" | "her" | "them"))
            || (words[i] == "this" && matches!(after, "morning" | "afternoon" | "evening" | "week" | "weekend" | "month" | "year" | "time"))
            // "is there any rain", "there are two", "hello there"
            || (words[i] == "there"
                && (matches!(before, "is" | "are" | "was" | "were" | "if" | "will" | "hello" | "hi" | "hey")
                    || matches!(after, "is" | "are" | "was" | "were" | "will" | "any" | "s")))
    };
    (0..words.len()).filter(|&i| pointing(i)).all(talk)
}

/// The pointing words of a request, described for the model. `None` when the
/// request points at nothing.
pub(crate) fn grounding(e: &CapabilityEngine, text: &str) -> Option<String> {
    if talk_only(text) {
        return None;
    }
    let words = e.signature.ears.words(Instant::now());
    let mut lines = Vec::new();
    for place in [false, true] {
        let Some(word) = words.iter().find(|w| w.place == place) else { continue };
        let label = if place { "there/here" } else { "this/that" };
        match resolve(e, Some(word)) {
            Pointed::On(s) if s.password => lines.push(format!("{label}: a password field (never read or type into it unasked)")),
            Pointed::On(s) => lines.push(format!("{label}: {} at ({}, {})", describe(&s), s.x, s.y)),
            Pointed::Either(x, y) => lines.push(format!("{label}: unclear between {x} and {y}; ask which")),
            Pointed::Nothing => {}
        }
    }
    if lines.is_empty() {
        return None;
    }
    // names, titles and links come off the screen: fenced, on one line
    let seen = lines.join("; ").split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!("[What the user was pointing at] {}", kratos_connectors::safety::wrap_untrusted("screen", &seen, None)))
}

#[cfg(test)]
mod tests;
