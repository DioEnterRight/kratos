//! Platform layer: the `PlatformHooks` implementation the rest of the app
//! talks to, plus a small facade of OS services (console handling, message
//! boxes, single instance, global hotkeys and safety hooks, speech synthesis)
//! with honest non-Windows fallbacks.
//!
//! Windows-specific code lives in `windows/` and is compiled only for
//! `cfg(windows)`; it is type-checked from Linux with
//! `cargo check --target x86_64-pc-windows-gnu` (see AGENTS.md). The pure
//! decisions behind it (key names, motion curves, tiling geometry, quoting,
//! hotkey parsing, secret file names) live in `logic/` and are unit tested on
//! every OS.

pub(crate) mod logic;
#[cfg(target_os = "windows")]
pub(crate) mod windows;

// The pure helpers of the Windows media modules (pixel conversion, OCR line
// shaping, media-status mapping, SAPI text escaping, volume rounding, WLAN
// channel/security mapping) also run on non-Windows CI: each file keeps its
// Win32/WinRT code behind `#[cfg(windows)]`.
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/audio.rs"]
mod portable_audio;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/camera.rs"]
mod portable_camera;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/media.rs"]
mod portable_media;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/ocr.rs"]
mod portable_ocr;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/onecore_tts.rs"]
mod portable_onecore_tts;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/speech_rec.rs"]
mod portable_speech_rec;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/sysctl.rs"]
mod portable_sysctl;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/triggers.rs"]
mod portable_triggers;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/tts.rs"]
mod portable_tts;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/wlan.rs"]
mod portable_wlan;

/// Start the platform event sources for routines and sentinels (session,
/// power, devices, foreground app, network, idle). Windows only.
#[cfg(target_os = "windows")]
pub fn start_triggers(tx: std::sync::mpsc::Sender<kratos_actions::routines::SystemEvent>) -> Result<()> {
    windows::triggers::start(tx)
}

#[cfg(not(target_os = "windows"))]
pub fn start_triggers(_tx: std::sync::mpsc::Sender<kratos_actions::routines::SystemEvent>) -> Result<()> {
    Err(KratosError::NotConfigured(format!("system event triggers need Windows (this is {})", std::env::consts::OS)))
}

/// Report every clipboard change while `wanted` says so: the text, the time
/// since the last input, and whether KRATOS wrote it. Windows only.
#[cfg(target_os = "windows")]
pub use windows::{watch_clipboard, ClipboardWatch};

#[cfg(not(target_os = "windows"))]
pub struct ClipboardWatch;

#[cfg(not(target_os = "windows"))]
pub fn watch_clipboard(
    _wanted: impl Fn() -> bool + Send + 'static,
    _on_copy: impl Fn(String, u64, bool) + Send + 'static,
) -> Result<ClipboardWatch> {
    Ok(ClipboardWatch)
}

/// Watch exactly these folders for `file_changed` routines. Windows only.
#[cfg(target_os = "windows")]
pub fn watch_folders(folders: &[String], tx: std::sync::mpsc::Sender<kratos_actions::routines::SystemEvent>) {
    windows::triggers::watch_folders(folders, tx);
}

#[cfg(not(target_os = "windows"))]
pub fn watch_folders(folders: &[String], _tx: std::sync::mpsc::Sender<kratos_actions::routines::SystemEvent>) {
    if !folders.is_empty() {
        tracing::debug!("folder routines need Windows; {} folder(s) not watched", folders.len());
    }
}

use kratos_actions::{CameraFrame, PlatformHooks, PortableHooks};
#[cfg(not(target_os = "windows"))]
use kratos_core::KratosError;
use kratos_core::{HealthCheck, Result, SafetyGate};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// Window class of the HUD, used to find and focus a running instance.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const HUD_WINDOW_CLASS: &str = "KratosHud";
/// Registered window message with which a second launch asks the running HUD to show itself.
#[cfg(target_os = "windows")]
pub const SHOW_MESSAGE: &str = "KRATOS.Show";
/// Registered window message with which the installer asks KRATOS to quit.
#[cfg(target_os = "windows")]
pub const QUIT_MESSAGE: &str = "KRATOS.Quit";

/// The compile target this binary was built for, as a friendly label.
pub fn target_label() -> &'static str {
    #[cfg(all(target_os = "windows", target_pointer_width = "64", target_env = "msvc"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "windows", target_pointer_width = "64", target_env = "gnu"))]
    {
        "x86_64-pc-windows-gnu"
    }
    #[cfg(not(all(target_os = "windows", target_pointer_width = "64")))]
    {
        if cfg!(windows) {
            "windows (non-x64)"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        }
    }
}

/// Native platform hooks: portable base plus per-OS hardware features.
#[derive(Default)]
pub struct NativeHooks {
    base: PortableHooks,
}

impl NativeHooks {
    pub fn new() -> Self {
        Self::default()
    }

    /// Static description of the host, safe to print in `doctor --json`.
    pub fn host_info() -> Value {
        json!({
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "family": std::env::consts::FAMILY,
            "target": target_label(),
            "native_windows": cfg!(target_os = "windows"),
            "pid": std::process::id(),
            "kratos_version": env!("CARGO_PKG_VERSION"),
        })
    }
}

impl PlatformHooks for NativeHooks {
    fn open_target(&self, target: &str, args: &[String]) -> Result<String> {
        #[cfg(target_os = "windows")]
        {
            windows::shell_open(target, args)
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.base.open_target(target, args)
        }
    }

    fn run_shell(&self, command: &str, cwd: Option<&str>) -> Result<String> {
        self.base.run_shell(command, cwd)
    }

    fn watch_window(
        &self,
        expect: kratos_actions::verify::WindowExpect,
        timeout: std::time::Duration,
    ) -> Option<Box<dyn kratos_actions::verify::WindowWatch>> {
        #[cfg(target_os = "windows")]
        {
            windows::watch_window(expect, timeout)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (expect, timeout);
            None
        }
    }

