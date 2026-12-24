//! Global hotkeys and the hardware safety brakes.
//!
//! One dedicated thread owns a message loop with:
//!
//! * the wake hotkey (default `Alt+Space`, configurable, `RegisterHotKey`) →
//!   [`HotkeyEvent::Wake`]. If another app (e.g. PowerToys Run) owns the
//!   combination, the keyboard hook detects it instead, without swallowing it.
//! * a low-level keyboard hook (`WH_KEYBOARD_LL`): two *physical* Esc presses
//!   inside `double_esc_ms` latch [`SafetyGate::hard_stop`] and report
//!   [`HotkeyEvent::Kill`]; any other non-modifier key pressed while an
//!   autonomous run executes pauses it ([`HotkeyEvent::PhysicalTakeover`]).
//!   Keys are never swallowed — except the push-to-talk key while its combo is
//!   held (see below).
//! * push-to-talk (`[voice].ptt_hotkey`, default `Ctrl+Space`, only while
//!   `voice_mode = "push_to_talk"`): pressing the combo reports
//!   [`HotkeyEvent::PushToTalk`]`(true)`, releasing its key or a modifier
//!   reports `(false)`. `RegisterHotKey` cannot see releases, so this lives in
//!   the keyboard hook; the PTT key's own down/up/auto-repeat messages are
//!   swallowed while held so the focused app never sees them. Keystrokes are
//!   never logged or stored; the double-Esc kill switch is checked first.
//! * a low-level mouse hook (`WH_MOUSE_LL`): physical pointer movement beyond
//!   the deadband (measured from the last synthetic or idle position), a
//!   physical click or a wheel turn during a run pauses it. A non-finite
//!   deadband disables the takeover brake; the double-Esc kill always stays.
//!
//! Injected input (`LLKHF_INJECTED` / `LLMHF_INJECTED`) — Kratos's own
//! `SendInput` and other automation — never trips a brake. The hook
//! procedures only touch atomics and the gate's short mutex; anything slower
//! (releasing held inputs, silencing speech, notifying the runtime) happens in
//! the message loop after the hook returns.

use super::{input, system, tts};
use crate::platform::logic::keys::{self, GlobalHotkey};
use crate::platform::HotkeyEvent;
use kratos_core::{KratosError, Result, SafetyGate, SafetyMode};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
    WM_XBUTTONUP,
};

/// Identifier of the thread's wake-hotkey registration (`"KR"`).
const HOTKEY_ID: i32 = 0x4B52;
const MSG_WAKE: u32 = WM_APP + 0x31;
const MSG_KILL: u32 = WM_APP + 0x32;
const MSG_TAKEOVER: u32 = WM_APP + 0x33;
const MSG_PTT_DOWN: u32 = WM_APP + 0x34;
const MSG_PTT_UP: u32 = WM_APP + 0x35;

struct Listener {
    gate: Arc<SafetyGate>,
    events: Mutex<Sender<HotkeyEvent>>,
    double_esc_ms: u32,
    deadband_sq: f64,
    /// False when the deadband is non-finite: physical input never pauses runs.
    takeover: bool,
    hotkey: GlobalHotkey,
    thread_id: AtomicU32,
    hotkey_registered: AtomicBool,
}

static LISTENER: OnceLock<Listener> = OnceLock::new();

// Esc tracking (hook thread) and the pointer anchor (hook thread + input motor).
static HELD: Mutex<HeldKeys> = Mutex::new(HeldKeys(Vec::new()));
static LAST_ESC_TIME: AtomicU32 = AtomicU32::new(0);
static ESC_PRIMED: AtomicBool = AtomicBool::new(false);
static ESC_DOWN: AtomicBool = AtomicBool::new(false);
static ANCHOR_X: AtomicI32 = AtomicI32::new(0);
static ANCHOR_Y: AtomicI32 = AtomicI32::new(0);
static ANCHOR_VALID: AtomicBool = AtomicBool::new(false);
/// Whether the latest key or mouse-button press/release was injected
/// (`SendInput` from any process). The HUD refuses confirm gestures made with
/// injected input so the model cannot approve its own action.
static LAST_PRESS_INJECTED: AtomicBool = AtomicBool::new(false);
/// Push-to-talk combo: virtual key (0 = off) and `MOD_*` flags; whether it is held.
static PTT_VK: AtomicU32 = AtomicU32::new(0);
static PTT_MODS: AtomicU32 = AtomicU32::new(0);
static PTT_HELD: AtomicBool = AtomicBool::new(false);

