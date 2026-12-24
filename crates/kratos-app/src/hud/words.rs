//! The HUD's copy deck (UI-SPEC 3): notices written for logs become short
//! sentences a person reads once. Results of actions already arrive in words
//! (`kratos_core::phrases`); this covers toasts and feed notices.

use kratos_core::history::Receipt;
use kratos_core::phrases::{clip, plain_reason};
use kratos_core::presence::{Activity, Outcome};
use kratos_core::sense::SenseNote;
use kratos_core::{FeedEntry, FeedKind};

/// Lines on one card; the rest are counted.
const CARD_LINES: usize = 4;

/// What a card on the Now wing says.
#[derive(Clone, Debug, PartialEq)]
pub struct CardText {
    pub title: String,
    /// Something is wrong and the owner should act: drawn in the danger colour.
    pub alarm: bool,
    pub lines: Vec<CardLine>,
    /// Lines that did not fit.
    pub more: usize,
    /// What can be said or done about it; may be empty.
    pub foot: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardLine {
    /// The mark in front; `None` for plain text.
    pub outcome: Option<Outcome>,
    pub text: String,
    /// How a step turned out; may be empty.
    pub note: String,
}

impl CardLine {
    fn new(outcome: Option<Outcome>, text: &str) -> Self {
        Self { outcome, text: clip(text.trim().trim_end_matches('.'), 90), note: String::new() }
    }
}

/// The card for a sense note. `None` for notes that are not cards: a linked
/// device is an Activity row and an estimate belongs to its task.
pub fn sense_card(note: &SenseNote) -> Option<CardText> {
    let card = match note {
        SenseNote::ClipboardSwap { what, was, now } => CardText {
            title: format!("The {what} you copied was replaced"),
            alarm: true,
            lines: vec![CardLine::new(None, &format!("You copied {was}")), CardLine::new(None, &format!("The clipboard now holds {now}"))],
            more: 0,
            foot: "Don't paste it. Copy it again.".into(),
        },
        SenseNote::AwayCard { report } => {
            let groups = [
                (Some(Outcome::NeedsYou), &report.waiting),
                (Some(Outcome::Failed), &report.failed),
                (None, &report.noticed),
                (Some(Outcome::Done), &report.finished),
            ];
            let mut lines: Vec<CardLine> =
                groups.into_iter().flat_map(|(outcome, items)| items.iter().map(move |text| CardLine::new(outcome, text))).collect();
            let more = lines.len().saturating_sub(CARD_LINES);
            lines.truncate(CARD_LINES);
            let foot = if more > 0 { "Say “what did I miss?” for the rest.".into() } else { String::new() };
            CardText { title: "While you were away".into(), alarm: false, lines, more, foot }
        }
        SenseNote::HabitOffer { request } => CardText {
            title: "You have asked this three times".into(),
            alarm: false,
            lines: vec![CardLine::new(None, request)],
            more: 0,
            foot: "Say “call it” and a name, or “no”.".into(),
        },
        SenseNote::Linked { .. } | SenseNote::Eta { .. } => return None,
    };
    Some(card)
}

/// The card for a finished task: each step, and how sure KRATOS is of it.
pub fn receipt_card(receipt: &Receipt) -> CardText {
    let lines = receipt.steps.iter().take(CARD_LINES).map(|step| {
        let (outcome, note) = match (step.ok, step.checked.trim()) {
            (false, _) => (Outcome::Failed, "failed"),
            (true, "") => (Outcome::Done, "not checked"),
            (true, how) => (Outcome::Checked, how),
        };
        CardLine { note: note.to_string(), ..CardLine::new(Some(outcome), &step.what) }
    });
    let title = match receipt.failed() {
        0 => "Finished".to_string(),
        n => format!("Finished, {n} failed"),
    };
    let undo = receipt.steps.iter().any(|s| s.undoable);
    CardText {
        title,
        alarm: false,
        lines: lines.collect(),
        more: receipt.steps.len().saturating_sub(CARD_LINES),
        foot: if undo { "Say “undo that” to take it back.".into() } else { String::new() },
    }
}

/// What follows `prefix` (matched ignoring ASCII case), trimmed.
fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| text[prefix.len()..].trim())
}

/// A failure in the owner's words: "Couldn't {base}. {why}".
fn failed(base: &str, raw: &str) -> String {
    format!("Couldn't {base}. {}", plain_reason(raw))
}

