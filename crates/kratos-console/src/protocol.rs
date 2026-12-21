//! The `kratos.com` ⇄ `kratos.exe` launch protocol, shared by both binaries.
//!
//! `kratos.exe` is a GUI-subsystem program, so a double-click never shows a
//! console — but a shell does not wait for a GUI program either. `kratos.com`
//! is a tiny console-subsystem launcher shipped next to it: shells resolve
//! `kratos` to the `.com` first because `PATHEXT` lists `.COM` before `.EXE`
//! (the `devenv.com` / `devenv.exe` pattern). The launcher runs `kratos.exe`
//! with the same arguments and inherited standard handles, waits for it and
//! exits with its exit code. It describes itself to the child in one
//! environment variable:
//!
//! ```text
//! KRATOS_CONSOLE_LAUNCHER=v1;pid=<launcher pid>;event=<inheritable event handle, hex>
//! ```
//!
//! * `pid` — `kratos.exe` checks that this is its parent, attaches to the
//!   launcher's console instead of allocating one, and never pauses before it
//!   exits (closing a console the launcher owns is the launcher's call).
//! * `event` — a manual-reset event the launcher waits on together with the
//!   child process. `kratos.exe` sets it when the invocation opens the HUD, so
//!   typing `kratos` in a terminal starts the HUD and returns to the prompt.
//!
//! `kratos.exe` removes the variable from its own environment at start-up, so
//! programs it launches never inherit it.
//!
//! This file is compiled into both crates (`kratos-console` as a module,
//! `kratos-app` through `#[path]`), so it stays self-contained: std only, no
//! `crate::` paths.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Environment variable that carries the [`LauncherMarker`].
pub const LAUNCHER_ENV: &str = "KRATOS_CONSOLE_LAUNCHER";

/// Protocol version tag that starts every marker.
const VERSION_TAG: &str = "v1";

/// File name of the GUI binary the launcher starts.
pub const GUI_EXE: &str = if cfg!(windows) { "kratos.exe" } else { "kratos" };

/// File names the console launcher ships under: `kratos.com` in releases,
/// `kratos-console.exe` / `kratos-console` straight out of `cargo build`.
pub const LAUNCHER_FILE_NAMES: [&str; 3] = ["kratos.com", "kratos-console.exe", "kratos-console"];

/// Exit status of the launcher when it cannot start `kratos.exe` at all (the
/// shell convention for "command not found").
pub const EXIT_LAUNCH_FAILED: i32 = 127;

/// What the launcher tells `kratos.exe` about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LauncherMarker {
    /// Process id of the launcher, which is the GUI child's parent.
    pub launcher_pid: u32,
    /// Raw value of the inheritable hand-off event, when the launcher made one.
    pub handoff_event: Option<usize>,
}

impl LauncherMarker {
    /// The environment value, e.g. `v1;pid=4242;event=1a4`.
    pub fn encode(&self) -> String {
        match self.handoff_event {
            Some(event) => format!("{VERSION_TAG};pid={};event={event:x}", self.launcher_pid),
            None => format!("{VERSION_TAG};pid={}", self.launcher_pid),
        }
    }

    /// Parse an environment value. Anything malformed — another protocol
    /// version, unknown or repeated keys, pid 0, a null handle — yields `None`,
    /// and `kratos.exe` then behaves as if it had been started directly.
    pub fn decode(text: &str) -> Option<Self> {
        let mut fields = text.trim().split(';');
        if fields.next()?.trim() != VERSION_TAG {
            return None;
        }
        let mut pid = None;
        let mut event = None;
        for field in fields {
            let (key, value) = field.split_once('=')?;
            let value = value.trim();
            match key.trim() {
                "pid" if pid.is_none() => pid = Some(value.parse::<u32>().ok().filter(|p| *p != 0)?),
                "event" if event.is_none() => event = Some(usize::from_str_radix(value, 16).ok().filter(|h| *h != 0)?),
                _ => return None,
            }
        }
        Some(Self { launcher_pid: pid?, handoff_event: event })
    }
}

