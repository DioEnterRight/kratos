//! Console model of the GUI-subsystem `kratos.exe`.
//!
//! `kratos.exe` is linked with `#![windows_subsystem = "windows"]`: Windows
//! never creates a console for it, so a double-click, the Start menu or the
//! sign-in entry opens the HUD with no console window on any Windows version.
//! Console work happens only for subcommands ([`prepare`]):
//!
//! * started by `kratos.com`, the console launcher (marker in the
//!   environment, see `kratos-console/src/protocol.rs`): attach to the
//!   launcher's console, which is the shell's;
//! * started directly from a shell (`.\kratos.exe doctor`): attach to that
//!   shell's console (shells do not wait for GUI programs; `kratos` resolves to
//!   `kratos.com`, which waits);
//! * started by Explorer with arguments (a shortcut, the Run box) with no
//!   console to attach to: open one, and keep it until Enter is pressed;
//! * anything else (a scheduler, a service, an MCP client): no console; the
//!   standard handles it was given are used as they are.
//!
//! Redirected standard handles — pipes, files, NUL — are never replaced: MCP
//! stdio and captured CI output depend on them. Only missing handles, or
//! console handles that do not work with the attached console, are re-pointed
//! at `CONOUT$`/`CONIN$`. The HUD path never attaches; it drops inherited
//! console handles so a detached HUD can never write into a terminal, and only
//! then releases a waiting `kratos.com`.

use super::wide;
use crate::platform::console_policy::{fix_for, is_shell_parent, should_allocate, should_pause, HandleFix, StdKind};
use crate::platform::launcher_protocol::{LauncherMarker, LAUNCHER_ENV};
use crate::platform::{ConsoleRole, ConsoleSession};
use std::ffi::{c_void, CStr};
use std::io::{self, BufRead, Write};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, FALSE, FILETIME, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, NO_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileType, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AllocConsole, AttachConsole, GetConsoleMode, GetConsoleWindow, GetStdHandle, SetConsoleTitleW, SetStdHandle, ATTACH_PARENT_PROCESS,
    STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, SetEvent, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The three standard handles, in the order `[stdin, stdout, stderr]`.
const STD_HANDLES: [STD_HANDLE; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];

fn std_handle(which: STD_HANDLE) -> HANDLE {
    // SAFETY: reads the process's standard handle table.
    unsafe { GetStdHandle(which) }
}

/// The console mode of `handle`, when it is a console handle that works with
/// the console this process is attached to.
fn console_mode(handle: HANDLE) -> Option<u32> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut mode = 0u32;
    // SAFETY: GetConsoleMode only queries the handle and fails for anything
    // that is not a console handle of the attached console.
    (unsafe { GetConsoleMode(handle, &mut mode) } != 0).then_some(mode)
}

// ------------------------------------------------------------- ntdll -------

type NtQueryInformationProcessFn = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;
type NtQueryObjectFn = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;

/// `PROCESS_BASIC_INFORMATION` (ProcessInformationClass 0).
#[repr(C)]
struct ProcessBasicInformation {
    exit_status: i32,
    peb_base_address: *mut c_void,
    affinity_mask: usize,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

/// `UNICODE_STRING`, the head of `OBJECT_NAME_INFORMATION`.
#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

/// An export of ntdll.dll (always loaded in every process), resolved at run
/// time because the Win32 import libraries do not cover it.
fn ntdll_export(name: &CStr) -> Option<unsafe extern "system" fn() -> isize> {
    let module_name = wide("ntdll.dll");
    // SAFETY: GetModuleHandleW does not add a reference; ntdll is never unloaded.
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module.is_null() {
        return None;
    }
    // SAFETY: `name` is a NUL-terminated ASCII export name.
    unsafe { GetProcAddress(module, name.as_ptr().cast()) }
}

/// The kernel object name behind `handle`, e.g. `\Device\ConDrv` or
/// `\Device\Null`. Only called for character-device handles (never pipes,
/// where the query can block behind a pending synchronous read).
fn object_name(handle: HANDLE) -> Option<String> {
    let export = ntdll_export(c"NtQueryObject")?;
    // SAFETY: NtQueryObject has exactly this signature on every Windows version.
    let query: NtQueryObjectFn = unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQueryObjectFn>(export) };
    let mut buffer = [0u64; 160];
    let capacity = std::mem::size_of_val(&buffer);
    let mut needed = 0u32;
    // SAFETY: ObjectNameInformation (1) fills `buffer` with an UNICODE_STRING
    // followed by its characters; the size passed is the buffer's size.
    let status = unsafe { query(handle, 1, buffer.as_mut_ptr().cast(), capacity as u32, &mut needed) };
    if status < 0 {
        return None;
    }
    // SAFETY: on success the buffer starts with an initialised UNICODE_STRING.
    let name = unsafe { &*buffer.as_ptr().cast::<UnicodeString>() };
    let start = buffer.as_ptr() as usize;
    let chars = usize::from(name.length) / 2;
    let text = name.buffer as usize;
    if name.buffer.is_null() || chars == 0 {
        return Some(String::new());
    }
    // The characters must lie inside our buffer before they are read.
    if text < start || text + chars * 2 > start + capacity || !text.is_multiple_of(2) {
        return None;
    }
    // SAFETY: bounds and alignment checked just above.
    let slice = unsafe { std::slice::from_raw_parts(name.buffer.cast_const(), chars) };
    Some(String::from_utf16_lossy(slice))
}

