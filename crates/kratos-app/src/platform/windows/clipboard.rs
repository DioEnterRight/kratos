//! Clipboard text through the Win32 clipboard API.
//!
//! The clipboard is opened with a hidden message-only window as owner:
//! `OpenClipboard(NULL)` followed by `EmptyClipboard` leaves the clipboard
//! without an owner, which makes `SetClipboardData` fail on some systems.
//! Other applications hold the clipboard for short moments, so opening it is
//! retried briefly.

use super::wide;
use kratos_core::{KratosError, Result};
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

/// `CF_UNICODETEXT`: UTF-16LE text, NUL terminated.
const CF_UNICODETEXT: u32 = 13;

/// An open clipboard plus its message-only owner window; both are released
/// on drop (on the same thread, as Win32 requires).
struct Session {
    owner: HWND,
}

impl Session {
    fn open() -> Result<Self> {
        let class = wide("STATIC");
        // SAFETY: creates a message-only window of a system class; destroyed in Drop.
        let owner = unsafe {
            CreateWindowExW(0, class.as_ptr(), ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, ptr::null_mut(), ptr::null_mut(), ptr::null())
        };
        for _ in 0..12 {
            // SAFETY: `owner` is our window (or null, the task's clipboard).
            if unsafe { OpenClipboard(owner) } != 0 {
                return Ok(Self { owner });
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if !owner.is_null() {
            // SAFETY: destroys the window created above on this thread.
            unsafe { DestroyWindow(owner) };
        }
        Err(KratosError::Backend("the clipboard is busy (another application is holding it)".into()))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: closes the clipboard opened in `open` and destroys the owner
        // window on the thread that created both.
        unsafe {
            CloseClipboard();
            if !self.owner.is_null() {
                DestroyWindow(self.owner);
            }
        }
    }
}

/// Read the clipboard as plain text. A clipboard without text reads as "".
pub fn get_text() -> Result<String> {
    let _session = Session::open()?;
    // SAFETY: the clipboard is open on this thread for the whole block; the
    // global memory is locked while read and the read never passes its size.
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(String::new());
        }
        if marked_private() {
            return Err(KratosError::Denied(
                "the clipboard holds content its source marked private (e.g. a password manager); KRATOS will not read it".into(),
            ));
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return Ok(String::new());
        }
        let data = GlobalLock(handle) as *const u16;
        if data.is_null() {
            return Err(KratosError::Backend("cannot lock the clipboard data".into()));
        }
        let max_units = GlobalSize(handle) / 2;
        let units = std::slice::from_raw_parts(data, max_units);
        let len = units.iter().position(|&u| u == 0).unwrap_or(max_units);
        let text = String::from_utf16_lossy(&units[..len]);
        GlobalUnlock(handle);
        Ok(text)
    }
}

/// Formats password managers and other apps set to keep clipboard content out
/// of monitors and history.
const PRIVATE_FORMATS: [&str; 2] = ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"];

/// True when the current clipboard content is flagged private: one of
/// [`PRIVATE_FORMATS`] is present, or `CanIncludeInClipboardHistory` is 0.
/// Call it while the clipboard is open.
fn marked_private() -> bool {
    // SAFETY (every block below): Win32 clipboard queries on the clipboard
    // this thread holds open; the wide strings outlive each call.
    for name in PRIVATE_FORMATS {
        let format = unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) };
        if format != 0 && unsafe { IsClipboardFormatAvailable(format) } != 0 {
            return true;
        }
    }
    let history = unsafe { RegisterClipboardFormatW(wide("CanIncludeInClipboardHistory").as_ptr()) };
    if history == 0 || unsafe { IsClipboardFormatAvailable(history) } == 0 {
        return false;
    }
    let handle = unsafe { GetClipboardData(history) };
    if handle.is_null() {
        return false;
    }
    let data = unsafe { GlobalLock(handle) } as *const u32;
    if data.is_null() {
        return false;
    }
    // SAFETY: the clipboard is open and `data` points at a locked block of
    // at least `GlobalSize` bytes; a DWORD is read only when it fits.
    let size = unsafe { GlobalSize(handle) };
    let allowed = size < 4 || unsafe { data.read_unaligned() } != 0;
    unsafe { GlobalUnlock(handle) };
    !allowed
}

/// Replace the clipboard contents with `text`.
pub fn set_text(text: &str) -> Result<String> {
    super::sense::writing_clipboard(text);
    let units = wide(text);
    let bytes = units.len() * std::mem::size_of::<u16>();
    let _session = Session::open()?;
    // SAFETY: the clipboard is open on this thread. The global block is
    // allocated with room for every unit, filled while locked, and either
    // owned by the clipboard after SetClipboardData or freed here.
    unsafe {
        if EmptyClipboard() == 0 {
            return Err(KratosError::Backend("EmptyClipboard failed".into()));
        }
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            return Err(KratosError::Backend("GlobalAlloc failed for the clipboard text".into()));
        }
        let dest = GlobalLock(handle) as *mut u8;
        if dest.is_null() {
            GlobalFree(handle);
            return Err(KratosError::Backend("GlobalLock failed for the clipboard text".into()));
        }
        ptr::copy_nonoverlapping(units.as_ptr() as *const u8, dest, bytes);
        GlobalUnlock(handle);
        if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
            GlobalFree(handle);
            return Err(KratosError::Backend("SetClipboardData failed".into()));
        }
    }
    Ok(format!("clipboard updated ({} characters)", text.chars().count()))
}