/// Arguments the launcher forwards: everything after its own program name,
/// untouched (the OS strings are never re-encoded, so odd quoting, empty
/// arguments and non-UTF-8 survive the trip).
pub fn forwarded_args<I: IntoIterator<Item = OsString>>(argv: I) -> Vec<OsString> {
    argv.into_iter().skip(1).collect()
}

/// The GUI binary that sits next to a launcher at `launcher`.
pub fn gui_exe_beside(launcher: &Path) -> PathBuf {
    launcher.with_file_name(GUI_EXE)
}

/// True when `name` is one of the launcher's file names (case-insensitive,
/// as file names are on Windows).
pub fn is_launcher_file_name(name: &str) -> bool {
    LAUNCHER_FILE_NAMES.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// Why a launcher at `launcher` must not start anything: installed under the
/// GUI binary's own name it would start itself forever.
pub fn launcher_name_problem(launcher: &Path) -> Option<String> {
    let name = launcher.file_name()?.to_string_lossy();
    name.eq_ignore_ascii_case(GUI_EXE)
        .then(|| format!("the console launcher is installed as {name}; ship it as kratos.com next to the real {GUI_EXE}"))
}

/// The binary MCP clients should start: the GUI-subsystem `kratos.exe`, which
/// never opens a console window, even when the question came through the
/// launcher.
pub fn mcp_server_binary(current_exe: &Path) -> PathBuf {
    match current_exe.file_name().and_then(|n| n.to_str()) {
        Some(name) if is_launcher_file_name(name) => gui_exe_beside(current_exe),
        _ => current_exe.to_path_buf(),
    }
}

/// How the launcher's wait for `kratos.exe` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    /// The child exited with this code (`None` if the OS reported none).
    Exited(Option<i32>),
    /// The child set the hand-off event: it is the HUD and keeps running.
    HandedOff,
}

/// What the launcher does once the wait is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finish {
    /// The launcher's own exit code.
    pub code: i32,
    /// Keep the window open until Enter is pressed.
    pub pause: bool,
}

/// Exit with the child's exit code — every bit of it: Windows codes are
/// `u32` (`0xC000013A` after Ctrl+C) and `std::process::exit` passes the
/// `i32` straight back to `ExitProcess`.
pub fn exit_code(code: Option<i32>) -> i32 {
    code.unwrap_or(1)
}

