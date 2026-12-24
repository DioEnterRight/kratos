//! Which open window a name means.

/// What a name matched, as indexes into the front-to-back window list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Nothing,
    One(usize),
    /// Different windows carry the name; the front one first.
    Several(Vec<usize>),
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn stem(app: &str) -> String {
    let lower = app.trim().to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// `windows`: (title, program). The exact title wins, then the program's own
/// name, then whole words of a title, and only then a piece of one.
pub fn pick(windows: &[(&str, &str)], wanted: &str) -> Pick {
    let lower = wanted.trim().to_lowercase();
    if lower.is_empty() {
        return Pick::Nothing;
    }
    if let Some(i) = windows.iter().position(|(title, _)| title.trim().to_lowercase() == lower) {
        return Pick::One(i);
    }
    let program = stem(&lower);
    if let Some(i) = windows.iter().position(|(_, app)| stem(app) == program) {
        return Pick::One(i);
    }
    let want = words(&lower);
    let all = |hit: &dyn Fn(&str, &str) -> bool| -> Vec<usize> {
        windows.iter().enumerate().filter(|(_, (title, app))| hit(title, app)).map(|(i, _)| i).collect()
    };
    let mut hits = all(&|title, _| !want.is_empty() && words(title).windows(want.len()).any(|w| w == want));
    if hits.is_empty() {
        hits = all(&|title, app| super::contains_ci(title, &lower) || (!app.is_empty() && stem(app).contains(&program)));
    }
    match hits.as_slice() {
        [] => Pick::Nothing,
        [one] => Pick::One(*one),
        _ => Pick::Several(hits),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: &[(&str, &str)] = &[
        ("Release notes - Google Chrome", "chrome.exe"),
        ("Download Chrome", "msedge.exe"),
        ("Shopping notes - Notepad", "notepad.exe"),
        ("Inbox", "outlook.exe"),
    ];

    #[test]
    fn the_program_wins_over_a_title_that_mentions_it() {
        assert_eq!(pick(&OPEN[1..], "chrome"), Pick::One(0), "no Chrome is open, only a page about it");
        assert_eq!(pick(OPEN, "Chrome"), Pick::One(0));
        assert_eq!(pick(OPEN, "msedge.exe"), Pick::One(1));
        assert_eq!(pick(OPEN, "inbox"), Pick::One(3));
    }

    #[test]
    fn a_word_two_windows_share_is_ambiguous() {
        assert_eq!(pick(OPEN, "notes"), Pick::Several(vec![0, 2]));
        assert_eq!(pick(OPEN, "shopping notes"), Pick::One(2));
        assert_eq!(pick(OPEN, "shop"), Pick::One(2), "a piece of a word is the last resort");
        assert_eq!(pick(OPEN, "calculator"), Pick::Nothing);
        assert_eq!(pick(OPEN, " "), Pick::Nothing);
    }
}
