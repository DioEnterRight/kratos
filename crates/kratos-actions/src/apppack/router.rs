//! Utterance → pack action, without a model round-trip.
//!
//! The router recognises a fixed set of sentence shapes (English and common
//! Hinglish) and scores each match. Only matches at or above
//! [`LOCAL_THRESHOLD`] become reflexes; anything vaguer is left to the
//! language model, which can still reach every action through the
//! `app_action` tool. Shapes, in priority order:
//!
//! 1. a skill's name ("work mode", "start study mode");
//! 2. "teach skill X: step, then step" when every step parses locally;
//! 3. a Settings page ("volume settings", "bluetooth settings kholo");
//! 4. a folder ("open downloads folder", "downloads folder kholo");
//! 5. parameterised deep links with the app named ("search amazon for
//!    earbuds", "amazon pe earbuds dhundo", "directions to pune",
//!    "translate good morning to hindi", "calculate 12 times 5");
//! 6. an action of a named app ("new tab in edge", "pause the video on youtube");
//! 7. opening a pack app the classic launcher does not know ("open device manager");
//! 8. Control Panel items ("open credential manager");
//! 9. a known action phrase alone ("new incognito window", "next tab",
//!    "snap left"). Keys go to the app in front that knows the action: the
//!    phrase names no app, so no app in the background is brought up for it.
//!
//! An action that needs a parameter the sentence does not give is never
//! routed; the model can ask or work it out.

use super::{norm_phrase, pack, skills, AppAction, AppProfile, Kind};
use crate::intent::Intent;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Matches at or above this confidence run locally.
pub const LOCAL_THRESHOLD: f32 = 0.8;

/// A routed pack action.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    /// `None`: the action is shared by several apps; the foreground decides.
    pub app: Option<String>,
    pub action: String,
    pub params: BTreeMap<String, String>,
    pub confidence: f32,
}

/// What the router understood.
#[derive(Debug, Clone, PartialEq)]
pub enum Routed {
    Action(Route),
    /// Run a skill by name.
    Skill(String),
    /// Save a new skill (after a HUD confirmation).
    Teach {
        name: String,
        steps: Vec<skills::SkillStep>,
    },
}

impl Routed {
    pub fn confidence(&self) -> f32 {
        match self {
            Routed::Action(r) => r.confidence,
            Routed::Skill(_) | Routed::Teach { .. } => 0.95,
        }
    }
}

const HINGLISH_SUFFIXES: &[&str] = &[
    " kholo",
    " khol do",
    " kholna",
    " khol",
    " dikhao",
    " dikha do",
    " open karo",
    " open kar do",
    " chalao",
    " chala do",
    " start karo",
    " karo",
    " kar do",
    " kardo",
    " kijiye",
    " dabao",
];

fn strip_hinglish(t: &str) -> (&str, bool) {
    for s in HINGLISH_SUFFIXES {
        if let Some(rest) = t.strip_suffix(s) {
            return (rest.trim(), true);
        }
    }
    (t, false)
}

fn strip_verb(t: &str) -> (&str, Option<&'static str>) {
    for v in ["open up ", "open ", "launch ", "start ", "fire up ", "go to ", "navigate to ", "show me ", "show ", "take me to "] {
        if let Some(rest) = t.strip_prefix(v) {
            return (rest.trim(), Some(v.trim()));
        }
    }
    (t, None)
}

fn strip_articles(t: &str) -> &str {
    let mut t = t.trim();
    for a in ["the ", "my ", "a "] {
        if let Some(rest) = t.strip_prefix(a) {
            t = rest.trim();
        }
    }
    t
}

fn action(app: Option<&str>, action: &str, params: BTreeMap<String, String>, confidence: f32) -> Routed {
    Routed::Action(Route { app: app.map(str::to_string), action: action.to_string(), params, confidence })
}

/// Can run as it is: every parameter it has is optional.
fn ready(a: &AppAction) -> bool {
    a.id != "open" && !a.step.params().iter().any(|p| p.required)
}

/// An action of `app` by id, label or phrase that needs nothing more said.
fn ready_action<'a>(app: &'a AppProfile, phrase: &str) -> Option<&'a AppAction> {
    app.find_action(phrase).filter(|a| ready(a))
}

fn one(k: &str, v: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    m.insert(k.to_string(), v.trim().to_string());
    m
}

// ---------------------------------------------------------------------------
// Indexes
// ---------------------------------------------------------------------------

/// Spoken names of Settings pages → action id.
fn settings_index() -> &'static HashMap<String, String> {
    static IDX: OnceLock<HashMap<String, String>> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut m: HashMap<String, String> = HashMap::new();
        for (spoken, id) in SETTINGS_SYNONYMS {
            m.insert((*spoken).to_string(), (*id).to_string());
        }
        if let Some(app) = pack().app("settings") {
            for a in &app.actions {
                if a.id == "open" || a.note.is_some() {
                    continue;
                }
                let label = norm_phrase(&a.label);
                let names: Vec<String> = match a.group.as_deref() {
                    Some("Ease of access") => vec![format!("accessibility {label}"), format!("ease of access {label}")],
                    Some("Privacy") => vec![format!("{label} privacy"), format!("privacy {label}")],
                    Some("Mixed reality") => vec![label.clone()],
                    _ => vec![label.clone(), a.id.replace('_', " ")],
                };
                for n in names {
                    m.entry(n).or_insert_with(|| a.id.clone());
                }
            }
        }
        m
    })
}

