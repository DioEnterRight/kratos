//! Rights of what KRATOS starts and touches while it runs with full access.
//!
//! With full access the HUD runs as administrator so Windows lets it click
//! into elevated windows. Nothing else needs those rights, and most of what
//! tells KRATOS what to start (kratos.toml, routines, `PATH`, file
//! associations) can be edited by any program of the same user. So the
//! elevated HUD gives its own rights to nobody:
//!
//! * [`command`] starts programs with the rights the user normally has: the
//!   program goes through `kratos.exe --normal-rights program args…`
//!   ([`run_if_asked`]), which starts it with the token of the desktop shell,
//!   or with its own token stripped of administrator rights when there is no
//!   ordinary shell. Standard streams and the exit code pass through, so
//!   callers keep using [`std::process::Command`].
//! * [`run_as_desktop`] starts one of our own helpers the same way, for
//!   windows the user asked to open.
//! * [`as_normal`] runs file work on this thread with normal rights.
//! * [`ignore_links_of_others`] keeps other programs from redirecting what
//!   KRATOS writes itself.
//!
//! Until [`lower_children`] is called, and always outside Windows, these are
//! plain `Command::new`, a plain call and an error.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// First argument of a `kratos.exe` that only lowers its rights and starts a program.
pub const NORMAL_RIGHTS_FLAG: &str = "--normal-rights";
/// Exit code of [`run_if_asked`] when the program could not be started.
#[cfg_attr(not(windows), allow(dead_code))]
const NOT_STARTED: i32 = 127;

/// The `kratos.exe` that understands [`NORMAL_RIGHTS_FLAG`]; set = children are lowered.
static LOWER_WITH: OnceLock<PathBuf> = OnceLock::new();

/// From now on programs and file work get normal rights. `exe` is this
/// program; it must sit where only administrators can change it.
pub fn lower_children(exe: PathBuf) {
    let _ = LOWER_WITH.set(exe);
}

/// Whether [`lower_children`] is in force.
pub fn lowering() -> bool {
    LOWER_WITH.get().is_some()
}

/// `Command::new(program)`, with normal rights when KRATOS itself is elevated.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    match LOWER_WITH.get() {
        None => Command::new(program),
        Some(exe) => lowered_command(exe, program.as_ref()),
    }
}

fn lowered_command(exe: &Path, program: &OsStr) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg(NORMAL_RIGHTS_FLAG).arg(locate(program, &std::env::var("PATH").unwrap_or_default(), |p| p.is_file()));
    cmd
}

/// Full path of a bare program name: the Windows folders first, then `PATH`,
/// never the working directory (it may be a repository someone else wrote).
fn locate(program: &OsStr, path_var: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let system = system_dir();
    let search = format!("{};{path_var}", system.display());
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".com"] } else { &[] };
    program.to_str().and_then(|name| crate::stdio::resolve_command(name, &search, exts, exists)).unwrap_or_else(|| PathBuf::from(program))
}

/// `C:\Windows\System32`, asked from Windows (the environment can lie).
pub fn system_dir() -> PathBuf {
    #[cfg(windows)]
    {
        imp::system_dir()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/bin")
    }
}

/// Run `f` on this thread with the user's normal rights. Threads `f` starts
/// do not inherit them. An error means `f` did not run.
pub fn as_normal<R>(f: impl FnOnce() -> R) -> std::io::Result<R> {
    #[cfg(windows)]
    if lowering() {
        let _lowered = imp::Lowered::enter()?;
        return Ok(f());
    }
    Ok(f())
}

/// Like [`as_normal`], also while [`lower_children`] is not in force: what a
/// normal program of this user can do. For tests.
#[doc(hidden)]
#[cfg(windows)]
pub fn as_normal_program<R>(f: impl FnOnce() -> R) -> std::io::Result<R> {
    let _lowered = imp::Lowered::enter()?;
    Ok(f())
}

/// How this process relates to User Account Control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    /// A standard account (or a system without UAC levels): there are no administrator rights to gain.
    Standard,
    /// An administrator's normal, filtered rights.
    Limited,
    /// The administrator half of such an account: a UAC prompt or a "highest rights" task started this.
    Full,
    /// Administrator without a normal half: UAC is off, or the built-in Administrator account.
    Always,
}

