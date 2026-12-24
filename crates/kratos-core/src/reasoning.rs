//! Gemini sometimes puts its reasoning (a "thought summary": a bold gerund
//! heading followed by first-person planning) where the spoken reply belongs.
//! That is not a reply: it is cut before anything is shown, spoken, logged or
//! replayed to a model.

/// Turn literal `\n` pairs into line breaks. Only where they clearly are
/// escapes, so a Windows path such as `C:\notes\new` stays as it is.
fn decode_newlines(text: &str) -> String {
    if !text.contains("\\n") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\\n") {
        let after = &rest[at + 2..];
        let before = &rest[..at];
        let escape = !ends_with_drive(before)
            && (after.is_empty()
                || after.starts_with("\\n")
                || out.ends_with('\n') && before.is_empty()
                || after.starts_with(|c: char| c.is_whitespace() || c.is_uppercase() || c == '*'));
        out.push_str(before);
        out.push_str(if escape { "\n" } else { "\\n" });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `text` ends with a drive ("C:"), so a backslash behind it starts a path.
fn ends_with_drive(text: &str) -> bool {
    let mut back = text.chars().rev();
    back.next() == Some(':') && back.next().is_some_and(|c| c.is_ascii_alphabetic()) && back.next().is_none_or(|c| !c.is_alphanumeric())
}

/// Words that end like a gerund but usually head an ordinary answer
/// ("**Meeting with Rao**").
const NOUNS: [&str; 21] = [
    "meeting",
    "morning",
    "evening",
    "building",
    "briefing",
    "warning",
    "nothing",
    "something",
    "anything",
    "everything",
    "during",
    "spring",
    "upcoming",
    "pending",
    "remaining",
    "missing",
    "wedding",
    "parking",
    "shopping",
    "shipping",
    "pricing",
];

/// The model naming what it is about to do ("Verifying app launch"). A word
/// from [`NOUNS`] is a verb only in front of an article ("Building the plan").
fn is_gerund_title(title: &str) -> bool {
    let mut words = title.split_whitespace();
    let first = words.next().unwrap_or("");
    let mut verb = || words.next().is_some_and(|w| matches!(w.to_ascii_lowercase().as_str(), "a" | "an" | "the" | "my" | "your"));
    first.len() > 4 && first.ends_with("ing") && (!NOUNS.contains(&first.to_ascii_lowercase().as_str()) || verb())
}

/// Byte offset of the next `**Verifying app launch**` style heading and the
/// offset just past it.
fn heading(text: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(open) = text[from..].find("**").map(|i| from + i) {
        let inner = open + 2;
        let close = text[inner..].find("**").map(|i| inner + i)?;
        let title = text[inner..close].trim();
        // a heading stands on its own line; bold words inside a sentence do not
        let after = text[close + 2..].trim_start_matches([' ', '\t', '\r']);
        let alone = after.is_empty() || after.starts_with('\n');
        if alone && title.len() <= 80 && !title.contains('\n') && is_gerund_title(title) {
            return Some((open, close + 2));
        }
        from = close + 2;
    }
    None
}

/// Whether a block reads as the model planning to itself.
fn is_planning(body: &str) -> bool {
    let body = body.trim();
    body.is_empty()
        || body
            .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
            .any(|w| matches!(w, "I" | "I'm" | "I've" | "I'll" | "I'd" | "I’m" | "I’ve" | "I’ll" | "my" | "My"))
}

/// The part of a finished reply that was really said (possibly empty).
pub fn clean(text: &str) -> String {
    let text = decode_newlines(text);
    let mut kept = String::new();
    let mut rest = text.as_str();
    while let Some((open, end)) = heading(rest) {
        let next = heading(&rest[end..]).map_or(rest.len(), |(o, _)| end + o);
        kept.push_str(&rest[..open]);
        if !is_planning(&rest[end..next]) {
            kept.push_str(&rest[open..next]);
        }
        rest = &rest[next..];
    }
    kept.push_str(rest);
    kept.trim().to_string()
}

/// The part of a reply still being streamed that may be captioned: a spoken
/// transcript has no markdown, so everything from a `**` on is held back.
pub fn visible_partial(text: &str) -> String {
    let shown = text.split("**").next().unwrap_or("");
    decode_newlines(shown).trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of a real stored turn (literal backslash-n pairs included).
    const LEAK: &str = "**Inspecting current screen state** \\n\\nRecognizing my previous WhatsApp launch attempt resulted in a null \
execution trace, I must avoid blindly repeating the action. **Verifying app launch status** \\n\\nSince my last attempt yielded a null \
trace, I'm going to take a screenshot.";

    #[test]
    fn a_thought_summary_is_not_a_reply() {
        assert_eq!(clean(LEAK), "");
        assert_eq!(clean(&format!("Opening WhatsApp. {LEAK}")), "Opening WhatsApp.");
        assert_eq!(clean("**Launching the calculator**"), "");
        assert_eq!(visible_partial("**Inspecting current scr"), "");
        assert_eq!(visible_partial("On it. **Verifying"), "On it.");
    }

    #[test]
    fn ordinary_replies_and_windows_paths_are_untouched() {
        for reply in [
            "Done, sir. Calculator is open.",
            "**Opening hours** are nine to five.",
            "**Warning** I could not delete it.",
            "**Meeting with Rao**\nI moved it to 5 pm.",
            "**Morning**\nI have nothing planned for you.",
            "**Upcoming meetings**\nMy list has two.",
            "**Heading** to the store, I will be quick.",
            "It is in C:\\notes\\new, sir.",
            "I saved it to D:\\work\\nightly.",
        ] {
            assert_eq!(clean(reply), reply);
        }
        assert_eq!(clean("Here is your day:\\n\\nStandup at 9."), "Here is your day:\n\nStandup at 9.");
        assert_eq!(clean("**Building the plan**\nI should look first."), "", "a verb in front of an article");
        assert_eq!(clean("First line.\\n\\nSecond line."), "First line.\n\nSecond line.");
    }
}