/// Hand-written spoken names for Settings pages (they win over labels).
const SETTINGS_SYNONYMS: &[(&str, &str)] = &[
    ("volume", "sound"),
    ("audio", "sound"),
    ("speaker", "sound"),
    ("speakers", "sound"),
    ("volume mixer", "apps_volume"),
    ("app volume", "apps_volume"),
    ("sound devices", "sound_devices"),
    ("wifi", "network_wifi"),
    ("wi-fi", "network_wifi"),
    ("wi fi", "network_wifi"),
    ("internet", "network_status"),
    ("network", "network_status"),
    ("hotspot", "network_mobilehotspot"),
    ("mobile hotspot", "network_mobilehotspot"),
    ("airplane mode", "network_airplanemode"),
    ("flight mode", "network_airplanemode"),
    ("ethernet", "network_ethernet"),
    ("vpn", "network_vpn"),
    ("proxy", "network_proxy"),
    ("dark mode", "personalization_colors"),
    ("light mode", "personalization_colors"),
    ("colors", "personalization_colors"),
    ("colours", "personalization_colors"),
    ("accent color", "personalization_colors"),
    ("wallpaper", "personalization_background"),
    ("background", "personalization_background"),
    ("desktop background", "personalization_background"),
    ("start menu", "personalization_start"),
    ("touch keyboard", "personalization_touchkeyboard"),
    ("installed apps", "appsfeatures"),
    ("apps", "appsfeatures"),
    ("uninstall apps", "appsfeatures"),
    ("startup apps", "startupapps"),
    ("startup", "startupapps"),
    ("date and time", "dateandtime"),
    ("date time", "dateandtime"),
    ("time", "dateandtime"),
    ("clock", "dateandtime"),
    ("time zone", "dateandtime"),
    ("language", "regionlanguage"),
    ("languages", "regionlanguage"),
    ("keyboard language", "keyboard"),
    ("region", "regionformatting"),
    ("touchpad", "devices_touchpad"),
    ("trackpad", "devices_touchpad"),
    ("mouse", "mousetouchpad"),
    ("printer", "printers"),
    ("printers", "printers"),
    ("scanner", "printers"),
    ("game mode", "gaming_gamemode"),
    ("game bar", "gaming_gamebar"),
    ("gaming", "gaming_gamebar"),
    ("clipboard", "clipboard"),
    ("storage sense", "storagepolicies"),
    ("storage", "storagesense"),
    ("disk space", "storagesense"),
    ("nearby sharing", "crossdevice"),
    ("shared experiences", "crossdevice"),
    ("remote desktop", "remotedesktop"),
    ("recovery", "recovery"),
    ("reset this pc", "recovery"),
    ("activation", "activation"),
    ("windows activation", "activation"),
    ("developer mode", "developers"),
    ("developer", "developers"),
    ("for developers", "developers"),
    ("windows security", "windowsdefender"),
    ("security", "windowsdefender"),
    ("troubleshoot", "troubleshoot"),
    ("troubleshooter", "troubleshoot"),
    ("sign in", "signinoptions"),
    ("sign-in", "signinoptions"),
    ("sign in options", "signinoptions"),
    ("password", "signinoptions"),
    ("pin", "signinoptions"),
    ("windows hello", "signinoptions"),
    ("account", "yourinfo"),
    ("accounts", "yourinfo"),
    ("my account", "yourinfo"),
    ("email accounts", "emailandaccounts"),
    ("location", "privacy_location"),
    ("camera privacy", "privacy_webcam"),
    ("camera", "privacy_webcam"),
    ("webcam", "privacy_webcam"),
    ("microphone", "privacy_microphone"),
    ("mic", "privacy_microphone"),
    ("graphics", "display_advancedgraphics"),
    ("gpu", "display_advancedgraphics"),
    ("display", "display"),
    ("screen", "display"),
    ("resolution", "display"),
    ("brightness", "display"),
    ("scaling", "display"),
    ("night light", "nightlight"),
    ("blue light", "nightlight"),
    ("focus", "quiethours"),
    ("focus assist", "quiethours"),
    ("do not disturb", "quiethours"),
    ("notifications", "notifications"),
    ("speech", "speech"),
    ("typing", "typing"),
    ("autocorrect", "typing"),
    ("pen", "pen"),
    ("autoplay", "autoplay"),
    ("usb", "usb"),
    ("bluetooth", "bluetooth"),
    ("bluetooth devices", "bluetooth"),
    ("devices", "connecteddevices"),
    ("phone", "mobile_devices"),
    ("phone link", "mobile_devices"),
    ("default apps", "defaultapps"),
    ("optional features", "optionalfeatures"),
    ("video playback", "videoplayback"),
    ("multitasking", "multitasking"),
    ("snap", "multitasking"),
    ("about", "about"),
    ("about pc", "about"),
    ("pc info", "about"),
    ("power", "powersleep"),
    ("sleep", "powersleep"),
    ("power and sleep", "powersleep"),
    ("battery", "batterysaver"),
    ("battery saver", "batterysaver"),
    ("energy saver", "batterysaver"),
    ("update", "windowsupdate"),
    ("updates", "windowsupdate"),
    ("windows update", "windowsupdate"),
    ("update history", "windowsupdate_history"),
    ("active hours", "windowsupdate_activehours"),
    ("advanced update options", "windowsupdate_options"),
    ("optional updates", "windowsupdate_optionalupdates"),
    ("delivery optimization", "delivery_optimization"),
    ("find my device", "findmydevice"),
    ("device encryption", "deviceencryption"),
    ("encryption", "deviceencryption"),
    ("themes", "themes"),
    ("theme", "themes"),
    ("fonts", "fonts"),
    ("lock screen", "lockscreen"),
    ("taskbar", "taskbar"),
    ("personalization", "personalization"),
    ("personalisation", "personalization"),
    ("privacy", "privacy"),
    ("narrator", "easeofaccess_narrator"),
    ("magnifier", "easeofaccess_magnifier"),
    ("high contrast", "easeofaccess_highcontrast"),
    ("contrast themes", "easeofaccess_highcontrast"),
    ("captions", "easeofaccess_closedcaptioning"),
    ("closed captions", "easeofaccess_closedcaptioning"),
    ("subtitles", "easeofaccess_closedcaptioning"),
    ("text size", "easeofaccess_display"),
    ("mouse pointer", "easeofaccess_mousepointer"),
    ("cursor", "easeofaccess_mousepointer"),
    ("color filters", "easeofaccess_colorfilter"),
    ("accessibility", "easeofaccess_display"),
    ("ease of access", "easeofaccess_display"),
    ("search", "search"),
    ("windows search", "search"),
    ("family", "family_group"),
    ("backup", "backup"),
    ("sync", "sync"),
    ("work or school", "workplace"),
];

