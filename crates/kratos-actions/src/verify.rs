//! Cheap local verification of launches.
//!
//! Instead of a model round-trip ("did Chrome open?"), the platform watches
//! for the launched app's window (WinEvent `EVENT_OBJECT_SHOW` /
//! `EVENT_SYSTEM_FOREGROUND` on Windows) for at most [`LAUNCH_DEADLINE`]. The
//! watch starts *before* the launch so a fast window is never missed. The
//! outcome gets a caveman verdict: "Done." when the window showed, "Failed
//! check" when none did in time (the launch itself succeeded, so the outcome
//! stays ok and the launch limiter is not released: a slow app is not
//! launched twice).

use crate::apps;
use kratos_core::CapabilityOutcome;
use serde_json::{json, Value};
use std::time::Duration;

/// How long a launch may take to show a window.
pub const LAUNCH_DEADLINE: Duration = Duration::from_secs(2);

/// Which window counts as the launched app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowExpect {
    /// Lower-case executable stems (`chrome`).
    pub images: Vec<String>,
    /// Lower-case words of the app name, matched against window titles.
    pub words: Vec<String>,
    /// The executable is known for sure: only that process counts.
    pub strict: bool,
}

const NOISE: &[&str] = &["the", "app", "and", "for", "new", "open", "microsoft", "windows", "exe"];

fn stem(image: &str) -> String {
    let base = image.rsplit(['\\', '/']).next().unwrap_or(image).trim().to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

impl WindowExpect {
    /// Expectation for a spoken app name or path.
    pub fn for_app(name: &str) -> Self {
        // a management console file is shown by mmc.exe
        if name.trim().to_ascii_lowercase().ends_with(".msc") {
            return Self { images: vec!["mmc".into()], words: Vec::new(), strict: true };
        }
        let mut images = vec![stem(&apps::process_image(name))];
        if let Some(target) = apps::alias_for(name) {
            if target.to_ascii_lowercase().ends_with(".exe") {
                images.push(stem(target));
            }
        }
        images.retain(|s| !s.is_empty());
        images.dedup();
        // control.exe started by its path hands an applet to one of these and ends
        if images[..] == ["control"] && name.contains(['\\', '/']) {
            images.extend(["explorer".into(), "rundll32".into()]);
        }
        let pretty = apps::display_name(name).to_lowercase();
        let mut words: Vec<String> =
            pretty.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3 && !NOISE.contains(w)).map(str::to_string).collect();
        words.dedup();
        Self { images, words, strict: apps::knows_process_image(name) }
    }

    /// Whether a window of process `image` titled `title` is the app. When
    /// the executable is known for sure only that process counts: an Edge
    /// window on a "Download Chrome" page is not Chrome. A window shown by a
    /// shared host counts when its title names the app. Title words alone are
    /// the fallback for apps whose executable is only guessed (Store apps).
    pub fn matches(&self, image: &str, title: &str) -> bool {
        let image = stem(image);
        if !image.is_empty() && self.images.contains(&image) {
            return true;
        }
        let title = title.to_lowercase();
        if self.strict {
            // Calculator's window belongs to a shared host, a console's to the terminal: there the title decides.
            return self.images.iter().any(|app| {
                apps::hosted_by(app, &image)
                    && (title.contains(&format!("{app}.exe"))
                        || (!self.words.is_empty() && self.words.iter().all(|w| title.contains(w.as_str()))))
            });
        }
        !title.is_empty() && self.words.iter().any(|w| title.contains(w.as_str()))
    }
}

/// A running watch for one launch.
pub trait WindowWatch: Send {
    /// Block until the window showed (`Some(elapsed since the watch began)`)
    /// or the deadline passed (`None`).
    fn wait(self: Box<Self>) -> Option<Duration>;
}

/// A watch that polls a window probe (`(image, title)` pairs) every 25 ms
/// until the deadline. Used where no event hook exists and in tests.
pub struct PollWatch<F: Fn() -> Vec<(String, String)> + Send> {
    expect: WindowExpect,
    started: std::time::Instant,
    timeout: Duration,
    probe: F,
}