/// Notices whose whole sentence is replaced, matched by how they start.
const DECK: &[(&str, &str)] = &[
    ("runaway", "Stopped a task that kept repeating."),
    ("kill switch", "Stopped everything. Press Resume to continue."),
    ("paused — you took the controls", "You have control. Say continue."),
    ("saved", "Saved."),
    ("finish (or cancel) voice lock enrollment", "Finish or cancel the voice recording first."),
    ("voice is unavailable", "Voice is off. Type instead, or turn it on in Settings."),
    ("voice off. enable", "Voice is off. Type instead, or turn it on in Settings."),
    ("blocked repeat launch", "Didn't open it again."),
    ("captcha on screen", "There's a CAPTCHA. Solve it, then say continue."),
    ("memory wiped", "Forgot everything."),
    ("push-to-talk off", "Hold-to-talk isn't working. Choose different keys."),
    ("instructions not saved", "Couldn't save your instructions."),
    ("learned notes:", "Couldn't open what KRATOS learned."),
    ("voice lock on", "Only my voice is on."),
    ("voice lock reset failed", "Couldn't delete the voiceprint."),
    ("voice lock reset. voiceprint deleted", "Voiceprint deleted."),
    ("voice lock off. no voiceprint", "There was no voiceprint."),
    ("voice lock not set up", "Record your voice first."),
    ("wake word not set up", "Record your wake phrase first."),
    ("wake word deleted", "Wake phrase deleted. Hold-to-talk is on."),
    ("no wake word was stored", "There was no recording."),
    ("wake word reset failed", "Couldn't delete the recording."),
    ("windows speech is unavailable", "Windows speech isn't available."),
    ("confirmation needs a physical press", "Approve with your own mouse or keyboard."),
    ("clipboard unavailable", "Couldn't reach the clipboard."),
];

/// A toast in the owner's words. Sentences that are already plain pass through.
pub fn say(raw: &str) -> String {
    let text = raw.trim();
    let lower = text.to_ascii_lowercase();
    if let Some((_, plain)) = DECK.iter().find(|(start, _)| lower.starts_with(start)) {
        return (*plain).to_string();
    }
    if let Some(why) = after(text, "Not saved:") {
        return failed("save", why);
    }
    if let Some(why) = after(text, "Full access:") {
        return failed("get full access", why);
    }
    if let Some(phrase) = after(text, "Wake word on. Say ") {
        let phrase = phrase.split('"').nth(1).unwrap_or("the wake phrase");
        return format!("Say \"{phrase}\" any time.");
    }
    if let Some(rest) = after(text, "Long task \"") {
        if let Some((goal, line)) = rest.rsplit_once('"') {
            return format!("{}: {}", clip(goal, 40), line.trim());
        }
    }
    if let Some(rest) = after(text, "Failed check:") {
        let what = rest.split(" sent").next().unwrap_or(rest).trim();
        return format!("{} may not have opened.", clip(what, 40));
    }
    if lower.contains("429") || lower.contains("rate limit") {
        return "Cloud limit reached. Trying again shortly.".into();
    }
    // raw error text never reaches the screen
    if ["os error", "error:", "0x8", "panicked", "{\"", "hresult"].iter().any(|m| lower.contains(m)) {
        return plain_reason(text).to_string();
    }
    text.to_string()
}

