//! Full access: KRATOS runs as administrator so Windows' UI isolation (UIPI)
//! never blocks its clicks and keys into elevated windows (Task Manager,
//! installers, admin consoles), and its keyboard hook (push-to-talk, Esc Esc)
//! keeps working while one of them has focus.
//!
//! Turning it on costs one UAC prompt: the elevated `kratos full-access on`
//! puts a copy of kratos.exe where only administrators can change it
//! ([`copy`]) and registers the Task Scheduler task `KRATOS\FullAccess` (run
//! level highest, started on demand only) for that copy. From then on every
//! normal launch hands over to the task, which starts the copy elevated with
//! no prompt. Turning it off removes both. Nothing system-wide changes: UAC,
//! Defender, the firewall and SmartScreen stay as they are, and every safety
//! ask (payments, permanent deletes, antivirus/firewall off, the hard stop)
//! still applies. Only the local SETTINGS switch or the console command
//! changes it; MCP cannot.
//!
//! What keeps another program of the same user from becoming administrator
//! through it:
//!
//! * The task starts the protected copy and nothing else. Before each launch
//!   the task, the rights on the folder and the build are checked ([`state`]);
//!   anything unexpected means KRATOS starts normally and says why.
//! * An update of KRATOS is not taken over by itself. Until the user approves
//!   the new build, full access is paused.
//! * The elevated KRATOS loads DLLs from System32 only, does not follow folder
//!   links made by others, and gives its rights to nothing it starts and to no
//!   file work ([`harden`], [`kratos_connectors::rights`]).
//!
//! What remains: settings, memory and routines are files of the user. A program
//! that edits them can still make KRATOS click in an administrator window.
//! [`CAUTION`] says so wherever full access is switched on.

pub mod copy;

use kratos_connectors::rights::{self, Elevation};
use kratos_core::HealthCheck;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

/// Task Scheduler path of the elevated launcher.
pub const TASK: &str = r"KRATOS\FullAccess";
/// Argument the task passes: this launch came through the elevated task.
pub const ELEVATED_FLAG: &str = "--elevated";
/// Said when full access is switched on.
pub const CAUTION: &str = "A program that already runs under your account could still steer KRATOS, so use this only on a PC you trust.";
/// How to continue after a pause.
const RENEW: &str = "Switch it on again in Settings (one Windows prompt)";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn schtasks(args: &[&str]) -> std::io::Result<std::process::Output> {
    // by full path: Windows looks beside kratos.exe first, and others can put files there
    let mut cmd = Command::new(rights::system_dir().join("schtasks.exe"));
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
}

/// True when this process runs with an elevated (administrator) token.
pub fn is_elevated() -> bool {
    rights::elevation().is_elevated()
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// What stands behind the full-access switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Off,
    On,
    /// The approved copy is another build of KRATOS (its version).
    Outdated(String),
    /// Another program could use the registered task; the reason, as a clause.
    Unsafe(String),
    /// Something a new approval does not change; the reason and the way out, as a clause.
    Blocked(String),
}

impl State {
    /// What to tell the user when full access is registered but not used.
    pub fn notice(&self) -> Option<String> {
        match self {
            Self::Off | Self::On => None,
            Self::Outdated(version) => {
                let from =
                    if version.is_empty() || version == env!("CARGO_PKG_VERSION") { String::new() } else { format!(" from {version}") };
                Some(format!("Full access is paused because KRATOS was updated{from}. {RENEW} to approve this version."))
            }
            Self::Unsafe(why) => Some(format!("Full access is paused because {why}. {RENEW} to renew it.")),
            Self::Blocked(why) => Some(format!("Full access is paused because {why}.")),
        }
    }
}

/// The action of the registered task.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Task {
    command: String,
    arguments: String,
}

