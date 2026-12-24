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
//! Kratos's own `SendInput` (tagged in `dwExtraInfo`) never trips a brake.
//! Keys other software injects do stop it and do hold-to-talk — the On-Screen
//! Keyboard, Voice Access, a remapped one-hand keyboard — but never count as
//! a physical takeover or as an approval. The takeover brake is armed only
//! while Kratos drives the mouse or keyboard ([`input_blocked`] is asked
//! before every injected step): a run that only talks to a service goes on
//! while the owner types elsewhere, and typing into Kratos itself never
//! cancels the work it is meant to steer.
//!
//! The hook procedures only touch atomics and the gate's short mutex;
//! anything slower (releasing held inputs, silencing speech, notifying the
//! runtime) happens in the message loop after the hook returns.
//!
//! Windows drops a low-level hook without a word when one call takes too long
//! (heavy paging, waking from sleep). A hidden window on the same thread
//! therefore reads raw keyboard input as a witness: a physical key the hook
//! did not see renews both hooks, and that very key still counts for the
//! double Esc. They are also renewed on wake-up, unlock and at the start of
//! every run that drives the desktop. The same window hears the display,
//! settings and end-of-session messages.

use super::{input, system, tts};
use crate::platform::logic::keys::{self, GlobalHotkey};
use crate::platform::HotkeyEvent;
use kratos_core::{KratosError, Result, SafetyGate, SafetyMode};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT,
    RIM_TYPEKEYBOARD,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetMessageTime, GetMessageW,
    GetWindowThreadProcessId, PeekMessageW, PostThreadMessageW, RegisterClassW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG, MSLLHOOKSTRUCT,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PM_NOREMOVE, SPI_SETWORKAREA, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_DISPLAYCHANGE,
    WM_ENDSESSION, WM_HOTKEY, WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_WTSSESSION_CHANGE, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    WTS_SESSION_UNLOCK,
};

/// Identifier of the thread's wake-hotkey registration (`"KR"`).
const HOTKEY_ID: i32 = 0x4B52;
const MSG_WAKE: u32 = WM_APP + 0x31;
const MSG_KILL: u32 = WM_APP + 0x32;
const MSG_TAKEOVER: u32 = WM_APP + 0x33;
const MSG_PTT_DOWN: u32 = WM_APP + 0x34;
const MSG_PTT_UP: u32 = WM_APP + 0x35;
const MSG_RENEW: u32 = WM_APP + 0x36;
const MSG_WATCH: u32 = WM_APP + 0x37;

/// Longest gap between two repeats of a held key (the slowest Windows repeat
/// delay is one second, twice that with Filter Keys).
const REPEAT_GAP_MS: u32 = 2_100;
/// A physical key this much newer than the last one the hook saw was missed.
const HOOK_LAG_MS: u32 = 200;
/// Missed keys renew the hooks at most this often (another program may be
/// holding keys back on purpose).
const RENEW_GAP_MS: u32 = 2_000;
/// Windows gives a program five seconds to finish when the session ends.
const SESSION_END_WAIT: Duration = Duration::from_millis(4_000);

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
/// Event time of the last physical key the hook saw.
static HOOK_KEY_TIME: AtomicU32 = AtomicU32::new(0);
/// The run (gate epoch) in which Kratos last moved the mouse or typed.
static DRIVING_EPOCH: AtomicU64 = AtomicU64::new(0);
/// Whether the keyboard hook is installed, and how often a missed key renewed it.
static HOOKED: AtomicBool = AtomicBool::new(false);
static MISSED: AtomicU32 = AtomicU32::new(0);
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

/// True when the most recent key or mouse-button event seen by the hooks was
/// injected rather than physical. False when the hooks are not running.
pub fn last_press_injected() -> bool {
    is_running() && LAST_PRESS_INJECTED.load(Ordering::Acquire)
}

/// The input motor reports where it put the pointer, so the brake measures
/// physical movement from there (exact `SetCursorPos` corrections produce no
/// hook event of their own).
pub fn note_synthetic_pointer(x: i32, y: i32) {
    set_anchor(x, y);
}

/// True while the gate forbids synthetic input: after the hard stop or a
/// physical takeover. In-flight motions and typing check this between steps,
/// which is also how the takeover brake learns that Kratos has its hands on
/// the mouse and keyboard in this run.
pub fn input_blocked() -> bool {
    LISTENER.get().is_some_and(blocks_input)
}

