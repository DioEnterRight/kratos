//! Application resolution for the launcher: spoken names ("vs code",
//! "calculator"), Start Menu shortcuts and direct paths.

use std::path::{Path, PathBuf};

/// Spoken or casual names mapped to launch targets that Windows resolves
/// through `ShellExecute` (App Paths, PATH or a URI scheme).
pub const ALIASES: &[(&str, &str)] = &[
    ("vs code", "code"),
    ("vscode", "code"),
    ("visual studio code", "code"),
    ("code", "code"),
    ("terminal", "wt"),
    ("windows terminal", "wt"),
    ("command prompt", "cmd"),
    ("cmd", "cmd"),
    ("powershell", "powershell"),
    ("pwsh", "pwsh"),
    ("chrome", "chrome"),
    ("google chrome", "chrome"),
    ("edge", "msedge"),
    ("microsoft edge", "msedge"),
    ("firefox", "firefox"),
    ("brave", "brave"),
    ("notepad", "notepad"),
    ("calculator", "calc"),
    ("calc", "calc"),
    ("paint", "mspaint"),
    ("file explorer", "explorer"),
    ("explorer", "explorer"),
    ("files", "explorer"),
    ("task manager", "taskmgr"),
    ("control panel", "control"),
    ("settings", "ms-settings:"),
    ("snipping tool", "ms-screenclip:"),
    ("spotify", "spotify:"),
    ("discord", "discord:"),
    ("slack", "slack:"),
    ("whatsapp", "whatsapp:"),
    ("teams", "msteams:"),
    ("outlook", "outlook"),
    ("word", "winword"),
    ("excel", "excel"),
    ("powerpoint", "powerpnt"),
    ("onenote", "onenote"),
    ("steam", "steam:"),
    ("epic games", "com.epicgames.launcher:"),
    ("obs", "obs64"),
    ("obs studio", "obs64"),
    ("blender", "blender"),
    ("roblox studio", "RobloxStudioBeta"),
    ("clock", "ms-clock:"),
    ("store", "ms-windows-store:"),
    ("microsoft store", "ms-windows-store:"),
    ("camera", "microsoft.windows.camera:"),
    ("photos", "ms-photos:"),
    ("mail", "outlookmail:"),
    ("calendar", "outlookcal:"),
    ("maps", "bingmaps:"),
    ("weather", "msnweather:"),
    ("xbox", "xbox:"),
    ("visual studio", "devenv"),
    ("notepad++", "notepad++"),
    ("notepad plus plus", "notepad++"),
    ("telegram", "tg:"),
    ("zoom", "zoom"),
    ("vlc", "vlc"),
    ("gimp", "gimp"),
    ("figma", "figma"),
    ("postman", "postman"),
    ("github desktop", "github"),
    ("android studio", "studio64"),
    ("unity hub", "unity hub"),
    ("snip", "ms-screenclip:"),
    ("calculator app", "calc"),
];

/// Normalise a spoken app name: lower-case, strip filler words.
pub fn normalize(name: &str) -> String {
    let lower = name.trim().trim_matches(|c: char| c == '"' || c == '\'' || c == '.').to_lowercase();
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    while let Some(first) = words.first() {
        if matches!(*first, "the" | "my" | "app" | "application" | "program") {
            words.remove(0);
        } else {
            break;
        }
    }
    while let Some(last) = words.last() {
        if matches!(*last, "app" | "application" | "program" | "please" | "for" | "me") {
            words.pop();
        } else {
            break;
        }
    }
    words.join(" ")
}

pub fn alias_for(name: &str) -> Option<&'static str> {
    let n = normalize(name);
    ALIASES.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
}

