//! Reply style (`[persona].style`): how much KRATOS says.
//!
//! * `brief` (default) — one or two short, complete sentences, result first, polite and plain.
//! * `caveman` — ≤12 words, facts first, no filler, no pleasantries, articles dropped.
//! * `normal` — the classic J.A.R.V.I.S. register (still short: replies are spoken).
//!
//! [`instruction`] is appended to every brain's system prompt and to the
//! Gemini Live setup; [`spoken`] caps what text-to-speech reads aloud whatever
//! the model wrote (the HUD transcript keeps the full reply).

/// Accepted styles.
pub const STYLES: [&str; 3] = ["caveman", "brief", "normal"];
/// Default style of this build.
pub const DEFAULT_STYLE: &str = "brief";
/// Most sentences text-to-speech reads from one reply.
pub const SPOKEN_SENTENCES: usize = 2;
/// Most characters text-to-speech reads from one reply.
pub const SPOKEN_CHARS: usize = 140;

/// The system-prompt rule for a style (unknown styles read as [`DEFAULT_STYLE`]).
pub fn instruction(style: &str) -> &'static str {
    match normalize(style) {
        "normal" => {
            "Reply style NORMAL: one to three short spoken sentences, plain words, calm and precise. No Markdown, no lists, no filler."
        }
        "caveman" => {
            "Reply style CAVEMAN: 12 words or fewer. Facts first. Drop articles and filler. No pleasantries, no apologies, \
no questions back unless required. Example: \"Done. Notepad open.\" / \"CPU 14%. Memory fine.\""
        }
        _ => {
            "Reply style BRIEF: one short, complete sentence, at most two short sentences. Result first, polite but plain. \
No filler, no offers of further help."
        }
    }
}

/// Normalize a configured style to one of [`STYLES`].
pub fn normalize(style: &str) -> &'static str {
    let s = style.trim().to_ascii_lowercase();
    STYLES.iter().copied().find(|k| *k == s).unwrap_or(DEFAULT_STYLE)
}

/// The word before a full stop is a short form, not the end of a sentence.
fn is_abbreviation(before: &str) -> bool {
    let word = before.rsplit(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
    matches!(word.to_ascii_lowercase().as_str(), "mr" | "mrs" | "ms" | "dr" | "prof" | "rs" | "st" | "vs" | "e.g" | "i.e")
}

/// Screen text made fit for the ear: a file path becomes its file name,
/// "1920x1080" "1920 by 1080", "1d 4h" "1 day 4 hours". "2d" and "3d" alone
/// are what a drawing or a model is, not days.
fn plain(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut after_duration = false;
    let text = path_to_name(text);
    let mut rest = text.split_whitespace().peekable();
    while let Some(word) = rest.next() {
        let core = word.trim_end_matches(['.', ',', ';', ':', ')', '!', '?']);
        let tail = &word[core.len()..];
        let unit = core.chars().last();
        let number = core.get(..core.len().saturating_sub(1)).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let name = match unit {
            Some('d') if !matches!(number, Some("2" | "3")) || rest.peek().is_some_and(|w| is_time_part(w)) => Some("day"),
            Some('h') => Some("hour"),
            // "30m" alone may be a distance; after "1h" it is minutes
            Some('m') if after_duration => Some("minute"),
            Some('s') if after_duration => Some("second"),
            _ => None,
        };
        after_duration = false;
        if let (Some(n), Some(name)) = (number, name) {
            words.push(format!("{n} {name}{}{tail}", if n == "1" { "" } else { "s" }));
            after_duration = tail.is_empty();
            continue;
        }
        let size = core
            .split_once('x')
            .filter(|(a, b)| [a, b].iter().all(|s| (2..=5).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit())));
        words.push(match size {
            Some((w, h)) => format!("{w} by {h}{tail}"),
            None => word.to_string(),
        });
    }
    words.join(" ")
}