/// The one place that decides whether the task may be used. `trusted` and
/// `same_build` are asked only when the answer depends on them.
fn judge(
    task: Option<&Task>,
    copy: Option<&str>,
    trusted: impl FnOnce() -> Result<(), String>,
    same_build: impl FnOnce() -> bool,
    approved: impl FnOnce() -> String,
) -> State {
    let Some(task) = task else { return State::Off };
    if !copy.is_some_and(|copy| copy::same_path(&task.command, copy)) || task.arguments.trim() != ELEVATED_FLAG {
        return State::Unsafe("an older version set it up in a way other programs could use".into());
    }
    if let Err(why) = trusted() {
        return State::Unsafe(why);
    }
    if !same_build() {
        return State::Outdated(approved());
    }
    State::On
}

fn xml_text(xml: &str, tag: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let len = xml[start..].find(&format!("</{tag}>"))?;
    let text = &xml[start..start + len];
    Some(text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"))
}

fn parse_task(xml: &str) -> Task {
    Task { command: xml_text(xml, "Command").unwrap_or_default(), arguments: xml_text(xml, "Arguments").unwrap_or_default() }
}

/// The task as Task Scheduler has it; `None` = not registered.
fn registered() -> Option<Task> {
    let out = schtasks(&["/Query", "/TN", TASK, "/XML"]).ok()?;
    out.status.success().then(|| parse_task(&String::from_utf8_lossy(&out.stdout)))
}

/// An elevated KRATOS follows no links, so it could not reach its own files through one.
fn own_folder_is_a_link() -> Option<String> {
    let link = copy::link_on_the_way(&kratos_core::config::user_data_dir())?;
    Some(format!("your KRATOS folder is reached through a link ({}); it works once a real folder is in that place", link.display()))
}

/// Last answer of [state]: 0 = not asked yet, 1 = not in use, 2 = on.
static KNOWN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Ask Task Scheduler and check what it says.
pub fn state() -> State {
    let copy = copy::exe();
    let mut state = judge(
        registered().as_ref(),
        copy.as_ref().map(|c| c.display().to_string()).as_deref(),
        copy::trusted,
        || copy.as_ref().is_some_and(|c| std::env::current_exe().is_ok_and(|own| copy::same_build(&own, c))),
        || copy::origin().map(|o| o.version).unwrap_or_default(),
    );
    if matches!(state, State::On | State::Outdated(_)) {
        if let Some(why) = own_folder_is_a_link() {
            state = State::Blocked(why);
        }
    }
    KNOWN.store(if state == State::On { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    state
}

/// Whether full access is on, without asking again (SETTINGS snapshots).
pub fn cached() -> bool {
    match KNOWN.load(std::sync::atomic::Ordering::Relaxed) {
        0 => state() == State::On,
        k => k == 2,
    }
}

/// One line for `kratos doctor`.
pub fn doctor_check() -> HealthCheck {
    let state = state();
    match state.notice() {
        Some(notice) => HealthCheck::warn("full_access", "Full access", notice),
        None if state == State::On => HealthCheck::ok("full_access", "Full access", format!("on, from a protected copy. {CAUTION}")),
        None => HealthCheck::ok("full_access", "Full access", "off (optional: Settings, Full access)"),
    }
}

// ---------------------------------------------------------------------------
// Start
// ---------------------------------------------------------------------------

/// How a launch that found no running HUD continues.
pub enum Start {
    /// The task has started the elevated KRATOS; this process ends.
    HandedOver,
    /// Start here, and tell the user this.
    Here(Option<String>),
}

/// Decide it. `startup` = this was the sign-in launch.
pub fn start(startup: bool) -> Start {
    let state = state();
    if state == State::On {
        if hand_off(startup) {
            return Start::HandedOver;
        }
        return Start::Here(Some("Full access is on, but Windows did not start KRATOS as administrator this time.".into()));
    }
    if matches!(state, State::Unsafe(_)) && retire_own_entry() {
        return Start::Here(Some(format!(
            "Full access was switched off: other programs could have used its old entry. {RENEW} to use the protected copy."
        )));
    }
    Start::Here(state.notice())
}

/// The task of an older version starts this very kratos.exe, a file any
/// program of the user can replace. Use it one last time to delete itself:
/// started that way, KRATOS only removes the entry (see [`retire`]).
fn retire_own_entry() -> bool {
    let own = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let ours = |t: &Task| copy::same_path(&t.command, &own) && t.arguments.trim() == ELEVATED_FLAG;
    if !registered().as_ref().is_some_and(ours) || !run_task() {
        return false;
    }
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(250));
        if registered().is_none() {
            tracing::info!("full access: the entry of an older version removed itself");
            return true;
        }
    }
    false
}

/// Elevated, but not from the protected copy: a task of an older version
/// started this. Remove it; the caller then exits.
pub fn retire() {
    match remove() {
        Ok(()) => tracing::info!("full access: removed the entry of an older version"),
        Err(e) => tracing::error!("full access: the entry of an older version stays: {}", e.text),
    }
}

/// Before anything else in `main`: an elevated KRATOS takes nothing from
/// places the user can write, and passes its rights on to nothing.
pub fn harden() {
    if !is_elevated() {
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
        // SAFETY: only narrows where this process looks for DLLs named without a path.
        unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
    if !copy::is_this_process() {
        return;
    }
    home_exe();
    #[cfg(windows)]
    {
        if let Err(e) = rights::ignore_links_of_others() {
            eprintln!("kratos: this Windows cannot ignore links made by other programs: {e}");
        }
        accept_quit_message();
    }
    // without a normal half (UAC off, built-in Administrator) there are no other rights to give
    if rights::elevation() == Elevation::Full {
        if let Ok(own) = std::env::current_exe() {
            rights::lower_children(own);
        }
    }
}

/// Let the installer ask an elevated HUD to quit. Windows drops messages from
/// programs with fewer rights; only this one is let through, and it can do
/// nothing but close KRATOS.
#[cfg(windows)]
fn accept_quit_message() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilter, RegisterWindowMessageW, MSGFLT_ADD};
    let name: Vec<u16> = "KRATOS.Quit\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated name; the filter takes the number Windows gave that name.
    unsafe {
        let quit = RegisterWindowMessageW(name.as_ptr());
        if quit != 0 {
            ChangeWindowMessageFilter(quit, MSGFLT_ADD);
        }
    }
}