    fn camera_capture(&self, index: u32, frames: u32, interval_ms: u64) -> Result<Vec<CameraFrame>> {
        #[cfg(target_os = "windows")]
        {
            windows::camera_capture(index, frames, interval_ms)
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.base.camera_capture(index, frames, interval_ms)
        }
    }

    fn system_control(&self, op: &str, arg: &Value) -> Result<Value> {
        match op {
            "snapshot" | "processes" | "disks" | "desktop_dir" => self.base.system_control(op, arg),
            "host_info" => Ok(Self::host_info()),
            _ => {
                #[cfg(target_os = "windows")]
                {
                    windows::system_control(&self.base, op, arg)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    Err(KratosError::NotConfigured(format!(
                        "native control op `{op}` needs the Windows 11 backend (running on {})",
                        std::env::consts::OS
                    )))
                }
            }
        }
    }

    fn platform_checks(&self) -> Vec<HealthCheck> {
        let checks = vec![HealthCheck::ok(
            "platform",
            "Platform backend",
            format!(
                "{} ({})",
                target_label(),
                if cfg!(target_os = "windows") { "native Windows hooks loaded" } else { "portable hooks; desktop control is Windows-only" }
            ),
        )];
        #[cfg(target_os = "windows")]
        let checks = {
            let mut all = checks;
            all.extend(windows::platform_checks());
            all
        };
        checks
    }
}

/// Synthesize speech into mono PCM for the voice engine.
/// Windows: SAPI 5 rendered to memory. Elsewhere: `espeak-ng` when installed.
pub fn synthesize_speech(text: &str, voice_hint: &str) -> Result<(Vec<f32>, u32)> {
    #[cfg(target_os = "windows")]
    {
        windows::tts::synthesize(text, voice_hint)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = voice_hint;
        let out = std::process::Command::new("espeak-ng")
            .args(["--stdout", "-s", "165", text])
            .output()
            .map_err(|_| KratosError::NotConfigured("local speech needs Windows SAPI (or espeak-ng on Linux)".into()))?;
        if !out.status.success() {
            return Err(KratosError::Backend("espeak-ng failed".into()));
        }
        kratos_voice::dsp::decode_wav(&out.stdout).map_err(KratosError::Backend)
    }
}

/// The operating system's own speech recognizer, as far as KRATOS can use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechAvailability {
    /// Route label when this OS has a recognizer KRATOS drives (`windows_speech`).
    pub engine: Option<String>,
    /// `Ok(language tag)` when dictation can start now, `Err(what is in the way)` otherwise.
    pub ready: std::result::Result<String, kratos_core::firsthour::VoiceBlock>,
}

/// Probe the built-in speech recognizer (Windows: speech language + the
/// "Online speech recognition" privacy switch). Never blocks for long.
pub fn speech_recognition_status() -> SpeechAvailability {
    #[cfg(target_os = "windows")]
    {
        SpeechAvailability { engine: Some(windows::speech_rec::ENGINE.to_string()), ready: windows::speech_rec::status() }
    }
    #[cfg(not(target_os = "windows"))]
    {
        SpeechAvailability { engine: None, ready: Err(kratos_core::firsthour::VoiceBlock::Silent) }
    }
}

/// Start continuous dictation with the built-in recognizer (the voice engine's
/// `SystemStt` route). Returns at once; results arrive through `events`.
pub fn start_speech_recognition(
    language: &str,
    events: kratos_voice::SystemSttSink,
) -> std::result::Result<kratos_voice::SystemSttGuard, String> {
    #[cfg(target_os = "windows")]
    {
        windows::speech_rec::start(language, events)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (language, events);
        Err("this OS has no built-in speech recognizer KRATOS can use".into())
    }
}