/// "4h", "30m" or "5s", with or without punctuation behind it.
fn is_time_part(word: &str) -> bool {
    let core = word.trim_end_matches(['.', ',', ';', ':', ')', '!', '?']);
    core.strip_suffix(['h', 'm', 's']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Replace every `C:\folder\file.ext` with `file.ext`, `C:\folder\` with
/// `folder` and a bare `C:\` with `drive C`.
fn path_to_name(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(":\\") {
        let letter = rest[..at].chars().last().filter(char::is_ascii_alphabetic);
        let drive = letter.map_or(at, |_| at - 1);
        out.push_str(&rest[..drive]);
        let path = &rest[at + 2..];
        // folders may hold spaces: the path runs to the last backslash of the sentence, then to a space
        let sentence = path.find(['\n', '"', '”']).unwrap_or(path.len());
        let sentence = path[..sentence].find(". ").unwrap_or(sentence);
        let sentence =
            path[..sentence].find(":\\").map_or(sentence, |next| path[..next].trim_end_matches(|c: char| c.is_ascii_alphabetic()).len());
        let name = path[..sentence].rfind('\\').map_or(0, |i| i + 1);
        let end = path[name..].find([' ', '\n', '"', '”']).map_or(path.len(), |i| name + i);
        if path[name..end].trim_end_matches(['.', ',', ';', ':', ')', '!', '?']).is_empty() {
            // nothing after the last backslash: the folder, or the drive itself, is what is meant
            match (path[..name.saturating_sub(1)].rsplit('\\').next().filter(|f| !f.is_empty()), letter) {
                (Some(folder), _) => out.push_str(folder),
                (None, Some(letter)) => {
                    if !out.to_ascii_lowercase().ends_with("drive ") {
                        out.push_str("drive ");
                    }
                    out.push(letter);
                }
                (None, None) => {}
            }
        }
        out.push_str(&path[name..end]);
        rest = &path[end..];
    }
    out.push_str(rest);
    out
}

/// What text-to-speech reads aloud: the first [`SPOKEN_SENTENCES`] sentences,
/// at most about [`SPOKEN_CHARS`] characters, cut at a word boundary.
pub fn spoken(text: &str) -> String {
    let text = plain(text);
    let mut out = String::new();
    let mut sentences = 0;
    let mut start = 0;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (i, &(at, c)) in chars.iter().enumerate() {
        let next_is_break = chars.get(i + 1).is_none_or(|(_, n)| n.is_whitespace());
        if matches!(c, '.' | '!' | '?' | '…' | '।') && next_is_break && !(c == '.' && is_abbreviation(&text[..at])) {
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
        "caveman" => "Voice check. KRATOS online.",
        _ => "This is how I sound.",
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
        assert_eq!(instruction("weird"), instruction(DEFAULT_STYLE));
        assert_eq!(normalize(" Brief "), "brief");
        assert_eq!(normalize("chatty"), "brief");
    }

    #[test]
    fn speech_carries_no_paths_sizes_or_shorthand() {
        for (screen, ear) in [
            (r"Saved to C:\Users\A B\Pictures\shot.png.", "Saved to shot.png."),
            (r"Copied D:\a\one.txt to E:\b\two.txt", "Copied one.txt to two.txt"),
            ("Captured at 1920x1080, all of it.", "Captured at 1920 by 1080, all of it."),
            ("Up for 1d 4h.", "Up for 1 day 4 hours."),
            ("Ends in 1h 30m", "Ends in 1 hour 30 minutes"),
            ("Opened the 3d model.", "Opened the 3d model."),
            ("Up for 3d 4h.", "Up for 3 days 4 hours."),
            ("Due in 5d.", "Due in 5 days."),
            (
                r"Disks: C:\ has 120 GB free of 475; D:\ has 300 GB free of 931.",
                "Disks: drive C has 120 GB free of 475; drive D has 300 GB free of 931.",
            ),
            (r"Your drive D:\ is full.", "Your drive D is full."),
            (r"Saved in C:\Users\A B\Pictures\.", "Saved in Pictures."),
            ("The rope is 30m long, the file 0x10.", "The rope is 30m long, the file 0x10."),
        ] {
            assert_eq!(spoken(screen), ear);
        }
    }

    #[test]
    fn short_forms_do_not_end_a_sentence() {
        assert_eq!(spoken("You paid Rs. 500 to Mr. Rao on Friday."), "You paid Rs. 500 to Mr. Rao on Friday.");
        assert_eq!(spoken("Dr. Mehta is at 4. Room 2. Bring notes."), "Dr. Mehta is at 4. Room 2.");
        assert_eq!(spoken("ठीक है। हो गया। और बताओ।"), "ठीक है। हो गया।");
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
