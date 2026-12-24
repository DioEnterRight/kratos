//! Windows Job Objects.
//!
//! * A process-wide kill-on-close job ([`adopt`]): when KRATOS exits (or
//!   crashes) Windows ends its members too. For stdio MCP servers that could
//!   not get a job of their own.
//! * [`RunJob`]: one job per supervised command run or MCP server. A timeout or a cancel
//!   ends the whole tree at once (grandchildren included, even ones whose
//!   parent already exited); a normal exit lets detached programs live on.
//! * [`cancel_pipe_io`]: cancels a reader thread's pending pipe read (a
//!   grandchild keeps the pipe open) so the thread returns and can be joined.

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

/// The job handle as an integer (0 = creation failed). It is never closed:
/// the kernel closes it when the process ends, which kills the members.
static JOB: OnceLock<usize> = OnceLock::new();

fn create() -> usize {
    // SAFETY: null security attributes and a null name create an anonymous job object.
    let job: HANDLE = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        tracing::warn!("could not create the MCP job object; servers may outlive KRATOS");
        return 0;
    }
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid "no limits" value.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job` is a valid job handle; the pointer and size describe `info`, which outlives the call.
    let ok = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        tracing::warn!("could not set kill-on-close on the MCP job object");
    }
    job as usize
}

/// Put `child` into the job.
pub fn adopt(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    let job = *JOB.get_or_init(create);
    if job == 0 {
        return;
    }
    // SAFETY: `job` is the live job handle created above and the child's
    // process handle stays valid while `child` is borrowed.
    let ok = unsafe { AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE) };
    if ok == 0 {
        tracing::warn!("could not add MCP server pid {} to the job object", child.id());
    }
}

/// Set (or clear) kill-on-close on a job.
fn set_kill_on_close(job: HANDLE, on: bool) -> bool {
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a valid "no limits" value.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    if on {
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    }
    // SAFETY: `job` is a valid job handle; the pointer and size describe `info`, which outlives the call.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
    }
}

/// The job of one supervised run. Dropping it without [`RunJob::release`]
/// kills every process still in it (kill-on-close), so an early return or a
/// panic can never leave the tree running.
pub struct RunJob {
    handle: HANDLE,
}

// SAFETY: a job handle is a kernel handle usable from any thread.
unsafe impl Send for RunJob {}

impl RunJob {
    /// A fresh kill-on-close job, or `None` when Windows refuses one.
    pub fn new() -> Option<Self> {
        // SAFETY: null security attributes and a null name create an anonymous job object.
        let handle: HANDLE = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            tracing::warn!("could not create a job object for a supervised run");
            return None;
        }
        let job = Self { handle };
        if !set_kill_on_close(job.handle, true) {
            tracing::warn!("could not set kill-on-close on a run job");
            return None;
        }
        Some(job)
    }

    /// Put `child` (and so everything it starts from now on) into the job.
    pub fn adopt(&self, child: &std::process::Child) -> bool {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: `handle` is our live job handle; the child's process handle stays valid while `child` is borrowed.
        let ok = unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle() as HANDLE) } != 0;
        if !ok {
            tracing::warn!("could not add pid {} to its run job", child.id());
        }
        ok
    }

    /// End every process in the job now (timeout or cancel).
    pub fn terminate(&self) {
        // SAFETY: `handle` is our live job handle.
        if unsafe { TerminateJobObject(self.handle, 1) } == 0 {
            tracing::warn!("could not terminate a run job");
        }
    }

    /// How many processes are in the job right now.
    #[cfg(test)]
    pub(crate) fn active(&self) -> u32 {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        // SAFETY: an all-zero JOBOBJECT_BASIC_ACCOUNTING_INFORMATION is a valid value.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `handle` is our live job handle; the pointer and size describe `info`; the returned length is not wanted.
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle,
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        assert!(ok != 0, "{}", std::io::Error::last_os_error());
        info.ActiveProcesses
    }

    /// Normal exit: let programs the command started on purpose (`start
    /// notepad`) outlive the run, then close the job.
    pub fn release(self) {
        set_kill_on_close(self.handle, false);
    }
}

impl Drop for RunJob {
    fn drop(&mut self) {
        // SAFETY: `handle` is ours and closed exactly once; with kill-on-close
        // still set this ends whatever is left in the job.
        unsafe { CloseHandle(self.handle) };
    }
}

/// Cancel every pending read on a pipe (std reads child pipes with
/// overlapped I/O, so the reader thread waits alertably and wakes with an
/// error). `pipe` is a duplicate of the reader's handle: it shares the file
/// object, and owning it here means the handle value can never be stale.
pub fn cancel_pipe_io(pipe: &std::os::windows::io::OwnedHandle) -> bool {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: `pipe` is a live handle owned by the caller; a null OVERLAPPED cancels all its I/O.
    unsafe { windows_sys::Win32::System::IO::CancelIoEx(pipe.as_raw_handle() as HANDLE, std::ptr::null()) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn alive(pid: u32) -> bool {
        let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }

    #[test]
    fn terminating_a_run_job_ends_the_whole_tree() {
        let job = RunJob::new().expect("job");
        // cmd starts a grandchild ping that would run for a minute
        let mut child = Command::new("cmd")
            .args(["/D", "/C", "ping -n 60 127.0.0.1 >NUL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        assert!(job.adopt(&child));
        let start = Instant::now();
        while job.active() < 2 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(job.active() >= 2, "the grandchild is in the job too");
        let pid = child.id();
        job.terminate();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(child.try_wait().unwrap().is_some(), "the child ended");
        assert!(!alive(pid));
        while job.active() > 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(job.active(), 0, "the grandchild ended with it");
    }

    #[test]
    fn dropping_a_run_job_kills_what_is_left() {
        let job = RunJob::new().expect("job");
        let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        assert!(job.adopt(&child));
        drop(job);
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(child.try_wait().unwrap().is_some(), "kill-on-close ended the orphan");
    }

    #[test]
    fn a_released_run_job_lets_detached_programs_live() {
        let job = RunJob::new().expect("job");
        let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        assert!(job.adopt(&child));
        job.release();
        std::thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none(), "release keeps the program running");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn a_blocked_pipe_read_can_be_cancelled_and_joined() {
        // a pipe whose writer stays open: the reader blocks until cancelled
        let mut holder = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut pipe = holder.stdout.take().unwrap();
        let cancel = {
            use std::os::windows::io::AsHandle;
            pipe.as_handle().try_clone_to_owned().unwrap()
        };
        let reader = std::thread::spawn(move || {
            use std::io::Read;
            let mut sink = Vec::new();
            let _ = pipe.read_to_end(&mut sink);
        });
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        while !reader.is_finished() && start.elapsed() < Duration::from_secs(3) {
            cancel_pipe_io(&cancel);
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(reader.is_finished(), "the reader returned after the cancel");
        reader.join().unwrap();
        let _ = holder.kill();
        let _ = holder.wait();
    }
}