impl<F: Fn() -> Vec<(String, String)> + Send> PollWatch<F> {
    pub fn start(expect: WindowExpect, timeout: Duration, probe: F) -> Self {
        Self { expect, started: std::time::Instant::now(), timeout, probe }
    }
}

impl<F: Fn() -> Vec<(String, String)> + Send> WindowWatch for PollWatch<F> {
    fn wait(self: Box<Self>) -> Option<Duration> {
        loop {
            if (self.probe)().iter().any(|(image, title)| self.expect.matches(image, title)) {
                return Some(self.started.elapsed());
            }
            let left = self.timeout.saturating_sub(self.started.elapsed());
            if left.is_zero() {
                return None;
            }
            std::thread::sleep(left.min(Duration::from_millis(25)));
        }
    }
}

/// The verdict a watch gave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    Done { ms: f32 },
    Failed { ms: f32 },
}

/// What the orb shows while a launch is in flight: "Opening Chrome…".
pub fn opening_line(app: &str) -> String {
    format!("Opening {}…", apps::display_name(app))
}

/// Fold the watch result into a successful launch outcome.
pub fn apply(out: &mut CapabilityOutcome, app: &str, seen: Option<Duration>) -> Verdict {
    let pretty = apps::display_name(app);
    let verdict = match seen {
        Some(d) => Verdict::Done { ms: d.as_secs_f32() * 1000.0 },
        None => Verdict::Failed { ms: LAUNCH_DEADLINE.as_secs_f32() * 1000.0 },
    };
    let (verified, ms) = match verdict {
        Verdict::Done { ms } => {
            out.summary = format!("Done. {pretty} up.");
            (true, ms)
        }
        Verdict::Failed { ms } => {
            out.summary = format!("Failed check: {pretty} sent, no window in {} s.", LAUNCH_DEADLINE.as_secs());
            (false, ms)
        }
    };
    if let Value::Object(map) = &mut out.data {
        map.insert("verified".into(), json!(verified));
        map.insert("verify_ms".into(), json!((ms * 10.0).round() / 10.0));
    } else {
        out.data = json!({ "verified": verified, "verify_ms": (ms * 10.0).round() / 10.0 });
    }
    kratos_core::latency::mark(kratos_core::latency::Stage::Verified);
    verdict
}

