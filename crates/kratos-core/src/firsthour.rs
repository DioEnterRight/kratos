//! The first hour with KRATOS: every sentence a new owner meets, in one place.
//!
//! One name per thing, everywhere: the **hard stop** ends with **Resume**, a
//! risky step waits for **your OK**, answers need a **key**. The HUD, the voice,
//! the prompt, the self-description and MCP read these constants, so what
//! KRATOS says and what the screen offers can never drift apart.
//!
//! Also here, pure and tested: what a pasted key looks like, what a provider's
//! answer to it means, which talk hint is true right now, and which old
//! defaults an existing installation keeps.

use serde::{Deserialize, Serialize};

/// After a hard stop. Speech cannot release it, so this never says "say resume".
pub const STOPPED: &str = "Hard stop. Press Resume, or type resume.";
/// Answer to a "resume" that did not come from this PC's keyboard or HUD.
pub const RESUME_IS_LOCAL: &str = "Only you can lift the hard stop, at this PC: press Resume, or type resume.";
/// How a waiting step is approved.
pub const APPROVE: &str = "Hold Ctrl+Enter, or press and hold the orb.";
/// Where the free key comes from.
pub const KEY_PAGE: &str = "https://aistudio.google.com/apikey";
/// The no-key answer to something only a model can answer.
pub const NO_KEY: &str = "I need a key to answer that. Type “free key” and I'll open the page, or try “open Notepad”.";
/// What a key changes for privacy: what leaves the PC, and to whom.
pub const WHAT_LEAVES: &str = "With a Gemini key, what you say and type, the title of the window in front, what I remember about you, \
what I read for a task (files, mail, web pages, the clipboard), and the screen when a task needs it go to Google. On the free plan Google may use it to improve its products: \
ai.google.dev/gemini-api/terms";
/// The only place the activity log is described.
pub const ACTIVITY_LOG: &str = "the app and window title in front, once a minute, kept on this PC for 7 days, never uploaded";

/// Who KRATOS is, in one breath.
pub fn identity(assistant: &str) -> String {
    format!("I'm {assistant}. I look after this PC: apps, files, mail, reminders, and anything on your screen.")
}

/// The answer to "help" and "what can you do".
pub const HELP: &str = "I open and arrange apps, find files, set volume, timers and reminders, and read or work the screen. \
Try “open Spotify”, “remind me in ten minutes to stretch”, or “what's using my memory”.";

// ---------------------------------------------------------------------------
// Address
// ---------------------------------------------------------------------------

/// Close the gap a sentence written around `", {address}"` leaves when the
/// owner chose no form of address: "Done, ." becomes "Done.". With an address
/// the text is returned unchanged.
pub fn tidy_address(text: &str, address: &str) -> String {
    if !address.trim().is_empty() {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        // ", " directly before punctuation that ends a clause (never ", .NET")
        if chars[i] == ',' && chars.get(i + 1) == Some(&' ') {
            let ends = match chars.get(i + 2) {
                None => true,
                Some('.' | ':' | ';' | '!' | '?' | ',') => chars.get(i + 3).is_none_or(|c| c.is_whitespace()),
                Some(_) => false,
            };
            if ends {
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    // ", your timer is complete." → "Your timer is complete."
    match out.strip_prefix(", ") {
        Some(rest) => {
            let mut c = rest.chars();
            c.next().map(|first| first.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
        None => out,
    }
}

// ---------------------------------------------------------------------------
// Voice readiness
// ---------------------------------------------------------------------------

/// Why Windows speech cannot listen, with the one page that fixes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoiceBlock {
    /// "Online speech recognition" is off or was never answered.
    OnlineSpeech,
    /// No speech language that can take dictation.
    Language,
    /// Windows keeps the microphone from desktop apps.
    Microphone,
    /// No microphone is connected.
    NoMicrophone,
    /// The recognizer did not answer; there is no page to open.
    Silent,
}

impl VoiceBlock {
    /// One sentence: what is missing.
    pub fn problem(self) -> &'static str {
        match self {
            Self::OnlineSpeech => {
                "Voice needs one Windows setting: Online speech recognition. Windows then sends what you say to Microsoft."
            }
            Self::Language => "Voice needs a Windows speech language, such as English (United States).",
            Self::Microphone => "Windows is keeping the microphone from desktop apps.",
            Self::NoMicrophone => "I can't find a microphone. Plug one in, or choose one under Sound.",
            Self::Silent => "Windows speech isn't answering. Restarting the PC usually cures it.",
        }
    }

    /// The way to that page through Windows Settings.
    fn path(self) -> &'static str {
        match self {
            Self::OnlineSpeech => "Settings › Privacy & security › Speech",
            Self::Language => "Settings › Time & language › Speech",
            Self::Microphone => "Settings › Privacy & security › Microphone",
            Self::NoMicrophone | Self::Silent => "Settings › System › Sound",
        }
    }

    /// The Windows page that fixes it.
    pub fn page(self) -> Option<&'static str> {
        match self {
            Self::OnlineSpeech => Some("ms-settings:privacy-speech"),
            Self::Language => Some("ms-settings:speech"),
            Self::Microphone => Some("ms-settings:privacy-microphone"),
            Self::NoMicrophone => Some("ms-settings:sound"),
            Self::Silent => None,
        }
    }

    /// The problem and the one next step.
    pub fn line(self) -> String {
        match self.page() {
            Some(_) => format!("{} Type “fix voice” and I'll open {}.", self.problem(), self.path()),
            None => self.problem().to_string(),
        }
    }
}

impl std::fmt::Display for VoiceBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.line())
    }
}

