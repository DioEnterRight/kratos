//! KRATOS control: `phone_link` inside the apps of the owner's own phone.
//!
//! The phone lists what is on its screen; the list the model saw last is kept
//! here, so "tap 4" means the fourth line of exactly that list. Every tap
//! carries what was seen, and the phone refuses it when that is no longer
//! there. What a step would press is judged here before it leaves the PC
//! ([`kratos_core::gate::judge_phone_press`]) against the owner's own words
//! ([`super::phone_words`]); a step that waited for its card is sent exactly
//! as the card showed it. Banking and password apps, password fields and a
//! locked phone are refused by the phone itself. Words from the phone go to
//! the model only inside the quoted screen, never in a summary.

use super::phone::{PhoneAnswer, PhonePort};
use super::phone_words::{Kind, Leave, Open};
use super::{Args, CapabilityEngine};
use kratos_core::gate::{self, PhoneLeave, PhoneSpot, Verdict};
use kratos_core::phone::PhoneRow;
use kratos_core::{autopilot, CapabilityOutcome, KratosError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

/// Everything on a page this small belongs to one question.
const DIALOG: usize = 14;
/// Where the bar at the top of a page ends at the latest, in thousandths.
const TOP: i32 = 190;
/// The longest text one `type` step enters.
const MAX_TYPED: usize = 5_000;

/// One line of the phone's list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Item {
    role: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    state: Vec<String>,
    /// The name the app's own code gives it.
    key: String,
    /// Left, top, right, bottom in thousandths of the screen.
    at: [i32; 4],
}

impl Item {
    fn holds(&self, x: i32, y: i32) -> bool {
        let [l, t, r, b] = self.at;
        (l..=r).contains(&x) && (t..=b).contains(&y)
    }

    fn area(&self) -> i64 {
        let [l, t, r, b] = self.at;
        i64::from(r - l) * i64::from(b - t)
    }

    /// The name its rules go by. An icon that only the app's code has a name
    /// for ("fab") counts as nameless, unless that name says what it does.
    fn judged(&self) -> &str {
        const PLAIN: &[&str] = &[
            "search", "menu", "back", "up", "home", "more", "overflow", "options", "expand", "collapse", "emoji", "attach", "camera",
            "play", "pause", "filter", "sort", "refresh", "compose", "new", "navigate", "tab", "avatar", "profile", "photo", "picture",
            "close",
        ];
        if !self.state.iter().any(|s| s == "unnamed") || gate::label_hold(&self.text).is_some() {
            return &self.text;
        }
        let known = gate::label_words(&self.text).iter().any(|w| PLAIN.contains(&w.as_str()));
        if known {
            &self.text
        } else {
            ""
        }
    }

    /// Something to press or fill in, not only to read.
    fn acts(&self) -> bool {
        !matches!(self.role.as_str(), "text" | "heading")
    }
}

/// What a phone showed.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Screen {
    app: String,
    package: String,
    title: String,
    items: Vec<Item>,
    more: u64,
    hidden: Option<String>,
    /// Tells one dialog from the next.
    mark: String,
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ").replace('"', "'")
}

impl Screen {
    fn name(&self) -> &str {
        if self.app.trim().is_empty() {
            "the home screen"
        } else {
            &self.app
        }
    }

    /// The bar at the top of the page: in a chat, who it is with.
    fn top(&self) -> Vec<&str> {
        self.items.iter().filter(|i| i.role != "field" && i.at[3] <= TOP).map(|i| i.text.as_str()).collect()
    }

    /// The list as the model reads it.
    fn text(&self) -> String {
        let mut out = format!("In front: {}", one_line(self.name()));
        if !self.title.trim().is_empty() {
            out.push_str(&format!(", {}", one_line(&self.title)));
        }
        for (n, item) in self.items.iter().enumerate() {
            out.push_str(&format!("\n{} {} \"{}\"", n + 1, one_line(&item.role), one_line(&item.text)));
            if !item.state.is_empty() {
                out.push_str(&format!(" [{}]", one_line(&item.state.join(", "))));
            }
            if let Some(value) = &item.value {
                out.push_str(&format!(" = \"{}\"", one_line(value)));
            }
        }
        if self.more > 0 {
            out.push_str(&format!("\n({} more; scroll to see them)", self.more));
        }
        out
    }

