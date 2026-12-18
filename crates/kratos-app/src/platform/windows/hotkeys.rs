//! Global hotkeys that work without a focused window:
//!
//! * `Alt+Space` — wake Kratos (registered with `RegisterHotKey`);
//! * `Esc Esc`  — the double-Esc kill switch, seen by a low-level keyboard
//!   hook (`WH_KEYBOARD_LL`). The key is never swallowed: it is always passed
//!   on to the foreground application.
//!
//! `spawn_listener` starts one dedicated thread that owns the message loop
//! and returns a channel the HUD polls for [`HotkeyEvent`]s.

use kratos_core::{KratosError, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, VK_ESCAPE, VK_SPACE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, WH_KEYBOARD_LL,
    WM_HOTKEY, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// Something the user asked for with a global key combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// `Alt+Space` — open the HUD / start listening.
    Wake,
    /// Two `Esc` presses inside the double-Esc window — hard stop.
    Kill,
}

/// Identifier for the thread's `Alt+Space` registration (`"KR"`).
const HOTKEY_ID: i32 = 0x4B52;

/// Two Esc presses closer together than this are a kill switch; it matches
/// the default `safety.double_esc_ms` in `kratos.toml`.
const DOUBLE_ESC_MS: u64 = 420;

static SINK: OnceLock<Mutex<Sender<HotkeyEvent>>> = OnceLock::new();
static EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn emit(event: HotkeyEvent) {
    if let Some(sink) = SINK.get() {
        if let Ok(tx) = sink.lock() {
            let _ = tx.send(event);
        }
    }
}

/// Low-level keyboard hook: tracks the time of the last Esc press and emits
/// `Kill` when a second one arrives inside the window.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: WH_KEYBOARD_LL guarantees `lparam` points to a KBDLLHOOKSTRUCT.
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let key_down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
        if key_down && kb.vkCode == VK_ESCAPE as u32 {
            let now = now_ms();
            let previous = LAST_ESC_MS.swap(now, Ordering::SeqCst);
            if previous != 0 && now.saturating_sub(previous) <= DOUBLE_ESC_MS {
                LAST_ESC_MS.store(0, Ordering::SeqCst);
                emit(HotkeyEvent::Kill);
            }
        }
    }
    // Never swallow the key: let the foreground application see it.
    // SAFETY: forwarding the callback to the next hook in the chain.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Start the hotkey thread. Only one listener can exist per process.
pub fn spawn_listener() -> Result<Receiver<HotkeyEvent>> {
    let (tx, rx) = channel();
    SINK.set(Mutex::new(tx))
        .map_err(|_| KratosError::Backend("the global hotkey listener is already running".into()))?;
    let (ready_tx, ready_rx) = channel::<std::result::Result<(), String>>();

    std::thread::Builder::new()
        .name("kratos-hotkeys".into())
        .spawn(move || {
            // PeekMessage creates this thread's message queue before registering.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: valid MSG buffer, PM_NOREMOVE leaves the queue untouched.
            unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };

            // SAFETY: thread-level registration posted to this thread's queue.
            let registered = unsafe { RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, MOD_ALT | MOD_NOREPEAT, VK_SPACE as u32) } != 0;
            if !registered {
                // Another app (e.g. PowerToys) may own Alt+Space; the hook still works.
                eprintln!("[kratos] Alt+Space is already taken by another application; double-Esc still works");
            }

            // SAFETY: process-wide low-level keyboard hook serviced by this thread's loop.
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), std::ptr::null_mut(), 0) };
            if hook.is_null() {
                let err = std::io::Error::last_os_error();
                let _ = ready_tx.send(Err(format!("cannot install the low-level keyboard hook: {err}")));
                if registered {
                    // SAFETY: releases the registration made above.
                    unsafe { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID) };
                }
                return;
            }
            let _ = ready_tx.send(Ok(()));

            loop {
                // SAFETY: pumps this thread's message queue; the hook is dispatched by Windows.
                let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
                if got == 0 || got == -1 {
                    break;
                }
                if msg.message == WM_HOTKEY && msg.wParam as i32 == HOTKEY_ID {
                    emit(HotkeyEvent::Wake);
                }
            }

            // SAFETY: tears down this thread's hook and hotkey registration on exit.
            unsafe {
                UnhookWindowsHookEx(hook);
                if registered {
                    UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
                }
            }
        })
        .map_err(|e| KratosError::Backend(format!("cannot spawn the hotkey thread: {e}")))?;

    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => Ok(rx),
        Ok(Err(err)) => Err(KratosError::Backend(err)),
        Err(_) => Err(KratosError::Backend("the hotkey thread did not start in time".into())),
    }
}