/// Decide the launcher's exit code and whether to pause. A console the
/// launcher owns alone (double-click on kratos.com, the Run dialog) would
/// vanish with the output, so it waits for Enter — but only when a person
/// can press it (stdin is that console) and never after a hand-off to the HUD.
pub fn finish(outcome: WaitOutcome, console_owned: bool, interactive_stdin: bool) -> Finish {
    match outcome {
        WaitOutcome::HandedOff => Finish { code: 0, pause: false },
        WaitOutcome::Exited(code) => Finish { code: exit_code(code), pause: console_owned && interactive_stdin },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_round_trip() {
        for marker in [
            LauncherMarker { launcher_pid: 4242, handoff_event: Some(0x1a4) },
            LauncherMarker { launcher_pid: 1, handoff_event: None },
            LauncherMarker { launcher_pid: u32::MAX, handoff_event: Some(usize::MAX) },
        ] {
            let text = marker.encode();
            assert!(text.starts_with("v1;pid="), "{text}");
            assert_eq!(LauncherMarker::decode(&text), Some(marker), "{text}");
        }
        assert_eq!(LauncherMarker { launcher_pid: 4242, handoff_event: Some(0x1a4) }.encode(), "v1;pid=4242;event=1a4");
    }

    #[test]
    fn marker_parsing_is_strict_but_tolerates_whitespace_and_order() {
        assert_eq!(
            LauncherMarker::decode(" v1 ; event = 1A4 ; pid = 77 \n"),
            Some(LauncherMarker { launcher_pid: 77, handoff_event: Some(0x1a4) })
        );
        for bad in [
            "",
            "v1",
            "v2;pid=4",
            "pid=4",
            "v1;pid=0",
            "v1;pid=-3",
            "v1;pid=abc",
            "v1;pid=4;event=0",
            "v1;pid=4;event=zz",
            "v1;pid=4;pid=5",
            "v1;pid=4;event=1;event=2",
            "v1;pid=4;colour=red",
            "v1;pid",
            "v1;event=10",
        ] {
            assert_eq!(LauncherMarker::decode(bad), None, "{bad:?} must be rejected");
        }
    }

    #[test]
    fn arguments_are_forwarded_verbatim() {
        let argv: Vec<OsString> = ["C:\\Kratos\\kratos.com", "ask", "open \"spotify\" now", "", "--json", "naïve — ünïcode", "a\\\\b\\"]
            .iter()
            .map(OsString::from)
            .collect();
        let forwarded = forwarded_args(argv.clone());
        assert_eq!(forwarded, argv[1..].to_vec());
        assert!(forwarded_args(Vec::<OsString>::new()).is_empty());
        assert!(forwarded_args(vec![OsString::from("kratos.com")]).is_empty(), "a bare launch forwards nothing");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_arguments_survive() {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(vec![0x66, 0xff, 0x6f]);
        assert_eq!(forwarded_args(vec![OsString::from("kratos-console"), raw.clone()]), vec![raw]);
    }

    #[test]
    fn the_gui_binary_sits_next_to_the_launcher() {
        let launcher = Path::new("dist").join("kratos.com");
        assert_eq!(gui_exe_beside(&launcher), Path::new("dist").join(GUI_EXE));
        assert_eq!(gui_exe_beside(Path::new("kratos-console")), Path::new(GUI_EXE));
        assert!(is_launcher_file_name("KRATOS.COM"));
        assert!(is_launcher_file_name("kratos-console.exe"));
        assert!(!is_launcher_file_name("kratos.exe"));
        assert!(!is_launcher_file_name("kratos"));
    }

    #[test]
    fn a_launcher_named_like_the_gui_binary_refuses_to_run() {
        let wrong = Path::new("dist").join(GUI_EXE.to_uppercase());
        assert!(launcher_name_problem(&wrong).is_some_and(|why| why.contains("kratos.com")));
        assert_eq!(launcher_name_problem(&Path::new("dist").join("kratos.com")), None);
        assert_eq!(launcher_name_problem(Path::new("")), None);
    }

    #[test]
    fn mcp_clients_are_pointed_at_the_gui_binary() {
        let dist = Path::new("C:").join("Kratos");
        assert_eq!(mcp_server_binary(&dist.join("kratos.com")), dist.join(GUI_EXE));
        assert_eq!(mcp_server_binary(&dist.join("Kratos-Console.exe")), dist.join(GUI_EXE));
        assert_eq!(mcp_server_binary(&dist.join("kratos.exe")), dist.join("kratos.exe"));
        assert_eq!(mcp_server_binary(Path::new("/usr/local/bin/kratos")), Path::new("/usr/local/bin/kratos"));
    }

    #[test]
    fn exit_codes_propagate_bit_for_bit() {
        assert_eq!(exit_code(Some(0)), 0);
        assert_eq!(exit_code(Some(3)), 3);
        // STATUS_CONTROL_C_EXIT as Windows reports it through ExitStatus::code().
        let ctrl_c = 0xC000_013Au32 as i32;
        assert_eq!(exit_code(Some(ctrl_c)) as u32, 0xC000_013A);
        assert_eq!(exit_code(None), 1);
    }

    #[test]
    fn finishing_pauses_only_for_an_owned_interactive_console() {
        assert_eq!(finish(WaitOutcome::Exited(Some(2)), false, true), Finish { code: 2, pause: false });
        assert_eq!(finish(WaitOutcome::Exited(Some(0)), true, true), Finish { code: 0, pause: true });
        assert_eq!(finish(WaitOutcome::Exited(Some(0)), true, false), Finish { code: 0, pause: false }, "piped stdin");
        assert_eq!(finish(WaitOutcome::Exited(None), true, true), Finish { code: 1, pause: true });
        assert_eq!(finish(WaitOutcome::HandedOff, true, true), Finish { code: 0, pause: false }, "the HUD keeps running");
    }
}