    fn at(&self, x: i32, y: i32) -> Option<&Item> {
        let mut here: Vec<&Item> = self.items.iter().filter(|i| i.holds(x, y)).collect();
        here.sort_by_key(|i| i.area());
        here.iter().find(|i| i.acts()).or(here.first()).copied()
    }

    /// The one thing called `wanted`: the whole name, then its beginning, then
    /// a part of it. What can be pressed goes before what can only be read.
    fn named(&self, wanted: &str) -> std::result::Result<&Item, &'static str> {
        let wanted = wanted.trim().to_lowercase();
        let tests: [fn(&str, &str) -> bool; 3] = [|t, w| t == w, |t, w| t.starts_with(w), |t, w| t.contains(w)];
        for test in tests {
            let found: Vec<&Item> = self.items.iter().filter(|i| test(&i.text.trim().to_lowercase(), &wanted)).collect();
            let pressed: Vec<&Item> = found.iter().copied().filter(|i| i.acts()).collect();
            match if pressed.is_empty() { found } else { pressed }.as_slice() {
                [] => {}
                [one] => return Ok(one),
                _ => return Err("many"),
            }
        }
        Err("no_name")
    }

    fn spot<'a>(&'a self, item: Option<&'a Item>, titles: &'a [&'a str], dialog: &'a [&'a str]) -> PhoneSpot<'a> {
        PhoneSpot {
            package: &self.package,
            titles,
            dialog,
            role: item.map_or("", |i| i.role.as_str()),
            label: item.map_or("", Item::judged),
        }
    }

    fn titles(&self) -> Vec<&str> {
        let headings = self.items.iter().filter(|i| i.role == "heading").take(4);
        // many apps do not mark their page title as one: the first lines are it
        let first = self.items.iter().take(3).filter(|i| i.role == "text");
        std::iter::once(self.title.as_str()).chain(headings.chain(first).map(|i| i.text.as_str())).collect()
    }

    fn dialog(&self) -> Vec<&str> {
        let all = self.items.iter().filter(|i| i.role != "field").map(|i| i.text.as_str());
        all.take(if self.items.len() <= DIALOG { DIALOG } else { 0 }).collect()
    }
}

/// What each phone showed last, by its id.
#[derive(Default)]
pub(crate) struct Screens(Mutex<HashMap<String, Screen>>);

impl Screens {
    fn last(&self, phone: &str) -> Option<Screen> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).get(phone).cloned()
    }

    fn keep(&self, phone: &str, screen: Option<Screen>) {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match screen {
            Some(screen) => drop(all.insert(phone.to_string(), screen)),
            None => drop(all.remove(phone)),
        }
    }
}

fn denied(msg: impl Into<String>) -> KratosError {
    KratosError::Denied(msg.into())
}

/// The control op a word means, `None` for every other op of `phone_link`.
pub(crate) fn control_op(op: &str) -> Option<&'static str> {
    let op = match op {
        "read_screen" | "look" | "see" | "snapshot" => "screen",
        "click" | "press" => "tap",
        "hold" | "long_tap" | "long_click" => "long_press",
        "write" | "enter_text" | "fill" => "type",
        "swipe" => "scroll",
        "go_back" => "back",
        "go_home" | "home_screen" => "home",
        "recent_apps" | "overview" | "app_switcher" => "recents",
        op => op,
    };
    kratos_core::phone::CONTROL_OPS.iter().find(|o| **o == op).copied()
}

/// The phone a step is for: the one named, else the only one that is there.
fn phone_for(port: &dyn PhonePort, a: &Args) -> Result<PhoneRow> {
    let phones = port.phones().map_err(denied)?;
    // a phone may use itself through this PC, never another one
    if autopilot::current() == autopilot::Origin::Phone && phones.len() > 1 {
        return Err(denied("a phone cannot use another phone; ask at the PC"));
    }
    let phone = match a.any_str(&["phone", "device"]) {
        Some(wanted) => super::phone::named(&phones, &wanted)?.clone(),
        None => {
            let mut there = phones.iter().filter(|p| p.online);
            match (there.next(), there.next()) {
                (Some(one), None) => one.clone(),
                (Some(_), Some(_)) => {
                    let mut able = phones.iter().filter(|p| p.online && p.platform != "ios");
                    match (able.next(), able.next()) {
                        (Some(one), None) => one.clone(),
                        _ => return Err(denied("more than one phone is connected; say which one")),
                    }
                }
                (None, _) if phones.is_empty() => return Err(denied("no phone is paired yet; say \"pair my phone\"")),
                (None, _) => return Err(denied("the phone is not connected right now; open KRATOS on it once")),
            }
        }
    };
    if phone.platform == "ios" {
        return Err(denied(format!("{} is an iPhone, and Apple does not let any app use the others on it", phone.name)));
    }
    if port.can(&phone.id, "tap") == Some(false) {
        return Err(denied(format!("KRATOS on {} is too old to be used from here; update the app on the phone", phone.name)));
    }
    Ok(phone)
}