/// Arm (`Some`) or disarm (`None`) the hold-to-talk combo. Returns its label.
pub fn set_push_to_talk(hotkey: Option<GlobalHotkey>) -> Option<String> {
    PTT_HELD.store(false, Ordering::Release);
    match hotkey {
        Some(h) => {
            PTT_MODS.store(h.modifiers, Ordering::Release);
            PTT_VK.store(u32::from(h.vk), Ordering::Release);
            Some(h.label())
        }
        None => {
            PTT_VK.store(0, Ordering::Release);
            None
        }
    }
}

/// Physical keys that are down, with the time of their last event. Holding a
/// key repeats it; only the first press says "the user took over".
struct HeldKeys(Vec<(u16, u32)>);

/// A held key repeats at least this often; a longer gap means its release was missed.
const REPEAT_GAP_MS: u32 = 1_200;

impl HeldKeys {
    /// True when this key-down is a new press.
    fn press(&mut self, vk: u16, time: u32) -> bool {
        match self.0.iter_mut().find(|(k, _)| *k == vk) {
            Some((_, last)) => {
                let repeat = time.wrapping_sub(*last) <= REPEAT_GAP_MS;
                *last = time;
                !repeat
            }
            None => {
                self.0.push((vk, time));
                true
            }
        }
    }

    fn release(&mut self, vk: u16) {
        self.0.retain(|(k, _)| *k != vk);
    }
}

fn set_anchor(x: i32, y: i32) {
    ANCHOR_X.store(x, Ordering::Relaxed);
    ANCHOR_Y.store(y, Ordering::Relaxed);
    ANCHOR_VALID.store(true, Ordering::Release);
}

/// The input motor reports where it put the pointer, so the brake measures
/// physical movement from there (exact `SetCursorPos` corrections produce no
/// hook event of their own).
/// True when the most recent key or mouse-button event seen by the hooks was
/// injected rather than physical. False when the hooks are not running.
pub fn last_press_injected() -> bool {
    is_running() && LAST_PRESS_INJECTED.load(Ordering::Acquire)
}

pub fn note_synthetic_pointer(x: i32, y: i32) {
    set_anchor(x, y);
}

/// True while the gate forbids synthetic input: after the hard stop or a
/// physical takeover. In-flight motions and typing check this between steps.
pub fn input_blocked() -> bool {
    LISTENER.get().is_some_and(|l| matches!(l.gate.mode(), SafetyMode::Stopped | SafetyMode::PausedPhysical))
}

/// True once the listener thread is up (reported by `kratos doctor`).
pub fn is_running() -> bool {
    LISTENER.get().is_some_and(|l| l.thread_id.load(Ordering::Acquire) != 0)
}

/// The wake hotkey and whether it is registered (false: hook fallback).
pub fn wake_status() -> Option<(String, bool)> {
    LISTENER.get().map(|l| (l.hotkey.label(), l.hotkey_registered.load(Ordering::Acquire)))
}

fn key_held(vk: u16) -> bool {
    // SAFETY: reads the asynchronous key state; the high bit means "down".
    (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16) & 0x8000 != 0
}

fn post(l: &Listener, message: u32) {
    let thread = l.thread_id.load(Ordering::Acquire);
    if thread != 0 {
        // SAFETY: posts a parameterless message to the listener thread's queue.
        unsafe { PostThreadMessageW(thread, message, 0, 0) };
    }
}

fn emit(l: &Listener, event: HotkeyEvent) {
    if let Ok(tx) = l.events.lock() {
        // The runtime may have dropped the receiver during shutdown.
        let _ = tx.send(event);
    }
}