/// The Activity row for a feed entry, or `None` when it is already shown
/// elsewhere (commands, tool calls and their results) or is internal.
pub fn notice(entry: &FeedEntry) -> Option<Activity> {
    let title = entry.title.trim();
    let detail = entry.detail.trim();
    let mut outcome = Outcome::Done;
    let sentence = match entry.kind {
        // what was asked is the receipt of its result; results come as Activity
        FeedKind::Command | FeedKind::Result => return None,
        FeedKind::Tool if title == "Question" => format!("KRATOS asked: {}", clip(detail, 80)),
        FeedKind::Tool => format!("A connected app asked: {}", clip(after(title, "MCP ·")?, 60)),
        FeedKind::Voice => {
            // only real faults: route chatter belongs to the status line
            if entry.ok != Some(false) {
                return None;
            }
            outcome = Outcome::Failed;
            voice_fault(title)?.to_string()
        }
        FeedKind::Error => {
            outcome = Outcome::Failed;
            match title {
                "Brain" => "I couldn't reach a model.".into(),
                "Launch not verified" => {
                    outcome = Outcome::Unsure;
                    let what = detail.split(" sent").next().unwrap_or("The app").trim_start_matches("Failed check:").trim();
                    format!("{} may not have opened.", clip(if what.is_empty() { "The app" } else { what }, 40))
                }
                "Relay reply failed" => "Couldn't reply on Telegram.".into(),
                "Start with Windows" => failed("change start with Windows", detail),
                // a failed tool call is already an Activity row
                _ => return None,
            }
        }
        FeedKind::Safety => match title {
            "HARD STOP" => "Stopped everything.".into(),
            "RESUMED" => "Resumed".into(),
            "STOP" => "Stopped.".into(),
            "Confirmation required" => {
                outcome = Outcome::NeedsYou;
                format!("Needs your OK: {}", clip(detail.split(" — ").next().unwrap_or(detail), 80))
            }
            "Confirmation unavailable" | "Confirmation expired" => "Approval expired. Nothing ran.".into(),
            "CONFIRMED" => format!("Approved: {}", clip(detail, 80)),
            "Cancelled" => "Cancelled. Nothing ran.".into(),
            "RUNAWAY HALTED" => "Stopped a task that kept repeating.".into(),
            "Blocked repeat launch" => "Didn't open it again.".into(),
            "CAPTCHA" => say("CAPTCHA on screen"),
            "Autopilot" => format!("Autopilot did this: {}", clip(detail.trim_start_matches("Went ahead without the hold:"), 80)),
            "Autopilot still asks" => "Still needs your OK".into(),
            "Sentry alert" => "Camera saw movement".into(),
            "Memory wiped" => "Forgot everything.".into(),
            t if t.starts_with("Feedback") => "Noted.".into(),
            _ => say(title),
        },
        FeedKind::Proactive => match title {
            "Timer complete" => format!("Timer done: {}", clip(detail, 60)),
            "Reminder" => format!("Reminder: {}", clip(detail, 60)),
            "Recovered from a crash" => "KRATOS closed unexpectedly last time.".into(),
            t if t.to_ascii_lowercase().contains("briefing") => "Your briefing".into(),
            "Chronos" => "Changed the power plan".into(),
            "Background watchdog" => "Busy background apps".into(),
            // the card has the details, and "what did I miss" says them again
            "While you were away" => "You were away. Ask “what did I miss?”.".into(),
            _ => say(if detail.is_empty() { title } else { detail }),
        },
        FeedKind::Info => match title {
            "Queued" => format!("Next up: {}", clip(detail, 60)),
            t if t.starts_with("Feedback") => "Noted.".into(),
            // saves, connector sweeps and cursor timing are not the owner's news
            _ => return None,
        },
    };
    Some(Activity { at_unix_ms: entry.at_unix_ms, sentence, asked: String::new(), outcome })
}