/// Local speech for the voice engine: the Windows OneCore voices first (best
/// installed voice, or `[voice].onecore_voice`, at `tts_rate` / `tts_pitch`),
/// SAPI as the last fallback; `espeak-ng` elsewhere.
pub fn synthesize_local(text: &str, voice: &kratos_core::config::VoiceConfig) -> Result<(Vec<f32>, u32)> {
    #[cfg(target_os = "windows")]
    {
        match windows::onecore_tts::synthesize(text, &voice.onecore_voice, voice.tts_rate, voice.tts_pitch) {
            Ok(out) => Ok(out),
            Err(e) => {
                tracing::debug!("OneCore speech unavailable ({e}); using SAPI");
                synthesize_speech(text, &voice.sapi_voice)
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        synthesize_speech(text, &voice.sapi_voice)
    }
}

/// Installed OneCore voice names, best first (empty when there are none or off Windows).
pub fn speech_voices() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        windows::onecore_tts::voices().unwrap_or_default()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// The OneCore voice local speech uses with this configuration (doctor).
pub fn chosen_speech_voice(hint: &str) -> Option<String> {
    let voices = speech_voices();
    let hint = hint.trim().to_ascii_lowercase();
    if !hint.is_empty() {
        if let Some(v) = voices.iter().find(|v| v.to_ascii_lowercase().contains(&hint)) {
            return Some(v.clone());
        }
    }
    voices.into_iter().next()
}

/// Global key and pointer events relevant to the assistant.
// Only the Windows hooks produce these; other targets just match on them.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// `Alt+Space`: summon the HUD and start listening.
    Wake,
    /// Double `Esc`: the hard stop fired (the gate is already latched).
    Kill,
    /// Physical mouse/keyboard input while an autonomous run was executing:
    /// the run is paused (the gate is already updated).
    PhysicalTakeover,
    /// The push-to-talk combo was pressed (`true`) or released (`false`).
    PushToTalk(bool),
}

static SESSION_SAVED: AtomicBool = AtomicBool::new(false);

/// The runtime has stopped its work; Windows may end the process.
pub fn session_end_handled() {
    SESSION_SAVED.store(true, Ordering::Release);
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn session_end_done() -> bool {
    SESSION_SAVED.load(Ordering::Acquire)
}

/// True once the global hotkey / safety hook thread runs.
pub fn hooks_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::hotkeys::is_running()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Arm the global hold-to-talk combo (`None` disarms it). Returns the armed
/// combo's label, or why it cannot be armed.
pub fn set_push_to_talk_hotkey(spec: Option<&str>) -> std::result::Result<Option<String>, String> {
    let hotkey = match spec.map(str::trim).filter(|s| !s.is_empty()) {
        Some(spec) => Some(logic::keys::GlobalHotkey::parse(spec).ok_or_else(|| format!("invalid push-to-talk keys \"{spec}\""))?),
        None => None,
    };
    #[cfg(target_os = "windows")]
    {
        Ok(windows::hotkeys::set_push_to_talk(hotkey))
    }
    #[cfg(not(target_os = "windows"))]
    {
        match hotkey {
            Some(_) => Err("push-to-talk keys need the Windows keyboard hook".into()),
            None => Ok(None),
        }
    }
}

/// Start the global hotkey + safety hook thread with the default `Alt+Space`
/// wake key. The hooks update `gate` directly (hard stop on double Esc, pause
/// on physical takeover beyond `deadband_px`) and report what happened on the
/// returned channel. Kept for Contract A callers; the runtime uses
/// [`spawn_hotkeys_with`] to honor `[general].hotkey`.
#[allow(dead_code)]
pub fn spawn_hotkeys(gate: Arc<SafetyGate>, double_esc_ms: u64, deadband_px: f32) -> Result<Receiver<HotkeyEvent>> {
    spawn_hotkeys_with(gate, "Alt+Space", double_esc_ms, deadband_px)
}

/// [`spawn_hotkeys`] with a configurable wake hotkey such as `Ctrl+Shift+K`,
/// `Win+J` or `Ctrl+Alt+F12` (an invalid string falls back to `Alt+Space`
/// with a warning). A non-finite `deadband_px` (e.g. `f32::INFINITY`)
/// disables the physical-takeover brake; the double-Esc kill switch always
/// stays armed.
pub fn spawn_hotkeys_with(gate: Arc<SafetyGate>, hotkey: &str, double_esc_ms: u64, deadband_px: f32) -> Result<Receiver<HotkeyEvent>> {
    let (parsed, warning) = logic::keys::GlobalHotkey::parse_or_default(hotkey);
    if let Some(warning) = warning {
        tracing::warn!("{warning}");
    }
    #[cfg(target_os = "windows")]
    {
        windows::hotkeys::spawn_listener(gate, parsed, double_esc_ms, deadband_px)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (gate, parsed, double_esc_ms, deadband_px);
        Err(KratosError::NotConfigured("global hotkeys and safety hooks are Windows-only".into()))
    }
}

// ==========================================================================
// Console facade (owner: m2-exe) — BEGIN
// `kratos.exe` is a GUI-subsystem binary and `kratos.com` its console
// launcher; these functions decide what each invocation does with consoles
// and standard handles. Windows backend: `windows/console.rs`; launcher
// protocol: `kratos-console/src/protocol.rs`.
// ==========================================================================

/// The kratos.com ⇄ kratos.exe protocol, compiled from the launcher crate so
/// both binaries share one definition.
#[path = "../../../kratos-console/src/protocol.rs"]
// kratos.exe uses the decoding half; kratos.com the encoding/launching half.
#[allow(dead_code)]
pub(crate) mod launcher_protocol;

/// How an invocation uses the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleRole {
    /// The HUD (no subcommand, or `run`): never attaches to a console; drops
    /// inherited console handles and releases a waiting `kratos.com`.
    Gui,
    /// A console tool (`doctor`, `ask`, `--help`, …): attaches to the parent's
    /// console, or opens one when Explorer started it with arguments.
    Cli,
    /// The MCP stdio server: stdin/stdout are the protocol channel. Attaches
    /// like a console tool but never opens a console window.
    StdioServer,
}

/// What [`prepare_console`] did; hand it back to [`finish_console`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConsoleSession {
    /// stdout or stderr reaches a console, a pipe or a file someone can read.
    pub visible_output: bool,
    /// This process opened its own console window (Explorer launch with
    /// arguments); it is kept on screen until Enter before exit.
    pub allocated: bool,
    /// Started by `kratos.com`.
    pub via_launcher: bool,
}

/// Prepare the console and standard handles for `role`. Call once, first
/// thing in `main` (it reads and removes the launcher's environment marker,
/// which is only sound before other threads exist). Elsewhere than Windows
/// the terminal is used as it is.
pub fn prepare_console(role: ConsoleRole) -> ConsoleSession {
    #[cfg(target_os = "windows")]
    {
        windows::console::prepare(role)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = role;
        ConsoleSession { visible_output: true, allocated: false, via_launcher: false }
    }
}

/// Last thing before exit: a console this process opened itself stays until
/// Enter is pressed, so the output of a shortcut launch can be read.
pub fn finish_console(session: &ConsoleSession) {
    #[cfg(target_os = "windows")]
    windows::console::finish(session);
    #[cfg(not(target_os = "windows"))]
    let _ = session;
}