/// How an app is named aloud: "VS Code", "Microsoft Edge", "Spotify".
const DISPLAY_NAMES: &[(&str, &str)] = &[
    ("code", "VS Code"),
    ("wt", "Windows Terminal"),
    ("cmd", "Command Prompt"),
    ("powershell", "PowerShell"),
    ("pwsh", "PowerShell"),
    ("msedge", "Microsoft Edge"),
    ("calc", "Calculator"),
    ("mspaint", "Paint"),
    ("explorer", "File Explorer"),
    ("taskmgr", "Task Manager"),
    ("control", "Control Panel"),
    ("ms-settings:", "Settings"),
    ("ms-screenclip:", "Snipping Tool"),
    ("winword", "Word"),
    ("powerpnt", "PowerPoint"),
    ("obs64", "OBS Studio"),
    ("msteams:", "Teams"),
    ("com.epicgames.launcher:", "Epic Games"),
    ("RobloxStudioBeta", "Roblox Studio"),
    ("ms-windows-store:", "Microsoft Store"),
    ("microsoft.windows.camera:", "Camera"),
    ("ms-photos:", "Photos"),
    ("outlookmail:", "Mail"),
    ("outlookcal:", "Calendar"),
    ("bingmaps:", "Maps"),
    ("msnweather:", "Weather"),
    ("ms-clock:", "Clock"),
    ("xbox:", "Xbox"),
];

/// Speakable name for a launch request.
pub fn display_name(name: &str) -> String {
    if let Some(target) = alias_for(name) {
        if let Some((_, pretty)) = DISPLAY_NAMES.iter().find(|(t, _)| *t == target) {
            return (*pretty).to_string();
        }
    }
    let n = normalize(name);
    let n = n.trim_end_matches(".exe").trim_end_matches(':');
    n.split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Process images whose name differs from their launch alias.
const PROCESS_IMAGES: &[(&str, &str)] = &[
    ("calc", "CalculatorApp.exe"),
    ("ms-settings:", "SystemSettings.exe"),
    ("msteams:", "ms-teams.exe"),
    ("ms-photos:", "Photos.exe"),
    ("ms-clock:", "Time.exe"),
    ("ms-windows-store:", "WinStore.App.exe"),
    ("microsoft.windows.camera:", "WindowsCamera.exe"),
    ("spotify:", "Spotify.exe"),
    ("discord:", "Discord.exe"),
    ("slack:", "slack.exe"),
    ("whatsapp:", "WhatsApp.exe"),
    ("steam:", "steam.exe"),
    ("com.epicgames.launcher:", "EpicGamesLauncher.exe"),
    ("wt", "WindowsTerminal.exe"),
    ("ms-screenclip:", "SnippingTool.exe"),
    ("github", "GitHubDesktop.exe"),
    ("unity hub", "Unity Hub.exe"),
];

/// Windows programs that show the windows of other apps: `(host, the apps it
/// shows)`, both as lower-case image stems.
const WINDOW_HOSTS: &[(&str, &[&str])] = &[
    ("applicationframehost", &["calculatorapp", "systemsettings", "photos", "time", "winstore.app", "windowscamera"]),
    ("windowsterminal", &["cmd", "powershell", "pwsh"]),
    ("explorer", &["control"]),
];

/// Whether windows of the app `image` can belong to the process `host`
/// (lower-case image stems).
pub fn hosted_by(image: &str, host: &str) -> bool {
    WINDOW_HOSTS.iter().any(|(h, apps)| *h == host && apps.contains(&image))
}

/// The process image a spoken app name runs as ("vs code" → `code.exe`).
pub fn process_image(name: &str) -> String {
    let n = normalize(name);
    if n.ends_with(".exe") {
        return n;
    }
    let target = alias_for(&n).unwrap_or(n.as_str()).to_string();
    if let Some((_, image)) = PROCESS_IMAGES.iter().find(|(t, _)| *t == target) {
        return (*image).to_string();
    }
    format!("{}.exe", target.trim_end_matches(':').replace(' ', ""))
}

/// Whether [`process_image`] knows the app's executable for sure rather than
/// guessing it from a spoken name: an `.exe` name, a built-in alias to a
/// classic program (`chrome` → `chrome.exe`, resolved through App Paths), or
/// the image table of protocol and Store apps.
pub fn knows_process_image(name: &str) -> bool {
    let n = normalize(name);
    if n.ends_with(".exe") {
        return true;
    }
    match alias_for(&n) {
        Some(target) => !target.contains(':') || PROCESS_IMAGES.iter().any(|(t, _)| *t == target),
        None => PROCESS_IMAGES.iter().any(|(t, _)| *t == n),
    }
}

/// One launchable entry from the Start Menu.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
}