/// The kratos.exe the user installed: this one, or where the protected copy
/// came from. Shortcuts and the sign-in entry point there, so an update is noticed.
pub fn home_exe() -> PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        let own = std::env::current_exe().unwrap_or_else(|_| "kratos.exe".into());
        if copy::is_this_process() {
            return copy::origin().map_or(own, |o| o.exe);
        }
        own
    })
    .clone()
}

fn handoff_file() -> PathBuf {
    crate::logging::log_dir().join("elevated-launch")
}

fn run_task() -> bool {
    schtasks(&["/Run", "/TN", TASK]).is_ok_and(|out| out.status.success())
}

/// Start the elevated KRATOS through the task; call only after [`state`] said
/// [`State::On`]. Returns false when it did not start (the caller then starts
/// normally). After a switch-off in the elevated KRATOS the successor already
/// waits (see [`switch`]) and there is nothing left to start.
pub fn hand_off(startup: bool) -> bool {
    if copy::is_this_process() {
        return true;
    }
    let file = handoff_file();
    if std::fs::write(&file, if startup { "startup" } else { "normal" }).is_err() {
        return run_task();
    }
    let taken = wait_until_taken(run_task, || !file.exists(), Duration::from_millis(250));
    if !taken {
        let _ = std::fs::remove_file(&file);
    }
    taken
}

/// `schtasks /Run` only says that the start was asked for, and Task Scheduler
/// drops it while an earlier elevated KRATOS is still closing. The new one takes
/// the hand-off file first thing: ask again every 3 s until it did, for 15 s.
fn wait_until_taken(run: impl Fn() -> bool, taken: impl Fn() -> bool, pause: Duration) -> bool {
    for _ in 0..5 {
        if !run() {
            return false;
        }
        for _ in 0..12 {
            if taken() {
                return true;
            }
            std::thread::sleep(pause);
        }
    }
    taken()
}