/// What the microphone would do right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listening {
    /// Voice is switched off or has no route.
    Off,
    /// There is a route, but Windows is in the way.
    Blocked(VoiceBlock),
    /// Closed until the talk key is held.
    HoldKey,
    /// Opened by the wake key, then hears every sentence.
    Continuous,
    /// The wake word spotter is armed with this phrase.
    WakeWord(String),
}

/// The one line that tells the owner how to start. "Say" appears only when
/// something is really listening for the words.
pub fn talk_hint(listening: &Listening, talk_key: &str, wake_key: &str) -> String {
    match listening {
        Listening::Off => "Type what you need.".into(),
        Listening::Blocked(_) => "Type what you need, or type “fix voice”.".into(),
        Listening::HoldKey => format!("Hold {talk_key} and talk, or just type."),
        Listening::Continuous => format!("Press {wake_key} and talk, or just type."),
        Listening::WakeWord(phrase) => format!("Say “{phrase}”, hold {talk_key} and talk, or just type."),
    }
}

/// The line over the closed vault: only what really opens it.
pub fn sealed_hint(wake_key: &str) -> String {
    format!("Press {wake_key} or type to open.")
}

// ---------------------------------------------------------------------------
// Welcome
// ---------------------------------------------------------------------------

/// The greeting for an hour of the day.
pub fn day_greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Good morning",
        12..=16 => "Good afternoon",
        17..=21 => "Good evening",
        _ => "Working late",
    }
}

/// The first greeting on a PC without a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    /// The caption: who, what works now, the one free next step.
    pub caption: String,
    /// The same, short enough for text-to-speech.
    pub spoken: String,
    /// The activity entry: the voice state and what a key changes.
    pub detail: String,
}

/// `greeting` = "Good evening"; `address` may be empty.
pub fn welcome(greeting: &str, assistant: &str, address: &str, listening: &Listening, hint: &str) -> Welcome {
    let hello = tidy_address(&format!("{greeting}, {address}. I'm {assistant}."), address);
    let voice = match listening {
        Listening::Blocked(b) => b.line(),
        _ => hint.to_string(),
    };
    Welcome {
        caption: format!(
            "{hello} Without a key I can already open apps, find files, set the volume, timers and reminders. \
             To talk things over, paste a free Gemini key here; type “free key” and I'll open the page."
        ),
        spoken: format!("{} I'm ready for the basics; a free key lets us talk.", hello.replacen(". I'm", ", I'm", 1)),
        detail: format!("{voice} {WHAT_LEAVES}"),
    }
}

// ---------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------

/// What the provider said about a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerdict {
    Works,
    Refused,
    /// No answer that proves anything (offline, provider trouble).
    Unchecked,
}

/// Read the answer to a one-item model list request made with the key. 429
/// proves the key is known: only its allowance is used up. Google answers a
/// wrong key with 400, like other complaints, so the body has to name the key.
/// 403 means the key was recognised but this request is not allowed: a
/// restricted OpenAI key that may not list models still works for chat, so only
/// a body that turns down the key itself (blocked, leaked, suspended) refuses it.
pub fn key_verdict(status: u16, body: &str) -> KeyVerdict {
    match status {
        200..=299 | 429 => KeyVerdict::Works,
        401 => KeyVerdict::Refused,
        403 if turns_down_the_key(body) => KeyVerdict::Refused,
        400 if body.contains("API_KEY_INVALID") || body.contains("API key") => KeyVerdict::Refused,
        _ => KeyVerdict::Unchecked,
    }
}