/// True when stdout/stderr reach a console or a redirect.
pub fn has_console() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::console::has_console()
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// The pure rules behind the Windows console backend, unit-tested on every OS.
// Only the Windows backend calls these outside the tests.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub mod console_policy {
    use super::ConsoleRole;

    /// What a standard handle points at.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum StdKind {
        /// Null or invalid.
        Missing,
        /// A file.
        Disk,
        /// A pipe (MCP clients, captured output, `|`).
        Pipe,
        /// A console handle that works with the attached console.
        Console,
        /// A console handle that does not work with the attached console.
        ForeignConsole,
        /// Another character device: `NUL`, a serial port.
        CharDevice,
        /// A character device that was not probed (the HUD path).
        UnprobedChar,
        /// A valid handle of a type `GetFileType` does not know.
        Other,
    }

    impl StdKind {
        /// Output written here can be read by someone.
        pub fn is_readable_output(self) -> bool {
            matches!(self, StdKind::Disk | StdKind::Pipe | StdKind::Console)
        }
    }

    /// What to do with one standard handle.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HandleFix {
        /// Leave it alone (redirects always are).
        Keep,
        /// Re-open `CONOUT$` / `CONIN$` of the attached console.
        Reopen,
        /// Empty the slot and close the handle.
        Clear,
    }

    /// The fix for a handle of `kind` once the console is settled
    /// (`have_console`: attached or allocated).
    pub fn fix_for(role: ConsoleRole, kind: StdKind, have_console: bool) -> HandleFix {
        match (role, kind) {
            // A detached HUD must never write into somebody's terminal.
            (ConsoleRole::Gui, StdKind::Console | StdKind::ForeignConsole | StdKind::UnprobedChar) => HandleFix::Clear,
            (ConsoleRole::Gui, _) => HandleFix::Keep,
            (_, StdKind::Missing | StdKind::ForeignConsole) if have_console => HandleFix::Reopen,
            _ => HandleFix::Keep,
        }
    }

    /// Open a console window of our own? Only for a console tool that Explorer
    /// started with arguments (a shortcut, the Run box): no launcher, no
    /// parent console, and stdout not redirected anywhere. Schedulers,
    /// services and MCP clients never get a window.
    pub fn should_allocate(role: ConsoleRole, via_launcher: bool, attached: bool, parent_is_shell: bool, stdout: StdKind) -> bool {
        role == ConsoleRole::Cli && !via_launcher && !attached && parent_is_shell && stdout == StdKind::Missing
    }

    /// Wait for Enter before exit: only in a console we opened ourselves, and
    /// only when stdin is that console.
    pub fn should_pause(allocated: bool, stdin_is_console: bool) -> bool {
        allocated && stdin_is_console
    }

    /// The Windows shell, as the image file name of the parent process
    /// (`C:\Windows\explorer.exe`).
    pub fn is_shell_parent(image_path: &str) -> bool {
        image_path.rsplit(['\\', '/']).next().is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const ALL: [StdKind; 8] = [
            StdKind::Missing,
            StdKind::Disk,
            StdKind::Pipe,
            StdKind::Console,
            StdKind::ForeignConsole,
            StdKind::CharDevice,
            StdKind::UnprobedChar,
            StdKind::Other,
        ];

        #[test]
        fn redirects_are_never_replaced() {
            for role in [ConsoleRole::Gui, ConsoleRole::Cli, ConsoleRole::StdioServer] {
                for have_console in [false, true] {
                    for kind in [StdKind::Disk, StdKind::Pipe, StdKind::CharDevice, StdKind::Other] {
                        assert_eq!(fix_for(role, kind, have_console), HandleFix::Keep, "{role:?} {kind:?} {have_console}");
                    }
                }
            }
        }

        #[test]
        fn the_hud_drops_every_console_handle() {
            for kind in ALL {
                let expected = if matches!(kind, StdKind::Console | StdKind::ForeignConsole | StdKind::UnprobedChar) {
                    HandleFix::Clear
                } else {
                    HandleFix::Keep
                };
                assert_eq!(fix_for(ConsoleRole::Gui, kind, false), expected, "{kind:?}");
                assert_eq!(fix_for(ConsoleRole::Gui, kind, true), expected, "{kind:?}");
            }
        }

        #[test]
        fn console_tools_repair_missing_and_foreign_handles_only_with_a_console() {
            for role in [ConsoleRole::Cli, ConsoleRole::StdioServer] {
                assert_eq!(fix_for(role, StdKind::Missing, true), HandleFix::Reopen);
                assert_eq!(fix_for(role, StdKind::ForeignConsole, true), HandleFix::Reopen);
                assert_eq!(fix_for(role, StdKind::Missing, false), HandleFix::Keep, "nothing to reopen without a console");
                assert_eq!(fix_for(role, StdKind::Console, true), HandleFix::Keep);
            }
        }

        #[test]
        fn only_an_explorer_launch_of_a_console_tool_opens_a_window() {
            assert!(should_allocate(ConsoleRole::Cli, false, false, true, StdKind::Missing));
            assert!(!should_allocate(ConsoleRole::Gui, false, false, true, StdKind::Missing), "a double-click opens the HUD only");
            assert!(!should_allocate(ConsoleRole::StdioServer, false, false, true, StdKind::Missing), "MCP never gets a window");
            assert!(!should_allocate(ConsoleRole::Cli, true, false, true, StdKind::Missing), "kratos.com owns the console");
            assert!(!should_allocate(ConsoleRole::Cli, false, true, true, StdKind::Missing), "already attached to a shell");
            assert!(!should_allocate(ConsoleRole::Cli, false, false, false, StdKind::Missing), "schedulers and services stay windowless");
            assert!(!should_allocate(ConsoleRole::Cli, false, false, true, StdKind::Pipe), "redirected output");
            assert!(!should_allocate(ConsoleRole::Cli, false, false, true, StdKind::UnprobedChar));
        }

        #[test]
        fn pauses_only_in_an_owned_interactive_console() {
            assert!(should_pause(true, true));
            assert!(!should_pause(true, false));
            assert!(!should_pause(false, true));
            assert!(!should_pause(false, false));
        }

        #[test]
        fn the_shell_is_recognised_by_file_name() {
            assert!(is_shell_parent(r"C:\Windows\explorer.exe"));
            assert!(is_shell_parent(r"C:\WINDOWS\EXPLORER.EXE"));
            assert!(is_shell_parent("explorer.exe"));
            assert!(!is_shell_parent(r"C:\Windows\System32\cmd.exe"));
            assert!(!is_shell_parent(r"C:\Program Files\PowerShell\7\pwsh.exe"));
            assert!(!is_shell_parent(r"C:\tools\not-explorer.exe"));
            assert!(!is_shell_parent(""));
        }

        #[test]
        fn readable_outputs() {
            let readable: Vec<StdKind> = ALL.into_iter().filter(|k| k.is_readable_output()).collect();
            assert_eq!(readable, vec![StdKind::Disk, StdKind::Pipe, StdKind::Console]);
        }
    }
}