/// Start the installed KRATOS with normal rights; it waits for this one to
/// close. Done by this process itself: once full access is off, the protected
/// kratos.exe that starts programs for us is no longer in its place.
#[cfg(windows)]
fn start_normal_successor() -> bool {
    // `--elevated` makes it wait for the running KRATOS; without the rights it is a normal start
    let line = format!("\"{}\" {ELEVATED_FLAG}", home_exe().display());
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("kratos-successor".into()).spawn(move || {
        // returns when that KRATOS ends, or at once when it could not start
        let _ = tx.send(rights::run_as_desktop(&line));
    });
    if let Err(e) = spawned {
        tracing::warn!("full access: could not start KRATOS with normal rights: {e}");
        return false;
    }
    match rx.recv_timeout(Duration::from_millis(1500)) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => true,
        ended => {
            tracing::warn!("full access: KRATOS with normal rights did not start: {ended:?}");
            false
        }
    }
}

#[cfg(not(windows))]
fn start_normal_successor() -> bool {
    false
}

/// Read (and clear) what the launch that handed over asked for: true = sign-in launch.
pub fn take_handoff() -> bool {
    let path = handoff_file();
    let startup = std::fs::read_to_string(&path).map(|s| s.trim() == "startup").unwrap_or(false);
    let _ = std::fs::remove_file(&path);
    startup
}

// ---------------------------------------------------------------------------
// On and off
// ---------------------------------------------------------------------------

/// Why switching failed. The elevated helper can only pass a number back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    pub text: String,
}

const OTHER_ACCOUNT: u8 = 10;
const NO_COPY: u8 = 11;
const NO_TASK: u8 = 12;

impl Failure {
    fn new(code: u8, text: impl Into<String>) -> Self {
        Self { code, text: text.into() }
    }

    /// What the helper's exit code says to the user who approved it.
    fn from_helper(code: u32) -> Self {
        match u8::try_from(code) {
            Ok(OTHER_ACCOUNT) => {
                Self::new(OTHER_ACCOUNT, "it was approved with another account; it works only for the account that uses KRATOS")
            }
            Ok(NO_COPY) => Self::new(NO_COPY, "the protected copy could not be made; the log has the details"),
            Ok(NO_TASK) => Self::new(NO_TASK, "Task Scheduler did not take the change; the log has the details"),
            Ok(small) => Self::new(small, format!("the elevated helper failed (exit {small}); the log has the details")),
            // a crash: Windows' own number is what helps to find it
            Err(_) => Self::new(1, format!("the elevated helper crashed (exit {code:#010X})")),
        }
    }
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self::new(1, text)
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The task definition: this account, interactive, highest run level, on demand
/// only. Administrators own the task; the account may look at it and start it.
fn task_xml(exe: &str, folder: &str, sid: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>KRATOS full access: starts KRATOS as administrator without a prompt. Remove it with: kratos full-access off</Description>
    <SecurityDescriptor>O:BAG:BAD:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{sid})</SecurityDescriptor>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{flag}</Arguments>
      <WorkingDirectory>{folder}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#,
        sid = xml_escape(sid),
        exe = xml_escape(exe),
        folder = xml_escape(folder),
        flag = ELEVATED_FLAG,
    )
}

fn own_sid() -> Result<String, Failure> {
    #[cfg(windows)]
    {
        rights::user_sid().map_err(|e| Failure::new(1, format!("Windows did not name this account: {e}")))
    }
    #[cfg(not(windows))]
    {
        Err(Failure::new(1, "full access is a Windows feature"))
    }
}

