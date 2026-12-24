//! What KRATOS must not see, and the words that close its eyes.
//!
//! Window matching is by program name and window title, so it is a
//! best-effort screen: it cannot know what a page shows if nothing in the
//! title says so.

use crate::pixels::Rect;

/// What is known about one window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowFacts {
    /// Program file name, e.g. `keepass.exe`.
    pub exe: String,
    pub title: String,
    /// The accessible window name (some browsers mark private windows only there).
    pub accessible: String,
}

/// Why a window is hidden from KRATOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    PasswordManager,
    SystemCredential,
    PrivateBrowsing,
    Banking,
    /// Named in `[eyes].excluded`.
    Listed,
}

impl Why {
    pub fn label(self) -> &'static str {
        match self {
            Why::PasswordManager => "a password manager",
            Why::SystemCredential => "a Windows sign-in prompt",
            Why::PrivateBrowsing => "a private browser window",
            Why::Banking => "a banking page",
            Why::Listed => "an app on your excluded list",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyRules {
    /// Program names or title fragments the owner listed.
    pub excluded: Vec<String>,
    pub hide_private: bool,
    pub hide_banking: bool,
}

impl Default for PrivacyRules {
    fn default() -> Self {
        Self { excluded: Vec::new(), hide_private: true, hide_banking: true }
    }
}

const PASSWORD_PROGRAMS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "keepassxc",
    "lastpass",
    "dashlane",
    "protonpass",
    "nordpass",
    "enpass",
    "roboform",
    "keeperpasswordmanager",
];
const PASSWORD_TITLES: &[&str] =
    &["1password", "bitwarden", "keepass", "keepassxc", "lastpass", "dashlane", "proton pass", "nordpass", "password manager"];
const CREDENTIAL_PROGRAMS: &[&str] = &["credentialuibroker", "logonui", "consent"];
const PRIVATE_MARKS: &[&str] = &["inprivate", "incognito", "private browsing", "(private)", "private window"];
const BANK_WORDS: &[&str] = &["bank", "banking", "netbanking", "paypal"];

/// `needle` appears in `hay` as whole words (both already lower case).
fn has_words(hay: &str, needle: &str) -> bool {
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    hay.match_indices(needle).any(|(i, m)| edge(hay[..i].chars().next_back()) && edge(hay[i + m.len()..].chars().next()))
}

/// Whether this window must be hidden.
pub fn sensitive(window: &WindowFacts, rules: &PrivacyRules) -> Option<Why> {
    let exe = window.exe.to_lowercase();
    let exe = exe.rsplit(['\\', '/']).next().unwrap_or_default();
    let program = exe.strip_suffix(".exe").unwrap_or(exe);
    let title = window.title.to_lowercase();
    let name = window.accessible.to_lowercase();
    if CREDENTIAL_PROGRAMS.contains(&program) || title == "windows security" {
        return Some(Why::SystemCredential);
    }
    if PASSWORD_PROGRAMS.contains(&program) || PASSWORD_TITLES.iter().any(|t| has_words(&title, t)) {
        return Some(Why::PasswordManager);
    }
    let mut listed = rules.excluded.iter().map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty());
    if listed.any(|entry| entry.strip_suffix(".exe").unwrap_or(&entry) == program || title.contains(&entry)) {
        return Some(Why::Listed);
    }
    if rules.hide_private && PRIVATE_MARKS.iter().any(|m| title.contains(m) || name.contains(m)) {
        return Some(Why::PrivateBrowsing);
    }
    if rules.hide_banking && BANK_WORDS.iter().any(|w| has_words(&title, w)) {
        return Some(Why::Banking);
    }
    None
}

/// One visible window on the desktop.
#[derive(Debug, Clone)]
pub struct Shown {
    pub facts: WindowFacts,
    /// Frame bounds on the virtual desktop.
    pub rect: Rect,
    /// Nothing shows through it.
    pub opaque: bool,
    pub foreground: bool,
}