/// Folder names → action id of the `folders` app.
fn folder_index() -> &'static HashMap<String, String> {
    static IDX: OnceLock<HashMap<String, String>> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut m = HashMap::new();
        if let Some(app) = pack().app("folders") {
            for a in &app.actions {
                m.entry(norm_phrase(&a.label)).or_insert_with(|| a.id.clone());
                m.entry(a.id.replace('_', " ")).or_insert_with(|| a.id.clone());
                for s in &a.say {
                    m.entry(s.clone()).or_insert_with(|| a.id.clone());
                }
            }
        }
        m
    })
}

/// Folders a bare "open X" may mean (without the word "folder").
const BARE_FOLDERS: &[&str] = &[
    "downloads",
    "documents",
    "desktop",
    "pictures",
    "music",
    "videos",
    "screenshots",
    "recycle bin",
    "this pc",
    "my computer",
    "appdata",
    "startup folder",
    "temp folder",
    "fonts folder",
    "recent files",
];

/// Control Panel item names → action id.
fn control_index() -> &'static HashMap<String, String> {
    static IDX: OnceLock<HashMap<String, String>> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut m = HashMap::new();
        if let Some(app) = pack().app("control_panel") {
            for a in app.actions.iter().filter(|a| a.id != "open") {
                m.entry(norm_phrase(&a.label)).or_insert_with(|| a.id.clone());
                for s in &a.say {
                    m.entry(s.clone()).or_insert_with(|| a.id.clone());
                }
            }
        }
        m
    })
}

/// Spoken action phrases → (app index, action id), for apps whose actions
/// are not Settings pages, folders or Control Panel items.
fn phrase_index() -> &'static HashMap<String, Vec<(usize, String)>> {
    static IDX: OnceLock<HashMap<String, Vec<(usize, String)>>> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut m: HashMap<String, Vec<(usize, String)>> = HashMap::new();
        for (i, app) in pack().apps.iter().enumerate() {
            if matches!(app.kind, Kind::Settings | Kind::Folder) || app.id == "control_panel" {
                continue;
            }
            for a in app.actions.iter().filter(|a| a.id != "open") {
                let mut phrases = vec![norm_phrase(&a.label)];
                phrases.extend(a.say.iter().cloned());
                for p in phrases {
                    let list = m.entry(p).or_default();
                    if !list.iter().any(|(j, id)| *j == i && *id == a.id) {
                        list.push((i, a.id.clone()));
                    }
                }
            }
        }
        m
    })
}

/// Action ids whose keys do something else, or act on something else, in
/// another app: "close the workbook" must not close the browser in front.
const APP_SPECIFIC: &[&str] = &[
    "calculate",
    "calendar",
    "chat",
    "clear_data",
    "close_window",
    "comment",
    "copy",
    "delete",
    "go_to",
    "group",
    "new_file",
    "open_file",
    "record",
    "save",
    "save_all",
    "search",
    "stop",
    "ungroup",
];

/// Resolve a phrase to an action: one app, or several sharing one action id.
fn phrase_route(phrase: &str) -> Option<Routed> {
    let hits = phrase_index().get(phrase)?;
    let first = &hits.first()?.1;
    if hits.iter().any(|(_, id)| id != first) {
        return None;
    }
    let apps = &pack().apps;
    if hits.iter().any(|(i, id)| !apps[*i].action(id).is_some_and(ready)) {
        return None;
    }
    if hits.len() > 1 {
        return Some(action(None, first, BTreeMap::new(), 0.85));
    }
    let app = &apps[hits[0].0];
    if app.global || !app.action(first).is_some_and(|a| a.step.is_input()) {
        return Some(action(Some(&app.id), first, BTreeMap::new(), 0.9));
    }
    // The user did not name the app, so its keys only go to the window in front.
    let takers = pack().apps_with(first);
    let shared = takers.len() > 1;
    let same_everywhere =
        !APP_SPECIFIC.contains(&first.as_str()) && takers.iter().all(|a| a.action(first).is_some_and(|x| x.step.is_input()));
    (!shared || same_everywhere).then(|| action(None, first, BTreeMap::new(), 0.85))
}

// ---------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------

fn settings_shape(t: &str) -> Option<Routed> {
    // the classic computer_settings reflex keeps the exact forms it owns
    let legacy = crate::intent::SETTINGS_PAGES.iter().any(|p| {
        t == format!("{p} settings")
            || t == format!("open {p} settings")
            || t == format!("open the {p} settings")
            || t == format!("show {p} settings")
    });
    if legacy {
        return None;
    }
    let (body, _) = strip_hinglish(t);
    // "start menu settings": the page itself may begin with a verb
    let id = settings_page(body).or_else(|| settings_page(strip_verb(body).0))?;
    Some(action(Some("settings"), id, BTreeMap::new(), 0.95))
}

/// The Settings action a phrase such as "bluetooth settings" names.
fn settings_page(phrase: &str) -> Option<&'static String> {
    let body = strip_articles(phrase);
    let page = body
        .strip_suffix(" settings page")
        .or_else(|| body.strip_suffix(" settings"))
        .or_else(|| body.strip_suffix(" setting"))
        .or_else(|| body.strip_prefix("settings for "))
        .or_else(|| body.strip_prefix("settings of "))?
        .trim();
    let page = strip_articles(page).trim_start_matches("windows ").trim();
    settings_index().get(page).or_else(|| settings_index().get(&format!("windows {page}")))
}