// Console facade (owner: m2-exe) — END
// ==========================================================================

// ==========================================================================

/// Seal bytes for the current user with DPAPI. `None` where the OS has no
/// per-user vault (non-Windows builds store such files unsealed).
pub fn protect_local(plain: &[u8]) -> Option<Result<Vec<u8>>> {
    #[cfg(target_os = "windows")]
    return Some(windows::secrets::protect_bytes(plain));
    #[cfg(not(target_os = "windows"))]
    {
        let _ = plain;
        None
    }
}

/// Open bytes sealed by [`protect_local`].
pub fn unprotect_local(blob: &[u8]) -> Result<Vec<u8>> {
    #[cfg(target_os = "windows")]
    return windows::secrets::unprotect_bytes(blob);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = blob;
        Err(KratosError::NotConfigured("this file was sealed with Windows DPAPI and opens only for the same Windows user".into()))
    }
}

/// Show a native message box (used for fatal errors without a console).
pub fn message_box(title: &str, text: &str, error: bool) {
    #[cfg(target_os = "windows")]
    windows::message_box(title, text, error);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = error;
        eprintln!("{title}: {text}");
    }
}

/// Claim the single HUD instance. Returns false when another HUD runs.
pub fn claim_hud_instance() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::claim_hud_instance()
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// Bring an already running HUD to the front. Returns true if one was found.
pub fn activate_existing_hud() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::activate_existing_hud()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Keep a window out of screenshots and screen recordings.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn exclude_window_from_capture(hwnd: isize) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::exclude_from_capture(hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        false
    }
}

/// Where [`crate::look`] gets its pictures.
pub fn screen() -> Box<dyn crate::look::Screen> {
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::eyes::Desktop::default())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Box::new(crate::look::NoScreen)
    }
}

