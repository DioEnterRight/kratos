//! Crash capture.
//!
//! The panic hook first latches the hard stop and lets go of held mouse
//! buttons — the other threads are still running and nobody watches them any
//! more — and puts the standard system cursors back (the KRATOS cursor theme
//! is applied system-wide and must not outlive the process). Then it writes a
//! self-contained report — message, location, thread, backtrace, build and the
//! tail of `kratos.log` — to `<data dir>/logs/crash-<unix>.log` and still
//! prints the usual panic message to stderr. A windowed KRATOS comes back by
//! itself, quietly as the orb, and says what happened; after
//! [`MAX_RESTARTS`] restarts in [`RESTART_WINDOW_SECS`] it stays closed and
//! shows a native message box instead. Release builds use `panic = "abort"`;
//! the hook runs before the abort, so nothing is lost.
//!
//! Faults that are not Rust panics (an access violation in a driver DLL) take
//! the same way, with a minidump `crash-<unix>.dmp` beside the report.

use std::any::Any;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// File-name prefix of crash reports inside the log folder.
pub const CRASH_PREFIX: &str = "crash-";
/// Crash reports kept; older ones are deleted when a new one is written.
pub const KEEP_CRASH_REPORTS: usize = 10;
/// Lines of `kratos.log` copied into each report.
pub const LOG_TAIL_LINES: usize = 40;
/// KRATOS restarts itself this often within [`RESTART_WINDOW_SECS`].
pub const MAX_RESTARTS: usize = 2;
pub const RESTART_WINDOW_SECS: i64 = 600;
/// Set for the process that replaces a crashed one.
const RECOVERED_ENV: &str = "KRATOS_RECOVERED";

/// Everything a crash report contains, gathered by the hook.
#[derive(Debug, Clone)]
pub struct CrashDetails {
    pub message: String,
    pub location: String,
    pub thread: String,
    pub backtrace: String,
    pub version: String,
    /// Link stamp and image size of kratos.exe: which PDB resolves `frames`.
    pub build: String,
    /// `kratos.exe+0x1234` per frame, innermost first.
    pub frames: Vec<String>,
    pub target: String,
    pub unix_secs: i64,
    pub log_tail: Vec<String>,
}

/// Render a crash report. Pure: the hook gathers the details, this formats.
pub fn crash_report(details: &CrashDetails) -> String {
    let when = chrono::DateTime::from_timestamp(details.unix_secs, 0)
        .map(|utc| utc.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S %:z").to_string())
        .unwrap_or_else(|| "unknown time".to_string());
    let mut out = String::with_capacity(4096);
    out.push_str("KRATOS CRASH REPORT\n");
    out.push_str("===================\n");
    let rows = [
        ("time", format!("{when} (unix {})", details.unix_secs)),
        ("version", details.version.clone()),
        ("build", details.build.clone()),
        ("target", details.target.clone()),
        ("os", format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)),
        ("thread", details.thread.clone()),
        ("location", details.location.clone()),
        ("message", details.message.clone()),
    ];
    for (key, value) in rows {
        let mut lines = value.lines();
        out.push_str(&format!("{key:<9}: {}\n", lines.next().unwrap_or("")));
        for more in lines {
            out.push_str(&format!("{:<9}  {more}\n", ""));
        }
    }
    out.push_str("\nbacktrace\n---------\n");
    let trace = details.backtrace.trim_end();
    out.push_str(if trace.is_empty() { "(no backtrace captured)" } else { trace });
    out.push('\n');
    if !details.frames.is_empty() {
        out.push_str("\nframes (resolve with scripts/resolve-crash.ps1)\n------\n");
        for frame in &details.frames {
            out.push_str(frame);
            out.push('\n');
        }
    }
    out.push_str(&format!("\nlast {} lines of kratos.log\n", details.log_tail.len()));
    out.push_str(&"-".repeat(26 + details.log_tail.len().to_string().len()));
    out.push('\n');
    if details.log_tail.is_empty() {
        out.push_str("(log file empty or missing)\n");
    }
    for line in &details.log_tail {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The panic payload as text (`panic!` with a literal or a formatted string).
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-text panic payload".to_string()
    }
}