fn folder_shape(t: &str, bare: bool) -> Option<Routed> {
    let (body, hinglish) = strip_hinglish(t);
    let (body, verb) = strip_verb(body);
    let body = strip_articles(body);
    if let Some(name) = body.strip_suffix(" folder") {
        let name = strip_articles(name);
        let id = folder_index().get(name).or_else(|| folder_index().get(&format!("{name} folder")))?;
        return Some(action(Some("folders"), id, BTreeMap::new(), 0.95));
    }
    let asked = verb == Some("open") || hinglish || body == "recent files";
    if bare && asked && BARE_FOLDERS.contains(&body) {
        let id = folder_index().get(body)?;
        return Some(action(Some("folders"), id, BTreeMap::new(), 0.9));
    }
    None
}

/// Apps that have a `search` deep link.
fn searchable(name: &str) -> Option<&'static AppProfile> {
    pack().app(name).filter(|a| a.action("search").is_some())
}

fn search_shape(t: &str) -> Option<Routed> {
    let q = |app: &AppProfile, query: &str| -> Option<Routed> {
        let query = query.trim().trim_start_matches("for ").trim();
        // Instagram's search is a hashtag page, and a hashtag has no spaces
        let query = if app.id == "instagram" { query.replace([' ', '#'], "") } else { query.to_string() };
        (!query.is_empty()).then(|| action(Some(&app.id), "search", one("q", &query), 0.95))
    };
    // search amazon for earbuds / search on amazon for earbuds
    for pre in ["search on ", "search in ", "search "] {
        if let Some(rest) = t.strip_prefix(pre) {
            if let Some((app, query)) = rest.split_once(" for ") {
                if let Some(app) = searchable(app) {
                    return q(app, query);
                }
            }
        }
    }
    // search earbuds on amazon / find earbuds on flipkart / look up rust on wikipedia / play lofi on spotify
    for pre in ["search for ", "search ", "find ", "look up ", "look for ", "play ", "show me "] {
        if let Some(rest) = t.strip_prefix(pre) {
            for sep in [" on ", " in "] {
                if let Some((query, app)) = rest.rsplit_once(sep) {
                    if let Some(app) = searchable(strip_articles(app)) {
                        // "show me trending on youtube" is a page, not a search
                        let page = (pre == "show me ")
                            .then(|| ready_action(app, query).or_else(|| ready_action(app, &format!("open {query}"))))
                            .flatten();
                        if let Some(a) = page {
                            return Some(action(Some(&app.id), &a.id, BTreeMap::new(), 0.95));
                        }
                        return q(app, query);
                    }
                }
            }
        }
    }
    // amazon pe earbuds dhundo / flipkart par shoes search karo / youtube music mein lofi chalao
    for verb in [" search karo", " search kar do", " dhundo", " dhoondo", " khojo", " search", " chalao", " bajao", " dikhao"] {
        if let Some(rest) = t.strip_suffix(verb) {
            for sep in [" pe ", " par ", " mein ", " me "] {
                if let Some((app, query)) = rest.split_once(sep) {
                    if let Some(app) = searchable(app) {
                        return q(app, query);
                    }
                }
                // earbuds amazon pe dhundo
                if let Some(head) = rest.strip_suffix(sep.trim_end()) {
                    if let Some((query, app)) = head.rsplit_once(' ') {
                        if let Some(app) = searchable(app) {
                            return q(app, query);
                        }
                    }
                }
            }
        }
    }
    // amazon search earbuds
    if let Some((app, query)) = t.split_once(" search ") {
        if let Some(app) = searchable(app) {
            return q(app, query);
        }
    }
    None
}

const LANGUAGES: &[(&str, &str)] = &[
    ("english", "en"),
    ("hindi", "hi"),
    ("spanish", "es"),
    ("french", "fr"),
    ("german", "de"),
    ("italian", "it"),
    ("portuguese", "pt"),
    ("russian", "ru"),
    ("japanese", "ja"),
    ("korean", "ko"),
    ("chinese", "zh-CN"),
    ("arabic", "ar"),
    ("bengali", "bn"),
    ("bangla", "bn"),
    ("tamil", "ta"),
    ("telugu", "te"),
    ("marathi", "mr"),
    ("gujarati", "gu"),
    ("punjabi", "pa"),
    ("kannada", "kn"),
    ("malayalam", "ml"),
    ("urdu", "ur"),
    ("nepali", "ne"),
    ("turkish", "tr"),
    ("dutch", "nl"),
];

/// "12 times 5", "100 divided by 4" → `12*5`, `100/4`; `None` unless the
/// result is purely arithmetic.
pub fn mathify(expr: &str) -> Option<String> {
    let mut e = format!(" {} ", expr.trim().to_lowercase());
    for (word, sym) in [
        (" multiplied by ", "*"),
        (" divided by ", "/"),
        (" times ", "*"),
        (" into ", "*"),
        (" x ", "*"),
        (" plus ", "+"),
        (" minus ", "-"),
        (" over ", "/"),
        (" percent ", "%"),
        (" point ", "."),
    ] {
        e = e.replace(word, sym);
    }
    let e: String = e.chars().filter(|c| !c.is_whitespace()).collect();
    let ok = !e.is_empty()
        && e.len() <= 64
        && e.chars().any(|c| c.is_ascii_digit())
        && e.chars().all(|c| c.is_ascii_digit() || "+-*/().%^".contains(c));
    ok.then_some(e)
}

/// One operator between two plain numbers. Calculator's standard mode works
/// strictly left to right and has no brackets, so anything longer typed into
/// it shows a wrong result; that is left to the model.
fn single_step(expr: &str) -> bool {
    let number = |n: &str| n.chars().any(|c| c.is_ascii_digit()) && n.chars().all(|c| c.is_ascii_digit() || c == '.');
    expr.split_once(['+', '-', '*', '/']).is_some_and(|(a, b)| number(a) && number(b))
}