/// Push-to-talk tracking for one physical key event. Returns true when the
/// event belongs to a held combo and must be swallowed.
fn on_ptt(l: &Listener, kb: &KBDLLHOOKSTRUCT, down: bool, up: bool) -> bool {
    let ptt_vk = PTT_VK.load(Ordering::Acquire);
    if ptt_vk == 0 {
        return false;
    }
    let vk = kb.vkCode;
    let held = PTT_HELD.load(Ordering::Acquire);
    if vk == ptt_vk {
        if down {
            if held {
                return true; // auto-repeat while held
            }
            let combo = GlobalHotkey { modifiers: PTT_MODS.load(Ordering::Acquire), vk: ptt_vk as u16 };
            let mods = combo.modifiers_match(
                key_held(keys::VK_CONTROL),
                kb.flags & LLKHF_ALTDOWN != 0,
                key_held(keys::VK_SHIFT),
                key_held(keys::VK_LWIN) || key_held(keys::VK_RWIN),
            );
            if mods {
                PTT_HELD.store(true, Ordering::Release);
                post(l, MSG_PTT_DOWN);
                return true;
            }
            return false;
        }
        if up && held {
            PTT_HELD.store(false, Ordering::Release);
            post(l, MSG_PTT_UP);
            return true;
        }
        return false;
    }
    // releasing a modifier of the combo ends the utterance (the modifier itself passes)
    if up && held && keys::is_modifier(vk as u16) {
        PTT_HELD.store(false, Ordering::Release);
        post(l, MSG_PTT_UP);
    }
    false
}

/// Returns true when the event must be swallowed (only the held push-to-talk key).
fn on_key(l: &Listener, kb: &KBDLLHOOKSTRUCT, message: u32) -> bool {
    let injected = kb.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0;
    LAST_PRESS_INJECTED.store(injected, Ordering::Release);
    if injected {
        return false;
    }
    let vk = kb.vkCode as u16;
    let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
    let up = message == WM_KEYUP || message == WM_SYSKEYUP;
    let fresh = match HELD.lock() {
        Ok(mut held) if up => {
            held.release(vk);
            false
        }
        Ok(mut held) => held.press(vk, kb.time),
        Err(_) => true,
    };
    if up {
        l.gate.end_approval_grace();
    }
    if vk == keys::VK_ESCAPE {
        if up {
            ESC_DOWN.store(false, Ordering::Relaxed);
            return false;
        }
        if down {
            if ESC_DOWN.swap(true, Ordering::Relaxed) {
                // Auto-repeat of a held key is not a second press.
                return false;
            }
            let previous = LAST_ESC_TIME.swap(kb.time, Ordering::Relaxed);
            if ESC_PRIMED.swap(true, Ordering::Relaxed) && kb.time.wrapping_sub(previous) <= l.double_esc_ms {
                ESC_PRIMED.store(false, Ordering::Relaxed);
                l.gate.hard_stop();
                post(l, MSG_KILL);
                return false;
            }
        }
    }
    if on_ptt(l, kb, down, up) {
        return true;
    }
    if !down {
        return false;
    }
    if vk == l.hotkey.vk
        && !l.hotkey_registered.load(Ordering::Relaxed)
        && l.hotkey.modifiers_match(
            key_held(keys::VK_CONTROL),
            kb.flags & LLKHF_ALTDOWN != 0,
            key_held(keys::VK_SHIFT),
            key_held(keys::VK_LWIN) || key_held(keys::VK_RWIN),
        )
    {
        post(l, MSG_WAKE);
    }
    if l.takeover && fresh && !keys::is_passive(vk) && l.gate.mode() == SafetyMode::Running && l.gate.on_physical_activity() {
        post(l, MSG_TAKEOVER);
    }
    false
}