/// The voice engine's error titles.
fn voice_fault(title: &str) -> Option<&'static str> {
    Some(match title {
        "Microphone silent" => "Your microphone is sending no sound.",
        "Microphone lost" => "Microphone disconnected.",
        "Microphone unavailable" => "Can't use the microphone.",
        "Waiting for the microphone" => "Waiting for the microphone.",
        "Voice link refused" => "Live voice was refused. Check the key and quota in Settings.",
        "Live voice is used up" => "Live voice is used up for today. Typing still works.",
        "Speaker lost" => "Speaker disconnected.",
        "Speaker unavailable" => "Can't use the speaker.",
        "Speaker stalled" => "Speaker stopped. Reconnecting.",
        "No reply" => "No answer in time. Try again.",
        "Voice link failed" | "Voice link dropped" | "Voice link unstable" => "Live voice disconnected. Reconnecting.",
        "Voice link unavailable" => "Add a Gemini key to use live voice.",
        "Speech synthesis stalled" | "Speech synthesis unavailable" | "Speech synthesis failed" => {
            "Couldn't speak that reply. It's on screen."
        }
        "Fast path failed" | "Voice turn failed" | "Transcription unavailable" | "Transcription failed" => {
            "Couldn't catch that. Try again."
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: FeedKind, title: &str, detail: &str, ok: Option<bool>) -> FeedEntry {
        FeedEntry { kind, title: title.into(), detail: detail.into(), ok, elapsed_ms: None, at_unix_ms: 7 }
    }

    #[test]
    fn log_wording_becomes_plain_sentences() {
        assert_eq!(say("Kill switch: every action halted. Press RESUME to release."), "Stopped everything. Press Resume to continue.");
        assert_eq!(say("Runaway loop halted. Press RESUME to continue."), "Stopped a task that kept repeating.");
        assert_eq!(say("Saved. Voice: gemini_live · Charon."), "Saved.");
        assert_eq!(say("Wake word on. Say \"hey kratos\". Nothing is sent until then."), "Say \"hey kratos\" any time.");
        assert_eq!(say("Long task \"sort photos\" finished"), "sort photos: finished");
        assert_eq!(say("Failed check: Spotify sent, no window in 4 s."), "Spotify may not have opened.");
        assert_eq!(say("Battery 12%. Plug in now."), "Battery 12%. Plug in now.");
        for raw in ["Not saved: os error 5", "backend error: HTTP 429 quota", "Full access: {\"code\": 3}"] {
            let shown = say(raw);
            assert!(!shown.contains("os error") && !shown.contains('{') && !shown.contains("429"), "{raw} → {shown}");
        }
    }

    #[test]
    fn a_receipt_never_claims_more_than_was_checked() {
        use kratos_core::history::ReceiptStep;
        let step = |what: &str, ok, checked: &str, undoable| ReceiptStep { what: what.into(), ok, checked: checked.into(), undoable };
        let mut receipt = Receipt {
            id: 1,
            at_unix_ms: 1,
            asked: "tidy up".into(),
            steps: vec![
                step("Moved 86 photos.", true, "checked on disk", true),
                step("Opened Photos", true, "", false),
                step("Emptied the bin", false, "", false),
            ],
        };
        let card = receipt_card(&receipt);
        assert_eq!(card.title, "Finished, 1 failed");
        let told: Vec<_> = card.lines.iter().map(|l| (l.text.as_str(), l.note.as_str(), l.outcome)).collect();
        assert_eq!(
            told,
            [
                ("Moved 86 photos", "checked on disk", Some(Outcome::Checked)),
                ("Opened Photos", "not checked", Some(Outcome::Done)),
                ("Emptied the bin", "failed", Some(Outcome::Failed)),
            ]
        );
        assert!(card.foot.contains("undo that"));
        receipt.steps = (0..9).map(|i| step(&format!("Step {i}"), true, "", false)).collect();
        let card = receipt_card(&receipt);
        assert_eq!((card.lines.len(), card.more, card.foot.as_str()), (CARD_LINES, 9 - CARD_LINES, ""));
    }

    #[test]
    fn sense_notes_become_cards_in_plain_words() {
        use kratos_core::sense::away::AwayReport;
        let report = AwayReport {
            away_secs: 900,
            finished: (0..6).map(|i| format!("Task {i}.")).collect(),
            waiting: vec!["Delete the old folder".into()],
            failed: Vec::new(),
            noticed: vec!["Battery 18%.".into()],
        };
        let card = sense_card(&SenseNote::AwayCard { report }).expect("a card");
        assert_eq!((card.lines[0].text.as_str(), card.lines[0].outcome), ("Delete the old folder", Some(Outcome::NeedsYou)));
        assert_eq!((card.lines.len(), card.more), (CARD_LINES, 8 - CARD_LINES));
        let swap = SenseNote::ClipboardSwap { what: "IBAN".into(), was: "…4321".into(), now: "…9876".into() };
        let card = sense_card(&swap).expect("a card");
        assert!(card.alarm && card.title.contains("IBAN") && card.lines[1].text.contains("…9876"));
        assert!(sense_card(&SenseNote::Linked { device: "Pixel".into() }).is_none());
    }

    #[test]
    fn notices_keep_the_news_and_drop_the_plumbing() {
        let shown = |e: FeedEntry| notice(&e).map(|a| (a.sentence, a.outcome));
        assert_eq!(shown(entry(FeedKind::Command, "VOICE", "open chrome", None)), None);
        assert_eq!(shown(entry(FeedKind::Tool, "app_launcher · open", "{\"app\":\"chrome\"}", None)), None);
        assert_eq!(shown(entry(FeedKind::Error, "app_launcher", "boom", Some(false))), None);
        assert_eq!(shown(entry(FeedKind::Info, "Settings saved", "voice x", Some(true))), None);
        assert_eq!(shown(entry(FeedKind::Voice, "Live model fallback", "m unavailable", None)), None);
        assert_eq!(
            shown(entry(FeedKind::Safety, "HARD STOP", "Double Esc. Every action is blocked.", Some(true))),
            Some(("Stopped everything.".into(), Outcome::Done))
        );
        assert_eq!(
            shown(entry(FeedKind::Voice, "Microphone silent", "the microphone stopped", Some(false))),
            Some(("Your microphone is sending no sound.".into(), Outcome::Failed))
        );
        assert_eq!(
            shown(entry(FeedKind::Error, "Launch not verified", "Failed check: Notepad sent, no window", Some(false))),
            Some(("Notepad may not have opened.".into(), Outcome::Unsure))
        );
    }
}