/// Start Menu program folders for the current user and all users.
pub fn start_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        dirs.push(PathBuf::from(program_data).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    dirs.retain(|d| d.is_dir());
    dirs
}

/// Index `.lnk`, `.url` and `.appref-ms` shortcuts below `roots` (depth 4).
pub fn index_shortcuts(roots: &[PathBuf]) -> Vec<AppEntry> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !matches!(ext.as_str(), "lnk" | "url" | "appref-ms") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let lower = stem.to_lowercase();
            if lower.contains("uninstall") || lower.contains("readme") || (lower.contains("help") && lower.contains("documentation")) {
                continue;
            }
            out.push(AppEntry { name: stem.to_string(), path: path.to_string_lossy().to_string() });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    out
}

/// Add the packaged apps of a `shell:AppsFolder` listing (`[{name, id}]`) that
/// the shortcut index does not already have, as `shell:AppsFolder\<AUMID>`
/// launch targets. Desktop entries (paths) are skipped: their shortcuts are
/// indexed already.
pub fn merge_apps_folder(list: &mut Vec<AppEntry>, folder: &serde_json::Value) {
    let Some(items) = folder.as_array() else { return };
    for item in items {
        let (Some(name), Some(id)) = (item.get("name").and_then(|v| v.as_str()), item.get("id").and_then(|v| v.as_str())) else {
            continue;
        };
        // an AUMID is `PackageFamilyName!AppId`; paths and URLs are not
        let packaged = id.contains('!') && !id.contains('\\') && !id.contains('/') && !id.contains(' ');
        if !packaged || name.trim().is_empty() || list.iter().any(|e| e.name.eq_ignore_ascii_case(name)) {
            continue;
        }
        list.push(AppEntry { name: name.to_string(), path: format!("shell:AppsFolder\\{id}") });
    }
    list.sort_by_key(|a| a.name.to_lowercase());
}

/// Score how well a shortcut name matches a spoken query (higher is better).
pub fn match_score(query: &str, name: &str) -> u32 {
    let q = normalize(query);
    let n = name.to_lowercase();
    if q.is_empty() {
        return 0;
    }
    if n == q {
        return 1000;
    }
    if n.starts_with(&q) {
        return 800 - (n.len().saturating_sub(q.len()) as u32).min(300);
    }
    if n.contains(&q) {
        return 600 - (n.len().saturating_sub(q.len()) as u32).min(300);
    }
    // All query words present somewhere in the name.
    let words: Vec<&str> = q.split_whitespace().collect();
    if !words.is_empty() && words.iter().all(|w| n.contains(w)) {
        return 400;
    }
    // Initials ("vsc" -> "Visual Studio Code").
    let initials: String = n.split_whitespace().filter_map(|w| w.chars().next()).collect();
    if initials == q.replace(' ', "") {
        return 300;
    }
    0
}

/// Best shortcut for `query`, if any scores above the noise floor.
pub fn best_match<'a>(query: &str, entries: &'a [AppEntry]) -> Option<&'a AppEntry> {
    entries.iter().map(|e| (match_score(query, &e.name), e)).filter(|(s, _)| *s >= 300).max_by_key(|(s, _)| *s).map(|(_, e)| e)
}

/// True for targets the shell opens directly: `shell:` folders
/// (`shell:Downloads`, `shell:AppsFolder\\<AUMID>`) and URI schemes such as
/// `ms-settings:bluetooth` or `spotify:search:x`. Web URLs, `file:` URLs and
/// drive paths are not shell targets.
pub fn is_shell_target(target: &str) -> bool {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("shell:") {
        return t.len() > 6;
    }
    if lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("file:") || t.contains(' ') {
        return false;
    }
    match t.split_once(':') {
        Some((scheme, _)) => {
            scheme.len() >= 2
                && scheme.as_bytes()[0].is_ascii_alphabetic()
                && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        }
        None => false,
    }
}