fn blocks_input(l: &Listener) -> bool {
    match l.gate.mode() {
        SafetyMode::Stopped | SafetyMode::PausedPhysical => true,
        SafetyMode::Running => {
            let epoch = l.gate.epoch();
            if DRIVING_EPOCH.swap(epoch, Ordering::AcqRel) != epoch {
                // the brakes of this run are fresh, whatever happened to the hooks before
                post(l, MSG_RENEW);
            }
            false
        }
        _ => false,
    }
}

/// A run is on and has used the mouse or keyboard.
fn driving(l: &Listener) -> bool {
    l.gate.mode() == SafetyMode::Running && DRIVING_EPOCH.load(Ordering::Acquire) == l.gate.epoch()
}

/// True while the listener thread is up and its keyboard hook is installed
/// (reported by `kratos doctor`).
pub fn is_running() -> bool {
    HOOKED.load(Ordering::Acquire) && LISTENER.get().is_some_and(|l| l.thread_id.load(Ordering::Acquire) != 0)
}

/// How often Windows had dropped the hooks and they were put back.
pub fn times_renewed() -> u32 {
    MISSED.load(Ordering::Relaxed)
}

/// Start reading raw keyboard input as the hooks' witness.
pub fn watch_hooks() {
    if let Some(l) = LISTENER.get() {
        post(l, MSG_WATCH);
    }
}

/// Latch the hard stop and let go of everything held, for a process that is
/// about to die. The work runs beside the caller: a panic can happen while the
/// caller holds the very lock this needs. Returns whether a hard stop was
/// latched before; when nobody can tell in time, the answer is yes.
pub fn emergency_stop() -> bool {
    let (done_tx, done) = channel();
    let spawned = std::thread::Builder::new().name("kratos-last-stop".into()).spawn(move || {
        input::release_held();
        let stopped = LISTENER.get().is_some_and(latch);
        input::release_held();
        let _ = done_tx.send(stopped || crate::platform::global_stop_active());
    });
    spawned.is_err() || done.recv_timeout(Duration::from_millis(500)).unwrap_or(true)
}

