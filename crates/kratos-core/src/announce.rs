//! Announce-only replies: the model said it *will* act ("on it", "I'll open
//! YouTube", "abhi karta hu") but called no tool, so nothing happened. The text
//! agent loop and the Gemini Live session nudge the model to act instead of
//! ending the turn on a promise.

/// Phrases that promise an action still to come (English, Hindi and Hinglish).
const PROMISES: &[&str] = &[
    "i will",
    "i'll",
    "i am going to",
    "i'm going to",
    "going to",
    "let me",
    "on it",
    "will now",
    "now i",
    "one moment",
    "one sec",
    "just a moment",
    "working on it",
    "right away",
    "starting now",
    "coming up",
    "opening ",
    "launching ",
    "searching ",
    "playing ",
    "karta hu",
    "karta hoon",
    "karti hu",
    "kar raha",
    "kar rahi",
    "kar deta",
    "kar deti",
    "kar dunga",
    "kar dungi",
    "karunga",
    "abhi karta",
    "ho jayega",
    "करता हूँ",
    "करती हूँ",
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
    PROMISES.iter().any(|p| text.contains(p))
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