/// The sentence for each reason a phone gives. Its own words stay out: only
/// these fixed ones may stand outside the quoted screen.
pub(super) fn reason(why: &str) -> &'static str {
    match why {
        "control_off" => {
            "KRATOS control is off on the phone. Tap the message from KRATOS there, or open Settings, Accessibility, KRATOS control, and turn it on."
        }
        "locked" => "The phone is locked or its screen is off. Unlock it first; I never unlock it.",
        "stopped" => "Stop was pressed on the phone, so I stopped using it.",
        "no_sign" => "KRATOS may not show notifications on the phone, and I only use it with my sign and Stop on its screen. Allow them there: KRATOS, Settings, Notifications.",
        "stale" => "That is not on the phone's screen any more. This is what it shows now.",
        "private" => "This is a banking, payment or password app. I do not read or use those.",
        "own" => "KRATOS itself is open on the phone. Only you can use its own screens.",
        "covered" => "Something else lies over that place on the phone now, so I pressed nothing.",
        "greyed" => "That is greyed out on the phone right now.",
        "password" => "That is a password field. I never fill those in.",
        "no_field" => "There is no text field on the phone's screen.",
        "which_field" => "There is more than one text field. Say which one by its number.",
        "not_field" => "That is not a text field.",
        "no_text" => "The app did not take the text.",
        "no_enter" => "The text is in, but this app has no key to confirm it. Tap its button.",
        "no_scroll" => "There is nothing to scroll that way.",
        "no_press" => "The app did not take the tap.",
        "slow" => "The phone took too long for that step. Look at the screen again.",
        "blind" => "The numbers are from an older look at the phone. This is what it shows now.",
        "no_number" => "There is no such number on the phone's screen.",
        "no_name" => "Nothing on the phone's screen is called that.",
        "many" => "More than one thing on the phone is called that. Say its number.",
        _ => "The phone could not do that.",
    }
}

/// Ask the phone and remember what it shows then.
fn ask(e: &CapabilityEngine, port: &dyn PhonePort, phone: &PhoneRow, op: &str, args: Value) -> Result<PhoneAnswer> {
    let fence = kratos_core::fence::armed_epoch();
    let cancelled = || fence.as_ref().is_some_and(|(gate, epoch)| kratos_core::fence::cancelled_reason(gate, *epoch).is_some());
    let answer = port.send(Some(&phone.id), op, args, &cancelled).map_err(denied)?;
    keep(e, phone, &answer.data);
    Ok(answer)
}

fn keep(e: &CapabilityEngine, phone: &PhoneRow, data: &Value) {
    let screen = data.get("screen").and_then(|s| serde_json::from_value::<Screen>(s.clone()).ok());
    if screen.is_some() {
        // somebody else's words: Autopilot skips nothing for a while
        e.ctx.gate.note_untrusted();
    }
    e.phone_screens.keep(&phone.id, screen);
}

/// The result of a step: what happened in one fixed sentence, and the screen
/// as quoted data.
fn report(e: &CapabilityEngine, phone: &PhoneRow, answer: &PhoneAnswer, did: &str) -> CapabilityOutcome {
    let screen = e.phone_screens.last(&phone.id);
    let changed = answer.data.get("changed").and_then(Value::as_bool);
    let why = answer.data.get("why").and_then(Value::as_str).unwrap_or("");
    let hidden = screen.as_ref().and_then(|s| s.hidden.as_deref());
    let mut said: Vec<&str> = Vec::new();
    if answer.ok && !did.is_empty() {
        said.push(did);
    }
    if !answer.ok || !why.is_empty() {
        said.push(reason(why));
    } else if let Some(hidden) = hidden {
        said.push(reason(hidden));
    } else if changed == Some(false) {
        said.push("Nothing on the phone's screen changed. Look before you try it again.");
    } else if did.is_empty() {
        said.push("This is what the phone shows.");
    }
    let mut data = json!({});
    if let Some(screen) = &screen {
        data["screen"] = kratos_connectors::safety::wrap_untrusted("phone screen", &screen.text(), None);
    }
    if let Some(changed) = changed {
        data["changed"] = json!(changed);
        data["verify"] = json!({ "status": if changed { "observed" } else { "uncertain" } });
    }
    if !why.is_empty() {
        data["why"] = json!(why);
    }
    CapabilityOutcome { ok: answer.ok, summary: said.join(" "), data, needs_confirmation: false }
}