/// Whether an `open_app` call launches something (and so can be verified).
pub fn is_launch(id: &str, args: &Value) -> Option<String> {
    if id != "open_app" {
        return None;
    }
    let op = args.get("op").and_then(Value::as_str).unwrap_or("open");
    if !matches!(op, "open" | "launch" | "start" | "run") {
        return None;
    }
    ["app", "name", "target", "path", "query"].iter().find_map(|k| args.get(*k).and_then(Value::as_str)).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    struct Fake(Option<Duration>, Duration);
    impl WindowWatch for Fake {
        fn wait(self: Box<Self>) -> Option<Duration> {
            std::thread::sleep(self.1.min(LAUNCH_DEADLINE));
            self.0
        }
    }

    #[test]
    fn expectations_match_by_image_or_title() {
        let e = WindowExpect::for_app("chrome");
        assert!(e.images.contains(&"chrome".to_string()), "{e:?}");
        assert!(e.strict, "chrome.exe is known: only that process verifies the launch");
        assert!(e.matches("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", ""));
        assert!(!e.matches("msedge.exe", "Download Chrome - Microsoft Edge"), "Edge is never verified as Chrome");
        assert!(!e.matches("other.exe", "New Tab - Google Chrome"), "a known executable must match, not a title");
        let by_title = WindowExpect { images: vec!["guessedname".into()], words: vec!["settings".into()], strict: false };
        assert!(by_title.matches("ApplicationFrameHost.exe", "Settings"), "unknown executables fall back to the title");
        assert_eq!(opening_line("chrome"), format!("Opening {}…", apps::display_name("chrome")));
        assert!(!e.matches("notepad.exe", "Untitled - Notepad"));
        assert!(!WindowExpect::for_app("notepad").matches("explorer.exe", ""));
    }

    #[test]
    fn apps_shown_by_a_host_process_are_recognised_by_their_title() {
        for (app, host, title) in [
            ("calculator", "ApplicationFrameHost.exe", "Calculator"),
            ("settings", "ApplicationFrameHost.exe", "Settings"),
            ("command prompt", "WindowsTerminal.exe", "Command Prompt"),
            ("cmd", "WindowsTerminal.exe", "C:\\WINDOWS\\system32\\cmd.exe"),
            ("powershell", "WindowsTerminal.exe", "Windows PowerShell"),
            ("control panel", "explorer.exe", "All Control Panel Items"),
            ("github desktop", "GitHubDesktop.exe", "GitHub Desktop"),
            ("unity hub", "Unity Hub.exe", "Unity Hub 3.8"),
            ("C:\\Windows\\System32\\devmgmt.msc", "mmc.exe", "Device Manager"),
            ("C:\\Windows\\System32\\control.exe", "rundll32.exe", "Mouse Properties"),
        ] {
            assert!(WindowExpect::for_app(app).matches(host, title), "{app} in {host}");
        }
        for (app, host, title) in [
            ("calculator", "ApplicationFrameHost.exe", "Settings"),
            ("command prompt", "WindowsTerminal.exe", "Windows PowerShell"),
            ("command prompt", "chrome.exe", "How to use the command prompt"),
            ("control panel", "explorer.exe", "Downloads"),
            ("chrome", "ApplicationFrameHost.exe", "Chrome"),
        ] {
            assert!(!WindowExpect::for_app(app).matches(host, title), "{app} is not {title} in {host}");
        }
    }

    #[test]
    fn verdicts_are_caveman_and_keep_the_launch_ok() {
        let mut out = CapabilityOutcome::ok("Chrome is coming up.");
        out.data = json!({ "via": "alias" });
        let v = apply(&mut out, "chrome", Box::new(Fake(Some(Duration::from_millis(5)), Duration::ZERO)).wait());
        assert!(matches!(v, Verdict::Done { .. }));
        assert!(out.ok && out.summary.starts_with("Done."));
        assert_eq!(out.data["verified"], true);
        assert_eq!(out.data["via"], "alias");

        let mut out = CapabilityOutcome::ok("Photoshop is coming up.");
        let started = Instant::now();
        let seen = Box::new(Fake(None, Duration::from_millis(30))).wait();
        let v = apply(&mut out, "photoshop", seen);
        assert!(started.elapsed() < LAUNCH_DEADLINE + Duration::from_millis(500));
        assert!(matches!(v, Verdict::Failed { .. }));
        assert!(out.ok, "a slow window is not a failed launch (no relaunch)");
        assert!(out.summary.starts_with("Failed check"));
        assert_eq!(out.data["verified"], false);
    }

    #[test]
    fn poll_watch_sees_a_late_window_and_times_out_on_none() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let calls = AtomicU32::new(0);
        let watch = PollWatch::start(WindowExpect::for_app("notepad"), Duration::from_millis(500), move || {
            if calls.fetch_add(1, Ordering::SeqCst) >= 2 {
                vec![("notepad.exe".to_string(), "Untitled - Notepad".to_string())]
            } else {
                vec![("explorer.exe".to_string(), String::new())]
            }
        });
        let seen = Box::new(watch).wait().expect("window seen");
        assert!(seen >= Duration::from_millis(40) && seen < Duration::from_millis(500), "{seen:?}");

        let started = Instant::now();
        let watch = PollWatch::start(WindowExpect::for_app("notepad"), Duration::from_millis(120), Vec::new);
        assert!(Box::new(watch).wait().is_none(), "no window → timeout");
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(120) && took < Duration::from_millis(400), "deadline honoured: {took:?}");
    }

    #[test]
    fn only_open_ops_are_launches() {
        assert_eq!(is_launch("open_app", &json!({ "op": "open", "app": "chrome" })).as_deref(), Some("chrome"));
        assert_eq!(is_launch("open_app", &json!({ "app": "notepad" })).as_deref(), Some("notepad"));
        assert!(is_launch("open_app", &json!({ "op": "close", "app": "chrome" })).is_none());
        assert!(is_launch("open_app", &json!({ "op": "list" })).is_none());
        assert!(is_launch("file_controller", &json!({ "op": "open", "path": "x" })).is_none());
    }
}
