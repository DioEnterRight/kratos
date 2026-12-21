//! Process plumbing of the launcher. The decisions live in
//! [`crate::protocol`]; this module only talks to the OS.

use crate::protocol::{forwarded_args, gui_exe_beside, launcher_name_problem, EXIT_LAUNCH_FAILED};
use std::path::PathBuf;

/// Name the launcher uses in its own messages.
const SELF_NAME: &str = if cfg!(windows) { "kratos.com" } else { "kratos-console" };

/// Locate `kratos.exe` beside the running launcher, or explain why not.
fn target() -> Result<PathBuf, String> {
    let launcher = std::env::current_exe().map_err(|err| format!("cannot locate its own executable: {err}"))?;
    if let Some(problem) = launcher_name_problem(&launcher) {
        return Err(problem);
    }
    let target = gui_exe_beside(&launcher);
    if !target.is_file() {
        return Err(format!(
            "{} was not found; keep {SELF_NAME} and {} in the same folder ({})",
            target.display(),
            crate::protocol::GUI_EXE,
            launcher.parent().map(|p| p.display().to_string()).unwrap_or_default()
        ));
    }
    Ok(target)
}

/// Run `kratos.exe` for this invocation and return the launcher's exit code.
#[cfg(windows)]
pub fn run() -> i32 {
    use crate::protocol::{finish, WaitOutcome};

    let console = windows::ConsoleState::probe();
    let outcome = launch().unwrap_or_else(|message| {
        eprintln!("{SELF_NAME}: {message}");
        WaitOutcome::Exited(Some(EXIT_LAUNCH_FAILED))
    });
    let done = finish(outcome, console.owned, console.interactive_stdin);
    if done.pause {
        windows::pause();
    }
    done.code
}

#[cfg(windows)]
fn launch() -> Result<crate::protocol::WaitOutcome, String> {
    use crate::protocol::{LauncherMarker, LAUNCHER_ENV};

    // `target()` refuses to run under the GUI binary's own name, which is the
    // only way a launcher could end up starting itself.
    let target = target()?;
    // Before the child exists, so an early Ctrl+C cannot orphan it.
    windows::ignore_interrupts();
    let handoff = windows::Event::inheritable();
    let marker = LauncherMarker { launcher_pid: std::process::id(), handoff_event: handoff.as_ref().map(windows::Event::raw) };
    let mut child = std::process::Command::new(&target)
        .args(forwarded_args(std::env::args_os()))
        .env(LAUNCHER_ENV, marker.encode())
        .spawn()
        .map_err(|err| format!("cannot start {}: {err}", target.display()))?;
    Ok(windows::wait(&mut child, handoff.as_ref()))
}

/// Unix has no console subsystem split; the launcher simply becomes `kratos`.
#[cfg(unix)]
pub fn run() -> i32 {
    use std::os::unix::process::CommandExt;

    let target = match target() {
        Ok(target) => target,
        Err(message) => {
            eprintln!("{SELF_NAME}: {message}");
            return EXIT_LAUNCH_FAILED;
        }
    };
    // `exec` only returns when it failed.
    let err = std::process::Command::new(&target).args(forwarded_args(std::env::args_os())).exec();
    eprintln!("{SELF_NAME}: cannot start {}: {err}", target.display());
    EXIT_LAUNCH_FAILED
}

