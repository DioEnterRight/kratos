//! What a crash report needs from Windows: where each frame lies inside its
//! module (release builds carry no names; `scripts/resolve-crash.ps1` turns
//! `kratos.exe+0x1234` back into file and line with the PDB of that build),
//! which build it was, and a handler for the faults that are not Rust panics
//! (access violation, stack overflow in a driver DLL, …).

use crate::platform::logic::{from_wide, wide};
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HANDLE, HMODULE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    MiniDumpNormal, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter, EXCEPTION_EXECUTE_HANDLER, EXCEPTION_POINTERS,
    MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress, LoadLibraryExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId};

/// Frames kept per report (the most RtlCaptureStackBackTrace gives at once).
const FRAMES: usize = 62;

/// `module.dll+0x1234` for a code address.
pub fn locate(address: usize) -> String {
    let mut module: HMODULE = std::ptr::null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: with FROM_ADDRESS the name is any address; the handle is only compared and named.
    let known = unsafe { GetModuleHandleExW(flags, address as *const u16, &mut module) } != 0 && !module.is_null();
    if !known {
        return format!("{address:#x}");
    }
    let mut name = [0u16; 512];
    // SAFETY: the buffer and its length belong together.
    unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
    let path = from_wide(&name);
    let file = path.rsplit(['\\', '/']).next().unwrap_or("?");
    format!("{file}+{:#x}", address - module as usize)
}

/// The return addresses of the calling thread, innermost first.
pub fn stack() -> Vec<usize> {
    let mut frames = [std::ptr::null_mut::<c_void>(); FRAMES];
    // SAFETY: the buffer holds FRAMES pointers; no hash is asked for.
    let n = unsafe { RtlCaptureStackBackTrace(1, FRAMES as u32, frames.as_mut_ptr(), std::ptr::null_mut()) };
    frames[..usize::from(n)].iter().map(|f| *f as usize).collect()
}

/// Identifies the exact kratos.exe a report came from: the link stamp and the
/// image size in its header, the pair symbol servers use too.
pub fn build_id() -> String {
    // SAFETY: the headers of our own loaded image, at the offsets the PE format fixes
    // (e_lfanew at 0x3C; TimeDateStamp and SizeOfImage at 8 and 0x50 behind the signature).
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as *const u8;
        if base.is_null() {
            return "unknown".into();
        }
        let header = base.add(base.add(0x3C).cast::<u32>().read_unaligned() as usize);
        let stamp = header.add(8).cast::<u32>().read_unaligned();
        let size = header.add(0x50).cast::<u32>().read_unaligned();
        format!("{stamp:08X}{size:x}")
    }
}

/// Report faults Rust never sees. Windows calls the handler last, when nothing
/// else dealt with the fault.
pub fn install_fault_handler() {
    // SAFETY: installs a process-wide handler that lives in this program.
    unsafe { SetUnhandledExceptionFilter(Some(on_fault)) };
}

unsafe extern "system" fn on_fault(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows passes valid pointers for the duration of the call.
    let (code, address) = unsafe {
        match info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
            Some(r) => (r.ExceptionCode as u32, r.ExceptionAddress as usize),
            None => (0, 0),
        }
    };
    let frames = stack();
    // SAFETY: plain query.
    let thread = unsafe { GetCurrentThreadId() };
    let pointers = info as usize;
    // the faulting thread may have no stack left: another one writes the report
    let (done_tx, done) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("kratos-crash".into()).spawn(move || {
        crate::crash::on_fault(code, address, &frames, |path| write_dump(path, thread, pointers));
        let _ = done_tx.send(());
    });
    if spawned.is_ok() {
        let _ = done.recv_timeout(Duration::from_secs(10));
    }
    EXCEPTION_EXECUTE_HANDLER
}

type MiniDumpWriteDump = unsafe extern "system" fn(
    HANDLE,
    u32,
    HANDLE,
    MINIDUMP_TYPE,
    *const MINIDUMP_EXCEPTION_INFORMATION,
    *const c_void,
    *const c_void,
) -> BOOL;

/// A small dump (stacks and module list) next to the report. dbghelp.dll comes from the
/// system folder only and is loaded only now.
fn write_dump(path: &Path, thread: u32, pointers: usize) -> bool {
    let Ok(file) = std::fs::File::create(path) else { return false };
    let dll = wide("dbghelp.dll");
    // SAFETY: a system library that is never unloaded; the export has the documented
    // signature above, and the exception pointers stay valid while the filter waits.
    unsafe {
        let module = LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if module.is_null() {
            return false;
        }
        let Some(export) = GetProcAddress(module, c"MiniDumpWriteDump".as_ptr().cast()) else { return false };
        let write = std::mem::transmute::<unsafe extern "system" fn() -> isize, MiniDumpWriteDump>(export);
        let exception =
            MINIDUMP_EXCEPTION_INFORMATION { ThreadId: thread, ExceptionPointers: pointers as *mut EXCEPTION_POINTERS, ClientPointers: 0 };
        let with = if pointers == 0 { std::ptr::null() } else { &exception as *const _ };
        write(GetCurrentProcess(), GetCurrentProcessId(), file.as_raw_handle(), MiniDumpNormal, with, std::ptr::null(), std::ptr::null())
            != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_relative_to_their_module() {
        let here = locate(frames_are_relative_to_their_module as *const () as usize);
        let (file, offset) = here.rsplit_once("+0x").expect("module+offset");
        assert!(file.to_ascii_lowercase().ends_with(".exe"), "{here}");
        assert!(usize::from_str_radix(offset, 16).unwrap() < 1 << 30, "an offset, not an address: {here}");
        assert_eq!(locate(0x10), "0x10", "no module there");
        assert!(stack().len() > 3);
    }

    #[test]
    fn the_build_id_is_stable_and_filled() {
        assert_eq!(build_id(), build_id());
        assert!(build_id().len() > 8, "{}", build_id());
    }

    #[test]
    fn a_dump_can_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash-1.dmp");
        assert!(write_dump(&path, 0, 0));
        assert!(std::fs::read(&path).unwrap().starts_with(b"MDMP"));
    }
}
