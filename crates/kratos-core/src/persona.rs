//! Reply style (`[persona].style`): how much KRATOS says.
//!
//! * `caveman` (default) — ≤12 words, facts first, no filler, no pleasantries, articles dropped.
//! * `brief` — at most two short sentences.
//! * `normal` — the classic J.A.R.V.I.S. register (still short: replies are spoken).
//!
//! [`instruction`] is appended to every brain's system prompt and to the
//! Gemini Live setup; [`spoken`] caps what text-to-speech reads aloud whatever
//! the model wrote (the HUD transcript keeps the full reply).

/// Accepted styles.
pub const STYLES: [&str; 3] = ["caveman", "brief", "normal"];
/// Default style of this build.
pub const DEFAULT_STYLE: &str = "caveman";
/// Most sentences text-to-speech reads from one reply.
pub const SPOKEN_SENTENCES: usize = 2;
/// Most characters text-to-speech reads from one reply.
pub const SPOKEN_CHARS: usize = 140;

/// The system-prompt rule for a style (unknown styles read as `caveman`).
pub fn instruction(style: &str) -> &'static str {
    match style.trim().to_ascii_lowercase().as_str() {
        "normal" => {
            "Reply style NORMAL: one to three short spoken sentences, plain words, calm and precise. No Markdown, no lists, no filler."
        }
        "brief" => "Reply style BRIEF: at most two short sentences. Answer first. No filler, no pleasantries, no offers of further help.",
        _ => {
            "Reply style CAVEMAN: 12 words or fewer. Facts first. Drop articles and filler. No pleasantries, no apologies, \
no questions back unless required. Example: \"Done. Notepad open.\" / \"CPU 14%. Memory fine.\""
        }
    }
}

/// Normalize a configured style to one of [`STYLES`].
pub fn normalize(style: &str) -> &'static str {
    let s = style.trim().to_ascii_lowercase();
    STYLES.iter().copied().find(|k| *k == s).unwrap_or(DEFAULT_STYLE)
}

/// What text-to-speech reads aloud: the first [`SPOKEN_SENTENCES`] sentences,
/// at most about [`SPOKEN_CHARS`] characters, cut at a word boundary.
pub fn spoken(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut sentences = 0;
    let mut start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (i, &(at, c)) in chars.iter().enumerate() {
        let next_is_break = chars.get(i + 1).is_none_or(|(_, n)| n.is_whitespace());
        if matches!(c, '.' | '!' | '?' | '…') && next_is_break {
            let end = at + c.len_utf8();
            out.push_str(&text[start..end]);
            start = end;
            sentences += 1;
            if sentences >= SPOKEN_SENTENCES {
                break;
            }
        }
    }
    if sentences < SPOKEN_SENTENCES {
        out.push_str(&text[start..]);
    }
    let out = out.trim().to_string();
    if out.chars().count() <= SPOKEN_CHARS {
        return out;
    }
    let mut cut: String = out.chars().take(SPOKEN_CHARS).collect();
    if let Some(space) = cut.rfind(' ') {
        if space > SPOKEN_CHARS / 2 {
            cut.truncate(space);
        }
    }
    let cut = cut.trim_end_matches([',', ';', ':', ' ', '-', '—']).to_string();
    if cut.ends_with(['.', '!', '?']) {
        cut
    } else {
        format!("{cut}.")
    }
}

/// Sample line for Settings › Voice › Test voice.
pub fn voice_test_line(style: &str) -> &'static str {
    match normalize(style) {
        "normal" => "Voice check. All systems are online and standing by.",
        "brief" => "Voice check. Systems online.",
        _ => "Voice check. KRATOS online.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_differ_per_style() {
        assert!(instruction("caveman").contains("12 words"));
        assert!(instruction("brief").contains("two short sentences"));
        assert!(instruction("normal").contains("NORMAL"));
        assert_eq!(instruction("weird"), instruction("caveman"));
        assert_eq!(normalize(" Brief "), "brief");
        assert_eq!(normalize("chatty"), "caveman");
    }

    #[test]
    fn spoken_text_is_clamped() {
        assert_eq!(spoken("Done. Notepad open."), "Done. Notepad open.");
        assert_eq!(spoken("One. Two. Three. Four."), "One. Two.");
        assert_eq!(spoken("Version 0.2.3 ships today. Enjoy it. More later."), "Version 0.2.3 ships today. Enjoy it.");
        let ramble = "word ".repeat(80);
        let s = spoken(&ramble);
        assert!(s.chars().count() <= SPOKEN_CHARS + 1, "{s}");
        assert!(s.ends_with('.'));
        assert_eq!(spoken("  no   punctuation here  "), "no punctuation here");
        assert_eq!(spoken(""), "");
    }
}