/// "navigate to settings" opens something here; "navigate to pune" is a trip.
fn opens_here(place: &str) -> bool {
    let place = strip_articles(place);
    if place == "home" {
        return false;
    }
    let page = [" folder", " settings", " page", " tab", " website", " site", " app"].iter().any(|s| place.ends_with(s));
    let address = place.contains("://") || (place.contains('.') && !place.contains(' '));
    page || address
        || pack().app(place).is_some()
        || crate::apps::alias_for(place).is_some()
        || settings_index().contains_key(place)
        || folder_index().contains_key(place)
}

/// "this", "that page", "my clipboard": what to translate is on the screen,
/// not in the sentence.
fn points_at_something(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let pointing = ["this", "that", "it", "these", "those", "isko", "ise", "ye", "yeh", "usko", "use", "wo", "woh", "the", "my"];
    let thing = |w: &str| {
        matches!(
            w.trim_end_matches('s'),
            "page"
                | "text"
                | "sentence"
                | "paragraph"
                | "message"
                | "email"
                | "mail"
                | "article"
                | "selection"
                | "word"
                | "line"
                | "website"
                | "document"
                | "file"
                | "screen"
                | "image"
                | "picture"
                | "clipboard"
                | "chat"
                | "comment"
                | "post"
                | "one"
        )
    };
    match words.as_slice() {
        [one] => pointing.contains(one) || *one == "clipboard",
        [first, rest @ ..] => pointing.contains(first) && rest.len() <= 2 && rest.last().is_some_and(|&w| thing(w)),
        [] => true,
    }
}

fn param_shapes(t: &str) -> Option<Routed> {
    if let Some(r) = search_shape(t) {
        return Some(r);
    }
    // directions
    let (body, _) = strip_hinglish(t);
    for pre in ["directions to ", "get directions to ", "navigate to ", "how do i get to ", "route to ", "directions from "] {
        if let Some(rest) = body.strip_prefix(pre) {
            let rest = rest.trim_end_matches(" on google maps").trim_end_matches(" in google maps");
            if pre == "navigate to " && opens_here(rest) {
                return None;
            }
            let (rest, mode) = match rest.rsplit_once(" by ") {
                Some((r, m)) if matches!(m, "car" | "walking" | "foot" | "bike" | "transit" | "train" | "bus") => (
                    r,
                    match m {
                        "walking" | "foot" => "walking",
                        "bike" => "bicycling",
                        "transit" | "train" | "bus" => "transit",
                        _ => "driving",
                    },
                ),
                _ => (rest, "driving"),
            };
            let mut params = BTreeMap::new();
            params.insert("mode".to_string(), mode.to_string());
            if pre == "directions from " {
                let (from, to) = rest.split_once(" to ")?;
                params.insert("from".into(), from.trim().to_string());
                params.insert("to".into(), to.trim().to_string());
                return Some(action(Some("google_maps"), "directions", params, 0.9));
            }
            params.insert("to".into(), rest.trim().to_string());
            return Some(action(Some("google_maps"), "directions_here", params, 0.9));
        }
    }
    // translate X to/in/into LANG
    if let Some(rest) = t.strip_prefix("translate ") {
        for sep in [" into ", " to ", " in "] {
            if let Some((text, lang)) = rest.rsplit_once(sep) {
                if points_at_something(text) {
                    return None;
                }
                if let Some((_, code)) = LANGUAGES.iter().find(|(n, _)| *n == lang.trim()) {
                    let mut params = one("text", text);
                    params.insert("to".into(), (*code).to_string());
                    return Some(action(Some("google_translate"), "translate", params, 0.9));
                }
            }
        }
    }
    // calculate 12 times 5
    for pre in ["calculate ", "calculator ", "compute "] {
        if let Some(rest) = t.strip_prefix(pre) {
            return mathify(rest).filter(|e| single_step(e)).map(|e| action(Some("calculator"), "calculate", one("expr", &e), 0.9));
        }
    }
    // reddit: open r/rust
    if let Some(rest) = strip_verb(t).0.strip_prefix("r/") {
        if !rest.is_empty() && !rest.contains(' ') {
            return Some(action(Some("reddit"), "subreddit", one("sub", rest), 0.9));
        }
    }
    // github: open owner/repo on github
    let (body, verb) = strip_verb(t);
    if verb.is_some() {
        if let Some(repo) = body.strip_suffix(" on github").or_else(|| body.strip_prefix("github repo ")) {
            if let Some((owner, name)) = repo.trim().split_once('/') {
                if !owner.is_empty() && !name.is_empty() && !repo.contains(' ') {
                    let mut params = one("owner", owner);
                    params.insert("repo".into(), name.to_string());
                    return Some(action(Some("github"), "repo", params, 0.9));
                }
            }
        }
    }
    // email someone@example.com
    for pre in ["email ", "compose an email to ", "compose email to ", "write an email to ", "send an email to "] {
        if let Some(addr) = t.strip_prefix(pre) {
            let addr = addr.trim();
            if addr.contains('@') && addr.contains('.') && !addr.contains(' ') {
                return Some(action(Some("gmail"), "compose", one("to", addr), 0.9));
            }
        }
    }
    None
}

/// Parts of a site that are never somebody's handle.
const PAGE_WORDS: &[&str] = &[
    "account",
    "bookmarks",
    "chat",
    "comments",
    "dms",
    "explore",
    "feed",
    "followers",
    "following",
    "history",
    "home",
    "inbox",
    "library",
    "likes",
    "messages",
    "notifications",
    "playlists",
    "profile",
    "search",
    "settings",
    "stories",
    "subscriptions",
    "trending",
    "videos",
];