/// Latch the hard stop; true when it was latched already.
fn latch(l: &Listener) -> bool {
    let before = l.gate.mode() == SafetyMode::Stopped;
    l.gate.hard_stop();
    before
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

fn held_keys() -> std::sync::MutexGuard<'static, HeldKeys> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this press is the auto-repeat of a key that is still held.
fn repeats(vk: u32, time: u32, down: bool) -> bool {
    let mut held = held_keys();
    if !down {
        held.release(vk as u16);
        return false;
    }
    !held.press(vk as u16, time)
}

/// A new Esc press; the second one within the window latches the hard stop.
fn on_escape(l: &Listener, time: u32) -> bool {
    let previous = LAST_ESC_TIME.swap(time, Ordering::Relaxed);
    if ESC_PRIMED.swap(true, Ordering::Relaxed) && time.wrapping_sub(previous) <= l.double_esc_ms {
        ESC_PRIMED.store(false, Ordering::Relaxed);
        l.gate.hard_stop();
        post(l, MSG_KILL);
        return true;
    }
    false
}

/// The owner is typing into a Kratos window.
fn own_window_in_front() -> bool {
    let mut pid = 0;
    // SAFETY: plain queries; a window that is gone yields no process id.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) != 0 && pid == GetCurrentProcessId() }
}

/// A physical key the raw input witness saw. Returns true when the keyboard
/// hook missed it; the key then still counts for the double Esc.
fn on_witnessed_key(l: &Listener, vk: u32, down: bool, time: u32) -> bool {
    let behind = time.wrapping_sub(HOOK_KEY_TIME.load(Ordering::Relaxed));
    // a hook time that lies ahead of this key wraps to a huge distance
    if behind <= HOOK_LAG_MS || behind > u32::MAX / 2 {
        return false;
    }
    let repeat = repeats(vk, time, down);
    if down && !repeat && vk == u32::from(keys::VK_ESCAPE) {
        on_escape(l, time);
    }
    true
}

/// Push-to-talk tracking for one key event. Returns true when the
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
    if injected && kb.dwExtraInfo == input::KRATOS_SIGNATURE {
        return false;
    }
    if !injected {
        HOOK_KEY_TIME.store(kb.time, Ordering::Relaxed);
    }
    let vk = kb.vkCode as u16;
    let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
    let up = message == WM_KEYUP || message == WM_SYSKEYUP;
    if up && !injected {
        l.gate.end_approval_grace();
    }
    let repeat = repeats(kb.vkCode, kb.time, down);
    if vk == keys::VK_ESCAPE && (up || repeat || on_escape(l, kb.time)) {
        return false;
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
    // a key still held from before (Ctrl+Enter on the approval card) is not a new decision
    let hands_on = !injected && !repeat && !keys::is_passive(vk);
    if l.takeover && hands_on && driving(l) && !own_window_in_front() && l.gate.on_physical_activity() {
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
            if !driving(l) || l.gate.in_approval_grace() || !ANCHOR_VALID.load(Ordering::Acquire) {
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
            if driving(l) && l.gate.on_physical_activity() =>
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

/// The two low-level hooks, serviced by the listener thread.
struct Hooks {
    keyboard: HHOOK,
    mouse: HHOOK,
}

impl Hooks {
    /// Installs both hooks. The mouse hook only serves the takeover brake.
    fn install(l: &Listener) -> std::io::Result<Self> {
        // SAFETY: the module handle of this executable, required for LL hooks.
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        // SAFETY: process-wide low-level hooks serviced by this thread's loop;
        // `remove` takes them out again.
        let keyboard: HHOOK = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) };
        if keyboard.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mouse: HHOOK = if l.takeover {
            // SAFETY: as for the keyboard hook.
            unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) }
        } else {
            std::ptr::null_mut()
        };
        HOOKED.store(true, Ordering::Release);
        Ok(Self { keyboard, mouse })
    }

    /// Puts fresh hooks in and takes the old ones out. Nothing slips between:
    /// this thread serves no hook call while it runs.
    fn renew(&mut self, l: &Listener) {
        match Self::install(l) {
            Ok(fresh) => std::mem::replace(self, fresh).remove(),
            Err(err) => tracing::error!("the safety hooks could not be renewed: {err}"),
        }
    }

    fn remove(self) {
        for hook in [self.keyboard, self.mouse] {
            if !hook.is_null() {
                // SAFETY: a hook of this thread; one Windows already dropped just reports failure.
                unsafe { UnhookWindowsHookEx(hook) };
            }
        }
    }
}

/// The hidden window beside the hooks. It is a real top-level window, not a
/// message-only one: only those hear about displays, settings and the end of
/// the session.
fn open_watch_window() -> HWND {
    let class = super::wide("KratosWatch");
    // SAFETY: registers a class that lives as long as the process and creates one
    // never-shown window owned by this thread; every pointer outlives its call.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW { lpfnWndProc: Some(watch_proc), hInstance: module, lpszClassName: class.as_ptr(), ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            module,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            tracing::warn!("no window for system messages: {}", std::io::Error::last_os_error());
        } else {
            WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        }
        hwnd
    }
}

/// Ask for every physical key, whichever program has the focus.
fn watch_raw_keys(window: HWND) {
    if window.is_null() {
        return;
    }
    // usage page 1 (generic desktop), usage 6 (keyboard); no mouse, which would
    // wake this thread on every movement
    let keyboard = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_INPUTSINK, hwndTarget: window };
    // SAFETY: one initialised entry of the stated size.
    if unsafe { RegisterRawInputDevices(&keyboard, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
        tracing::warn!("lost safety hooks cannot be noticed here: {}", std::io::Error::last_os_error());
    }
}

