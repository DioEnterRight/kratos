//! Clipboard text through the Win32 clipboard API (`OpenClipboard` and
//! friends). Other applications hold the clipboard for short moments, so
//! opening it is retried a few times before giving up.

use kratos_core::{KratosError, Result};
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

/// `CF_UNICODETEXT`: text in UTF-16LE, NUL terminated.
const CF_UNICODETEXT: u32 = 13;

fn open_with_retry() -> Result<()> {
    for _ in 0..12 {
        // SAFETY: a null HWND means "the clipboard of the current task".
        if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Err(KratosError::Backend("the clipboard is busy (another application is holding it)".into()))
}

/// Read the clipboard as plain text. An empty clipboard returns an empty string.
pub fn get_text() -> Result<String> {
    open_with_retry()?;
    let result = (|| -> Result<String> {
        // SAFETY: the clipboard is open on this thread, so GetClipboardData is valid.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return Ok(String::new());
        }
        // SAFETY: `handle` is a global memory handle owned by the clipboard.
        let ptr = unsafe { GlobalLock(handle) } as *const u16;
        if ptr.is_null() {
            return Err(KratosError::Backend("cannot lock the clipboard data".into()));
        }
        let mut len = 0usize;
        // SAFETY: the clipboard text is NUL terminated; scan until the terminator.
        unsafe {
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            GlobalUnlock(handle);
            Ok(text)
        }
    })();
    // SAFETY: closes this thread's clipboard handle.
    unsafe { CloseClipboard() };
    result
}

/// Replace the clipboard contents with `text`.
pub fn set_text(text: &str) -> Result<String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * std::mem::size_of::<u16>();
    let text = text.to_string();

    open_with_retry()?;
    let result = (|| -> Result<()> {
        // SAFETY: the clipboard is open on this thread.
        if unsafe { EmptyClipboard() } == 0 {
            return Err(KratosError::Backend("EmptyClipboard failed".into()));
        }
        // SAFETY: allocates movable global memory for the clipboard to own.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
        if handle.is_null() {
            return Err(KratosError::Backend("GlobalAlloc failed for the clipboard text".into()));
        }
        // SAFETY: `handle` was just allocated by GlobalAlloc.
        let dest = unsafe { GlobalLock(handle) } as *mut u8;
        if dest.is_null() {
            // SAFETY: frees the block we allocated above.
            unsafe { GlobalFree(handle) };
            return Err(KratosError::Backend("GlobalLock failed for the clipboard text".into()));
        }
        // SAFETY: `dest` points to `bytes` of writable memory, `wide` holds `bytes` of data.
        unsafe {
            ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dest, bytes);
            GlobalUnlock(handle);
            // On success the clipboard owns the memory; on failure we still own it.
            if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                GlobalFree(handle);
                return Err(KratosError::Backend("SetClipboardData failed".into()));
            }
        }
        Ok(())
    })();
    // SAFETY: closes this thread's clipboard handle.
    unsafe { CloseClipboard() };
    result.map(|_| format!("clipboard updated ({} characters)", text.chars().count()))
}