/// A 403 body that is about the key, not about this one request.
fn turns_down_the_key(body: &str) -> bool {
    let body = body.to_ascii_lowercase();
    ["api_key_", "invalid_api_key", "invalid api key", "api key not valid", "leaked", "suspended"].iter().any(|sign| body.contains(sign))
}

/// Who answers for a key slot, and where its key is copied from. `None` = a
/// key KRATOS has no free way to check.
pub fn key_provider(slot: &str) -> Option<(&'static str, &'static str)> {
    match slot {
        "gemini" => Some(("Google", "aistudio.google.com/apikey")),
        "openai" => Some(("OpenAI", "platform.openai.com/api-keys")),
        _ => None,
    }
}

/// What to tell the owner about a key they just gave. `hint` is the current talk hint.
pub fn key_line(slot: &str, verdict: KeyVerdict, hint: &str) -> String {
    let Some((who, page)) = key_provider(slot) else { return "Key saved.".into() };
    match verdict {
        KeyVerdict::Works => format!("The key works. {hint}"),
        KeyVerdict::Refused => format!("{who} refused this key, so I haven't kept it. Copy it again from {page}."),
        KeyVerdict::Unchecked => format!("Key saved, not checked yet: {who} couldn't confirm it. I'll check it at the next start."),
    }
}

/// A key saved earlier that its provider now turns down.
pub fn saved_key_refused(slot: &str) -> String {
    let (who, page) = key_provider(slot).unwrap_or(("The provider", "its website"));
    format!("{who} refuses the saved key. Copy it again from {page} and paste it here.")
}

/// A Gemini key inside a typed line ("AIza…" or "AQ.…"). Such a line is a key
/// being handed over: it must never reach a model, a caption or the memory.
pub fn pasted_key(text: &str) -> Option<&str> {
    // only the newer form has a dot in it; at the end of a sentence it is a full stop
    [("AIza", 60, false), ("AQ.", 200, true)].into_iter().find_map(|(prefix, longest, dots)| {
        text.match_indices(prefix).find_map(|(at, _)| {
            // "key=AIza…", "(AIza…)" and curly quotes count, the middle of a word does not
            if text[..at].ends_with(|c: char| c.is_ascii_alphanumeric()) {
                return None;
            }
            let rest = &text[at + prefix.len()..];
            let body = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') || (dots && *b == b'.')).count();
            let body = rest[..body].trim_end_matches('.').len();
            (30..=longest).contains(&body).then(|| &text[at..at + prefix.len() + body])
        })
    })
}

/// Typed requests of the first hour that need no model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Errand {
    /// Open the page with the free key.
    FreeKey,
    /// Open the Windows page that unblocks voice.
    FixVoice,
    /// Look for a newer version.
    Update,
}