/// What a capture of one area may contain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screened {
    /// The window in front is private: send nothing at all.
    pub front: Option<Why>,
    /// Areas to black out, relative to the captured area.
    pub blank: Vec<Rect>,
}

fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let w = (a.x.saturating_add(a.w)).min(b.x.saturating_add(b.w)).saturating_sub(x);
    let h = (a.y.saturating_add(a.h)).min(b.y.saturating_add(b.h)).saturating_sub(y);
    (w > 0 && h > 0).then_some(Rect { x, y, w, h })
}

/// Judge `windows` (front first, as Windows enumerates them) against the
/// captured `area`. A private window that is wholly behind an opaque one is
/// not on screen; any other visible part of it is blacked out.
pub fn screen_windows(windows: &[Shown], area: Rect, rules: &PrivacyRules) -> Screened {
    let mut out = Screened::default();
    for (depth, window) in windows.iter().enumerate() {
        let Some(part) = overlap(window.rect, area) else { continue };
        let Some(why) = sensitive(&window.facts, rules) else { continue };
        if window.foreground {
            out.front = Some(why);
            continue;
        }
        let covered = windows[..depth].iter().any(|above| above.opaque && overlap(above.rect, part) == Some(part));
        if !covered {
            out.blank.push(Rect { x: part.x - area.x, y: part.y - area.y, ..part });
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookCommand {
    Pause,
    Resume,
}

const PAUSE: &[&str] = &[
    "don't look",
    "dont look",
    "do not look",
    "stop looking",
    "stop watching",
    "don't watch",
    "close your eyes",
    "look away",
    "eyes off",
    "mat dekho",
    "dekhna band karo",
];
const RESUME: &[&str] =
    &["you can look", "start looking", "look again", "open your eyes", "eyes on", "you can watch", "ab dekho", "dekh sakte ho"];
/// Words that may follow the phrase without changing what it means.
const TAIL: &[&str] =
    &["now", "please", "sir", "at", "my", "the", "this", "screen", "for", "a", "bit", "moment", "second", "here", "again", "kratos"];

/// "don't look" / "you can look again". The phrase must end the sentence (up
/// to a few filler words), so "don't look it up" is not a command.
pub fn look_command(text: &str) -> Option<LookCommand> {
    let clean: String =
        text.to_lowercase().replace(['’', '‘'], "'").chars().map(|c| if c.is_alphanumeric() || c == '\'' { c } else { ' ' }).collect();
    let joined = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let found = |phrases: &[&str]| {
        phrases.iter().any(|p| {
            joined.match_indices(p).any(|(i, m)| {
                let before = joined[..i].chars().next_back();
                let after = &joined[i + m.len()..];
                before.is_none_or(|c| c == ' ')
                    && (after.is_empty() || after.starts_with(' ') && after.split_whitespace().all(|w| TAIL.contains(&w)))
            })
        })
    };
    if found(PAUSE) {
        Some(LookCommand::Pause)
    } else if found(RESUME) {
        Some(LookCommand::Resume)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(exe: &str, title: &str) -> WindowFacts {
        WindowFacts { exe: exe.into(), title: title.into(), accessible: String::new() }
    }

    fn why(exe: &str, title: &str) -> Option<Why> {
        sensitive(&win(exe, title), &PrivacyRules::default())
    }

    #[test]
    fn password_managers_and_sign_in_prompts_are_hidden() {
        assert_eq!(why(r"C:\Apps\KeePass.exe", "vault"), Some(Why::PasswordManager));
        assert_eq!(why("1Password.exe", ""), Some(Why::PasswordManager));
        assert_eq!(why("chrome.exe", "Bitwarden Web Vault - Google Chrome"), Some(Why::PasswordManager));
        assert_eq!(why("CredentialUIBroker.exe", ""), Some(Why::SystemCredential));
        assert_eq!(why("explorer.exe", "Windows Security"), Some(Why::SystemCredential));
        assert_eq!(why("notepad.exe", "notes.txt - Notepad"), None);
    }

    #[test]
    fn private_and_banking_windows_are_hidden_by_default() {
        assert_eq!(why("msedge.exe", "New tab - [InPrivate] - Microsoft Edge"), Some(Why::PrivateBrowsing));
        assert_eq!(why("firefox.exe", "Mozilla Firefox Private Browsing"), Some(Why::PrivateBrowsing));
        let chrome = WindowFacts { accessible: "News - Google Chrome (Incognito)".into(), ..win("chrome.exe", "News - Google Chrome") };
        assert_eq!(sensitive(&chrome, &PrivacyRules::default()), Some(Why::PrivateBrowsing));
        assert_eq!(why("chrome.exe", "NetBanking login - Google Chrome"), Some(Why::Banking));
        assert_eq!(why("chrome.exe", "Example Bank: accounts"), Some(Why::Banking));
        assert_eq!(why("chrome.exe", "Riverbank walks"), None);
        let open = PrivacyRules { hide_private: false, hide_banking: false, excluded: vec![] };
        assert_eq!(sensitive(&chrome, &open), None);
        assert_eq!(sensitive(&win("a.exe", "My Bank"), &open), None);
    }

    #[test]
    fn the_owner_list_matches_programs_and_titles() {
        let rules = PrivacyRules { excluded: vec!["Signal.exe".into(), "diary".into(), "  ".into()], ..PrivacyRules::default() };
        assert_eq!(sensitive(&win("signal.exe", "chat"), &rules), Some(Why::Listed));
        assert_eq!(sensitive(&win("winword.exe", "My Diary.docx"), &rules), Some(Why::Listed));
        assert_eq!(sensitive(&win("winword.exe", "report.docx"), &rules), None);
    }

    fn shown(title: &str, x: i32, w: i32, opaque: bool, foreground: bool) -> Shown {
        Shown { facts: win("a.exe", title), rect: Rect { x, y: 0, w, h: 100 }, opaque, foreground }
    }

    #[test]
    fn a_private_window_in_front_stops_the_frame_and_one_behind_is_blacked_out() {
        let area = Rect { x: 1000, y: 0, w: 800, h: 600 };
        let rules = PrivacyRules::default();
        let front = screen_windows(&[shown("My Bank", 1100, 200, true, true)], area, &rules);
        assert_eq!(front.front, Some(Why::Banking));
        let beside = [shown("editor", 1000, 300, true, true), shown("KeePass", 1400, 200, true, false)];
        let got = screen_windows(&beside, area, &rules);
        assert_eq!(got, Screened { front: None, blank: vec![Rect { x: 400, y: 0, w: 200, h: 100 }] });
        // fully behind an opaque window: nothing of it is on screen
        let behind = [shown("editor", 1000, 800, true, true), shown("KeePass", 1400, 200, true, false)];
        assert!(screen_windows(&behind, area, &rules).blank.is_empty());
        // behind a see-through overlay, or only partly covered: still blacked out
        let glass = [shown("overlay", 1000, 800, false, false), shown("KeePass", 1400, 200, true, false)];
        assert_eq!(screen_windows(&glass, area, &rules).blank.len(), 1);
        let partly = [shown("editor", 1000, 500, true, true), shown("KeePass", 1400, 200, true, false)];
        assert_eq!(screen_windows(&partly, area, &rules).blank.len(), 1);
        // on another display: ignored
        assert_eq!(screen_windows(&[shown("KeePass", 0, 200, true, true)], area, &rules), Screened::default());
    }

    #[test]
    fn look_commands_need_the_phrase_to_end_the_sentence() {
        for say in ["don't look", "Don’t look.", "Kratos, stop looking at my screen", "close your eyes for a second", "screen mat dekho"]
        {
            assert_eq!(look_command(say), Some(LookCommand::Pause), "{say}");
        }
        for say in ["you can look now", "open your eyes", "Look again, please"] {
            assert_eq!(look_command(say), Some(LookCommand::Resume), "{say}");
        }
        for say in ["don't look it up", "look at this", "stop watching that show and open mail", "outlook again", "what did you see"] {
            assert_eq!(look_command(say), None, "{say}");
        }
    }
}
