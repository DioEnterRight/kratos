//! Announce-only replies: the model said it *will* act ("on it", "I'll open
//! YouTube", "abhi karta hu") but called no tool, so nothing happened. The text
//! agent loop and the Gemini Live session nudge the model to act instead of
//! ending the turn on a promise.

/// Openings of a sentence in which KRATOS promises to act itself. The same
/// words elsewhere are plain facts ("it's going to rain").
const OPENINGS: &[&str] = &[
    "i will ",
    "i'll ",
    "i am going to ",
    "i'm going to ",
    "i am about to ",
    "i'm about to ",
    "going to ",
    "let me ",
    "on it",
    "will now ",
    "will do",
    "one moment",
    "one sec",
    "just a moment",
    "just a sec",
    "working on it",
    "right away",
    "starting now",
    "coming right up",
    "coming up",
];

/// Bare announcements ("Opening YouTube."): short, and no verb after them
/// ("Opening hours are 9 to 5" is an answer).
const DOING: &[&str] = &[
    "opening ",
    "launching ",
    "searching ",
    "playing ",
    "starting ",
    "sending ",
    "looking ",
    "checking ",
    "closing ",
    "turning ",
    "setting ",
];

/// First person in Hindi and Hinglish, where the verb comes last.
const HINDI: &[&str] = &[
    "karta hu",
    "karta hoon",
    "karti hu",
    "karti hoon",
    "kar raha hu",
    "kar raha hoon",
    "kar rahi hu",
    "kar rahi hoon",
    "kar deta hu",
    "kar deta hoon",
    "kar deti hu",
    "kar deti hoon",
    "kar dunga",
    "kar dungi",
    "karunga",
    "karungi",
    "abhi karta",
    "abhi karti",
    "करता हूँ",
    "करती हूँ",
    "कर रहा हूँ",
    "कर रही हूँ",
    "कर देता हूँ",
    "कर देती हूँ",
];

/// Words before the promise itself ("Sure, sir, I'll …").
const LEAD_INS: &[&str] = &[
    "okay",
    "ok",
    "sure",
    "alright",
    "all right",
    "right",
    "yes",
    "certainly",
    "of course",
    "very well",
    "got it",
    "understood",
    "now",
    "sir",
    "boss",
    "ma'am",
    "theek hai",
    "haan",
    "ji",
];

/// Words that mean the reply reports, asks or refuses rather than promises.
const NOT_A_PROMISE: &[&str] = &[
    "done",
    "opened",
    "here is",
    "here's",
    "finished",
    "completed",
    "i've ",
    "i have ",
    "can't",
    "cannot",
    "unable",
    "sorry",
    "need your",
    "need you",
    "please ",
    "could you",
    "would you",
    "do you",
];

/// True when `reply` only promises to act: short, no question, no result, no refusal.
pub fn promises_action(reply: &str) -> bool {
    let text = reply.trim().to_lowercase();
    if text.is_empty() || text.chars().count() > 400 || text.contains('?') {
        return false;
    }
    if NOT_A_PROMISE.iter().any(|w| text.contains(w)) {
        return false;
    }
    if HINDI.iter().any(|p| text.contains(p)) {
        return true;
    }
    text.split(['.', '!', '\n', ';', '…', '।']).any(sentence_promises)
}

fn sentence_promises(sentence: &str) -> bool {
    let mut s = sentence.trim_matches(|c: char| !c.is_alphanumeric());
    let opens = |s: &str| OPENINGS.iter().any(|p| s.starts_with(p));
    while let Some(rest) = LEAD_INS.iter().find_map(|w| s.strip_prefix(w).filter(|r| !opens(s) && r.starts_with([',', ' ', ':', '-']))) {
        s = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
    }
    // "let me know", "I'll be here": nothing is announced
    if ["let me know", "let me be", "i'll be ", "i will be ", "i'll let you know", "i will let you know"].iter().any(|p| s.starts_with(p)) {
        return false;
    }
    let words = s.split_whitespace().count();
    let states =
        s.split_whitespace().skip(1).any(|w| matches!(w, "is" | "are" | "was" | "were" | "has" | "have" | "had" | "starts" | "takes"));
    opens(s) || (words <= 9 && !states && DOING.iter().any(|p| s.starts_with(p)))
}

/// What the agent tells the model after an announce-only reply.
pub const NUDGE: &str = "You only announced the action and nothing ran. Do it now: call the tools that carry out the request, \
keep going until it is done, then report what happened. Do not announce again.";

#[cfg(test)]
mod tests {
    use super::promises_action;

    #[test]
    fn promises_are_caught() {
        for t in ["On it, opening YouTube.", "I'll open Chrome now.", "Let me do that.", "Abhi karta hu boss", "Going to search for it."] {
            assert!(promises_action(t), "{t}");
        }
        for t in ["Sure, sir. Opening YouTube now.", "Okay, I'm going to check your mail.", "Theek hai, main abhi kar deta hoon."] {
            assert!(promises_action(t), "{t}");
        }
    }

    #[test]
    fn facts_with_the_same_words_are_answers() {
        for t in [
            "It's going to rain in Pune this evening.",
            "The opening scene is set in Mumbai.",
            "Opening hours are 9 to 5.",
            "India is playing Australia on Friday.",
            "Two meetings are coming up tomorrow.",
            "The report depends on it.",
            "Let me know if you want the long version.",
            "Woh abhi office mein kaam kar raha hai.",
        ] {
            assert!(!promises_action(t), "{t}");
        }
    }

    #[test]
    fn results_questions_and_refusals_are_not() {
        for t in [
            "Done. Chrome is open.",
            "I've opened YouTube.",
            "Which song do you want?",
            "Sorry, I can't reach the network.",
            "It is 4 PM.",
            "",
        ] {
            assert!(!promises_action(t), "{t}");
        }
    }
}