/// Be the helper an elevated KRATOS opens things with. `None` = a normal start.
pub fn open_if_asked() -> Option<i32> {
    #[cfg(target_os = "windows")]
    {
        windows::shell::open_if_asked()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Register or remove the per-user sign-in entry (`kratos run --minimized`).
pub fn set_startup(enabled: bool) -> Result<String> {
    #[cfg(target_os = "windows")]
    {
        windows::set_startup(&crate::fullaccess::home_exe().display().to_string(), enabled)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Err(KratosError::NotConfigured("sign-in startup registration is Windows-only".into()))
    }
}

/// True when the most recent key or mouse-button press seen by the safety
/// hooks was injected (`SendInput` from any process) rather than physical.
/// The HUD refuses press-and-hold confirmations made with injected input, so
/// the model or another program cannot approve its own action.
pub fn last_press_injected() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::hotkeys::last_press_injected()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Raise (`true`) or clear (`false`) the session-wide hard-stop latch shared by
/// every KRATOS process (HUD, `kratos mcp`, CLI). The double-Esc hook raises it
/// automatically; only a local resume may clear it. Returns false when the
/// latch is unavailable (non-Windows).
pub fn set_global_stop(active: bool) -> bool {
    // Test builds never touch the session-wide kernel event: a test must not
    // halt the user's running KRATOS, nor a test running beside it.
    #[cfg(all(test, target_os = "windows"))]
    {
        TEST_STOP.with(|s| s.set(active));
        true
    }
    #[cfg(all(not(test), target_os = "windows"))]
    {
        windows::set_global_stop(active)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = active;
        false
    }
}

#[cfg(all(test, target_os = "windows"))]
thread_local! {
    /// The shared stop latch of a test build: one per test thread.
    static TEST_STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether any KRATOS process of this session latched a hard stop that was not
/// cleared locally yet. Check it before executing actions in processes that
/// have no hooks of their own (`kratos mcp`).
pub fn global_stop_active() -> bool {
    #[cfg(all(test, target_os = "windows"))]
    {
        TEST_STOP.with(std::cell::Cell::get)
    }
    #[cfg(all(not(test), target_os = "windows"))]
    {
        windows::global_stop_active()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Whether the hard stop is shared between the KRATOS processes of this
/// session: one line for `kratos doctor`.
pub fn stop_check() -> kratos_core::HealthCheck {
    #[cfg(all(not(test), target_os = "windows"))]
    let shared = windows::stop_is_shared().map_err(|e| e.to_string());
    #[cfg(any(test, not(target_os = "windows")))]
    let shared = Ok(());
    describe_stop(shared)
}

fn describe_stop(shared: std::result::Result<(), String>) -> kratos_core::HealthCheck {
    match shared {
        Ok(()) => kratos_core::HealthCheck::ok("stop_link", "Hard stop", "reaches every KRATOS process"),
        Err(e) => kratos_core::HealthCheck::warn(
            "stop_link",
            "Hard stop",
            format!("does not reach the other KRATOS processes ({e}). Quit every KRATOS and start it again."),
        ),
    }
}

// ===== m2-orb: KRATOS cursor theme + orb overlay window helpers (additive block) =====
// Windows implementation: `windows/cursor.rs` (declared here so the block is
// self-contained); its portable bitmap helpers are tested on every OS.
#[cfg(target_os = "windows")]
#[path = "windows/cursor.rs"]
mod orb_native;
#[cfg(all(test, not(target_os = "windows")))]
#[path = "windows/cursor.rs"]
mod portable_cursor;

/// Install the KRATOS cursor set (arrow, hand, I-beam, busy ring, working)
/// system-wide, tinted with `color` (sRGB 0..1) at the monitor `scale` and the
/// user's pointer-size setting. Idempotent; undo with [`restore_system_cursors`].
/// Returns false when unavailable (non-Windows) or when Windows refused it.
pub fn apply_system_cursor_theme(color: [f32; 3], scale: f32) -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::apply_theme(color, scale)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (color, scale);
        false
    }
}

/// Reload the user's own cursor scheme (`SPI_SETCURSORS`). Safe to call any
/// time, from any process: on exit, from the crash hook, `kratos cursor restore`.
pub fn restore_system_cursors() {
    #[cfg(target_os = "windows")]
    orb_native::restore();
}

/// Work area (`[left, top, right, bottom]`, physical px) of the primary monitor.
pub fn primary_work_area() -> Option<[i32; 4]> {
    #[cfg(target_os = "windows")]
    {
        orb_native::primary_work_area()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Work area of the monitor nearest to a virtual-desktop point.
pub fn work_area_at(x: i32, y: i32) -> Option<[i32; 4]> {
    #[cfg(target_os = "windows")]
    {
        orb_native::work_area_at(x, y)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (x, y);
        None
    }
}

/// Work area of the monitor the user is working on: the one that shows most of the
/// foreground window (`None` when nothing, or KRATOS itself, is in front).
pub fn foreground_work_area() -> Option<[i32; 4]> {
    #[cfg(target_os = "windows")]
    {
        orb_native::foreground_work_area()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// What Windows announced since the last [`take_system_changes`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemChanges {
    /// Monitors came, went or changed resolution, or the taskbar moved.
    pub display: bool,
    /// A Windows setting changed (animations, contrast, text size, …).
    pub settings: bool,
    /// The PC woke up or the session was unlocked.
    pub resumed: bool,
}

static SYSTEM_CHANGES: AtomicU8 = AtomicU8::new(0);

// Only the Windows message window reports these.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn note_system_changes(changes: SystemChanges) {
    let bits = u8::from(changes.display) | u8::from(changes.settings) << 1 | u8::from(changes.resumed) << 2;
    SYSTEM_CHANGES.fetch_or(bits, Ordering::AcqRel);
}

/// Everything announced since the last call. Costs one atomic read when nothing happened.
pub fn take_system_changes() -> SystemChanges {
    if SYSTEM_CHANGES.load(Ordering::Acquire) == 0 {
        return SystemChanges::default();
    }
    let bits = SYSTEM_CHANGES.swap(0, Ordering::AcqRel);
    SystemChanges { display: bits & 1 != 0, settings: bits & 2 != 0, resumed: bits & 4 != 0 }
}

/// Start noticing when Windows has silently dropped the safety hooks. Call after the event
/// loop let go of raw input: a process can receive it in one window only.
pub fn watch_safety_hooks() {
    #[cfg(target_os = "windows")]
    windows::hotkeys::watch_hooks();
}

/// The assistant is going down unexpectedly: block every further step, let go of held
/// buttons and keys. Safe to call from a panic hook. True when a hard stop was latched
/// before this: whatever comes after must stay stopped.
pub fn emergency_stop() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::hotkeys::emergency_stop()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// The accessible side of one KRATOS window (UI Automation on Windows).
#[cfg(target_os = "windows")]
pub use windows::access::Surface as AccessSurface;

#[cfg(not(target_os = "windows"))]
pub struct AccessSurface;

#[cfg(not(target_os = "windows"))]
impl AccessSurface {
    pub fn attach(_hwnd: isize, _tree: crate::hud::access::Tree) -> Option<Self> {
        None
    }

    pub fn wanted(&self) -> bool {
        false
    }

    pub fn update(&self, _tree: crate::hud::access::Tree) {}

    pub fn tree(&self) -> Arc<crate::hud::access::Tree> {
        unreachable!("no surface is ever attached here")
    }

    pub fn take_requests(&self) -> Vec<crate::hud::access::Request> {
        Vec::new()
    }
}

/// Let other processes of this user ask the HUD window to show or quit ([`SHOW_MESSAGE`]).
#[cfg(target_os = "windows")]
pub fn accept_requests(hwnd: isize) {
    windows::accept_requests(hwnd);
}

/// Report crashes outside Rust too (Windows' last-chance exception handler).
pub fn install_fault_handler() {
    #[cfg(target_os = "windows")]
    windows::crashdump::install_fault_handler();
}

/// `module+0x1234` for a code address, resolvable with the PDB of that build.
pub fn code_location(address: usize) -> String {
    #[cfg(target_os = "windows")]
    {
        windows::crashdump::locate(address)
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!("{address:#x}")
    }
}

/// The calling thread's frames as [`code_location`]s (empty off Windows).
pub fn stack_frames() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        windows::crashdump::stack().into_iter().map(windows::crashdump::locate).collect()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Identifies this exact program file (`unknown` off Windows).
pub fn build_id() -> String {
    #[cfg(target_os = "windows")]
    {
        windows::crashdump::build_id()
    }
    #[cfg(not(target_os = "windows"))]
    {
        "unknown".into()
    }
}

/// The pointer position in virtual-desktop physical pixels.
pub fn cursor_screen_position() -> Option<[i32; 2]> {
    #[cfg(target_os = "windows")]
    {
        orb_native::cursor_position()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// The system double-click time in milliseconds.
pub fn double_click_ms() -> u32 {
    #[cfg(target_os = "windows")]
    {
        orb_native::double_click_ms()
    }
    #[cfg(not(target_os = "windows"))]
    {
        400
    }
}

/// Clip a window (and its hit testing) to the union of `ellipses`
/// (`[l, t, r, b]`), rounded rects (+ corner diameter) and polygons, all in
/// client px — the orb overlay's shape (orb disc, radial menu, caption pill).
pub fn set_window_region(hwnd: isize, ellipses: &[[i32; 4]], round_rects: &[([i32; 4], i32)], polygons: &[Vec<[i32; 2]>]) -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::set_region(hwnd, ellipses, round_rects, polygons)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd, ellipses, round_rects, polygons);
        false
    }
}

/// Move and resize a window in one step (`[l, t, r, b]`, screen px) without
/// activating it or changing its z-order.
pub fn set_window_rect(hwnd: isize, rect: [i32; 4]) -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::set_rect(hwnd, rect)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd, rect);
        false
    }
}

/// Lift an overlay (orb, glass panel, ghost, marks) back above the foreign
/// windows covering it, under KRATOS's own overlays, without activating it
/// (`SWP_NOACTIVATE`). Returns true when it moved. Pace the calls with
/// [`logic::zorder::TopmostGuard`].
pub fn keep_overlay_topmost(hwnd: isize) -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::zorder::keep_topmost(hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        false
    }
}