/// Last `max_lines` lines of a text file, reading at most its final 64 KiB.
pub fn log_tail(path: &Path, max_lines: usize) -> Vec<String> {
    const WINDOW: u64 = 64 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(WINDOW);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::with_capacity((len - start) as usize);
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    // When the window starts mid-file the first line is probably partial.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(max_lines);
    lines[skip..].iter().map(|l| l.to_string()).collect()
}

/// Sort key of a crash report file name: `crash-<unix>[-<n>].log`.
fn report_key(path: &Path) -> Option<(i64, u32)> {
    let name = path.file_name()?.to_str()?;
    let body = name.strip_prefix(CRASH_PREFIX)?.strip_suffix(".log")?;
    let (secs, seq) = match body.split_once('-') {
        Some((secs, seq)) => (secs, seq.parse().ok()?),
        None => (body, 0),
    };
    Some((secs.parse().ok()?, seq))
}

/// Unix time a crash report was written, from its file name.
pub fn crash_timestamp(path: &Path) -> Option<i64> {
    report_key(path).map(|(secs, _)| secs)
}

fn reports_in(dir: &Path) -> Vec<((i64, u32), PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut reports: Vec<((i64, u32), PathBuf)> =
        entries.flatten().map(|e| e.path()).filter_map(|p| report_key(&p).map(|k| (k, p))).collect();
    reports.sort_by_key(|(key, _)| *key);
    reports
}

/// Newest crash report in `dir`.
pub fn last_crash_in(dir: &Path) -> Option<PathBuf> {
    reports_in(dir).pop().map(|(_, path)| path)
}

/// Newest crash report in the log folder, if KRATOS ever crashed.
pub fn last_crash() -> Option<PathBuf> {
    last_crash_in(&crate::logging::log_dir())
}

/// Write `report` as a new `crash-<unix>.log` (never overwriting another
/// crash from the same second) and prune old reports.
pub fn write_crash_report(dir: &Path, unix_secs: i64, report: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let mut seq = 0u32;
    let (path, mut file) = loop {
        let name = if seq == 0 { format!("{CRASH_PREFIX}{unix_secs}.log") } else { format!("{CRASH_PREFIX}{unix_secs}-{seq}.log") };
        let path = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => break (path, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && seq < 1000 => seq += 1,
            Err(err) => return Err(err),
        }
    };
    file.write_all(report.as_bytes())?;
    let _ = file.sync_all();
    prune_reports(dir, KEEP_CRASH_REPORTS);
    Ok(path)
}

fn prune_reports(dir: &Path, keep: usize) {
    let reports = reports_in(dir);
    let excess = reports.len().saturating_sub(keep);
    for (_, old) in reports.into_iter().take(excess) {
        let _ = std::fs::remove_file(old.with_extension("dmp"));
        let _ = std::fs::remove_file(old);
    }
}

/// At most `max_chars` characters of `text`, with an ellipsis when cut.
fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

/// Text of the message box shown when a windowed KRATOS crashes.
pub fn crash_dialog_text(message: &str, saved: &io::Result<PathBuf>) -> String {
    let message = clip(message, 400);
    match saved {
        Ok(path) => format!(
            "KRATOS hit an unexpected error and has to close.\n\n{message}\n\nA crash report was saved to:\n{}\n\nRun `kratos doctor` to check this PC, and include the report when you file an issue.",
            path.display()
        ),
        Err(err) => format!("KRATOS hit an unexpected error and has to close.\n\n{message}\n\nThe crash report could not be saved ({err})."),
    }
}