/// Match a whole typed line to an [`Errand`].
pub fn errand(text: &str) -> Option<Errand> {
    let t = text.to_lowercase();
    let t = t.trim().trim_matches(['"', '“', '”', '.', '!', '?']).trim_start_matches("please ").trim();
    match t {
        "free key" | "get a free key" | "get free key" | "get a key" | "add a key" | "add key" | "open the key page" | "gemini key" => {
            Some(Errand::FreeKey)
        }
        "fix voice" | "fix my voice" | "fix the voice" | "fix microphone" | "fix my microphone" => Some(Errand::FixVoice),
        "check for updates" | "check for update" | "update kratos" | "update yourself" => Some(Errand::Update),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Updates
// ---------------------------------------------------------------------------

/// `v0.3.1` is newer than `0.2.6`. Anything that is not three numbers is not newer.
pub fn is_newer(tag: &str, current: &str) -> bool {
    fn parts(v: &str) -> Option<[u64; 3]> {
        let mut it = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u64>().ok());
        let out = [it.next()??, it.next()??, it.next()??];
        it.next().is_none().then_some(out)
    }
    matches!((parts(tag), parts(current)), (Some(a), Some(b)) if a > b)
}

// ---------------------------------------------------------------------------
// Defaults of older versions
// ---------------------------------------------------------------------------

/// `[general].setup` of a configuration written for today's defaults.
pub const SETUP: i64 = 2;

/// The first kratos.toml on a new PC: nothing but the marker, so every default applies.
pub fn fresh_config() -> String {
    format!(
        "# KRATOS configuration. Every key left out keeps its default (see kratos.example.toml).\n\
         # API keys are never stored here: they live in the Windows vault.\n\n[general]\nsetup = {SETUP}\n"
    )
}

/// An installation from before [`SETUP`] keeps how it behaves: the changed
/// defaults listed here are written down with their old value unless the owner
/// chose one. The model on this PC is asked only when switched on now; it stays
/// on for an owner who had named one. `Ok(None)` = nothing to do.
pub fn pin_old_defaults(existing: &str) -> Result<Option<String>, String> {
    use toml_edit::{value, DocumentMut, Item};
    let mut doc: DocumentMut = existing.parse().map_err(|e| format!("kratos.toml does not parse: {e}"))?;
    let done = doc.get("general").and_then(|g| g.get("setup")).and_then(Item::as_integer).unwrap_or(0);
    if done >= SETUP {
        return Ok(None);
    }
    let old: [(&str, &str, Item); 8] = [
        ("general", "honorific", value("sir")),
        ("general", "activity_log", value(true)),
        ("general", "briefing_projects", value(true)),
        ("persona", "style", value("caveman")),
        ("hud", "lock_on_start", value(true)),
        ("orb", "system_cursor", value(true)),
        ("weather", "place", value("auto")),
        ("voice", "ptt_hotkey", value("Ctrl+Space")),
    ];
    for (section, key, item) in old.into_iter().chain([("general", "setup", value(SETUP))]) {
        let table = doc.entry(section).or_insert(toml_edit::table());
        let table = table.as_table_like_mut().ok_or_else(|| format!("[{section}] in kratos.toml is not a table"))?;
        if key == "setup" || !table.contains_key(key) {
            table.insert(key, item);
        }
    }
    if let Some(brain) = doc.get_mut("brain").and_then(Item::as_table_like_mut) {
        if named_a_local_model(brain) {
            brain.insert("local_model", value(true));
        }
    }
    let text = doc.to_string();
    crate::KratosConfig::from_toml(&text).map_err(|e| e.to_string())?;
    Ok(Some(text))
}

/// Under the provider `auto`, `[brain].model` was only ever sent to the Ollama
/// server, so a name of the owner's own there means that model was in use.
fn named_a_local_model(brain: &dyn toml_edit::TableLike) -> bool {
    let text = |key: &str| brain.get(key).and_then(toml_edit::Item::as_str).map(|s| s.trim().to_ascii_lowercase());
    !brain.contains_key("local_model")
        && text("provider").is_none_or(|p| p == "auto")
        && text("model").is_some_and(|m| !m.is_empty() && m != "llama3.2" && !m.starts_with("gemini"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KratosConfig;

    fn fake_key() -> String {
        format!("AI{}{}", "za", "x".repeat(35))
    }

    #[test]
    fn no_address_leaves_no_gap() {
        for (with, without) in [
            ("Done, .", "Done."),
            ("I could not get that done, : nothing ran.", "I could not get that done: nothing ran."),
            ("Reminder, : call mum.", "Reminder: call mum."),
            (", your tea timer is complete.", "Your tea timer is complete."),
            ("Nothing to resume, ; all is well.", "Nothing to resume; all is well."),
            ("It uses C#, .NET and Rust.", "It uses C#, .NET and Rust."),
            ("One, two, three.", "One, two, three."),
        ] {
            assert_eq!(tidy_address(with, ""), without);
        }
        assert_eq!(tidy_address("Done, sir.", "sir"), "Done, sir.");
    }

    #[test]
    fn say_is_only_offered_when_something_listens() {
        let deaf = [Listening::Off, Listening::Blocked(VoiceBlock::OnlineSpeech), Listening::HoldKey, Listening::Continuous];
        for l in &deaf {
            let hint = talk_hint(l, "Ctrl+Alt+Space", "Alt+Space");
            assert!(!hint.contains("Say"), "{l:?}: {hint}");
        }
        let armed = talk_hint(&Listening::WakeWord("hey kratos".into()), "Ctrl+Alt+Space", "Alt+Space");
        assert!(armed.contains("Say “hey kratos”"));
        assert!(!sealed_hint("Alt+Space").to_lowercase().contains("say"), "a sealed HUD hears nothing");
        assert!(!STOPPED.to_lowercase().contains("say"), "speech cannot lift the hard stop");
    }

    #[test]
    fn every_voice_block_names_one_next_step() {
        use VoiceBlock::*;
        for b in [OnlineSpeech, Language, Microphone, NoMicrophone, Silent] {
            assert_eq!(b.page().is_some(), b.line().contains("fix voice"), "{b:?}");
            assert!(b.page().is_none_or(|p| p.starts_with("ms-settings:")));
        }
        assert!(OnlineSpeech.line().contains("Microsoft"), "says where the speech goes");
    }

    #[test]
    fn the_welcome_says_what_works_the_next_step_and_what_leaves() {
        let l = Listening::HoldKey;
        let w = welcome("Good evening", "KRATOS", "", &l, &talk_hint(&l, "Ctrl+Alt+Space", "Alt+Space"));
        assert!(w.caption.starts_with("Good evening. I'm KRATOS."), "{}", w.caption);
        assert!(w.caption.contains("Without a key I can already") && w.caption.contains("free key"));
        for read in ["files", "mail", "web pages", "clipboard", "screen when a task needs it"] {
            assert!(w.detail.contains(read), "does not say that {read} leaves: {}", w.detail);
        }
        assert!(w.detail.contains("Google") && w.detail.contains("window in front") && w.detail.contains("terms"));
        assert_eq!(crate::persona::spoken(&w.spoken), w.spoken, "never cut mid-sentence: {}", w.spoken);
        let blocked = welcome("Good evening", "KRATOS", "sir", &Listening::Blocked(VoiceBlock::OnlineSpeech), "");
        assert!(blocked.caption.starts_with("Good evening, sir. I'm KRATOS."));
        assert!(blocked.detail.contains("fix voice"), "{}", blocked.detail);
        // no developer words in anything a stranger reads
        for text in [&w.caption, &w.detail, &blocked.detail, &HELP.to_string(), &NO_KEY.to_string(), &STOPPED.to_string()] {
            for word in ["kratos.toml", "Cerebro", "latch", "backend", "API", "directive", "capabilit", "route"] {
                assert!(!text.contains(word), "`{word}` in: {text}");
            }
        }
    }

    #[test]
    fn provider_answers_are_read_correctly() {
        for (status, body, verdict) in [
            (200, "{}", KeyVerdict::Works),
            (429, "", KeyVerdict::Works),
            (400, r#"{"error":{"details":[{"reason":"API_KEY_INVALID"}]}}"#, KeyVerdict::Refused),
            (400, "User location is not supported", KeyVerdict::Unchecked),
            (401, "", KeyVerdict::Refused),
            (403, "", KeyVerdict::Unchecked),
            (403, "You have insufficient permissions for this operation. Missing scopes: api.model.read.", KeyVerdict::Unchecked),
            (403, "Check that a restricted API key has the necessary scopes.", KeyVerdict::Unchecked),
            (403, "Country, region, or territory not supported", KeyVerdict::Unchecked),
            (403, "Your API key was reported as leaked. Please use another API key.", KeyVerdict::Refused),
            (403, r#"{"error":{"details":[{"reason":"API_KEY_SERVICE_BLOCKED"}]}}"#, KeyVerdict::Refused),
            (404, "", KeyVerdict::Unchecked),
            (503, "", KeyVerdict::Unchecked),
        ] {
            assert_eq!(key_verdict(status, body), verdict, "{status} {body}");
        }
        assert!(saved_key_refused("gemini").contains("Google"));
        assert!(key_line("gemini", KeyVerdict::Works, "Hold X and talk.").ends_with("Hold X and talk."));
        assert!(key_line("gemini", KeyVerdict::Refused, "").contains("Google refused"));
        assert!(key_line("openai", KeyVerdict::Refused, "").contains("OpenAI refused"));
        assert!(key_line("gemini", KeyVerdict::Unchecked, "").contains("not checked"));
        assert!(!key_line("gemini", KeyVerdict::Unchecked, "").contains("answer"), "an answer that settles nothing is still an answer");
        assert_eq!(key_line("brave", KeyVerdict::Unchecked, ""), "Key saved.", "no promise of a check KRATOS cannot make");
    }

    #[test]
    fn a_pasted_key_is_found_and_nothing_else_is() {
        let key = fake_key();
        assert_eq!(pasted_key(&key), Some(key.as_str()));
        assert_eq!(pasted_key(&format!("here is my key: \"{key}\"")), Some(key.as_str()));
        for around in ["my key is {}.", "key:{}", "GEMINI_API_KEY={}", "({})", "“{}”", "‘{}’,", "here: {}...", "it's {}!", "मेरी key {}।"]
        {
            let line = around.replace("{}", &key);
            assert_eq!(pasted_key(&line), Some(key.as_str()), "{line}");
        }
        let dotted = format!("AQ{}{}.{}", ".", "y".repeat(20), "z".repeat(20));
        assert_eq!(pasted_key(&format!("use {dotted}.")), Some(dotted.as_str()));
        assert_eq!(pasted_key(&format!("x{key}")), None, "the middle of a word");
        assert_eq!(pasted_key(&format!("{key}{key}")), None, "too long for a key");
        for other in ["open notepad", "AIza", "what is an AIza key", "AQ.", "remind me at 5"] {
            assert_eq!(pasted_key(other), None, "{other}");
        }
    }

    #[test]
    fn errands_match_whole_lines_only() {
        assert_eq!(errand("Free key"), Some(Errand::FreeKey));
        assert_eq!(errand("“fix voice”"), Some(Errand::FixVoice));
        assert_eq!(errand("Check for updates."), Some(Errand::Update));
        assert_eq!(errand("remind me to get a free key at 5"), None);
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("v0.2.10", "0.2.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        for same_or_odd in ["0.2.6", "v0.2.5", "nightly", "0.3", "0.3.0-rc1"] {
            assert!(!is_newer(same_or_odd, "0.2.6"), "{same_or_odd}");
        }
    }

    #[test]
    fn a_local_model_the_owner_named_stays_in_use() {
        let local = |own: &str| KratosConfig::from_toml(&pin_old_defaults(own).unwrap().unwrap()).unwrap().brain.local_model;
        assert!(local("[brain]\nmodel = \"mistral\"\n"));
        assert!(local("[brain]\nprovider = \"auto\"\nmodel = \"qwen2.5:7b\" # mine\n"));
        for own in [
            "",
            "[brain]\nmodel = \"llama3.2\"\n",
            "[brain]\nmodel = \"gemini-2.5-flash\"\n",
            "[brain]\nprovider = \"openai\"\nmodel = \"gpt-4o\"\n",
            "[brain]\nmodel = \"mistral\"\nlocal_model = false\n",
        ] {
            assert!(!local(own), "{own}");
        }
    }

    #[test]
    fn an_existing_owner_keeps_the_old_behaviour_and_a_new_one_gets_the_new() {
        let own = "[general]\nhonorific = \"boss\" # mine\n[orb]\nsystem_cursor = false\n";
        let text = pin_old_defaults(own).unwrap().expect("an old file is upgraded");
        let cfg = KratosConfig::from_toml(&text).unwrap();
        assert_eq!(cfg.general.honorific, "boss", "a chosen value stays");
        assert!(text.contains("# mine"), "comments stay");
        assert!(!cfg.orb.system_cursor);
        assert!(cfg.hud.lock_on_start && cfg.general.activity_log && cfg.general.briefing_projects);
        assert_eq!((cfg.persona.style.as_str(), cfg.voice.ptt_hotkey.as_str()), ("caveman", "Ctrl+Space"));
        assert_eq!(cfg.weather.place, "auto");
        assert_eq!(pin_old_defaults(&text).unwrap(), None, "once only");

        assert_eq!(pin_old_defaults(&fresh_config()).unwrap(), None);
        let new = KratosConfig::from_toml(&fresh_config()).unwrap();
        assert!(!new.hud.lock_on_start, "a stranger is not greeted by a vault they never locked");
        assert!(!new.orb.system_cursor, "Windows' pointer is theirs");
        assert!(!new.general.activity_log && !new.general.briefing_projects);
        assert!(new.weather.place.is_empty(), "no location lookup before they ask for one");
        assert!(new.address().is_empty(), "nobody is called sir unasked");
        assert_ne!(new.voice.ptt_hotkey, "Ctrl+Space", "code completion and input-method switching stay theirs");
        assert!(pin_old_defaults("[general").is_err(), "a broken file is left alone");
    }
}