/// True when `handle` is a console (ConDrv) handle, attached or not.
fn is_console_device(handle: HANDLE) -> bool {
    object_name(handle).is_some_and(|name| name.to_ascii_lowercase().starts_with("\\device\\condrv"))
}

// ------------------------------------------------------- classification ----

/// What a standard handle points at. `probe_console = false` skips the
/// console probes (the HUD path, which drops every character handle anyway).
fn classify(handle: HANDLE, probe_console: bool) -> StdKind {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return StdKind::Missing;
    }
    // SAFETY: GetFileType only queries the handle; the last-error value tells
    // an invalid handle from a valid one of unknown type.
    let (kind, error) = unsafe {
        SetLastError(NO_ERROR);
        let kind = GetFileType(handle);
        (kind, GetLastError())
    };
    match kind {
        FILE_TYPE_DISK => StdKind::Disk,
        FILE_TYPE_PIPE => StdKind::Pipe,
        FILE_TYPE_CHAR if !probe_console => StdKind::UnprobedChar,
        FILE_TYPE_CHAR if console_mode(handle).is_some() => StdKind::Console,
        FILE_TYPE_CHAR if is_console_device(handle) => StdKind::ForeignConsole,
        FILE_TYPE_CHAR => StdKind::CharDevice,
        _ if error == NO_ERROR => StdKind::Other,
        _ => StdKind::Missing,
    }
}

/// Point one standard handle at the console device (`CONOUT$` / `CONIN$`).
fn reopen(which: STD_HANDLE) {
    let device = wide(if which == STD_INPUT_HANDLE { "CONIN$" } else { "CONOUT$" });
    // SAFETY: opens the console device of the console this process is
    // attached to; the handle becomes the standard handle and stays open for
    // the life of the process.
    unsafe {
        let handle = CreateFileW(
            device.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
            SetStdHandle(which, handle);
        }
    }
}

/// Drop the given standard handles: empty the slots, then close each
/// distinct handle once (stdout and stderr often share one).
fn clear(slots: &[STD_HANDLE]) {
    let mut closed: Vec<HANDLE> = Vec::with_capacity(slots.len());
    for &which in slots {
        let handle = std_handle(which);
        // SAFETY: empties this process's standard handle slot.
        unsafe { SetStdHandle(which, std::ptr::null_mut()) };
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE && !closed.contains(&handle) {
            // SAFETY: the handle was inherited for this slot and nothing else uses it.
            unsafe { CloseHandle(handle) };
            closed.push(handle);
        }
    }
}

// -------------------------------------------------------- the launcher -----

/// Read and remove the launcher marker. Runs first thing in `main`, before
/// any thread exists, so changing the environment is sound; removing it keeps
/// programs KRATOS launches from inheriting it.
fn take_marker() -> Option<LauncherMarker> {
    let value = std::env::var_os(LAUNCHER_ENV)?;
    std::env::remove_var(LAUNCHER_ENV);
    LauncherMarker::decode(&value.to_string_lossy())
}

/// Tell a waiting `kratos.com` that this invocation is the HUD.
fn release_launcher(marker: &LauncherMarker) {
    if let Some(raw) = marker.handoff_event {
        let event = raw as HANDLE;
        // SAFETY: the launcher created this inheritable event and passed its
        // value; on a stale value both calls just fail.
        unsafe {
            SetEvent(event);
            CloseHandle(event);
        }
    }
}

/// The process that started this one.
struct Parent {
    pid: u32,
    /// The Windows shell (explorer.exe), and older than this process (so a
    /// recycled process id cannot pose as it).
    is_shell: bool,
}

fn filetime(time: &FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// Creation time of a process handle.
fn created(process: HANDLE) -> Option<u64> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut creation, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: four valid out pointers; the handle allows limited queries.
    (unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) } != 0).then(|| filetime(&creation))
}

