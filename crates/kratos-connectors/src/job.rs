//! A process-wide kill-on-close Job Object: every stdio MCP server joins it,
//! so when KRATOS exits (or crashes) Windows ends the servers too.

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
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