/// "new tab in edge", "pause the video on youtube", "open reels on instagram",
/// "open someone on instagram" (a profile), "edge new tab".
fn explicit_app_shape(t: &str) -> Option<Routed> {
    let (body, _) = strip_hinglish(t);
    for sep in [" on ", " in ", " pe ", " par ", " mein "] {
        if let Some((phrase, app_name)) = body.rsplit_once(sep) {
            let Some(app) = pack().app(strip_articles(app_name)) else { continue };
            if app.kind == Kind::Settings || app.kind == Kind::Folder {
                continue;
            }
            if let Some(a) = ready_action(app, phrase) {
                return Some(action(Some(&app.id), &a.id, BTreeMap::new(), 0.95));
            }
            // "open mkbhd on youtube" / "open zuck on instagram": a profile / channel
            if let (rest, Some("open" | "go to" | "navigate to" | "show")) = strip_verb(phrase) {
                // "open history on youtube" is a page of the site, not a channel called history
                let page = strip_articles(rest);
                let known =
                    ready_action(app, page).or_else(|| app.aliases.iter().find_map(|alias| ready_action(app, &format!("{alias} {page}"))));
                if let Some(a) = known {
                    return Some(action(Some(&app.id), &a.id, BTreeMap::new(), 0.95));
                }
                let handle = rest.trim().trim_start_matches('@');
                if !handle.is_empty() && !handle.contains(' ') && !PAGE_WORDS.contains(&handle) {
                    for (id, param) in [("profile", "user"), ("channel", "handle"), ("user", "user")] {
                        if app.action(id).is_some_and(|a| a.step.params().iter().any(|p| p.name == param)) {
                            return Some(action(Some(&app.id), id, one(param, handle), 0.9));
                        }
                    }
                }
            }
        }
    }
    // "edge new tab", "youtube next video", "vs code command palette"
    let words: Vec<&str> = body.split_whitespace().collect();
    for n in (1..=3.min(words.len().saturating_sub(1))).rev() {
        let app_name = words[..n].join(" ");
        let Some(app) = pack().app(&app_name) else { continue };
        if matches!(app.kind, Kind::Settings | Kind::Folder) {
            continue;
        }
        let phrase = words[n..].join(" ");
        if let Some(a) = ready_action(app, &phrase) {
            return Some(action(Some(&app.id), &a.id, BTreeMap::new(), 0.9));
        }
    }
    None
}

/// "open device manager", "clipchamp kholo": pack apps the classic launcher
/// does not already resolve.
fn open_shape(t: &str) -> Option<Routed> {
    let (body, hinglish) = strip_hinglish(t);
    let (name, verb) = strip_verb(body);
    if verb.is_none() && !hinglish {
        return None;
    }
    if !matches!(verb, None | Some("open" | "launch" | "start" | "fire up")) {
        return None;
    }
    let name = strip_articles(name);
    if crate::apps::alias_for(name).is_some() {
        return None;
    }
    let app = pack().app(name)?;
    if matches!(app.kind, Kind::Settings | Kind::Folder) || app.action("open").is_none() {
        return None;
    }
    Some(action(Some(&app.id), "open", BTreeMap::new(), 0.9))
}

fn control_shape(t: &str) -> Option<Routed> {
    let (body, hinglish) = strip_hinglish(t);
    let (body, verb) = strip_verb(body);
    let body = strip_articles(body);
    if let Some(name) = body.strip_suffix(" control panel").or_else(|| body.strip_prefix("control panel ")) {
        let id = control_index().get(name.trim())?;
        return Some(action(Some("control_panel"), id, BTreeMap::new(), 0.9));
    }
    if (verb == Some("open") || hinglish) && body.contains(' ') {
        let id = control_index().get(body)?;
        return Some(action(Some("control_panel"), id, BTreeMap::new(), 0.9));
    }
    None
}

fn skill_shape(t: &str) -> Option<Routed> {
    let (body, _) = strip_hinglish(t);
    let body = body.trim_end_matches(" on").trim();
    let candidates = [
        Some(body),
        body.strip_prefix("start "),
        body.strip_prefix("run "),
        body.strip_prefix("activate "),
        body.strip_prefix("engage "),
        body.strip_prefix("run skill "),
        body.strip_prefix("run the skill "),
        body.strip_prefix("run the ").and_then(|b| b.strip_suffix(" skill")),
    ];
    for c in candidates.into_iter().flatten() {
        if let Some(name) = skills::resolve_name(c) {
            return Some(Routed::Skill(name));
        }
    }
    None
}

fn teach_shape(t: &str) -> Option<Routed> {
    let rest = [
        "teach skill ",
        "teach me a skill called ",
        "teach a skill called ",
        "create a skill called ",
        "new skill ",
        "make a skill called ",
    ]
    .iter()
    .find_map(|p| t.strip_prefix(p))?;
    let (name, steps) = rest.split_once(':').or_else(|| rest.split_once(" that does ")).or_else(|| rest.split_once(" to "))?;
    let name = name.trim();
    if name.is_empty() || name.len() > 48 {
        return None;
    }
    let steps = skills::parse_spoken(steps).ok()?;
    Some(Routed::Teach { name: name.to_string(), steps })
}

/// Route a cleaned utterance (see [`crate::intent::clean`]).
pub fn route(t: &str) -> Option<Routed> {
    let t = norm_phrase(t);
    if t.is_empty() || t.len() > 160 {
        return None;
    }
    let routed = skill_shape(&t)
        .or_else(|| teach_shape(&t))
        .or_else(|| settings_shape(&t))
        .or_else(|| folder_shape(&t, false))
        .or_else(|| param_shapes(&t))
        .or_else(|| explicit_app_shape(&t))
        .or_else(|| open_shape(&t))
        .or_else(|| control_shape(&t))
        .or_else(|| folder_shape(&t, true))
        .or_else(|| phrase_route(&t))
        .or_else(|| phrase_route(strip_hinglish(&t).0))?;
    (routed.confidence() >= LOCAL_THRESHOLD).then_some(routed)
}