impl Elevation {
    pub fn is_elevated(self) -> bool {
        matches!(self, Self::Full | Self::Always)
    }
}

/// See [`Elevation`]. Fixed for the life of a process.
pub fn elevation() -> Elevation {
    #[cfg(windows)]
    {
        static ONCE: OnceLock<Elevation> = OnceLock::new();
        *ONCE.get_or_init(imp::elevation)
    }
    #[cfg(not(windows))]
    {
        Elevation::Standard
    }
}

/// The part of a `kratos.exe --normal-rights program args…` command line that
/// starts at `program`, exactly as it was quoted.
#[cfg_attr(not(windows), allow(dead_code))]
fn command_tail(line: &str) -> Option<&str> {
    let rest = match line.strip_prefix('"') {
        Some(quoted) => &quoted[quoted.find('"')? + 1..],
        None => &line[line.find([' ', '\t'])?..],
    };
    let rest = rest.trim_start().strip_prefix(NORMAL_RIGHTS_FLAG)?;
    let tail = rest.trim_start();
    (rest.len() != tail.len() && !tail.is_empty()).then_some(tail)
}

/// First thing `main` does: when this process was started by [`command`], lower
/// the rights, run the program and return its exit code. `None` = a normal start.
pub fn run_if_asked() -> Option<i32> {
    if std::env::args_os().nth(1)? != NORMAL_RIGHTS_FLAG {
        return None;
    }
    #[cfg(windows)]
    {
        Some(imp::run_lowered())
    }
    #[cfg(not(windows))]
    {
        Some(NOT_STARTED)
    }
}

/// Start `command_line` with the token of the desktop shell (Explorer) and
/// wait for its exit code. Fails when no unelevated shell is running.
#[cfg(windows)]
pub fn run_as_desktop(command_line: &str) -> std::io::Result<u32> {
    imp::run_as_desktop(command_line)
}

/// From now on this process does not follow folder links (junctions) that
/// were made without administrator rights. KRATOS writes logs, settings and
/// memory into folders the user owns; without this another program could turn
/// one of them into a link and have an elevated KRATOS write somewhere else.
/// Cannot be undone, and direct children inherit it; programs started with
/// the shell's token do not. An error means this Windows does not offer it.
#[cfg(windows)]
pub fn ignore_links_of_others() -> std::io::Result<()> {
    imp::ignore_links_of_others()
}

/// The account's security identifier (`S-1-5-21-…`).
#[cfg(windows)]
pub fn user_sid() -> std::io::Result<String> {
    imp::user_sid()
}

#[cfg(windows)]
mod imp {
    use super::{command_tail, Elevation, NOT_STARTED};
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{
        DuplicateHandle, LocalFree, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        CreateRestrictedToken, DuplicateTokenEx, GetSecurityDescriptorDacl, GetTokenInformation, SecurityImpersonation,
        SetTokenInformation, TokenDefaultDacl, TokenElevation, TokenElevationType, TokenElevationTypeFull, TokenElevationTypeLimited,
        TokenImpersonation, TokenIntegrityLevel, TokenOwner, TokenUser, ACL, LUA_TOKEN, PSECURITY_DESCRIPTOR, PSID, SID_AND_ATTRIBUTES,
        TOKEN_ACCESS_MASK, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_ELEVATION,
        TOKEN_ELEVATION_TYPE, TOKEN_IMPERSONATE, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Environment::GetCommandLineW;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
        InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken, ProcessRedirectionTrustPolicy, ResumeThread,
        SetProcessMitigationPolicy, SetThreadToken, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW,
        CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATE_PROCESS, PROCESS_DUP_HANDLE,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetShellWindow, GetWindowThreadProcessId};