/// The phone may only be used for its owner: at this PC, or from that phone.
fn owner_only() -> Result<()> {
    let origin = autopilot::current();
    if origin.is_local_user() || origin == autopilot::Origin::Phone {
        return Ok(());
    }
    Err(denied("only you can have me use the apps on your phone, at this PC or from the phone; nothing that runs by itself or comes from outside may"))
}

/// Another op opened something, and the phone showed what came up. Anybody
/// else than the owner hears that it opened, not what it shows.
pub(super) fn opened(e: &CapabilityEngine, id: Option<&str>, answer: &PhoneAnswer, did: &str) -> Option<CapabilityOutcome> {
    answer.data.get("screen")?;
    let port = e.phone_port().ok()?;
    let phones = port.phones().ok()?;
    let phone = phones.iter().find(|p| id.map_or(p.online, |id| p.id == id))?.clone();
    if owner_only().is_err() || (autopilot::current() == autopilot::Origin::Phone && phones.len() > 1) {
        return Some(CapabilityOutcome::with_data(did, json!({})));
    }
    keep(e, &phone, &answer.data);
    Some(report(e, &phone, answer, did))
}

/// What a step is aimed at.
enum Aim {
    Item(Item),
    Point(i32, i32),
    /// The page itself.
    Page,
}

fn whole(a: &Args, keys: &[&str]) -> Option<usize> {
    keys.iter().find_map(|k| a.u64(k)).and_then(|n| usize::try_from(n).ok())
}

const NUMBER: &[&str] = &["n", "number", "id", "index"];

/// Work out what the caller means on `screen`. `Err` is the reason it is not there.
fn aim(op: &str, a: &Args, screen: &Screen) -> Result<std::result::Result<Aim, &'static str>> {
    if let Some(n) = whole(a, NUMBER) {
        let item = n.checked_sub(1).and_then(|i| screen.items.get(i));
        return Ok(item.cloned().map(Aim::Item).ok_or("no_number"));
    }
    let name = if op == "type" { a.any_str(&["field", "into", "name", "label"]) } else { a.any_str(&["text", "name", "label", "target"]) };
    if let Some(name) = name.filter(|_| op != "scroll") {
        return Ok(screen.named(&name).cloned().map(Aim::Item));
    }
    match (whole(a, &["x"]), whole(a, &["y"])) {
        (Some(x @ 0..=1000), Some(y @ 0..=1000)) if op != "type" => Ok(Ok(Aim::Point(x as i32, y as i32))),
        (None, None) if op == "scroll" => Ok(Ok(Aim::Page)),
        // the field with the cursor, else the only one: named here, so that what is judged is what is filled in
        (None, None) if op == "type" => {
            let fields: Vec<&Item> = screen.items.iter().filter(|i| i.role == "field").collect();
            let focused = fields.iter().find(|i| i.state.iter().any(|s| s == "focused"));
            Ok(match (focused, fields.as_slice()) {
                (Some(field), _) | (None, [field]) => Ok(Aim::Item((*field).clone())),
                (None, []) => Err("no_field"),
                _ => Err("which_field"),
            })
        }
        (None, None) => Err(denied("say what to tap: its number, its text, or x and y from 0 to 1000")),
        _ => Err(denied("x and y go from 0 to 1000; for text give the number of the field")),
    }
}