/// Let an overlay window take keyboard focus (`WS_EX_NOACTIVATE` off) while
/// its pop-up is open, or make it passive again.
pub fn set_overlay_focusable(hwnd: isize, focusable: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::set_focusable(hwnd, focusable)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd, focusable);
        false
    }
}

/// The foreground window's handle (`None` when nothing is active / non-Windows).
pub fn foreground_window() -> Option<isize> {
    #[cfg(target_os = "windows")]
    {
        orb_native::foreground_window()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Activate a window with a plain `SetForegroundWindow` (no synthetic key
/// presses). False when Windows refused or the window is gone, hidden or minimized.
pub fn bring_to_front(hwnd: isize) -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::bring_to_front(hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        false
    }
}

/// A mouse button is physically held down right now (always false off Windows).
pub fn mouse_button_down() -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::mouse_button_down()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Make an overlay window passive: it never takes focus when shown or
/// clicked (`WS_EX_NOACTIVATE`) and stays out of Alt+Tab (`WS_EX_TOOLWINDOW`).
pub fn make_overlay_window_passive(hwnd: isize) -> bool {
    #[cfg(target_os = "windows")]
    {
        orb_native::make_passive(hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        false
    }
}
/// Extended window style (`GWL_EXSTYLE`) of a window of this process
/// (`None` off Windows or for a dead handle). Used by `KRATOS_ORB_DEBUG`.
pub fn window_ex_style(hwnd: isize) -> Option<u32> {
    #[cfg(target_os = "windows")]
    {
        orb_native::ex_style(hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        None
    }
}
// Ghost cursor window (`windows/ghost.rs`): layered, click-through, capture-excluded.
#[cfg(target_os = "windows")]
#[path = "windows/ghost.rs"]
mod ghost_native;

/// A topmost, click-through, no-activate, capture-excluded overlay window fed
/// premultiplied BGRA frames (the ghost cursor). Windows only: `create`
/// returns `None` elsewhere.
pub struct LayeredOverlay {
    #[cfg(target_os = "windows")]
    inner: ghost_native::LayeredWindow,
}

impl LayeredOverlay {
    pub fn create(class: &str) -> Option<Self> {
        #[cfg(target_os = "windows")]
        {
            ghost_native::LayeredWindow::create(class).map(|inner| Self { inner })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = class;
            None
        }
    }

    /// Shows `bgra` (premultiplied sRGB, top-down, `width × height`) with its
    /// top-left at `origin` (physical virtual-desktop px).
    pub fn present(&mut self, origin: [i32; 2], width: u32, height: u32, bgra: &[u8]) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.inner.present(origin, width, height, bgra)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (origin, width, height, bgra);
            false
        }
    }

    pub fn hide(&mut self) {
        #[cfg(target_os = "windows")]
        self.inner.hide();
    }
}
// ===== end m2-orb =====

// ---------------------------------------------------------------------------
// HUD window composition + battery (m2-layout block)
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
#[path = "windows/backdrop.rs"]
mod backdrop;

/// Windows 11 system backdrop behind the transparent HUD (`[hud].backdrop`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backdrop {
    Auto,
    None,
    Mica,
    Acrylic,
    Tabbed,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl Backdrop {
    /// Parse `[hud].backdrop`; unknown names fall back to acrylic (`known = false`).
    pub fn parse(name: &str) -> (Self, bool) {
        match name.trim().to_ascii_lowercase().as_str() {
            "acrylic" | "" => (Self::Acrylic, true),
            "mica" => (Self::Mica, true),
            "tabbed" | "mica-alt" | "mica_alt" => (Self::Tabbed, true),
            "none" | "off" => (Self::None, true),
            "auto" => (Self::Auto, true),
            _ => (Self::Acrylic, false),
        }
    }

    /// `DWMWA_SYSTEMBACKDROP_TYPE` value (`DWMSBT_*`).
    pub fn dwm_value(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::None => 1,
            Self::Mica => 2,
            Self::Acrylic => 3,
            Self::Tabbed => 4,
        }
    }
}

/// Which DWM attributes the window accepted.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackdropReport {
    pub extended: bool,
    pub dark_mode: bool,
    pub backdrop: bool,
    pub corners: bool,
    pub border: bool,
}

/// Frameless HUD composition: frame extended over the client area (transparent mode),
/// immersive dark mode, system backdrop, rounded corners, no border. Best effort.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn apply_window_backdrop(hwnd: isize, backdrop: Backdrop, transparent: bool) -> BackdropReport {
    #[cfg(target_os = "windows")]
    {
        backdrop::apply(hwnd, backdrop, transparent)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd, backdrop, transparent);
        BackdropReport::default()
    }
}

/// Interpret `GetSystemPowerStatus`'s battery flag and percent (255 = unknown,
/// flag 128 = no system battery, bit 8 = charging).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn battery_from_status(flag: u8, percent: u8) -> Option<(f32, bool)> {
    let present = flag != 128 && flag != 255 && percent <= 100;
    present.then(|| (f32::from(percent), flag & 8 != 0))
}