/// Make the protected copy and register its task. Needs an elevated process.
/// `account` = who asked for it, when that was another process.
fn install(account: Option<&str>) -> Result<(), Failure> {
    if !is_elevated() {
        return Err(Failure::new(1, "registering full access needs administrator rights"));
    }
    let sid = own_sid()?;
    if account.is_some_and(|asked| asked != sid) {
        return Err(Failure::from_helper(OTHER_ACCOUNT.into()));
    }
    let exe = copy::install(&home_exe()).map_err(|e| Failure::new(NO_COPY, e))?;
    let folder = exe.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let mut xml = vec![0xFF, 0xFE];
    xml.extend(task_xml(&exe.display().to_string(), &folder, &sid).encode_utf16().flat_map(u16::to_le_bytes));
    // read by schtasks from the protected folder: in %TEMP% another program could swap it in between
    let created =
        copy::with_protected_file("task.xml", &xml, |file| schtasks(&["/Create", "/F", "/TN", TASK, "/XML", &file.display().to_string()]));
    match created.and_then(|out| out) {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(Failure::new(NO_TASK, format!("schtasks refused: {}", String::from_utf8_lossy(&out.stderr).trim()))),
        Err(e) => Err(Failure::new(NO_TASK, format!("running schtasks: {e}"))),
    }
}