fn on_mouse(l: &Listener, ms: &MSLLHOOKSTRUCT, message: u32) {
    let injected = ms.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0;
    if is_button_event(message) {
        LAST_PRESS_INJECTED.store(injected, Ordering::Release);
    }
    if message == WM_MOUSEMOVE {
        // "this" and "there": two atomics unless KRATOS is listening
        kratos_actions::signature::pointing::pointer_moved(ms.pt.x, ms.pt.y);
    }
    if injected {
        if message == WM_MOUSEMOVE {
            set_anchor(ms.pt.x, ms.pt.y);
        }
        return;
    }
    if matches!(message, WM_LBUTTONUP | WM_RBUTTONUP) {
        l.gate.end_approval_grace();
    }
    if !l.takeover {
        return;
    }
    match message {
        WM_MOUSEMOVE => {
            // the hand that just approved a card is still on the button
            if l.gate.mode() != SafetyMode::Running || l.gate.in_approval_grace() || !ANCHOR_VALID.load(Ordering::Acquire) {
                set_anchor(ms.pt.x, ms.pt.y);
                return;
            }
            let dx = f64::from(ms.pt.x - ANCHOR_X.load(Ordering::Relaxed));
            let dy = f64::from(ms.pt.y - ANCHOR_Y.load(Ordering::Relaxed));
            if dx * dx + dy * dy > l.deadband_sq && l.gate.on_physical_activity() {
                post(l, MSG_TAKEOVER);
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL
            if l.gate.mode() == SafetyMode::Running && l.gate.on_physical_activity() =>
        {
            post(l, MSG_TAKEOVER);
        }
        _ => {}
    }
}

fn is_button_event(message: u32) -> bool {
    matches!(
        message,
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP
    )
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        if let Some(l) = LISTENER.get() {
            // SAFETY: for WH_KEYBOARD_LL with HC_ACTION, lparam points to a
            // KBDLLHOOKSTRUCT that is valid for the duration of the call.
            let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
            if on_key(l, kb, wparam as u32) {
                // the held push-to-talk key: the focused app must not type it
                return 1;
            }
        }
    }
    // Everything else passes down the chain untouched.
    // SAFETY: forwards the untouched hook arguments.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        if let Some(l) = LISTENER.get() {
            // SAFETY: for WH_MOUSE_LL with HC_ACTION, lparam points to a
            // MSLLHOOKSTRUCT that is valid for the duration of the call.
            let ms = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
            on_mouse(l, ms, wparam as u32);
        }
    }
    // SAFETY: forwards the untouched hook arguments.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Body of the listener thread: install the hotkey and hooks, report
