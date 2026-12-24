//! Watching the screen for the owner: which words ask for it, and which
//! replies claim that it is going on. A voice model likes to say "I am
//! watching" and end its turn, and then nothing watches. KRATOS reads the claim
//! and does what it says.

fn plain(text: &str) -> String {
    text.to_lowercase().replace('’', "'").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has(text: &str, any: &[&str]) -> bool {
    any.iter().any(|p| text.contains(p))
}

const KEEP: &[&str] = &[
    "keep looking",
    "keep watching",
    "keep monitoring",
    "keep checking",
    "keep an eye",
    "keep your eye",
    "keep reading",
    "keep on looking",
    "keep on watching",
    "monitor ",
    "watch my",
    "watch the",
    "watch this",
    "stay on",
    "nazar rakh",
    "dekhte reh",
    "dekhta reh",
    "dekhte raho",
    "नज़र रख",
    "नजर रख",
    "देखते रह",
    "देखता रह",
];

const PLACE: &[&str] = &["screen", "chat", "window", "message", "conversation", "download", "स्क्रीन", "चैट", "मैसेज", "डाउनलोड"];

/// "When they answer, …": an event that has not happened yet.
const WHENEVER: &[&str] = &[
    "whenever",
    "as soon as",
    "the moment",
    "the instant",
    "every time",
    "each time",
    "when they",
    "when he",
    "when she",
    "when it",
    "when the",
    "when someone",
    "if they",
    "if he",
    "if she",
    "if someone",
    "if the next",
    "if anyone",
    "once they",
    "once he",
    "once she",
    "once it",
    "once the",
    "जब भी",
    "जैसे ही",
    "jab bhi",
    "jaise hi",
];

/// The same words about the owner: "whenever you need me" waits for nothing.
const WHEN_YOU: &[&str] =
    &["whenever you", "as soon as you", "the moment you", "the instant you", "every time you", "each time you", "when you", "once you"];

const EVENT: &[&str] = &[
    "repl",
    "respond",
    "answer",
    "message",
    "text",
    "write",
    "says",
    "arrive",
    "finish",
    "done",
    "complete",
    "end",
    "load",
    "open",
    "appear",
    "change",
    "जवाब",
    "मैसेज",
    "रिप्लाई",
    "aaye",
    "reply",
];

/// Whether the owner asks KRATOS to keep watching something on the screen.
pub fn asks(text: &str) -> bool {
    let t = plain(text);
    if t.chars().count() > 600 || ends(&t) || on_phone(&t) {
        return false;
    }
    let later = has(&t, WHENEVER) && has(&t, EVENT);
    let each = has(&t, &["whenever", "as soon as", "every time", "each time", "the moment", "जब भी", "जैसे ही", "jab bhi", "jaise hi"]);
    let react = has(&t, &["reply", "answer", "respond", "tell me", "let me know", "जवाब", "बता", "bata"]);
    (has(&t, KEEP) && (has(&t, PLACE) || later)) || (later && each && react)
}

/// Words about the phone: its screen is not the one on this PC.
pub fn on_phone(text: &str) -> bool {
    has(&plain(text), &["phone", "mobile", "फोन", "फ़ोन", "मोबाइल"])
}

/// Whether a turn begins a watch that nobody has started yet. A reply that only
/// claims one counts when the owner spoke of something on the screen; else
/// KRATOS would act later on a wish nobody had.
pub fn begins(user: &str, reply: &str) -> bool {
    const LOOKING: &[&str] =
        &["look", "watch", "see ", "monitor", "read", "repl", "respond", "answer", "talk to", "wait", "देख", "जवाब", "dekh", "jawab"];
    let t = plain(user);
    asks(&t) || (claims(reply) && !ends(&t) && !on_phone(&t) && (has(&t, PLACE) || has(&t, LOOKING)))
}

/// Whether what the owner asked goes on until they end it (a chat), and is not
/// over with one event (a download).
pub fn ongoing(text: &str) -> bool {
    let t = plain(text);
    asks(&t)
        && !has(&t, &["download", "install", "upload", "finish", "done", "complete", "load", "render", "export", "डाउनलोड"])
        && !has(&t, &["once he", "once she", "once they", "just once", "only once"])
}

/// Whether the owner wants the watching to end. A bare "stop" is handled by
/// the stop reflex, which ends everything.
pub fn ends(text: &str) -> bool {
    has(
        &plain(text),
        &[
            "stop watching",
            "stop looking",
            "stop monitoring",
            "stop checking",
            "stop replying",
            "don't watch",
            "do not watch",
            "no need to watch",
            "don't monitor",
            "no more watching",
            "देखना बंद",
            "dekhna band",
        ],
    )
}

/// Whether `reply` claims that KRATOS is watching or will react to something
/// that has not happened yet.
pub fn claims(reply: &str) -> bool {
    let t = plain(reply);
    if t.is_empty()
        || has(
            &t,
            &["not watching", "not monitoring", "stopped watching", "stopped monitoring", "no longer", "can't watch", "cannot watch"],
        )
    {
        return false;
    }
    let doing = [
        "am monitoring",
        "'m monitoring",
        "actively monitoring",
        "keep monitoring",
        "to monitor",
        "continue monitoring",
        "am watching",
        "'m watching",
        "actively watching",
        "keep watching",
        "continue watching",
        "to watch the",
        "an eye on",
        "my eyes on",
        "awaiting the",
        "awaiting their",
        "awaiting his",
        "awaiting her",
        "awaiting a",
        "waiting for the next",
        "waiting for their",
        "waiting for his",
        "waiting for her",
        "waiting for a",
        "ready for the next",
        "नज़र रख",
        "नजर रख",
        "देख रहा हूँ",
        "nazar rakh",
    ];
    if has(&t, &doing) {
        return true;
    }
    let mut rest = t.clone();
    for you in WHEN_YOU {
        rest = rest.replace(you, " ");
    }
    has(&t, &["i will", "i'll", "ready to", "going to", "shall"]) && has(&rest, WHENEVER) && has(&rest, EVENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_to_watch_are_heard() {
        for t in [
            "Keep an eye on the chat and answer whenever Sam writes.",
            "keep looking at my screen, and if she replies, reply for me",
            "Monitor the download, please",
            "Watch the window and tell me when it is done",
            "Whenever Sam writes, answer him.",
            "स्क्रीन पर नज़र रख और जैसे ही मैसेज आए जवाब दे",
            "chat pe nazar rakh, jaise hi reply aaye bata",
        ] {
            assert!(asks(t), "{t}");
        }
    }

    #[test]
    fn other_requests_are_not_a_watch() {
        for t in [
            "Play the watch review video",
            "Look at my screen",
            "Open Chrome and when the page loads, message Sam",
            "stop watching the screen",
            "Why did you stop?",
            "keep going",
            "",
        ] {
            assert!(!asks(t), "{t}");
        }
    }

    #[test]
    fn a_chat_goes_on_and_a_download_ends() {
        assert!(ongoing("Keep an eye on the chat and answer whenever Sam writes."));
        assert!(!ongoing("Monitor the download, please") && !ongoing("keep watching the screen and tell me when it is done"));
        assert!(!ongoing("open the chat"));
    }

    #[test]
    fn a_claim_alone_begins_no_watch() {
        let claim = "I will keep an eye on your desktop chat instead.";
        assert!(claims(claim));
        assert!(begins("look at the chat and answer her", claim) && begins("talk to him on the chat", claim));
        assert!(!begins("In my mobile the chat is open, message him with good words", claim), "that is the phone");
        assert!(!begins("What time is it?", claim) && !begins("", claim));
        assert!(!asks("Monitor the messages on my phone and answer whenever Sam writes"));
        assert!(!begins("look at the chat", "Here is what I see."));
    }

    #[test]
    fn claims_are_caught() {
        for t in [
            "I am monitoring the chat, sir.",
            "I'm keeping an eye on it.",
            "Sent. I will respond as soon as they write back.",
            "I have typed the answer and am awaiting the next message.",
            "Done, sir, and ready for the next one.",
            "I’ll tell you the moment the download finishes.",
        ] {
            assert!(claims(t), "{t}");
        }
        for t in [
            "Done, sir.",
            "I'll be here whenever you need me.",
            "I will answer when you ask.",
            "I am not watching the screen right now.",
            "I stopped watching.",
            "The file could not be saved.",
        ] {
            assert!(!claims(t), "{t}");
        }
    }

    #[test]
    fn the_end_is_heard() {
        assert!(ends("okay, stop watching") && ends("Don’t watch the screen any more") && !ends("why did you stop?"));
    }
}