/// The capability arguments of a routed pack action.
pub fn action_args(r: &Route) -> Value {
    let mut args = Map::new();
    args.insert("op".into(), json!("app_action"));
    if let Some(app) = &r.app {
        args.insert("app".into(), json!(app));
    }
    args.insert("action".into(), json!(r.action));
    if !r.params.is_empty() {
        args.insert("params".into(), json!(r.params));
    }
    Value::Object(args)
}

/// The router's answer as an intent, for the offline intent engine.
pub fn route_intent(t: &str) -> Option<Intent> {
    Some(match route(t)? {
        Routed::Action(r) => Intent::Capability { id: "desktop_control", args: action_args(&r) },
        Routed::Skill(name) => Intent::Capability { id: "macro_protocol", args: json!({ "op": "skill_run", "name": name }) },
        Routed::Teach { name, steps } => {
            Intent::Capability { id: "macro_protocol", args: json!({ "op": "skill_teach", "name": name, "steps": steps }) }
        }
    })
}

/// True for capability calls produced by the router (voice fast path).
pub fn is_pack_intent(id: &str, args: &Value) -> bool {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    (id == "desktop_control" && op == "app_action") || (id == "macro_protocol" && matches!(op, "skill_run" | "skill_teach"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: &str) -> Option<Route> {
        match route(&crate::intent::clean(t)) {
            Some(Routed::Action(r)) => Some(r),
            _ => None,
        }
    }

    fn is(t: &str, app: Option<&str>, action: &str) {
        let got = r(t).unwrap_or_else(|| panic!("`{t}` did not route"));
        assert_eq!((got.app.as_deref(), got.action.as_str()), (app, action), "`{t}` → {got:?}");
    }

    fn param(t: &str, key: &str) -> String {
        r(t).unwrap_or_else(|| panic!("`{t}` did not route")).params.get(key).cloned().unwrap_or_default()
    }

    #[test]
    fn everyday_phrases_route_in_english_and_hinglish() {
        is("search amazon for earbuds", Some("amazon"), "search");
        is("search for earbuds on flipkart", Some("flipkart"), "search");
        is("amazon pe earbuds dhundo", Some("amazon"), "search");
        is("flipkart par running shoes search karo", Some("flipkart"), "search");
        is("earbuds amazon pe dhundo", Some("amazon"), "search");
        is("look up black holes on wikipedia", Some("wikipedia"), "search");
        is("play lofi on spotify", Some("spotify"), "search");
        is("search github for tokio", Some("github"), "search");
        is("netflix search stranger things", Some("netflix"), "search");
        is("open bluetooth settings kholo", Some("settings"), "bluetooth");
        is("volume settings", Some("settings"), "sound");
        is("open volume mixer settings", Some("settings"), "apps_volume");
        is("dark mode settings", Some("settings"), "personalization_colors");
        is("wifi settings kholo", Some("settings"), "network_wifi");
        is("open startup apps settings", Some("settings"), "startupapps");
        is("settings for hotspot", Some("settings"), "network_mobilehotspot");
        is("open downloads folder", Some("folders"), "downloads");
        is("downloads folder kholo", Some("folders"), "downloads");
        is("open my documents", Some("folders"), "documents");
        is("open recycle bin", Some("folders"), "recycle_bin");
        is("open the startup folder", Some("folders"), "startup");
        is("new incognito window", None, "incognito");
        is("incognito window kholo", None, "incognito");
        is("next tab", None, "next_tab");
        is("agla tab", None, "next_tab");
        is("close tab", None, "close_tab");
        is("reopen closed tab", None, "reopen_tab");
        is("switch to tab 3", None, "tab_3");
        is("pause the video", None, "play_pause");
        is("video pause karo", None, "play_pause");
        is("next video", None, "next_video");
        is("turn on subtitles", None, "captions");
        is("snap left", Some("windows"), "snap_left");
        is("snap the window right", Some("windows"), "snap_right");
        is("new desktop", Some("windows"), "new_desktop");
        is("show desktop", Some("windows"), "show_desktop");
        is("emoji panel", Some("windows"), "emoji");
        is("voice typing", Some("windows"), "voice_typing");
        is("task view", Some("windows"), "task_view");
        is("command palette", None, "command_palette");
        is("new tab in edge", Some("edge"), "new_tab");
        is("edge new tab", Some("edge"), "new_tab");
        is("pause the video on youtube", Some("youtube"), "play_pause");
        is("open reels on instagram", Some("instagram"), "reels");
        is("open device manager", Some("device_manager"), "open");
        is("clipchamp kholo", Some("clipchamp"), "open");
        is("open services", Some("services"), "open");
        is("open credential manager", Some("control_panel"), "credential_manager");
        is("mouse control panel", Some("control_panel"), "mouse");
        is("directions to pune by train", Some("google_maps"), "directions_here");
        is("directions from mumbai to pune", Some("google_maps"), "directions");
        is("translate good morning to hindi", Some("google_translate"), "translate");
        is("calculate 12 times 5", Some("calculator"), "calculate");
        is("open r/rust", Some("reddit"), "subreddit");
        is("open rust-lang/rust on github", Some("github"), "repo");
        is("open mkbhd on youtube", Some("youtube"), "channel");
        is("open natgeo on instagram", Some("instagram"), "profile");
        is("email someone@example.com", Some("gmail"), "compose");
        is("start the slideshow", None, "slideshow");
        is("playtest", None, "play");
        is("format document", None, "format_document");
    }

    #[test]
    fn keys_go_to_a_background_app_only_when_it_was_named() {
        for t in ["find next", "clear", "rotate", "split pane", "mute the video", "next slide", "agli slide", "leave the meeting"] {
            let got = r(t).unwrap_or_else(|| panic!("`{t}` did not route"));
            assert_eq!(got.app, None, "`{t}` names no app: {got:?}");
        }
        is("find next in notepad", Some("notepad"), "find_next");
        is("next slide in powerpoint", Some("powerpoint"), "next_slide");
        for t in ["close the workbook", "save the snip", "delete the photo"] {
            assert!(r(t).is_none(), "`{t}` means something else in the app in front: {:?}", r(t));
        }
    }

    #[test]
    fn everyday_words_are_not_taken_by_one_app() {
        for t in ["open terminal", "terminal kholo", "split screen", "minimize this window", "minimize window"] {
            assert!(r(t).is_none(), "`{t}`: {:?}", r(t));
        }
        for t in ["mute me in zoom", "unmute me in teams", "mute discord", "unmute discord"] {
            assert!(r(t).is_none(), "`{t}` asks for one state, the keys only toggle: {:?}", r(t));
        }
        is("open terminal in vs code", Some("vscode"), "terminal");
        is("toggle mute in zoom", Some("zoom"), "toggle_mute");
        is("recent files", Some("folders"), "recent");
        is("open recent files", Some("folders"), "recent");
    }

    #[test]
    fn an_action_that_still_needs_something_is_not_routed() {
        for t in
            ["google news", "google images", "search youtube", "search amazon", "search on amazon", "directions", "new issue on github"]
        {
            assert!(r(t).is_none(), "`{t}`: {:?}", r(t));
        }
        is("google news kholo", Some("google_news"), "open");
    }

    #[test]
    fn pages_of_a_site_win_over_searches_and_handles() {
        is("show me trending on youtube", Some("youtube"), "trending");
        is("show me lofi beats on youtube", Some("youtube"), "search");
        is("open history on youtube", Some("youtube"), "history");
        is("open library on youtube", Some("youtube"), "library");
        is("open studio on youtube", Some("youtube"), "studio");
        is("open settings on instagram", Some("instagram"), "settings");
        is("open messages on instagram", Some("instagram"), "direct");
        assert!(r("open comments on instagram").is_none(), "not a person called comments");
        assert_eq!(param("search instagram for virat kohli", "q"), "viratkohli");
        is("start menu settings", Some("settings"), "personalization_start");
        is("open start menu settings", Some("settings"), "personalization_start");
    }

    #[test]
    fn navigate_to_opens_what_is_here_and_maps_the_rest() {
        is("navigate to pune", Some("google_maps"), "directions_here");
        is("navigate to the downloads folder", Some("folders"), "downloads");
        for t in ["navigate to github.com", "navigate to settings"] {
            assert!(r(t).is_none_or(|x| x.app.as_deref() != Some("google_maps")), "`{t}`: {:?}", r(t));
        }
        for t in ["directions to pune by train on google maps", "directions from mumbai to pune by train on google maps"] {
            assert_eq!((param(t, "to").as_str(), param(t, "mode").as_str()), ("pune", "transit"), "{t}");
        }
    }

    #[test]
    fn parameters_are_extracted() {
        assert_eq!(param("search amazon for wireless earbuds", "q"), "wireless earbuds");
        assert_eq!(param("amazon pe earbuds dhundo", "q"), "earbuds");
        assert_eq!(param("search for rust on stack overflow", "q"), "rust");
        assert_eq!(param("directions to pune by train", "mode"), "transit");
        assert_eq!(param("directions to pune by train", "to"), "pune");
        assert_eq!(param("translate good morning to hindi", "to"), "hi");
        assert_eq!(param("translate good morning to hindi", "text"), "good morning");
        assert_eq!(param("calculate 12 times 5", "expr"), "12*5");
        assert_eq!(param("calculate 7.5 minus 2", "expr"), "7.5-2");
        assert_eq!(param("translate this is my house to hindi", "text"), "this is my house");
        assert_eq!(param("open rust-lang/rust on github", "owner"), "rust-lang");
        assert_eq!(param("open mkbhd on youtube", "handle"), "mkbhd");
    }

    #[test]
    fn vague_or_foreign_sentences_do_not_route() {
        for t in [
            "write a poem about rain",
            "open chrome and write my essay",
            "what's the weather in pune",
            "remind me in ten minutes to stretch",
            "search the meaning of life",
            "translate this to klingon",
            "translate this to hindi",
            "translate it into french",
            "translate this page to english",
            "translate the selected text to hindi",
            "translate my clipboard to english",
            "calculate my taxes",
            "calculate 2 plus 3 times 4",
            "calculate (2 + 3) x 4",
            "calculate -5+3",
            "open bluetooth settings",
            "open spotify",
            "how are you",
            "tab",
            "settings",
        ] {
            assert!(route(&crate::intent::clean(t)).is_none(), "`{t}` should not route: {:?}", route(t));
        }
    }

    #[test]
    fn skills_route_by_name() {
        assert_eq!(route("work mode"), Some(Routed::Skill("work mode".into())));
        assert_eq!(route("start study mode"), Some(Routed::Skill("study mode".into())));
        assert_eq!(route("shutdown routine chalao"), Some(Routed::Skill("shutdown routine".into())));
        match route("teach skill morning: open gmail, then open youtube, then snap left") {
            Some(Routed::Teach { name, steps }) => {
                assert_eq!(name, "morning");
                assert_eq!(steps.len(), 3);
            }
            other => panic!("{other:?}"),
        }
        assert!(route("teach skill broken: open gmail, then write my thesis").is_none(), "unparsed steps go to the model");
    }

    #[test]
    fn maths_is_strict() {
        assert_eq!(mathify("100 divided by 4").as_deref(), Some("100/4"));
        assert_eq!(mathify("(2 + 3) x 4").as_deref(), Some("(2+3)*4"));
        assert_eq!(mathify("rm -rf"), None);
        assert_eq!(mathify("my taxes"), None);
    }
}