/// `(virtual key, pressed)` of one raw keyboard event from a real device.
fn physical_key(lparam: LPARAM) -> Option<(u32, bool)> {
    let mut raw = RAWINPUT::default();
    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
    // SAFETY: WM_INPUT's lparam is a raw input handle; the buffer holds one RAWINPUT, which
    // is as large as a keyboard event can be.
    let got = unsafe {
        GetRawInputData(
            lparam as HRAWINPUT,
            RID_INPUT,
            (&mut raw as *mut RAWINPUT).cast(),
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    // injected keys carry no device
    if got == u32::MAX || got == 0 || raw.header.dwType != RIM_TYPEKEYBOARD || raw.header.hDevice.is_null() {
        return None;
    }
    // SAFETY: dwType says the union holds a keyboard event.
    let key = unsafe { raw.data.keyboard };
    // 0xFF marks the filler of an escaped key sequence; bit 0 of the flags is "released"
    (key.VKey != 0xFF).then_some((u32::from(key.VKey), key.Flags & 1 == 0))
}

unsafe extern "system" fn watch_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use crate::platform::{note_system_changes, SystemChanges};
    match message {
        WM_INPUT => {
            if let (Some(l), Some((vk, down))) = (LISTENER.get(), physical_key(lparam)) {
                // SAFETY: the time of the message being handled.
                let time = unsafe { GetMessageTime() } as u32;
                if on_witnessed_key(l, vk, down, time) {
                    let n = MISSED.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_power_of_two() {
                        tracing::warn!(times = n, "Windows had dropped the safety hooks; they are renewed");
                    }
                    post_renewal(l, time);
                }
            }
        }
        WM_DISPLAYCHANGE => note_system_changes(SystemChanges { display: true, ..Default::default() }),
        WM_SETTINGCHANGE => {
            let display = wparam as u32 == SPI_SETWORKAREA;
            note_system_changes(SystemChanges { display, settings: !display, resumed: false });
        }
        WM_POWERBROADCAST if matches!(wparam as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => woke_up(),
        WM_WTSSESSION_CHANGE if wparam as u32 == WTS_SESSION_UNLOCK => woke_up(),
        WM_QUERYENDSESSION => return 1,
        WM_ENDSESSION if wparam != 0 => {
            end_session();
            return 0;
        }
        _ => {}
    }
    // SAFETY: default handling of the untouched arguments (raw input needs it to be freed).
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn woke_up() {
    crate::platform::note_system_changes(crate::platform::SystemChanges { resumed: true, ..Default::default() });
    if let Some(l) = LISTENER.get() {
        post(l, MSG_RENEW);
    }
}

/// Renewal because of a missed key, paced: a program that holds keys back on
/// purpose must not cost a renewal per key.
fn post_renewal(l: &Listener, time: u32) {
    static LAST: AtomicU32 = AtomicU32::new(0);
    if time.wrapping_sub(LAST.load(Ordering::Relaxed)) >= RENEW_GAP_MS {
        LAST.store(time, Ordering::Relaxed);
        post(l, MSG_RENEW);
    }
}

/// Windows signs out, restarts or shuts down, or an installer closes Kratos:
/// quit the ordinary way, and hold Windows until everything is saved.
fn end_session() {
    if let Some(l) = LISTENER.get() {
        l.gate.cancel_run();
    }
    input::release_held();
    if !system::ask_own_hud_to_quit() {
        return;
    }
    let until = std::time::Instant::now() + SESSION_END_WAIT;
    while !crate::platform::session_end_done() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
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
    // SAFETY: plain thread id query, and a priority for this thread only: the hooks must
    // answer in time even while the rest of the process waits its turn at sign-in.
    unsafe {
        l.thread_id.store(GetCurrentThreadId(), Ordering::Release);
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }

    // SAFETY: thread-level registration; WM_HOTKEY is posted to this queue.
    let registered =
        unsafe { RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, l.hotkey.modifiers | MOD_NOREPEAT, u32::from(l.hotkey.vk)) } != 0;
    l.hotkey_registered.store(registered, Ordering::Release);

    let mut hooks = match Hooks::install(l) {
        Ok(hooks) => hooks,
        Err(err) => {
            if registered {
                // SAFETY: releases the registration made above.
                unsafe { UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID) };
            }
            l.thread_id.store(0, Ordering::Release);
            let _ = ready.send(Err(format!("cannot install the low-level keyboard hook: {err}")));
            return;
        }
    };
    let window = open_watch_window();
    let mut notes = Vec::new();
    if !registered {
        notes.push(format!("{} is owned by another application; Kratos watches for it without taking it over", l.hotkey.label()));
    }
    if l.takeover && hooks.mouse.is_null() {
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
            MSG_RENEW => hooks.renew(l),
            MSG_WATCH => watch_raw_keys(window),
            MSG_PTT_DOWN => emit(l, HotkeyEvent::PushToTalk(true)),
            MSG_PTT_UP => emit(l, HotkeyEvent::PushToTalk(false)),
            MSG_TAKEOVER => {
                input::release_held();
                l.gate.acknowledge_kill_handled();
                emit(l, HotkeyEvent::PhysicalTakeover);
            }
            // SAFETY: hands the hidden window its own messages.
            _ if !msg.hwnd.is_null() => unsafe {
                DispatchMessageW(&msg);
            },
            _ => {}
        }
    }

    HOOKED.store(false, Ordering::Release);
    hooks.remove();
    // SAFETY: tears down the window and the hotkey registration of this thread.
    unsafe {
        if !window.is_null() {
            DestroyWindow(window);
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
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;

    /// The key and pointer tracking is process-wide: one test at a time.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    const A: u32 = 0x41;
    const B: u32 = 0x42;
    const ESC: u32 = keys::VK_ESCAPE as u32;
    const ENTER: u32 = keys::VK_RETURN as u32;

    /// A listener without its thread: what the hooks decide, nothing posted.
    fn fresh() -> (std::sync::MutexGuard<'static, ()>, Listener) {
        let guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        held_keys().0.clear();
        ESC_PRIMED.store(false, Ordering::Relaxed);
        DRIVING_EPOCH.store(0, Ordering::Relaxed);
        ANCHOR_VALID.store(false, Ordering::Relaxed);
        PTT_VK.store(0, Ordering::Relaxed);
        let listener = Listener {
            gate: Arc::new(SafetyGate::default()),
            events: Mutex::new(channel().0),
            double_esc_ms: 420,
            deadband_sq: 24.0 * 24.0,
            takeover: true,
            hotkey: GlobalHotkey::parse_or_default("Alt+Space").0,
            thread_id: AtomicU32::new(0),
            hotkey_registered: AtomicBool::new(true),
        };
        (guard, listener)
    }

    fn event(l: &Listener, vk: u32, time: u32, down: bool, flags: u32, tag: usize) {
        let kb = KBDLLHOOKSTRUCT { vkCode: vk, scanCode: 0, flags, time, dwExtraInfo: tag };
        on_key(l, &kb, if down { WM_KEYDOWN } else { WM_KEYUP });
    }

    fn tap(l: &Listener, vk: u32, time: u32) {
        event(l, vk, time, true, 0, 0);
        event(l, vk, time + 30, false, 0, 0);
    }

    fn move_mouse(l: &Listener, x: i32, y: i32) {
        let ms = MSLLHOOKSTRUCT { pt: POINT { x, y }, mouseData: 0, flags: 0, time: 0, dwExtraInfo: 0 };
        on_mouse(l, &ms, WM_MOUSEMOVE);
    }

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

    #[test]
    fn the_hand_that_approved_a_card_may_let_go_of_the_button() {
        let (_one, l) = fresh();
        let card = kratos_core::Action::FileDelete { path: "C:/x".into(), permanent: false };
        let view = l.gate.request_confirmation(card, "test").expect("a card");
        l.gate.confirm_local(&view.id).expect("approved");
        assert!(!blocks_input(&l));
        set_anchor(100, 100);
        move_mouse(&l, 400, 100);
        assert_eq!(l.gate.mode(), SafetyMode::Running, "still the approving hand");
        let ms = MSLLHOOKSTRUCT { pt: POINT { x: 400, y: 100 }, mouseData: 0, flags: 0, time: 0, dwExtraInfo: 0 };
        on_mouse(&l, &ms, WM_LBUTTONUP);
        move_mouse(&l, 700, 100);
        assert_eq!(l.gate.mode(), SafetyMode::PausedPhysical, "from here on it is a takeover");
    }

    #[test]
    fn typing_elsewhere_ends_a_run_only_once_it_uses_the_desktop() {
        let (_one, l) = fresh();
        assert!(l.gate.begin_run().is_some());
        tap(&l, A, 1_000);
        move_mouse(&l, 10, 10);
        move_mouse(&l, 900, 700);
        assert_eq!(l.gate.mode(), SafetyMode::Running, "a run that only talks to a service goes on");
        assert!(!blocks_input(&l), "the input motor asks before its first step");
        tap(&l, B, 2_000);
        assert_eq!(l.gate.mode(), SafetyMode::PausedPhysical);

        l.gate.end_run();
        assert!(l.gate.begin_run().is_some());
        tap(&l, A, 3_000);
        assert_eq!(l.gate.mode(), SafetyMode::Running, "the next run starts with its hands off again");
        assert!(!blocks_input(&l));
        set_anchor(100, 100);
        move_mouse(&l, 110, 105);
        assert_eq!(l.gate.mode(), SafetyMode::Running, "a nudge inside the deadband");
        move_mouse(&l, 200, 100);
        assert_eq!(l.gate.mode(), SafetyMode::PausedPhysical);
    }

    #[test]
    fn approving_with_the_keyboard_does_not_cancel_what_was_approved() {
        let (_one, l) = fresh();
        event(&l, ENTER, 1_000, true, 0, 0);
        assert!(l.gate.begin_run().is_some(), "the hold is complete while Enter is still down");
        assert!(!blocks_input(&l));
        for i in 1..10 {
            event(&l, ENTER, 1_000 + i * 33, true, 0, 0);
        }
        assert_eq!(l.gate.mode(), SafetyMode::Running);
        event(&l, ENTER, 1_400, false, 0, 0);
        event(&l, ENTER, 1_500, true, 0, 0);
        assert_eq!(l.gate.mode(), SafetyMode::PausedPhysical, "a new press is a new decision");
    }

    #[test]
    fn double_escape_stops_from_any_keyboard_but_not_from_kratos() {
        let (_one, l) = fresh();
        for (time, down) in [(1_000, true), (1_020, false), (1_100, true)] {
            event(&l, ESC, time, down, LLKHF_INJECTED, input::KRATOS_SIGNATURE);
        }
        assert_ne!(l.gate.mode(), SafetyMode::Stopped, "a macro of KRATOS may press Esc");
        for time in [2_000, 2_033, 2_066] {
            event(&l, ESC, time, true, 0, 0);
        }
        assert_ne!(l.gate.mode(), SafetyMode::Stopped, "one long press is one press");
        event(&l, ESC, 2_080, false, 0, 0);
        for (time, down) in [(9_000, true), (9_020, false), (9_200, true)] {
            event(&l, ESC, time, down, LLKHF_INJECTED, 0);
        }
        assert_eq!(l.gate.mode(), SafetyMode::Stopped, "the On-Screen Keyboard must be able to stop KRATOS");
        assert!(LAST_PRESS_INJECTED.load(Ordering::Acquire), "and still cannot approve anything");
    }

    #[test]
    fn the_last_stop_knows_whether_the_user_had_stopped_already() {
        let (_one, l) = fresh();
        assert!(l.gate.begin_run().is_some());
        assert!(!latch(&l), "a crash in the middle of a run");
        assert_eq!(l.gate.mode(), SafetyMode::Stopped);
        l.gate.clear_stop_locally();
        tap(&l, ESC, 1_000);
        tap(&l, ESC, 1_200);
        assert!(latch(&l), "double Esc, then a crash");
    }

    #[test]
    fn a_dropped_hook_is_noticed_and_the_missed_escape_still_counts() {
        let (_one, l) = fresh();
        tap(&l, A, 10_000);
        assert!(!on_witnessed_key(&l, A, true, 10_002), "the hook saw it");
        assert!(!on_witnessed_key(&l, A, true, 9_990), "an older event proves nothing");
        assert!(on_witnessed_key(&l, ESC, true, 15_000), "nothing from the hook for five seconds");
        assert!(on_witnessed_key(&l, ESC, false, 15_040));
        assert_ne!(l.gate.mode(), SafetyMode::Stopped);
        assert!(on_witnessed_key(&l, ESC, true, 15_200));
        assert_eq!(l.gate.mode(), SafetyMode::Stopped);
    }

    #[test]
    fn the_watch_window_lets_windows_end_the_session() {
        let window = open_watch_window();
        assert!(!window.is_null());
        // SAFETY: a live window of this thread.
        unsafe {
            assert_eq!(SendMessageW(window, WM_QUERYENDSESSION, 0, 0), 1);
            assert_eq!(SendMessageW(window, WM_ENDSESSION, 0, 0), 0, "called off: nothing happens");
            DestroyWindow(window);
        }
    }

    #[test]
    fn hooks_can_be_renewed_in_place() {
        let (_one, l) = fresh();
        let mut hooks = Hooks::install(&l).expect("the hooks install in a session");
        let before = hooks.keyboard;
        hooks.renew(&l);
        assert!(!hooks.keyboard.is_null() && hooks.keyboard != before);
        hooks.remove();
        HOOKED.store(false, Ordering::Release);
    }
}