/// readiness, then pump messages until the process exits.
fn run_loop(ready: Sender<std::result::Result<String, String>>) {
    let Some(l) = LISTENER.get() else {
        let _ = ready.send(Err("listener state missing".into()));
        return;
    };
    let mut msg = MSG::default();
    // SAFETY: creates this thread's message queue before anything posts to it.
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    // SAFETY: plain thread id query.
    l.thread_id.store(unsafe { GetCurrentThreadId() }, Ordering::Release);

    // SAFETY: thread-level registration; WM_HOTKEY is posted to this queue.
    let registered =
        unsafe { RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, l.hotkey.modifiers | MOD_NOREPEAT, u32::from(l.hotkey.vk)) } != 0;
    l.hotkey_registered.store(registered, Ordering::Release);

    // SAFETY: the module handle of this executable, required for LL hooks.
    let module = unsafe { GetModuleHandleW(std::ptr::null()) };
    // SAFETY: process-wide low-level hooks serviced by this thread's loop;
    // both are removed before the thread exits.
    let keyboard: HHOOK = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) };
    if keyboard.is_null() {
        let err = std::io::Error::last_os_error();
        if registered {
            // SAFETY: releases the registration made above.
            unsafe { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID) };
        }
        l.thread_id.store(0, Ordering::Release);
        let _ = ready.send(Err(format!("cannot install the low-level keyboard hook: {err}")));
        return;
    }
    // The mouse hook only serves the takeover brake.
    let mouse: HHOOK = if l.takeover {
        // SAFETY: as for the keyboard hook; removed before the thread exits.
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) }
    } else {
        std::ptr::null_mut()
    };
    let mut notes = Vec::new();
    if !registered {
        notes.push(format!("{} is owned by another application; Kratos watches for it without taking it over", l.hotkey.label()));
    }
    if l.takeover && mouse.is_null() {
        notes.push(format!("the mouse takeover brake is unavailable ({}); keyboard brakes still work", std::io::Error::last_os_error()));
    }
    let _ = ready.send(Ok(notes.join("; ")));

    loop {
        // SAFETY: pumps this thread's queue; hook callbacks run inside it.
        let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if got == 0 || got == -1 {
            break;
        }
        match msg.message {
            WM_HOTKEY if msg.wParam as i32 == HOTKEY_ID => emit(l, HotkeyEvent::Wake),
            MSG_WAKE => emit(l, HotkeyEvent::Wake),
            MSG_KILL => {
                input::release_held();
                // Halt the other KRATOS processes of this session too.
                system::set_global_stop(true);
                // Silence speech off-thread so the hooks keep being serviced.
                std::thread::spawn(|| {
                    let _ = tts::stop_speaking();
                });
                l.gate.acknowledge_kill_handled();
                emit(l, HotkeyEvent::Kill);
            }
            MSG_PTT_DOWN => emit(l, HotkeyEvent::PushToTalk(true)),
            MSG_PTT_UP => emit(l, HotkeyEvent::PushToTalk(false)),
            MSG_TAKEOVER => {
                input::release_held();
                l.gate.acknowledge_kill_handled();
                emit(l, HotkeyEvent::PhysicalTakeover);
            }
            _ => {}
        }
    }

    // SAFETY: tears down the hooks and the hotkey registration of this thread.
    unsafe {
        UnhookWindowsHookEx(keyboard);
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        if registered {
            UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        }
    }
    l.thread_id.store(0, Ordering::Release);
}

/// Start the hotkey + safety hook thread. One listener per process.
pub fn spawn_listener(gate: Arc<SafetyGate>, hotkey: GlobalHotkey, double_esc_ms: u64, deadband_px: f32) -> Result<Receiver<HotkeyEvent>> {
    let (tx, rx) = channel();
    let takeover = deadband_px.is_finite();
    let deadband = if takeover { f64::from(deadband_px.max(1.0)) } else { f64::INFINITY };
    let listener = Listener {
        gate,
        events: Mutex::new(tx),
        double_esc_ms: double_esc_ms.clamp(150, 2_000) as u32,
        deadband_sq: deadband * deadband,
        takeover,
        hotkey,
        thread_id: AtomicU32::new(0),
        hotkey_registered: AtomicBool::new(false),
    };
    LISTENER.set(listener).map_err(|_| KratosError::Backend("the global hotkey listener is already running".into()))?;
    let (ready_tx, ready_rx) = channel();
    std::thread::Builder::new()
        .name("kratos-hotkeys".into())
        .spawn(move || run_loop(ready_tx))
        .map_err(|e| KratosError::Backend(format!("cannot spawn the hotkey thread: {e}")))?;
    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(notes)) => {
            if !notes.is_empty() {
                tracing::warn!("global hotkeys: {notes}");
            }
            Ok(rx)
        }
        Ok(Err(err)) => Err(KratosError::Backend(err)),
        Err(_) => Err(KratosError::Backend("the hotkey thread did not start in time".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_a_key_is_one_press() {
        let mut held = HeldKeys(Vec::new());
        assert!(held.press(keys::VK_RETURN, 100), "the first press counts");
        assert!(!held.press(keys::VK_RETURN, 600), "first repeat after the start delay");
        assert!(!held.press(keys::VK_RETURN, 633));
        assert!(held.press(keys::VK_ESCAPE, 640), "another key is a real one");
        held.release(keys::VK_RETURN);
        assert!(held.press(keys::VK_RETURN, 700));
        assert!(held.press(keys::VK_RETURN, 9_000), "a missed release does not swallow the next press");
    }
}