/// Battery charge (percent) and charging state; `None` without a battery or off Windows.
pub fn battery_status() -> Option<(f32, bool)> {
    #[cfg(target_os = "windows")]
    {
        backdrop::battery()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

// --- end of the m2-layout block ---

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use kratos_core::KratosError;

    #[test]
    fn hud_backdrop_names_and_battery_flags() {
        assert_eq!(Backdrop::parse("Acrylic"), (Backdrop::Acrylic, true));
        assert_eq!(Backdrop::parse("mica").0.dwm_value(), 2);
        assert_eq!(Backdrop::parse("tabbed").0.dwm_value(), 4);
        assert_eq!(Backdrop::parse("none").0.dwm_value(), 1);
        assert_eq!(Backdrop::parse("frosted"), (Backdrop::Acrylic, false));
        assert_eq!(battery_from_status(1, 64), Some((64.0, false)));
        assert_eq!(battery_from_status(8 | 1, 41), Some((41.0, true)));
        assert_eq!(battery_from_status(128, 255), None, "desktop without a battery");
        assert_eq!(battery_from_status(255, 255), None);
        if !cfg!(windows) {
            assert_eq!(battery_status(), None);
            assert_eq!(apply_window_backdrop(0, Backdrop::Acrylic, true), BackdropReport::default());
        }
    }

    #[test]
    fn host_info_lists_this_target() {
        let info = NativeHooks::host_info();
        assert_eq!(info["target"], target_label());
        assert_eq!(info["kratos_version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn host_info_and_checks_work_through_the_trait() {
        let hooks = NativeHooks::new();
        let info = hooks.system_control("host_info", &Value::Null).unwrap();
        assert_eq!(info["os"], std::env::consts::OS);
        assert!(!hooks.platform_checks().is_empty());
    }

    #[test]
    fn a_stop_that_is_not_shared_shows_in_the_doctor() {
        assert!(matches!(stop_check().level, kratos_core::HealthLevel::Ok));
        let check = describe_stop(Err("access denied".into()));
        assert!(matches!(check.level, kratos_core::HealthLevel::Warn));
        assert!(check.detail.contains("access denied") && check.detail.contains("start it again"), "{}", check.detail);
    }

    #[test]
    fn snapshot_is_delegated_to_telemetry() {
        let hooks = NativeHooks::new();
        let snap = hooks.system_control("snapshot", &Value::Null).unwrap();
        assert!(snap.get("process_count").is_some());
    }

    #[test]
    fn system_changes_are_told_once() {
        note_system_changes(SystemChanges { display: true, ..Default::default() });
        note_system_changes(SystemChanges { resumed: true, ..Default::default() });
        assert_eq!(take_system_changes(), SystemChanges { display: true, settings: false, resumed: true });
        assert_eq!(take_system_changes(), SystemChanges::default());
    }

    #[test]
    fn facade_is_safe_off_windows() {
        if cfg!(windows) {
            return;
        }
        assert_eq!(prepare_console(ConsoleRole::Cli), ConsoleSession { visible_output: true, allocated: false, via_launcher: false });
        assert!(has_console());
        assert!(claim_hud_instance());
        assert!(!activate_existing_hud());
        assert!(spawn_hotkeys(Arc::new(SafetyGate::default()), 420, 24.0).is_err());
        assert!(spawn_hotkeys_with(Arc::new(SafetyGate::default()), "Ctrl+Shift+K", 420, f32::INFINITY).is_err());
        assert!(spawn_hotkeys_with(Arc::new(SafetyGate::default()), "not a hotkey", 420, 24.0).is_err());
        assert!(matches!(NativeHooks::new().system_control("volume", &json!({})), Err(KratosError::NotConfigured(_))));
        assert!(!last_press_injected());
        assert!(!set_global_stop(true));
        assert!(!global_stop_active());
    }
}

// ===== m5-wake: Start with Windows, activity log, wake overlay (additive block) =====
#[cfg(target_os = "windows")]
#[path = "windows/wake.rs"]
mod wake_native;

/// Name of the per-user Run value (shared with `set_startup`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const STARTUP_VALUE: &str = "Kratos";

/// Where the Start-with-Windows entry stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupState {
    /// The command stored under HKCU\…\Run (`None` = no entry).
    pub command: Option<String>,
    /// Task Manager › Startup apps: `Some(false)` = the user disabled it there.
    pub approved: Option<bool>,
}

impl StartupState {
    /// Windows will launch KRATOS at sign-in.
    pub fn active(&self) -> bool {
        self.command.is_some() && self.approved != Some(false)
    }
}

/// The Run entry and its StartupApproved flag (empty off Windows).
pub fn startup_state() -> StartupState {
    #[cfg(target_os = "windows")]
    {
        StartupState { command: wake_native::run_command(STARTUP_VALUE), approved: wake_native::startup_approved(STARTUP_VALUE) }
    }
    #[cfg(not(target_os = "windows"))]
    {
        StartupState { command: None, approved: None }
    }
}

/// `(executable stem, window title)` of the foreground window.
pub fn foreground_app() -> Option<(String, String)> {
    #[cfg(target_os = "windows")]
    {
        wake_native::foreground_app()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Windows' "Animation effects" setting (`None` when unknown).
pub fn system_animations() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        wake_native::client_area_animation()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Run below normal priority (a quiet sign-in launch) or back at normal.
pub fn set_background_priority(background: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        wake_native::set_background_priority(background)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = background;
        false
    }
}

/// Topmost, click-through, never-activated overlay style (the wake sequence).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn make_click_through(hwnd: isize) -> bool {
    #[cfg(target_os = "windows")]
    {
        wake_native::make_click_through(hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd;
        false
    }
}
