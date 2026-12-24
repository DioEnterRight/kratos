//! Launch-target classification and Windows command-line quoting.

/// Quote one argument so `CommandLineToArgvW` (and the MSVC runtime) parse
/// it back unchanged: wrap in quotes when needed, double the backslashes that
/// precede a quote and escape embedded quotes.
///
/// `& | < > ^ ( )` are quoted too. A program reads the same argument either way,
/// but a bare name can turn out to be a batch file (`npm` is `npm.cmd`), and
/// cmd.exe would run what follows an unquoted `&`. Quotes do not stop cmd.exe
/// from reading `%NAME%` or an embedded `"`: whoever starts a batch file must
/// refuse those.
pub fn quote_arg(arg: &str) -> String {
    let special = |c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"' | '&' | '|' | '<' | '>' | '^' | '(' | ')');
    if !arg.is_empty() && !arg.chars().any(special) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    // Backslashes before the closing quote must be doubled.
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// Join arguments into one `lpParameters` string.
pub fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

/// Reference parser for the MSVC/`CommandLineToArgvW` rules (arguments only,
/// no program name). Used to verify [`quote_arg`].
#[cfg(test)]
pub fn split_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut have_arg = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                let start = i;
                while i < chars.len() && chars[i] == '\\' {
                    i += 1;
                }
                let n = i - start;
                if i < chars.len() && chars[i] == '"' {
                    cur.extend(std::iter::repeat_n('\\', n / 2));
                    if n % 2 == 1 {
                        cur.push('"');
                        i += 1;
                    }
                } else {
                    cur.extend(std::iter::repeat_n('\\', n));
                }
                have_arg = true;
                continue;
            }
            '"' => {
                if in_quotes && i + 1 < chars.len() && chars[i + 1] == '"' {
                    // `""` inside quotes is a literal quote.
                    cur.push('"');
                    i += 1;
                } else {
                    in_quotes = !in_quotes;
                }
                have_arg = true;
            }
            ' ' | '\t' if !in_quotes => {
                if have_arg {
                    args.push(std::mem::take(&mut cur));
                    have_arg = false;
                }
            }
            _ => {
                cur.push(c);
                have_arg = true;
            }
        }
        i += 1;
    }
    if have_arg {
        args.push(cur);
    }
    args
}