/// Any other OS: run the binary as a child and pass its exit code on.
#[cfg(not(any(unix, windows)))]
pub fn run() -> i32 {
    let status = target().and_then(|target| {
        std::process::Command::new(&target)
            .args(forwarded_args(std::env::args_os()))
            .status()
            .map_err(|err| format!("cannot start {}: {err}", target.display()))
    });
    match status {
        Ok(status) => crate::protocol::exit_code(status.code()),
        Err(message) => {
            eprintln!("{SELF_NAME}: {message}");
            EXIT_LAUNCH_FAILED
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::SELF_NAME;
    use crate::protocol::{WaitOutcome, EXIT_LAUNCH_FAILED};
    use std::io::{self, BufRead, Write};
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE, TRUE, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetConsoleProcessList, GetStdHandle, SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT, STD_INPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects, INFINITE};

    /// The console the launcher runs in.
    pub struct ConsoleState {
        /// No other process shares it: Windows created it for this launch
        /// (double-click, Run dialog), so it closes when the launcher exits.
        pub owned: bool,
        /// Standard input is that console, so someone can press Enter.
        pub interactive_stdin: bool,
    }

    impl ConsoleState {
        pub fn probe() -> Self {
            let mut pids = [0u32; 4];
            // SAFETY: the buffer holds `pids.len()` entries; 0 means "no console".
            let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) };
            // SAFETY: reads this process's standard input handle.
            let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            let mut mode = 0u32;
            // SAFETY: GetConsoleMode only queries the handle; non-console handles make it fail.
            let interactive_stdin = !stdin.is_null() && stdin != INVALID_HANDLE_VALUE && unsafe { GetConsoleMode(stdin, &mut mode) } != 0;
            Self { owned: count == 1, interactive_stdin }
        }
    }

    /// Ctrl+C and Ctrl+Break reach every process attached to the console, so
    /// `kratos.exe` receives them itself; the launcher stays alive to report
    /// the exit code. Close, log-off and shutdown keep their default.
    unsafe extern "system" fn on_console_signal(signal: u32) -> BOOL {
        if signal == CTRL_C_EVENT || signal == CTRL_BREAK_EVENT {
            TRUE
        } else {
            FALSE
        }
    }

    /// Ignore interrupts in the launcher only. A handler routine is used
    /// instead of `SetConsoleCtrlHandler(NULL, TRUE)` because the NULL form
    /// is inherited and would make `kratos.exe` ignore Ctrl+C as well.
    pub fn ignore_interrupts() {
        // SAFETY: registers a plain function with the signature Windows expects.
        unsafe { SetConsoleCtrlHandler(Some(on_console_signal), TRUE) };
    }

    /// An inheritable, manual-reset, initially clear event: `kratos.exe` sets
    /// it to say "I am the HUD, stop waiting for me".
    pub struct Event(HANDLE);

    impl Event {
        pub fn inheritable() -> Option<Self> {
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: TRUE,
            };
            // SAFETY: valid attributes, unnamed event; a null result means failure.
            let handle = unsafe { CreateEventW(&attributes, TRUE, FALSE, std::ptr::null()) };
            (!handle.is_null()).then_some(Self(handle))
        }

        /// The handle value the child inherits.
        pub fn raw(&self) -> usize {
            self.0 as usize
        }
    }

    impl Drop for Event {
        fn drop(&mut self) {
            // SAFETY: the handle was created by `inheritable` and is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Wait until the child exits or hands off to the HUD.
    pub fn wait(child: &mut Child, handoff: Option<&Event>) -> WaitOutcome {
        if let Some(event) = handoff {
            let handles: [HANDLE; 2] = [child.as_raw_handle() as HANDLE, event.0];
            // SAFETY: both handles stay open for the whole call. When both are
            // signalled the lowest index (the exited child) wins.
            let which = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, INFINITE) };
            if which == WAIT_OBJECT_0 + 1 {
                return WaitOutcome::HandedOff;
            }
        }
        match child.wait() {
            Ok(status) => WaitOutcome::Exited(status.code()),
            // Never pretend success: the wait itself failed, so the outcome
            // of kratos.exe is unknown and the launcher reports a failure.
            Err(err) => {
                eprintln!("{SELF_NAME}: lost track of kratos.exe while waiting for it: {err}");
                WaitOutcome::Exited(Some(EXIT_LAUNCH_FAILED))
            }
        }
    }

    /// Keep a console the launcher owns on screen until Enter is pressed.
    pub fn pause() {
        eprint!("\nPress Enter to close this window…");
        let _ = io::stderr().flush();
        let mut line = String::new();
        // A closed or broken stdin cannot be waited on: say so and close.
        if let Err(err) = io::stdin().lock().read_line(&mut line) {
            eprintln!("\n{SELF_NAME}: cannot read the console input ({err}); closing.");
        }
    }
}