/// Whether a crash at `now`, already written to `dir`, is followed by a restart.
fn may_restart(dir: &Path, now: i64) -> bool {
    let recent = reports_in(dir).iter().filter(|((at, _), _)| (now - RESTART_WINDOW_SECS..=now).contains(at)).count();
    (1..=MAX_RESTARTS).contains(&recent)
}

/// How the KRATOS that takes over is started: orb only, and still stopped when a hard
/// stop was latched. That latch dies with the last process that knows of it, and only
/// the user may release it.
fn successor_args(stopped: bool) -> &'static [&'static str] {
    if stopped {
        &["run", "--minimized", "--mode", "halted"]
    } else {
        &["run", "--minimized"]
    }
}

/// Start the KRATOS that takes over. It waits for this process to be gone.
fn start_successor(stopped: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe)
        .args(successor_args(stopped))
        .env(RECOVERED_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// True once in a process that replaces a crashed one.
pub fn take_recovered_mark() -> bool {
    let marked = std::env::var_os(RECOVERED_ENV).is_some();
    // programs KRATOS starts must not inherit it
    std::env::remove_var(RECOVERED_ENV);
    marked
}

/// Come back, or say why not. `stopped`: a hard stop was latched before the crash.
fn recover_or_tell(dir: &Path, details: &CrashDetails, saved: &io::Result<PathBuf>, interactive_gui: bool, stopped: bool) {
    if !interactive_gui {
        return;
    }
    if saved.is_ok() && may_restart(dir, details.unix_secs) && start_successor(stopped) {
        return;
    }
    crate::platform::message_box("KRATOS crashed", &crash_dialog_text(&details.message, saved), true);
}

static WINDOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A fault outside Rust (the Windows handler calls this on a helper thread).
/// `dump` writes the minidump to the path it is given.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn on_fault(code: u32, address: usize, frames: &[usize], dump: impl FnOnce(&Path) -> bool) {
    let stopped = crate::platform::emergency_stop();
    crate::platform::restore_system_cursors();
    let dir = crate::logging::log_dir();
    let details = CrashDetails {
        message: format!("Windows ended KRATOS: exception {code:#010X}"),
        location: crate::platform::code_location(address),
        thread: "(outside Rust)".into(),
        backtrace: String::new(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        build: crate::platform::build_id(),
        frames: frames.iter().map(|f| crate::platform::code_location(*f)).collect(),
        target: crate::platform::target_label().to_string(),
        unix_secs: kratos_core::unix_secs(),
        log_tail: log_tail(&dir.join(crate::logging::LOG_FILE_NAME), LOG_TAIL_LINES),
    };
    let saved = write_crash_report(&dir, details.unix_secs, &crash_report(&details));
    if let Ok(path) = &saved {
        dump(&path.with_extension("dmp"));
    }
    recover_or_tell(&dir, &details, &saved, WINDOWED.load(std::sync::atomic::Ordering::Relaxed), stopped);
}

/// Install the crash hook. Call once, early in `main`, after logging is up.
/// `interactive_gui` is true when no console is attached (double-clicked exe,
/// sign-in startup): KRATOS then restarts itself or shows a message box
/// instead of stderr text.
pub fn install_panic_hook(interactive_gui: bool) {
    WINDOWED.store(interactive_gui, std::sync::atomic::Ordering::Relaxed);
    crate::platform::install_fault_handler();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Before anything that could fail or wait: nothing may go on clicking behind a
        // dead KRATOS, and the user must not be left with its cursors.
        let dies = cfg!(panic = "abort");
        let stopped = dies && crate::platform::emergency_stop();
        crate::platform::restore_system_cursors();
        let message = panic_message(info.payload());
        let location =
            info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_else(|| "unknown location".to_string());
        let thread = std::thread::current().name().unwrap_or("<unnamed>").to_string();
        let dir = crate::logging::log_dir();
        let details = CrashDetails {
            message: message.clone(),
            location: location.clone(),
            thread: thread.clone(),
            backtrace: std::backtrace::Backtrace::force_capture().to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            build: crate::platform::build_id(),
            frames: crate::platform::stack_frames(),
            target: crate::platform::target_label().to_string(),
            unix_secs: kratos_core::unix_secs(),
            log_tail: log_tail(&dir.join(crate::logging::LOG_FILE_NAME), LOG_TAIL_LINES),
        };
        // The report goes to disk first: it is the one thing that must survive.
        let saved = write_crash_report(&dir, details.unix_secs, &crash_report(&details));
        tracing::error!(target: "kratos::crash", %message, %location, %thread, report = ?saved.as_ref().ok(), "KRATOS panicked");
        default_hook(info);
        recover_or_tell(&dir, &details, &saved, interactive_gui && dies, stopped);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(tail: Vec<String>) -> CrashDetails {
        CrashDetails {
            message: "called `Option::unwrap()` on a `None` value".into(),
            location: "crates/kratos-app/src/hud/mod.rs:120:9".into(),
            thread: "main".into(),
            backtrace: "   0: kratos::hud::run\n   1: kratos::main".into(),
            version: "0.2.0".into(),
            build: "694A1C20e4f000".into(),
            frames: vec!["kratos.exe+0x1a2b3c".into()],
            target: "x86_64-pc-windows-msvc".into(),
            unix_secs: 1_797_000_000,
            log_tail: tail,
        }
    }

    #[test]
    fn report_contains_every_section_in_order() {
        let text = crash_report(&details(vec!["INFO boot".into(), "WARN gpu fallback".into()]));
        let order = [
            "KRATOS CRASH REPORT",
            "time     :",
            "version  : 0.2.0",
            "build    : 694A1C20e4f000",
            "target   : x86_64-pc-windows-msvc",
            "thread   : main",
            "location : crates/kratos-app/src/hud/mod.rs:120:9",
            "message  : called `Option::unwrap()`",
            "backtrace",
            "kratos::hud::run",
            "kratos.exe+0x1a2b3c",
            "last 2 lines of kratos.log",
            "INFO boot",
            "WARN gpu fallback",
        ];
        let mut cursor = 0;
        for needle in order {
            let found = text[cursor..].find(needle).unwrap_or_else(|| panic!("`{needle}` missing or out of order in:\n{text}"));
            cursor += found + needle.len();
        }
        assert!(text.contains("unix 1797000000"));
    }

    #[test]
    fn multi_line_messages_stay_aligned_and_empty_parts_are_explained() {
        let mut d = details(Vec::new());
        d.message = "first line\nsecond line".into();
        d.backtrace = String::new();
        let text = crash_report(&d);
        assert!(text.contains("message  : first line\n           second line\n"), "{text}");
        assert!(text.contains("(no backtrace captured)"));
        assert!(text.contains("(log file empty or missing)"));
    }

    #[test]
    fn panic_payloads_become_text() {
        let literal: Box<dyn Any + Send> = Box::new("boom");
        let formatted: Box<dyn Any + Send> = Box::new(String::from("bad frame 7"));
        let other: Box<dyn Any + Send> = Box::new(42u32);
        assert_eq!(panic_message(literal.as_ref()), "boom");
        assert_eq!(panic_message(formatted.as_ref()), "bad frame 7");
        assert_eq!(panic_message(other.as_ref()), "non-text panic payload");
    }

    #[test]
    fn log_tail_returns_the_last_lines_only() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        let body: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&log, body).unwrap();
        let tail = log_tail(&log, 40);
        assert_eq!(tail.len(), 40);
        assert_eq!(tail.first().map(String::as_str), Some("line 61"));
        assert_eq!(tail.last().map(String::as_str), Some("line 100"));
        assert!(log_tail(&dir.path().join("missing.log"), 40).is_empty());
    }

    #[test]
    fn log_tail_of_a_huge_file_drops_the_partial_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kratos.log");
        let body: String = (0..20_000).map(|i| format!("event number {i:06} with some padding text\n")).collect();
        std::fs::write(&log, &body).unwrap();
        let tail = log_tail(&log, 5);
        assert_eq!(tail.len(), 5);
        assert_eq!(tail.last().map(String::as_str), Some("event number 019999 with some padding text"));
        assert!(tail.iter().all(|l| l.starts_with("event number ")));
    }

    #[test]
    fn reports_never_overwrite_and_last_crash_finds_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        assert!(last_crash_in(dir.path()).is_none());
        let a = write_crash_report(dir.path(), 1_700_000_000, "first").unwrap();
        let b = write_crash_report(dir.path(), 1_700_000_000, "same second").unwrap();
        let c = write_crash_report(dir.path(), 1_700_000_100, "later").unwrap();
        assert_ne!(a, b);
        assert!(b.file_name().unwrap().to_string_lossy().ends_with("-1.log"));
        assert_eq!(last_crash_in(dir.path()), Some(c.clone()));
        assert_eq!(crash_timestamp(&c), Some(1_700_000_100));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "first");
        // Unrelated files are ignored.
        std::fs::write(dir.path().join("kratos.log"), "x").unwrap();
        std::fs::write(dir.path().join("crash-notes.txt"), "x").unwrap();
        assert_eq!(last_crash_in(dir.path()), Some(c));
    }

    #[test]
    fn a_crash_restarts_twice_and_then_stays_closed() {
        let dir = tempfile::tempdir().unwrap();
        let crash = |at: i64| {
            write_crash_report(dir.path(), at, "report").unwrap();
            may_restart(dir.path(), at)
        };
        assert!(!may_restart(dir.path(), 1_700_000_000), "no report on disk: something is wrong, do not loop");
        assert!(crash(1_700_000_000));
        assert!(crash(1_700_000_005));
        assert!(!crash(1_700_000_010), "the third in ten minutes stays closed and tells the owner");
        assert!(crash(1_700_000_010 + RESTART_WINDOW_SECS + 1), "a crash much later restarts again");
    }

    #[test]
    fn a_latched_stop_survives_the_crash() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        use kratos_core::AssistantMode;
        for (stopped, mode) in [(false, AssistantMode::Idle), (true, AssistantMode::Halted)] {
            let cli = Cli::try_parse_from(std::iter::once("kratos").chain(successor_args(stopped).iter().copied())).unwrap();
            let Some(Command::Run(run)) = cli.command else { panic!("not a run") };
            assert_eq!((run.mode, run.minimized), (mode, true));
        }
    }

    #[test]
    fn old_reports_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("crash-1700000000.dmp"), "MDMP").unwrap();
        for i in 0..(KEEP_CRASH_REPORTS as i64 + 4) {
            write_crash_report(dir.path(), 1_700_000_000 + i, "report").unwrap();
        }
        let remaining = reports_in(dir.path());
        assert_eq!(remaining.len(), KEEP_CRASH_REPORTS);
        assert_eq!(remaining.first().map(|(k, _)| k.0), Some(1_700_000_004), "the oldest four were removed");
        assert!(!dir.path().join("crash-1700000000.dmp").exists(), "a dump goes with its report");
    }

    #[test]
    fn dialog_text_points_at_the_report() {
        let saved: io::Result<PathBuf> = Ok(PathBuf::from("C:/Users/dex/AppData/Roaming/Kratos/logs/crash-1.log"));
        let text = crash_dialog_text("boom", &saved);
        assert!(text.contains("boom") && text.contains("crash-1.log") && text.contains("kratos doctor"));
        let failed: io::Result<PathBuf> = Err(io::Error::other("disk full"));
        assert!(crash_dialog_text("boom", &failed).contains("could not be saved (disk full)"));
        let long = "x".repeat(2000);
        assert!(crash_dialog_text(&long, &saved).len() < 1000);
    }
}