/// `screen`, `tap`, `long_press`, `type`, `scroll`, `back`, `home`, `recents`.
pub(super) fn control(e: &CapabilityEngine, op: &'static str, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    owner_only()?;
    let port = e.phone_port()?;
    let phone = phone_for(port.as_ref(), a)?;
    let port = port.as_ref();
    if op == "screen" {
        let answer = ask(e, port, &phone, op, json!({}))?;
        return Ok(report(e, &phone, &answer, ""));
    }
    // a run that was stopped, or that the owner took over from, touches nothing on the phone either
    let (_fence, _) = kratos_core::fence::arm_now(&e.ctx.gate);
    kratos_core::fence::check()?;
    if matches!(op, "back" | "home" | "recents") {
        let answer = ask(e, port, &phone, op, json!({}))?;
        let did = match op {
            "back" => "Went back.",
            "home" => "Went to the home screen.",
            _ => "Opened the recent apps.",
        };
        return Ok(report(e, &phone, &answer, did));
    }
    if confirmed {
        if let Some(pin) = a.0.get("pin").filter(|p| p.is_object()) {
            // exactly what the card showed, or nothing: the phone answers `stale` when it does not fit any more
            let answer = ask(e, port, &phone, op, pin.clone())?;
            return Ok(report(e, &phone, &answer, done(op)));
        }
        // approved as part of something bigger (a macro): this step was on no card, so it is judged like any other
    }
    let number = whole(a, NUMBER);
    let mut screen = match e.phone_screens.last(&phone.id) {
        Some(screen) => screen,
        None => {
            let answer = ask(e, port, &phone, "screen", json!({}))?;
            if !answer.ok {
                return Ok(report(e, &phone, &answer, ""));
            }
            // a number means a line somebody read, and nobody has read this list yet
            if number.is_some() {
                return Ok(refuse(e, &phone, "blind"));
            }
            e.phone_screens.last(&phone.id).unwrap_or_default()
        }
    };
    if screen.hidden.is_none() {
        if let Err(first) = aim(op, a, &screen)? {
            // the screen may have moved on since that list: look once more
            let answer = ask(e, port, &phone, "screen", json!({}))?;
            if !answer.ok {
                return Ok(report(e, &phone, &answer, ""));
            }
            if number.is_some() {
                return Ok(refuse(e, &phone, first));
            }
            screen = e.phone_screens.last(&phone.id).unwrap_or_default();
        }
    }
    if let Some(hidden) = &screen.hidden {
        return Ok(refuse(e, &phone, if hidden == "own" { "own" } else { "private" }));
    }
    let aimed = match aim(op, a, &screen)? {
        Ok(aimed) => aimed,
        Err(why) => return Ok(refuse(e, &phone, why)),
    };
    step(e, port, &phone, op, a, &screen, aimed)
}

/// The reasons that say for sure that nothing was pressed. After a Stop or a
/// lock in the middle of a step the message may have gone.
const UNTOUCHED: &[&str] = &[
    "stale",
    "covered",
    "greyed",
    "which_field",
    "not_field",
    "password",
    "no_text",
    "no_enter",
    "no_press",
    "control_off",
    "no_sign",
    "private",
    "own",
];

fn done(op: &str) -> &'static str {
    match op {
        "tap" => "Tapped it on the phone.",
        "long_press" => "Pressed and held it on the phone.",
        "type" => "Typed it on the phone.",
        _ => "Scrolled on the phone.",
    }
}