    /// Integrity level of programs a user starts normally.
    const MEDIUM_INTEGRITY: &str = "S-1-16-8192";
    const SE_GROUP_INTEGRITY: u32 = 0x20;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Memory Windows allocated with `LocalAlloc`.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the pointer came from an API documented to be freed with LocalFree, once.
            unsafe { LocalFree(self.0) };
        }
    }

    pub fn system_dir() -> PathBuf {
        let mut buf = [0u16; 260];
        // SAFETY: the buffer and its length in characters are passed.
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n > buf.len() {
            return PathBuf::from("C:\\Windows\\System32");
        }
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    }

    pub fn ignore_links_of_others() -> io::Result<()> {
        const ENFORCE_REDIRECTION_TRUST: u32 = 1;
        // SAFETY: PROCESS_MITIGATION_REDIRECTION_TRUST_POLICY is one u32 of flags, passed with its size.
        check(unsafe {
            SetProcessMitigationPolicy(
                ProcessRedirectionTrustPolicy,
                (&ENFORCE_REDIRECTION_TRUST as *const u32).cast(),
                std::mem::size_of::<u32>(),
            )
        })
    }

    fn process_token(process: HANDLE, access: TOKEN_ACCESS_MASK) -> io::Result<OwnedHandle> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is a live process handle (or the pseudo handle); the token handle is owned below.
        check(unsafe { OpenProcessToken(process, access, &mut token) })?;
        // SAFETY: the call above succeeded, so `token` is a handle nobody else owns.
        Ok(unsafe { OwnedHandle::from_raw_handle(token) })
    }

    fn own_token(access: TOKEN_ACCESS_MASK) -> io::Result<OwnedHandle> {
        // SAFETY: the pseudo handle needs no closing.
        process_token(unsafe { GetCurrentProcess() }, access)
    }

    /// One variable-size token record, in memory aligned for its pointers.
    fn token_record(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
        let handle = token.as_raw_handle() as HANDLE;
        let mut len = 0u32;
        // SAFETY: a size query with a null buffer.
        unsafe { GetTokenInformation(handle, class, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: the buffer holds at least `len` bytes.
        check(unsafe { GetTokenInformation(handle, class, buf.as_mut_ptr().cast(), len, &mut len) })?;
        Ok(buf)
    }

    fn is_elevated(token: &OwnedHandle) -> bool {
        token_record(token, TokenElevation).is_ok_and(|b| {
            // SAFETY: a TokenElevation record is one TOKEN_ELEVATION.
            unsafe { (*b.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated != 0 }
        })
    }

    pub fn elevation() -> Elevation {
        let Ok(token) = own_token(TOKEN_QUERY) else { return Elevation::Standard };
        let kind = token_record(&token, TokenElevationType).map(|b| {
            // SAFETY: a TokenElevationType record is one TOKEN_ELEVATION_TYPE.
            unsafe { *b.as_ptr().cast::<TOKEN_ELEVATION_TYPE>() }
        });
        let kind = kind.unwrap_or_default();
        match is_elevated(&token) {
            true if kind == TokenElevationTypeFull => Elevation::Full,
            true => Elevation::Always,
            false if kind == TokenElevationTypeLimited => Elevation::Limited,
            false => Elevation::Standard,
        }
    }

    fn sid_text(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` points into a live token record; the string is freed by `Local`.
        check(unsafe { ConvertSidToStringSidW(sid, &mut text) })?;
        let _free = Local(text.cast());
        // SAFETY: on success `text` is a NUL-terminated string.
        let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        // SAFETY: `len` characters were just read from it.
        Ok(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) }))
    }

    pub fn user_sid() -> io::Result<String> {
        let record = token_record(&own_token(TOKEN_QUERY)?, TokenUser)?;
        // SAFETY: a TokenUser record starts with TOKEN_USER, whose SID points into the same buffer.
        sid_text(unsafe { (*record.as_ptr().cast::<TOKEN_USER>()).User.Sid })
    }

    /// A copy of this process's token without administrator rights: Administrators only for
    /// denying, the five everyday privileges, medium integrity, new objects owned by the user.
    fn normal_token() -> io::Result<OwnedHandle> {
        let own = own_token(TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT)?;
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: LUA_TOKEN needs no SID or privilege lists; the new handle is owned below.
        check(unsafe {
            CreateRestrictedToken(
                own.as_raw_handle() as HANDLE,
                LUA_TOKEN,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                &mut raw,
            )
        })?;
        // SAFETY: the call above succeeded, so `raw` is a handle nobody else owns.
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };

        let mut sid: PSID = std::ptr::null_mut();
        let text = wide(MEDIUM_INTEGRITY);
        // SAFETY: a NUL-terminated SID string; the result is freed by `Local`.
        check(unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) })?;
        let _free_sid = Local(sid);
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid, Attributes: SE_GROUP_INTEGRITY } };
        set(&token, TokenIntegrityLevel, &label)?;

        let user = token_record(&own, TokenUser)?;
        // SAFETY: a TokenUser record starts with TOKEN_USER; `user` outlives every use of the SID.
        let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        set(&token, TokenOwner, &TOKEN_OWNER { Owner: user_sid })?;

        let sddl = wide(&format!("D:(A;;GA;;;{})(A;;GA;;;SY)", sid_text(user_sid)?));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated SDDL string; the descriptor is freed by `Local`.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut())
        })?;
        let _free_descriptor = Local(descriptor);
        let (mut present, mut defaulted, mut dacl) = (0, 0, std::ptr::null_mut::<ACL>());
        // SAFETY: `descriptor` is valid and owns the list `dacl` will point to.
        check(unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) })?;
        set(&token, TokenDefaultDacl, &TOKEN_DEFAULT_DACL { DefaultDacl: dacl })?;
        Ok(token)
    }

    fn set<T>(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS, value: &T) -> io::Result<()> {
        // SAFETY: `T` is the record documented for `class`; every pointer in it is alive during the call.
        check(unsafe {
            SetTokenInformation(token.as_raw_handle() as HANDLE, class, (value as *const T).cast(), std::mem::size_of::<T>() as u32)
        })
    }

    thread_local! {
        /// How many [`Lowered`] guards this thread holds.
        static DEPTH: Cell<u32> = const { Cell::new(0) };
    }

    /// While alive, this thread acts with the user's normal rights.
    pub struct Lowered(std::marker::PhantomData<*const ()>);

    impl Lowered {
        pub fn enter() -> io::Result<Self> {
            static TOKEN: OnceLock<Option<OwnedHandle>> = OnceLock::new();
            if DEPTH.get() == 0 {
                let token = TOKEN.get_or_init(|| {
                    impersonation_token().map_err(|e| tracing::error!("no normal rights available for file work: {e}")).ok()
                });
                let token = token.as_ref().ok_or_else(|| io::Error::other("Windows gave no token with normal rights"))?;
                // SAFETY: null = this thread; the token is an impersonation token kept for the life of the process.
                check(unsafe { SetThreadToken(std::ptr::null(), token.as_raw_handle() as HANDLE) })?;
            }
            DEPTH.set(DEPTH.get() + 1);
            Ok(Self(std::marker::PhantomData))
        }
    }

    impl Drop for Lowered {
        fn drop(&mut self) {
            DEPTH.set(DEPTH.get() - 1);
            // SAFETY: null thread and null token end the impersonation of this thread.
            if DEPTH.get() == 0 && unsafe { SetThreadToken(std::ptr::null(), std::ptr::null_mut()) } == 0 {
                tracing::error!("this thread keeps normal rights: {}", io::Error::last_os_error());
            }
        }
    }

    fn impersonation_token() -> io::Result<OwnedHandle> {
        let primary = normal_token()?;
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: duplicates a token we own; the new handle is owned below.
        check(unsafe {
            DuplicateTokenEx(
                primary.as_raw_handle() as HANDLE,
                TOKEN_QUERY | TOKEN_IMPERSONATE,
                std::ptr::null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut raw,
            )
        })?;
        // SAFETY: the call above succeeded, so `raw` is a handle nobody else owns.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    /// A process that was just created.
    struct Started {
        process: OwnedHandle,
        thread: OwnedHandle,
        pid: u32,
    }

    impl Started {
        /// # Safety
        /// `info` must come from a successful process creation and be used only here.
        unsafe fn own(info: PROCESS_INFORMATION) -> Self {
            // SAFETY: per the contract both handles are live and unowned.
            unsafe {
                Self {
                    process: OwnedHandle::from_raw_handle(info.hProcess),
                    thread: OwnedHandle::from_raw_handle(info.hThread),
                    pid: info.dwProcessId,
                }
            }
        }

        /// Let the suspended process run; it is ended when that fails.
        fn resume(&self) -> io::Result<()> {
            // SAFETY: the main thread of our own new process.
            if unsafe { ResumeThread(self.thread.as_raw_handle() as HANDLE) } != u32::MAX {
                return Ok(());
            }
            let e = io::Error::last_os_error();
            // SAFETY: as above; it never ran.
            unsafe { TerminateProcess(self.process.as_raw_handle() as HANDLE, 1) };
            Err(e)
        }

        fn wait(&self) -> io::Result<u32> {
            let mut code = 0u32;
            let process = self.process.as_raw_handle() as HANDLE;
            // SAFETY: `process` is owned by `self`.
            unsafe { WaitForSingleObject(process, INFINITE) };
            // SAFETY: as above.
            check(unsafe { GetExitCodeProcess(process, &mut code) })?;
            Ok(code)
        }
    }

    /// `kratos.exe --normal-rights program args…`: run the program and return its exit code.
    pub fn run_lowered() -> i32 {
        // SAFETY: returns this process's own command line, valid for its whole life.
        let line = unsafe {
            let p = GetCommandLineW();
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        };
        let Some(tail) = command_tail(&line) else {
            eprintln!("kratos: {} needs a program to start", super::NORMAL_RIGHTS_FLAG);
            return NOT_STARTED;
        };
        match start_lowered(tail).and_then(|(child, job)| {
            let code = child.wait()?;
            // programs it left running on purpose may outlive it
            if let Some(job) = job {
                job.release();
            }
            Ok(code)
        }) {
            Ok(code) => code as i32,
            Err(e) => {
                eprintln!("kratos: could not start {tail}: {e}");
                NOT_STARTED
            }
        }
    }

    /// Start `command_line` with this process's standard handles and normal rights. The returned
    /// job ends the program (and everything it started) when this process is ended.
    fn start_lowered(command_line: &str) -> io::Result<(Started, Option<crate::job::RunJob>)> {
        let child = match start_as_desktop(command_line, true) {
            Ok(child) => child,
            Err(e) => {
                tracing::debug!("not starting through the desktop shell: {e}");
                start_with_own_token(command_line)?
            }
        };
        let process = child.process.as_raw_handle() as HANDLE;
        let job = crate::job::RunJob::new().filter(|j| j.adopt_handle(process));
        child.resume()?;
        Ok((child, job))
    }

    fn std_handles() -> [HANDLE; 3] {
        // SAFETY: plain queries of this process's standard handles.
        [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| unsafe { GetStdHandle(which) })
    }

    /// `startup` hands `[stdin, stdout, stderr]` to the new process.
    fn use_handles(startup: &mut STARTUPINFOW, [stdin, stdout, stderr]: [HANDLE; 3]) {
        startup.dwFlags |= STARTF_USESTDHANDLES;
        startup.hStdInput = stdin;
        startup.hStdOutput = stdout;
        startup.hStdError = stderr;
    }

    /// Suspended, with [`normal_token`] and our standard handles (which were inherited, so they are inheritable).
    fn start_with_own_token(command_line: &str) -> io::Result<Started> {
        let token = normal_token()?;
        let mut line = wide(command_line);
        // SAFETY: a zeroed STARTUPINFOW means "all defaults"; the size is set below.
        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        use_handles(&mut startup, std_handles());
        // SAFETY: PROCESS_INFORMATION is plain data filled in by the call.
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `line` is a mutable NUL-terminated buffer; every other pointer outlives the call. The
        // token is a restricted version of our own, which needs no privilege to assign.
        check(unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle() as HANDLE,
                std::ptr::null(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_NO_WINDOW | CREATE_SUSPENDED,
                std::ptr::null(),
                std::ptr::null(),
                &startup,
                &mut info,
            )
        })?;
        // SAFETY: the process was created just now and `info` is not used again.
        Ok(unsafe { Started::own(info) })
    }

    /// The process behind the desktop and the taskbar, when it runs with normal rights.
    fn desktop_shell() -> io::Result<OwnedHandle> {
        let mut pid = 0u32;
        // SAFETY: a null window is answered with thread id 0.
        if unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) } == 0 || pid == 0 {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no desktop shell is running"));
        }
        let access = PROCESS_CREATE_PROCESS | PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION;
        // SAFETY: opens the shell by id; the handle is owned below.
        let raw = unsafe { OpenProcess(access, 0, pid) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh, unowned process handle.
        let shell = unsafe { OwnedHandle::from_raw_handle(raw) };
        if is_elevated(&process_token(raw, TOKEN_QUERY)?) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the desktop shell itself runs as administrator"));
        }
        Ok(shell)
    }

    /// Our standard handles, duplicated into the shell for the moment of a process creation:
    /// a process created on its behalf inherits handles from it, not from us.
    struct Lent {
        shell: HANDLE,
        handles: [HANDLE; 3],
    }

    impl Lent {
        fn to(shell: HANDLE) -> io::Result<Self> {
            let mut lent = Self { shell, handles: [std::ptr::null_mut(); 3] };
            for (slot, own) in lent.handles.iter_mut().zip(std_handles()) {
                if own.is_null() || own == INVALID_HANDLE_VALUE {
                    continue;
                }
                // SAFETY: both processes are live; the copy is closed when `lent` drops.
                check(unsafe { DuplicateHandle(GetCurrentProcess(), own, shell, slot, 0, 1, DUPLICATE_SAME_ACCESS) })?;
            }
            Ok(lent)
        }

        fn list(&self) -> Vec<HANDLE> {
            self.handles.iter().copied().filter(|h| !h.is_null()).collect()
        }
    }

    impl Drop for Lent {
        fn drop(&mut self) {
            for handle in self.list() {
                // SAFETY: closes a handle this value created in the shell; nothing is duplicated to us.
                unsafe { DuplicateHandle(self.shell, handle, std::ptr::null_mut(), std::ptr::null_mut(), 0, 0, DUPLICATE_CLOSE_SOURCE) };
            }
        }
    }

    /// A list of process-creation attributes. The values it points to must outlive it.
    struct Attributes {
        buf: Vec<u64>,
    }

    impl Attributes {
        fn new(count: u32) -> io::Result<Self> {
            let mut size = 0usize;
            // SAFETY: a size query with a null list.
            unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size) };
            let mut buf = vec![0u64; size.div_ceil(8).max(1)];
            // SAFETY: the buffer has the size the query asked for.
            check(unsafe { InitializeProcThreadAttributeList(buf.as_mut_ptr().cast(), count, 0, &mut size) })?;
            Ok(Self { buf })
        }

        fn set(&mut self, attribute: u32, values: &[HANDLE]) -> io::Result<()> {
            // SAFETY: the list is initialised with room for the attribute; `values` outlives it (see the type).
            check(unsafe {
                UpdateProcThreadAttribute(
                    self.list(),
                    0,
                    attribute as usize,
                    values.as_ptr().cast(),
                    std::mem::size_of_val(values),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            })
        }

        fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            self.buf.as_mut_ptr().cast()
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) {
            // SAFETY: the list was initialised in `new`.
            unsafe { DeleteProcThreadAttributeList(self.list()) };
        }
    }

    /// Suspended, as if the desktop shell had started it: its token, no inherited restrictions.
    /// `streams` = with our standard handles. Environment and folder are ours.
    fn start_as_desktop(command_line: &str, streams: bool) -> io::Result<Started> {
        let shell = desktop_shell()?;
        let parent = [shell.as_raw_handle() as HANDLE];
        let lent = if streams { Some(Lent::to(parent[0])?) } else { None };
        let list = lent.as_ref().map(Lent::list).unwrap_or_default();
        let mut attributes = Attributes::new(2)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, &parent)?;
        if !list.is_empty() {
            attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &list)?;
        }
        // SAFETY: a zeroed STARTUPINFOEXW means "all defaults"; size and list are set below.
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.list();
        if let Some(lent) = &lent {
            use_handles(&mut startup.StartupInfo, lent.handles);
        }
        let mut line = wide(command_line);
        let folder = std::env::current_dir().map(|d| wide(&d.display().to_string())).ok();
        // SAFETY: PROCESS_INFORMATION is plain data filled in by the call.
        let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `line` is a mutable NUL-terminated buffer; `startup`, its list, the shell handle and
        // the lent handles outlive the call.
        check(unsafe {
            CreateProcessW(
                std::ptr::null(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                i32::from(!list.is_empty()),
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                std::ptr::null(),
                folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
                (&startup as *const STARTUPINFOEXW).cast(),
                &mut info,
            )
        })?;
        // SAFETY: the process was created just now and `info` is not used again.
        Ok(unsafe { Started::own(info) })
    }

    pub fn run_as_desktop(command_line: &str) -> io::Result<u32> {
        let child = start_as_desktop(command_line, false)?;
        // SAFETY: lets the window the user asked for come to the front.
        unsafe { AllowSetForegroundWindow(child.pid) };
        child.resume()?;
        child.wait()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::Security::{CheckTokenMembership, GetSidSubAuthority, GetSidSubAuthorityCount};
        use windows_sys::Win32::System::Threading::OpenThreadToken;

        /// Last part of [`MEDIUM_INTEGRITY`].
        const MEDIUM: u32 = 8192;

        fn integrity(token: &OwnedHandle) -> u32 {
            let record = token_record(token, TokenIntegrityLevel).unwrap();
            // SAFETY: a TokenIntegrityLevel record starts with TOKEN_MANDATORY_LABEL; the level is the last sub-authority.
            unsafe {
                let sid = (*record.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
                *GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1)
            }
        }

        /// Whether the calling thread counts as an administrator.
        fn acts_as_admin() -> bool {
            let mut sid: PSID = std::ptr::null_mut();
            let text = wide("S-1-5-32-544");
            let mut member = 0;
            // SAFETY: the SID is valid until `_free` drops; a null token means this thread.
            unsafe {
                assert_ne!(ConvertStringSidToSidW(text.as_ptr(), &mut sid), 0);
                let _free = Local(sid);
                assert_ne!(CheckTokenMembership(std::ptr::null_mut(), sid, &mut member), 0);
            }
            member != 0
        }

        #[test]
        fn the_lowered_token_has_no_administrator_rights() {
            let token = normal_token().unwrap();
            assert!(!is_elevated(&token));
            assert_eq!(integrity(&token), MEDIUM);
        }

        #[test]
        fn a_thread_gets_its_own_rights_back_after_nested_work() {
            let before = acts_as_admin();
            {
                let _outer = Lowered::enter().unwrap();
                assert!(!acts_as_admin());
                drop(Lowered::enter().unwrap());
                assert!(!acts_as_admin(), "the inner guard must not give the rights back early");
            }
            assert_eq!(acts_as_admin(), before);
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: only asks whether this thread still impersonates; nothing is opened when it does not.
            let impersonating =
                unsafe { OpenThreadToken(windows_sys::Win32::System::Threading::GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
            assert_eq!(impersonating, 0);
        }

        fn has_normal_rights(child: &Started) {
            let token = process_token(child.process.as_raw_handle() as HANDLE, TOKEN_QUERY).unwrap();
            assert!(!is_elevated(&token));
            assert_eq!(integrity(&token), MEDIUM);
        }

        #[test]
        fn a_lowered_program_passes_its_exit_code_on() {
            let (child, job) = start_lowered("cmd.exe /D /C exit 7").unwrap();
            has_normal_rights(&child);
            assert!(job.is_some());
            assert_eq!(child.wait().unwrap(), 7);
            assert!(start_lowered("kratos-no-such-program.exe").is_err());
        }

        #[test]
        fn without_a_shell_our_own_token_is_stripped() {
            let child = start_with_own_token("cmd.exe /D /C exit 8").unwrap();
            has_normal_rights(&child);
            child.resume().unwrap();
            assert_eq!(child.wait().unwrap(), 8);
        }

        #[test]
        fn the_desktop_shell_lends_its_rights() {
            match desktop_shell() {
                Ok(_) => assert_eq!(run_as_desktop("cmd.exe /D /C exit 9").unwrap(), 9),
                // build machines run everything as administrator, or have no desktop
                Err(e) => assert!(matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied), "{e}"),
            }
        }

        /// Set for the copy of this test program that [`links_of_others_are_not_followed`] starts.
        const PROBE: &str = "KRATOS_LINK_PROBE";

        #[test]
        fn links_of_others_are_not_followed() {
            if let Some(link) = std::env::var_os(PROBE) {
                let file = PathBuf::from(link).join("note.txt");
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "through the link");
                if ignore_links_of_others().is_err() {
                    return; // an older Windows
                }
                assert!(std::fs::read_to_string(&file).is_err(), "the link was still followed");
                if desktop_shell().is_ok() {
                    // tools the user installed behind such links keep working
                    let line = format!("cmd.exe /D /C type \"{}\"", file.display());
                    assert_eq!(run_as_desktop(&line).unwrap(), 0, "a program with the shell's token follows the link");
                }
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let (target, link) = (dir.path().join("target"), dir.path().join("link"));
            std::fs::create_dir(&target).unwrap();
            std::fs::write(target.join("note.txt"), "through the link").unwrap();
            // made with normal rights, also when the tests run as administrator
            let (made, _job) = start_lowered(&format!("cmd.exe /D /C mklink /J \"{}\" \"{}\"", link.display(), target.display())).unwrap();
            assert_eq!(made.wait().unwrap(), 0);
            // the setting is for the life of a process, so a second one tries it
            let probe = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "rights::imp::tests::links_of_others_are_not_followed", "--nocapture"])
                .env(PROBE, &link)
                .output()
                .unwrap();
            assert!(probe.status.success(), "{}{}", String::from_utf8_lossy(&probe.stdout), String::from_utf8_lossy(&probe.stderr));
        }

        #[test]
        fn windows_names_the_account_and_its_folder() {
            assert!(user_sid().unwrap().starts_with("S-1-5-"));
            assert!(system_dir().join("cmd.exe").is_file());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_tail_keeps_the_original_quoting() {
        let line = r#""C:\Program Files\KRATOS Full Access\kratos.exe" --normal-rights "C:\My Tools\npx.cmd" -y "a b""#;
        assert_eq!(command_tail(line), Some(r#""C:\My Tools\npx.cmd" -y "a b""#));
        assert_eq!(command_tail("kratos.exe --normal-rights cmd /C exit 3"), Some("cmd /C exit 3"));
        let approved = r#"C:\Windows\System32\cmd.exe /D /S /C "rd "Old Project"""#;
        assert_eq!(command_tail(&format!("kratos.exe --normal-rights {approved}")), Some(approved), "a command runs exactly as approved");
        assert_eq!(command_tail("kratos.exe --normal-rights "), None);
        assert_eq!(command_tail("kratos.exe --normal-rightsx cmd"), None);
        assert_eq!(command_tail("kratos.exe run --normal-rights cmd"), None);
        assert_eq!(command_tail("kratos.exe"), None);
    }

    #[test]
    fn a_lowered_command_goes_through_kratos() {
        let cmd = lowered_command(Path::new("/safe/kratos.exe"), OsStr::new("/tools/server"));
        assert_eq!(cmd.get_program(), "/safe/kratos.exe");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), [NORMAL_RIGHTS_FLAG, "/tools/server"]);
        assert_eq!(command("git").get_program(), "git", "nothing changes until lower_children is called");
    }

    #[cfg(windows)]
    #[test]
    fn bare_names_are_looked_up_in_windows_first_and_never_in_the_working_directory() {
        let system = system_dir().join("tool.exe");
        let found = |files: Vec<PathBuf>| locate(OsStr::new("tool"), r"C:\Users\me\bin", move |p| files.iter().any(|f| f == p));
        assert_eq!(found(vec![system.clone(), r"C:\Users\me\bin\tool.exe".into()]), system);
        assert_eq!(found(vec![r"C:\Users\me\bin\tool.exe".into()]), PathBuf::from(r"C:\Users\me\bin\tool.exe"));
        assert_eq!(found(vec!["tool.exe".into()]), PathBuf::from("tool"), "a file in the working directory does not count");
    }

    #[test]
    fn work_runs_as_it_is_until_children_are_lowered() {
        assert!(!lowering());
        assert_eq!(as_normal(|| 5).unwrap(), 5);
    }
}