/// Remove the task and the protected copy. Needs an elevated process (the task runs at the highest level).
fn remove() -> Result<(), Failure> {
    if registered().is_some() {
        let out = schtasks(&["/Delete", "/F", "/TN", TASK]).map_err(|e| Failure::new(NO_TASK, format!("running schtasks: {e}")))?;
        if !out.status.success() {
            return Err(Failure::new(NO_TASK, format!("schtasks refused: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
    }
    copy::remove().map_err(|e| Failure::new(NO_COPY, e))
}

fn anything_left() -> bool {
    registered().is_some() || copy::exe().is_some_and(|exe| exe.exists())
}

/// Why the elevated helper did not start.
#[cfg_attr(not(windows), allow(dead_code))]
fn not_elevated(error: &std::io::Error) -> Failure {
    const ERROR_CANCELLED: i32 = 1223;
    match error.raw_os_error() {
        Some(ERROR_CANCELLED) => Failure::new(1, "administrator approval was declined"),
        _ => Failure::new(1, format!("Windows could not start the elevated helper: {error}")),
    }
}

/// Run `kratos full-access on|off` elevated (one UAC prompt) and wait for it.
#[cfg(windows)]
fn elevate_helper(on: bool) -> Result<(), Failure> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    if on && rights::elevation() == Elevation::Standard {
        return Err(Failure::new(1, "this Windows account is not an administrator, so there are no administrator rights to use"));
    }
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let exe = std::env::current_exe().map_err(|e| Failure::new(1, format!("cannot find kratos.exe: {e}")))?;
    let exe = wide(&exe.display().to_string());
    let verb = wide("runas");
    let params = wide(&if on { format!("full-access on --for {}", own_sid()?) } else { "full-access off".into() });
    // SAFETY: zeroed SHELLEXECUTEINFOW is a valid "all defaults" value; cbSize is set below.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = exe.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_HIDE;
    // SAFETY: every string pointer outlives the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(not_elevated(&std::io::Error::last_os_error()));
    }
    if info.hProcess.is_null() {
        return Err(Failure::new(1, "the elevated helper did not start"));
    }
    let mut code = 1u32;
    // SAFETY: hProcess is a live process handle (SEE_MASK_NOCLOSEPROCESS); closed below.
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
    }
    if code == 0 {
        Ok(())
    } else {
        Err(Failure::from_helper(code))
    }
}

#[cfg(not(windows))]
fn elevate_helper(_on: bool) -> Result<(), Failure> {
    Err(Failure::new(1, "full access is a Windows feature"))
}

/// Switch it on or off, with a UAC prompt when this process is not elevated.
fn set(on: bool, account: Option<&str>) -> Result<(), Failure> {
    // said before the prompt: approving it would change nothing
    if let Some(why) = own_folder_is_a_link().filter(|_| on) {
        return Err(Failure::new(1, why));
    }
    match (is_elevated(), on) {
        (true, true) => install(account)?,
        (true, false) => remove()?,
        (false, true) => elevate_helper(true)?,
        (false, false) if anything_left() => elevate_helper(false)?,
        (false, false) => {}
    }
    match (on, state()) {
        (true, State::On) | (false, State::Off) => Ok(()),
        (true, State::Off) => Err(Failure::new(NO_TASK, "Task Scheduler did not keep the entry")),
        (true, other) => Err(Failure::new(1, other.notice().unwrap_or_default())),
        (false, _) => Err(Failure::new(NO_TASK, "the entry is still registered")),
    }
}

/// The SETTINGS switch (run on a worker thread). Returns the message to show.
/// `Ok(true)` = KRATOS should now end after [`hand_off`]: another one, elevated
/// through the task or with normal rights again, takes over.
pub fn switch(on: bool) -> Result<(String, bool), String> {
    if state() != if on { State::On } else { State::Off } {
        set(on, None).map_err(|e| e.text)?;
    }
    if !on && copy::is_this_process() {
        // this process keeps its administrator rights and has lost the program it starts others with
        return Ok(if start_normal_successor() {
            ("Full access off: restarting KRATOS with normal rights.".into(), true)
        } else if rights::lowering() {
            ("Full access is off. Please restart KRATOS now: until then it cannot open programs.".into(), false)
        } else {
            ("Full access off: KRATOS runs normally from its next start.".into(), false)
        });
    }
    Ok(match (on, is_elevated()) {
        (true, true) => (format!("Full access on: KRATOS runs as administrator. {CAUTION}"), false),
        (true, false) => (format!("Full access on: restarting KRATOS as administrator. {CAUTION}"), true),
        (false, _) => ("Full access off: KRATOS runs normally from its next start.".into(), false),
    })
}

/// `kratos full-access on|off|status`. `account` is set by [`elevate_helper`].
pub fn command(action: &str, account: Option<&str>) -> Result<String, Failure> {
    match action {
        "status" => {
            let state = state();
            let process = if is_elevated() { "elevated" } else { "not elevated" };
            Ok(match state.notice() {
                Some(notice) => format!("full access: paused (this process {process})\n{notice}"),
                None => format!("full access: {} (this process {process})", if state == State::On { "on" } else { "off" }),
            })
        }
        "on" => {
            set(true, account)?;
            Ok(format!("full access on: KRATOS starts as administrator from now on, from a protected copy.\n{CAUTION}"))
        }
        "off" => {
            set(false, None)?;
            Ok("full access off".into())
        }
        other => Err(Failure::new(1, format!("unknown action `{other}` (on, off or status)"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COPY: &str = r"C:\Program Files\KRATOS Full Access\kratos.exe";
    const INSTALLED: &str = r"C:\Users\me\AppData\Local\Programs\KRATOS\kratos.exe";

    fn task(command: &str, arguments: &str) -> Task {
        Task { command: command.into(), arguments: arguments.into() }
    }

    fn judged(task: Option<Task>, trusted: Result<(), &str>, same_build: bool) -> State {
        judge(task.as_ref(), Some(COPY), || trusted.map_err(String::from), || same_build, || "0.2.4".into())
    }

    #[test]
    fn only_the_unchanged_protected_copy_is_started() {
        assert_eq!(judged(None, Ok(()), true), State::Off);
        assert_eq!(judged(Some(task(COPY, "--elevated")), Ok(()), true), State::On);
        assert_eq!(judged(Some(task(COPY, "--elevated")), Ok(()), false), State::Outdated("0.2.4".into()));
        assert_eq!(judged(Some(task(COPY, "--elevated")), Err("others can write"), true), State::Unsafe("others can write".into()));
        assert_eq!(judge(Some(&task(COPY, "--elevated")), None, || Ok(()), || true, String::new), judged(Some(task("", "")), Ok(()), true));
    }

    #[test]
    fn a_task_for_any_other_program_is_never_used() {
        for (command, arguments) in [
            (INSTALLED, "--elevated"),
            (COPY, "--elevated --config C:\\Users\\me\\other.toml"),
            (COPY, ""),
            (r"C:\Program Files\KRATOS Full Access\other.exe", "--elevated"),
            ("", ""),
        ] {
            let state = judge(
                Some(&task(command, arguments)),
                Some(COPY),
                || unreachable!("a wrong task needs no further checks"),
                || unreachable!(),
                || unreachable!(),
            );
            assert!(matches!(state, State::Unsafe(_)), "{command} {arguments}: {state:?}");
        }
    }

    #[test]
    fn a_pause_is_said_in_one_line_with_the_way_out() {
        assert_eq!(State::On.notice(), None);
        assert_eq!(State::Off.notice(), None);
        for (state, part) in [
            (State::Outdated("0.2.4".into()), "was updated from 0.2.4"),
            (State::Outdated(String::new()), "was updated."),
            (State::Unsafe("other programs can change it".into()), "because other programs can change it."),
        ] {
            let notice = state.notice().unwrap();
            assert!(notice.contains(part) && notice.contains("Settings") && !notice.contains('\n'), "{notice}");
        }
    }

    #[test]
    fn the_task_runs_highest_on_demand_for_one_account() {
        let xml = task_xml(r"D:\a&b\kratos.exe", r"D:\a&b", "S-1-5-21-1-2-3-1001");
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<UserId>S-1-5-21-1-2-3-1001</UserId>"));
        assert!(xml.contains("(A;;FRFX;;;S-1-5-21-1-2-3-1001)</SecurityDescriptor>"), "the account may read and start it, not change it");
        assert!(xml.contains(r"<WorkingDirectory>D:\a&amp;b</WorkingDirectory>"));
        assert!(!xml.contains("<Triggers>"), "on demand only: never starts by itself");
        assert_eq!(parse_task(&xml), task(r"D:\a&b\kratos.exe", "--elevated"), "what is written is what is read back");
    }

    #[test]
    fn the_task_of_an_older_version_is_read_too() {
        let xml = "<Exec>\r\n      <Command>C:\\Users\\me\\kratos.exe</Command>\r\n      <Arguments>--elevated</Arguments>\r\n</Exec>";
        assert_eq!(parse_task(xml), task(r"C:\Users\me\kratos.exe", "--elevated"));
        assert_eq!(parse_task("not a task"), task("", ""));
    }

    #[test]
    fn the_helper_exit_code_becomes_a_reason() {
        assert!(Failure::from_helper(OTHER_ACCOUNT.into()).text.contains("another account"));
        let crash = Failure::from_helper(0xC000_0005);
        assert!(crash.text.contains("0xC0000005") && crash.code == 1, "{}", crash.text);
        assert!(Failure::from_helper(1).text.contains("exit 1"));
        assert_eq!(Failure::from_helper(NO_COPY.into()).code, NO_COPY);
    }

    #[test]
    fn only_a_declined_prompt_is_called_declined() {
        assert!(not_elevated(&std::io::Error::from_raw_os_error(1223)).text.contains("declined"));
        assert!(!not_elevated(&std::io::Error::from_raw_os_error(2)).text.contains("declined"));
    }

    #[test]
    fn a_cause_that_renewing_cannot_change_does_not_ask_for_it() {
        let notice = State::Blocked("your KRATOS folder is reached through a link".into()).notice().unwrap();
        assert!(!notice.contains("Switch it on again"), "{notice}");
    }

    #[test]
    fn a_hand_over_counts_once_the_new_kratos_took_it() {
        let asked = std::cell::Cell::new(0);
        let run = || {
            asked.set(asked.get() + 1);
            true
        };
        // the first request is dropped: the old KRATOS is still closing
        assert!(wait_until_taken(run, || asked.get() == 2, Duration::ZERO));
        assert_eq!(asked.get(), 2);
        assert!(!wait_until_taken(run, || false, Duration::ZERO), "nobody took it");
        assert!(!wait_until_taken(|| false, || true, Duration::ZERO), "the task did not run");
    }

    #[test]
    fn unknown_action_is_refused() {
        assert!(command("maybe", None).is_err());
    }
}