fn parent_process() -> Option<Parent> {
    let export = ntdll_export(c"NtQueryInformationProcess")?;
    // SAFETY: NtQueryInformationProcess has exactly this signature.
    let query: NtQueryInformationProcessFn =
        unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQueryInformationProcessFn>(export) };
    let mut info = ProcessBasicInformation {
        exit_status: 0,
        peb_base_address: std::ptr::null_mut(),
        affinity_mask: 0,
        base_priority: 0,
        unique_process_id: 0,
        inherited_from_unique_process_id: 0,
    };
    let mut returned = 0u32;
    // SAFETY: ProcessBasicInformation (0) fills exactly this structure.
    let status = unsafe {
        query(
            GetCurrentProcess(),
            0,
            (&mut info as *mut ProcessBasicInformation).cast(),
            std::mem::size_of::<ProcessBasicInformation>() as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return None;
    }
    let pid = u32::try_from(info.inherited_from_unique_process_id).ok().filter(|pid| *pid != 0)?;
    // SAFETY: opening with limited query rights; a null handle is checked.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if process.is_null() {
        return Some(Parent { pid, is_shell: false });
    }
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: `len` holds the buffer capacity in characters.
    let named = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len) } != 0;
    // SAFETY: the pseudo handle of this process needs no closing.
    let ours = created(unsafe { GetCurrentProcess() });
    let theirs = created(process);
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(process) };
    let image = if named { String::from_utf16_lossy(&path[..len as usize]) } else { String::new() };
    let older = matches!((theirs, ours), (Some(theirs), Some(ours)) if theirs <= ours);
    Some(Parent { pid, is_shell: named && older && is_shell_parent(&image) })
}

// ---------------------------------------------------------------- API ------

/// Set up the console and standard handles for one invocation.
pub fn prepare(role: ConsoleRole) -> ConsoleSession {
    let marker = take_marker();
    // The parent matters for checking a marker and for console tools; a plain
    // double-click skips the lookup.
    let parent = if marker.is_some() || role != ConsoleRole::Gui { parent_process() } else { None };
    // Trust the marker when it names our parent (or the parent is unknown).
    let marker = marker.filter(|m| parent.as_ref().is_none_or(|p| p.pid == m.launcher_pid));
    let via_launcher = marker.is_some();

    if role == ConsoleRole::Gui {
        let kinds = STD_HANDLES.map(|which| classify(std_handle(which), false));
        let drop: Vec<STD_HANDLE> =
            STD_HANDLES.iter().zip(kinds).filter(|(_, kind)| fix_for(role, *kind, false) == HandleFix::Clear).map(|(w, _)| *w).collect();
        clear(&drop);
        // Only now, with no console handle left, may the launcher return to
        // the prompt.
        if let Some(marker) = &marker {
            release_launcher(marker);
        }
        let visible = |kind: StdKind| fix_for(role, kind, false) == HandleFix::Keep && kind.is_readable_output();
        return ConsoleSession { visible_output: visible(kinds[1]) || visible(kinds[2]), allocated: false, via_launcher };
    }

    // The handles this process was started with. AttachConsole/AllocConsole
    // may replace standard handles (AllocConsole always does), so every
    // redirect among these is put back afterwards, whatever the OS did.
    let original = STD_HANDLES.map(std_handle);
    let stdout_before = classify(original[1], false);
    // SAFETY: console attachment affects this process only.
    let attached = unsafe { !GetConsoleWindow().is_null() || AttachConsole(ATTACH_PARENT_PROCESS) != 0 };
    let parent_is_shell = parent.as_ref().is_some_and(|p| p.is_shell);
    // SAFETY: as above; a new console only for an Explorer launch with arguments.
    let allocated = should_allocate(role, via_launcher, attached, parent_is_shell, stdout_before) && unsafe { AllocConsole() } != 0;
    if allocated {
        let title = wide("KRATOS");
        // SAFETY: NUL-terminated title for the console this process owns.
        unsafe { SetConsoleTitleW(title.as_ptr()) };
    }
    let have_console = attached || allocated;
    let mut kinds = [StdKind::Missing; 3];
    for (slot, which) in STD_HANDLES.into_iter().enumerate() {
        // Judge the handle we were given, now that the console is settled.
        let kind = classify(original[slot], true);
        kinds[slot] = match fix_for(role, kind, have_console) {
            HandleFix::Keep => {
                if kind != StdKind::Missing && std_handle(which) != original[slot] {
                    // SAFETY: restores the inherited handle into its own slot.
                    unsafe { SetStdHandle(which, original[slot]) };
                }
                kind
            }
            HandleFix::Reopen => {
                reopen(which);
                classify(std_handle(which), true)
            }
            HandleFix::Clear => {
                clear(&[which]);
                StdKind::Missing
            }
        };
    }
    ConsoleSession { visible_output: kinds[1].is_readable_output() || kinds[2].is_readable_output(), allocated, via_launcher }
}

/// Before exit: keep a console this process opened itself on screen until
/// Enter is pressed, so output started from a shortcut can be read.
pub fn finish(session: &ConsoleSession) {
    if !should_pause(session.allocated, console_mode(std_handle(STD_INPUT_HANDLE)).is_some()) {
        return;
    }
    eprint!("\nPress Enter to close this window…");
    let _ = io::stderr().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
}

/// True when stdout or stderr reaches a console, a pipe or a file.
pub fn has_console() -> bool {
    classify(std_handle(STD_OUTPUT_HANDLE), true).is_readable_output() || classify(std_handle(STD_ERROR_HANDLE), true).is_readable_output()
}