/// True when `target` is an existing file or folder path.
pub fn is_path(target: &str) -> bool {
    let p = Path::new(target.trim());
    p.is_absolute() && p.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_resolve_spoken_names() {
        assert_eq!(alias_for("VS Code"), Some("code"));
        assert_eq!(alias_for("the calculator app"), Some("calc"));
        assert_eq!(alias_for("Microsoft Edge"), Some("msedge"));
        assert_eq!(alias_for("no such thing"), None);
    }

    #[test]
    fn display_names_and_process_images() {
        assert_eq!(display_name("vs code"), "VS Code");
        assert_eq!(display_name("the calculator app"), "Calculator");
        assert_eq!(display_name("blender"), "Blender");
        assert_eq!(process_image("VS Code"), "code.exe");
        assert_eq!(process_image("calculator"), "CalculatorApp.exe");
        assert_eq!(process_image("spotify"), "Spotify.exe");
        assert_eq!(process_image("chrome.exe"), "chrome.exe");
        assert_eq!(process_image("github desktop"), "GitHubDesktop.exe");
        assert_eq!(process_image("unity hub"), "Unity Hub.exe");
        assert!(knows_process_image("Google Chrome") && knows_process_image("chrome.exe"));
        assert!(knows_process_image("calc"), "the image table counts");
        assert!(!knows_process_image("some unknown tool"), "a guessed image is not proof");
        assert_eq!(process_image("some tool"), "sometool.exe");
    }

    #[test]
    fn match_scoring_prefers_exact_then_prefix() {
        let entries = vec![
            AppEntry { name: "Visual Studio Code".into(), path: "a".into() },
            AppEntry { name: "Visual Studio Installer".into(), path: "b".into() },
            AppEntry { name: "Spotify".into(), path: "c".into() },
        ];
        assert_eq!(best_match("spotify", &entries).unwrap().path, "c");
        assert_eq!(best_match("visual studio code", &entries).unwrap().path, "a");
        assert_eq!(best_match("vsc", &entries).unwrap().path, "a");
        assert!(best_match("zzz", &entries).is_none());
    }

    #[test]
    fn store_apps_merge_from_the_apps_folder() {
        let mut list = vec![AppEntry { name: "Spotify".into(), path: "C:\\x\\Spotify.lnk".into() }];
        let folder = serde_json::json!([
            { "name": "Calculator", "id": "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App" },
            { "name": "Spotify", "id": "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" },
            { "name": "Notepad++", "id": "{6D809377-6AF0-444B-8957-A3773F02200E}\\Notepad++\\notepad++.exe" }
        ]);
        merge_apps_folder(&mut list, &folder);
        assert_eq!(list.len(), 2, "{list:?}");
        let calc = best_match("calculator", &list).unwrap();
        assert_eq!(calc.path, "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        assert!(is_shell_target(&calc.path));
    }

    #[test]
    fn shell_targets_are_recognised() {
        for yes in [
            "ms-settings:bluetooth",
            "ms-settings:",
            "spotify:search:lofi",
            "shell:Downloads",
            "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            "steam://open/games",
        ] {
            assert!(is_shell_target(yes), "{yes}");
        }
        for no in ["C:\\Windows\\notepad.exe", "https://youtube.com", "file:///c:/x", "spotify", "vs code", "shell:", "c:"] {
            assert!(!is_shell_target(no), "{no}");
        }
    }

    #[test]
    fn shortcut_index_walks_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Tools")).unwrap();
        std::fs::write(dir.path().join("Tools/Blender 4.2.lnk"), b"x").unwrap();
        std::fs::write(dir.path().join("Uninstall Blender.lnk"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        let idx = index_shortcuts(&[dir.path().to_path_buf()]);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].name, "Blender 4.2");
        assert_eq!(best_match("blender", &idx).unwrap().name, "Blender 4.2");
    }
}