/// True for `scheme:` targets such as `https://…`, `ms-settings:display`,
/// `spotify:track:…`, `steam://rungameid/570` or `mailto:x@y`. A drive
/// letter (`C:\…`) is not a scheme.
pub fn is_uri(target: &str) -> bool {
    let t = target.trim();
    let Some(colon) = t.find(':') else { return false };
    let scheme = &t[..colon];
    scheme.len() >= 2
        && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// True when the target names a path (has a separator or a drive letter)
/// rather than a bare program name such as `notepad` or `chrome.exe`.
pub fn looks_like_path(target: &str) -> bool {
    let t = target.trim();
    t.contains('\\') || t.contains('/') || (t.len() >= 2 && t.as_bytes()[1] == b':' && t.as_bytes()[0].is_ascii_alphabetic())
}

/// File names to try for a bare program name, honouring `PATHEXT`
/// (`.COM;.EXE;.BAT;…`). A name that already carries one of those
/// extensions is tried as-is only.
pub fn exe_candidates(name: &str, pathext: &str) -> Vec<String> {
    let name = name.trim();
    if name.is_empty() {
        return Vec::new();
    }
    let mut exts: Vec<String> =
        pathext.split(';').map(|e| e.trim().to_ascii_lowercase()).filter(|e| e.starts_with('.') && e.len() > 1).collect();
    if exts.is_empty() {
        exts = vec![".exe".into(), ".com".into(), ".bat".into(), ".cmd".into()];
    }
    // Prefer .exe: it is what people mean by an app name.
    if let Some(pos) = exts.iter().position(|e| e == ".exe") {
        let exe = exts.remove(pos);
        exts.insert(0, exe);
    }
    let lower = name.to_ascii_lowercase();
    if exts.iter().any(|e| lower.ends_with(e.as_str())) {
        return vec![name.to_string()];
    }
    exts.iter().map(|e| format!("{name}{e}")).collect()
}

/// Strip one pair of surrounding quotes and trailing arguments from an
/// `App Paths` style value: `"C:\Program Files\App\app.exe" --flag`.
pub fn exe_from_command(value: &str) -> String {
    let v = value.trim();
    if let Some(rest) = v.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    v.to_string()
}

/// Friendly text for a `ShellExecuteExW` failure code.
pub fn shell_error_message(code: u32, target: &str) -> String {
    match code {
        2 | 3 => format!("{target} was not found (not an installed app, file, folder or URL)"),
        5 => format!("access to {target} was denied"),
        8 | 14 => "Windows ran out of memory while launching".to_string(),
        32 => format!("{target} is in use by another process"),
        1155 => format!("no application is associated with {target}"),
        1156 => format!("the application for {target} did not respond (DDE failure)"),
        1223 => format!("launching {target} was cancelled (the elevation prompt was declined)"),
        1260 => format!("{target} is blocked by a group policy on this PC"),
        4551 => format!("{target} is blocked by Smart App Control or an App Control policy"),
        other => format!("Windows could not open {target} (error {other})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_arguments_are_left_alone() {
        assert_eq!(quote_arg("--new-window"), "--new-window");
        assert_eq!(quote_arg(r"C:\Temp\file.txt"), r"C:\Temp\file.txt");
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn quoting_round_trips_through_the_reference_parser() {
        let cases: Vec<Vec<String>> = vec![
            vec!["a b".into(), "c".into()],
            vec![r"C:\Program Files\App\".into(), "x".into()],
            vec![r#"say "hi""#.into()],
            vec![r#"back\"slash"#.into(), r"trailing\\".into()],
            vec!["".into(), "tab\there".into(), "new\nline".into()],
            vec!["https://example.com/?q=a b&c=d".into()],
            vec!["x&calc".into(), r"C:\dev\R&D".into(), "a|b".into(), "(x)".into(), "^<>".into()],
            vec![r#"\\server\share\"#.into(), r#""quoted""#.into()],
        ];
        for args in cases {
            let line = join_args(&args);
            assert_eq!(split_args(&line), args, "line: {line}");
        }
    }

    #[test]
    fn a_batch_file_never_sees_a_bare_command_separator() {
        assert_eq!(join_args(&["x&calc".into(), "y|z".into(), r"C:\dev\R&D".into()]), r#""x&calc" "y|z" "C:\dev\R&D""#);
    }

    #[test]
    fn uri_detection_handles_schemes_and_drive_letters() {
        for uri in
            ["https://kratos.dev", "ms-settings:display", "spotify:track:123", "steam://rungameid/570", "mailto:a@b.c", "shell:startup"]
        {
            assert!(is_uri(uri), "{uri}");
        }
        for not in [r"C:\Windows\notepad.exe", "notepad", "c:", "1abc:def", "", "my app.exe"] {
            assert!(!is_uri(not), "{not}");
        }
    }

    #[test]
    fn path_detection() {
        assert!(looks_like_path(r"C:\Tools\app.exe"));
        assert!(looks_like_path("D:"));
        assert!(looks_like_path(r".\run.bat"));
        assert!(looks_like_path("folder/file.txt"));
        assert!(!looks_like_path("chrome"));
        assert!(!looks_like_path("chrome.exe"));
    }

    #[test]
    fn candidates_follow_pathext_and_prefer_exe() {
        let pathext = ".COM;.EXE;.BAT;.CMD;.VBS;.MSC";
        assert_eq!(exe_candidates("code", pathext)[0], "code.exe");
        assert_eq!(exe_candidates("code", pathext).len(), 6);
        assert_eq!(exe_candidates("Code.EXE", pathext), vec!["Code.EXE"]);
        assert_eq!(exe_candidates("tool", ""), vec!["tool.exe", "tool.com", "tool.bat", "tool.cmd"]);
        assert!(exe_candidates("  ", pathext).is_empty());
    }

    #[test]
    fn app_paths_values_are_unquoted() {
        assert_eq!(exe_from_command(r#""C:\Program Files\Google\Chrome\chrome.exe" --flag"#), r"C:\Program Files\Google\Chrome\chrome.exe");
        assert_eq!(exe_from_command(r"C:\Tools\x.exe"), r"C:\Tools\x.exe");
    }

    #[test]
    fn shell_errors_are_readable() {
        assert!(shell_error_message(2, "foo").contains("not found"));
        assert!(shell_error_message(1223, "setup.exe").contains("cancelled"));
        assert!(shell_error_message(1155, "file.xyz").contains("associated"));
        assert!(shell_error_message(9999, "x").contains("9999"));
        assert!(shell_error_message(4551, "x").contains("Smart App Control"));
        assert!(!shell_error_message(1260, "x").contains("Smart App Control"));
    }
}