/// Judge one step on `screen` and do it, or file its card.
fn step(
    e: &CapabilityEngine,
    port: &dyn PhonePort,
    phone: &PhoneRow,
    op: &'static str,
    a: &Args,
    screen: &Screen,
    aimed: Aim,
) -> Result<CapabilityOutcome> {
    let item = match &aimed {
        Aim::Item(item) => Some(item),
        Aim::Point(x, y) => screen.at(*x, *y),
        Aim::Page => None,
    };
    let mut args = json!({ "app": screen.package });
    match &aimed {
        Aim::Item(item) => {
            args["item"] = json!(item);
            if gate::is_plain_yes(&item.text) {
                args["mark"] = json!(screen.mark);
            }
        }
        Aim::Point(x, y) => {
            (args["x"], args["y"]) = (json!(x), json!(y));
            args["over"] = json!(item.map_or("", |i| i.text.as_str()));
        }
        Aim::Page => {}
    }
    let label = item.map_or("", |i| i.text.as_str());
    // the card is for the owner's eyes: there the phone's words are shown, as a quote
    let shown = if label.trim().is_empty() {
        "a spot the phone has no name for".to_string()
    } else {
        format!("\"{}\"", crate::host::truncate(&one_line(label), 60))
    };
    let (titles, dialog, top) = (screen.titles(), screen.dialog(), screen.top());
    let spot = screen.spot(item, &titles, &dialog);
    let typed: Vec<&str> = screen.items.iter().filter(|i| i.role == "field").filter_map(|i| i.value.as_deref()).collect();
    let typed = typed.join(" ");
    let open = Open { app: &screen.app, top: &top, label, typed: &typed };
    let leave_for = |kind| e.phone_words.look(e, kind, &open);
    let (message, call) = (leave_for(Kind::Message), leave_for(Kind::Call));
    let leave = PhoneLeave { message: message.is_some(), call: call.is_some() };
    let judge = |leave: PhoneLeave, enter: bool| match op {
        "type" => gate::judge_phone_typing(&spot, enter, leave),
        "scroll" => Verdict::Free,
        _ => gate::judge_phone_press(&spot, leave),
    };
    let mut enter = false;
    let card = match op {
        "type" => {
            let text =
                a.raw_str("text").or_else(|| a.raw_str("value")).filter(|t| !t.is_empty()).ok_or_else(|| denied("say what to type"))?;
            if text.chars().count() > MAX_TYPED {
                return Err(denied("that is too long to type on a phone"));
            }
            enter = a.bool("enter").or_else(|| a.bool("submit")).unwrap_or(false);
            args["text"] = json!(text);
            args["add"] = json!(a.bool("add").or_else(|| a.bool("append")).unwrap_or(false));
            args["enter"] = json!(enter);
            format!("Type{} on the phone, in {}: {}", if enter { " and confirm" } else { "" }, one_line(screen.name()), one_line(&text))
        }
        "scroll" => {
            let direction = a.any_str(&["direction", "dir", "to"]).unwrap_or_else(|| "down".into()).to_lowercase();
            if !matches!(direction.as_str(), "up" | "down" | "left" | "right") {
                return Err(denied("scroll up, down, left or right"));
            }
            args["direction"] = json!(direction);
            String::new()
        }
        _ => {
            // a message goes out with what stands in its field: the card shows that too
            let with = if typed.is_empty() {
                String::new()
            } else {
                format!(", with \"{}\" typed in", crate::host::truncate(&one_line(&typed), 160))
            };
            let what = if op == "tap" { "Tap" } else { "Press and hold" };
            format!("{what} {shown} on the phone, in {}{with}", one_line(screen.name()))
        }
    };
    match judge(leave, enter) {
        Verdict::Free => {}
        Verdict::Refused(why) => return Err(denied(why)),
        Verdict::Confirm(hold) => {
            if screen.package.trim().is_empty() || screen.mark.trim().is_empty() {
                return Err(denied("the phone did not say which app that is, so I cannot ask you about it; try again in a moment"));
            }
            args["mark"] = json!(screen.mark);
            args["held"] = json!(true);
            let pinned = json!({ "op": op, "phone": phone.id, "label": label, "pin": args });
            if let Some(mut pending) = e.confirm_hold(false, "phone_link", &pinned, card, hold) {
                // the owner reads the card; the model hears that it waits, not what the phone calls it
                if pending.needs_confirmation && !super::is_probe_pending(&pending) {
                    let said = "Awaiting your confirmation in the HUD: a step on the phone";
                    pending.summary = said.into();
                    pending.data["summary"] = json!("a step on the phone");
                    pending.data["reason"] = json!("");
                }
                return Ok(pending);
            }
        }
    }
    // a leave is spent by the step that would have waited without it, and once
    let spent: Vec<Leave> = [(message, PhoneLeave { message: false, ..leave }), (call, PhoneLeave { call: false, ..leave })]
        .into_iter()
        .filter_map(|(given, without)| given.filter(|_| judge(without, enter) != Verdict::Free))
        .collect();
    spent.iter().for_each(|l| e.phone_words.spend(l));
    // an error leaves it spent: nobody knows whether the message went
    let answer = ask(e, port, phone, op, args)?;
    let why = answer.data.get("why").and_then(Value::as_str).unwrap_or("");
    if !answer.ok && UNTOUCHED.contains(&why) {
        spent.iter().for_each(|l| e.phone_words.give_back(l));
    }
    Ok(report(e, phone, &answer, done(op)))
}

/// Nothing was done; the screen as it is now goes along.
fn refuse(e: &CapabilityEngine, phone: &PhoneRow, why: &str) -> CapabilityOutcome {
    let answer = PhoneAnswer { ok: false, text: String::new(), data: json!({ "why": why }) };
    report(e, phone, &answer, "")
}

#[cfg(test)]
#[path = "phone_screen_tests.rs"]
mod tests;
