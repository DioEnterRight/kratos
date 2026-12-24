//! The input motor: pointer, buttons, wheel, keys and Unicode typing through
//! `SendInput`, in virtual-desktop pixels across every monitor.
//!
//! Moves are sent as absolute `MOUSEEVENTF_VIRTUALDESK` events (so apps and
//! raw-input consumers see real motion) and finished with `SetCursorPos` for
//! pixel-exact landing. Every operation checks the safety gate before it
//! starts and between steps: after a double-Esc hard stop, a physical
//! takeover or a soft Stop the motor refuses to move, and the buttons and
//! keys it holds are released.

use super::{hotkeys, windows_mgmt};
use crate::platform::logic::{keys, motion};
use kratos_core::autopilot::{self, Origin};
use kratos_core::gate::{self, Scene, Verdict};
use kratos_core::{Action, Button, KratosError, MediaAction, Result};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, GetKeyboardLayout, MapVirtualKeyExW, SendInput, VkKeyScanExW, HKL, INPUT, INPUT_0,
    INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    MOUSE_EVENT_FLAGS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowLongW, GetWindowThreadProcessId, SetCursorPos, WindowFromPoint,
    GWL_EXSTYLE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_EX_TRANSPARENT,
};

/// Tag on every event Kratos injects (`dwExtraInfo`), for traceability in
/// input logs and other hooks.
pub(super) const KRATOS_SIGNATURE: usize = 0x4B52_5453;

/// Longest text accepted by one `type` action.
const MAX_TYPE_CHARS: usize = 20_000;

/// Mouse buttons currently held down by Kratos (bit 0 left, 1 right, 2 middle).
static HELD_BUTTONS: AtomicU32 = AtomicU32::new(0);

/// Virtual keys (modifiers included) currently held down by Kratos.
static HELD_KEYS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

fn held_keys() -> std::sync::MutexGuard<'static, Vec<u16>> {
    HELD_KEYS.lock().unwrap_or_else(|p| p.into_inner())
}

fn halted() -> KratosError {
    KratosError::Denied(
        "synthetic input is halted by the safety brake (double-Esc hard stop or physical takeover); resume from the HUD".into(),
    )
}

/// The motor's gate, checked before and between every injected step: the
/// hard-stop / takeover latch, then the stop fence of the work in flight
/// (soft Stop, a newer directive, a late callback). A cancelled step also
/// lets go of every button KRATOS holds, so nothing stays pressed. Whatever
/// works in another app's window without the mouse or keyboard asks here too:
/// it is also how the takeover brake learns that this run is hands-on.
pub(super) fn check() -> Result<()> {
    if hotkeys::input_blocked() {
        release_held();
        return Err(halted());
    }
    if let Err(cancelled) = kratos_core::fence::check() {
        release_held();
        return Err(cancelled);
    }
    Ok(())
}

/// The safety gate, asked once more with the window that is really there now.
/// Callers that went through the engine carry its approval; anything else may
/// only do what needs no hold. Keys meant for one window go nowhere else.
pub(super) fn permit(action: &Action) -> Result<()> {
    let keys = matches!(action, Action::Type { .. } | Action::Key { .. } | Action::Hotkey { .. });
    if let Some(expected) = gate::expected_window().filter(|_| keys) {
        if windows_mgmt::keyboard_hwnd()? as usize as i64 != expected {
            return Err(KratosError::Denied("another window came to the front, so I sent nothing".into()));
        }
    }
    if gate::approved() {
        return Ok(());
    }
    let window = match action {
        Action::Click { x, y, .. } | Action::DoubleClick { x, y, .. } => windows_mgmt::surface_at(*x, *y),
        Action::Drag { from_x, from_y, .. } => windows_mgmt::surface_at(*from_x, *from_y),
        Action::ButtonDown { .. } => {
            let (x, y) = cursor_pos();
            windows_mgmt::surface_at(x, y)
        }
        _ if keys => Some(windows_mgmt::keyboard_surface()?),
        _ => None,
    };
    let scene = Scene { origin: autopilot::current(), window: window.as_ref(), control: None, unanswered: false };
    match gate::judge(action, &scene) {
        Verdict::Free => Ok(()),
        Verdict::Confirm(hold) => Err(KratosError::Denied(format!("this needs your hold on the card first: {}", hold.reason))),
        Verdict::Refused(why) => Err(KratosError::Denied(why)),
    }
}

/// How long the owner gets to let go of Ctrl, Alt, Shift or Win.
const LET_GO: Duration = Duration::from_millis(1_200);

/// A modifier the owner still holds would turn "Enter" into "Ctrl+Enter".
fn wait_for_free_modifiers() -> Result<()> {
    const MODIFIERS: &[(u16, &str)] =
        &[(keys::VK_CONTROL, "Ctrl"), (keys::VK_MENU, "Alt"), (keys::VK_SHIFT, "Shift"), (keys::VK_LWIN, "Win"), (keys::VK_RWIN, "Win")];
    let deadline = Instant::now() + LET_GO;
    loop {
        // SAFETY: plain query of the key's state.
        let held = MODIFIERS.iter().find(|(vk, _)| unsafe { GetAsyncKeyState(i32::from(*vk)) } < 0);
        let Some((_, name)) = held else { return Ok(()) };
        check()?;
        if Instant::now() >= deadline {
            return Err(KratosError::Denied(format!("you are holding {name}; let go of it and ask me again")));
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Keyboard layout of the window that receives the keys.
fn target_layout() -> HKL {
    // SAFETY: plain queries; thread 0 is our own, which is the fallback.
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut())) }
}

/// Origin and size of the virtual desktop (all monitors).
fn virtual_desktop() -> (i32, i32, i32, i32) {
    // SAFETY: plain system metric queries.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

/// What a batch presses: (keys, pointer). Releases are never counted, so a
/// held button can always be let go, and volume and media keys go to Windows
/// whatever is in front.
fn presses(inputs: &[INPUT]) -> (bool, bool) {
    const PUSH: MOUSE_EVENT_FLAGS =
        MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_RIGHTDOWN | MOUSEEVENTF_MIDDLEDOWN | MOUSEEVENTF_WHEEL | MOUSEEVENTF_HWHEEL;
    let mut found = (false, false);
    for input in inputs {
        if input.r#type == INPUT_KEYBOARD {
            // SAFETY: the tag says which member of the union was written.
            let key = unsafe { input.Anonymous.ki };
            found.0 |= key.dwFlags & KEYEVENTF_KEYUP == 0 && !(0xAD..=0xB3).contains(&key.wVk);
        } else if input.r#type == INPUT_MOUSE {
            // SAFETY: as above.
            found.1 |= unsafe { input.Anonymous.mi }.dwFlags & PUSH != 0;
        }
    }
    found
}

/// The window belongs to this process and takes input (click-through overlays do not).
pub(super) fn is_kratos(window: HWND) -> bool {
    let mut process = 0;
    // SAFETY: plain queries; a stale or null handle just answers nothing.
    unsafe {
        GetWindowThreadProcessId(window, &mut process);
        process == GetCurrentProcessId() && GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT == 0
    }
}

/// KRATOS never presses its own controls: what it typed there would count as
/// the person at the keyboard (an approval, a setting).
fn refuse_own_window(inputs: &[INPUT]) -> Result<()> {
    let (keys, pointer) = presses(inputs);
    // SAFETY: plain queries with a local out-parameter.
    let under_pointer = || unsafe {
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        WindowFromPoint(at)
    };
    // SAFETY: no arguments.
    if (keys && is_kratos(unsafe { GetForegroundWindow() })) || (pointer && is_kratos(under_pointer())) {
        return Err(KratosError::Denied("that would press my own controls; only you can do that".into()));
    }
    Ok(())
}

/// Typing is running anything: a terminal, the Run box, `kratos` itself. So a
/// phone's task types nothing, whichever tool asked.
fn refuse_phone_typing(inputs: &[INPUT]) -> Result<()> {
    if presses(inputs).0 && autopilot::current() == Origin::Phone {
        return Err(KratosError::Denied("A phone cannot type on this PC. Approve this on the PC.".into()));
    }
    Ok(())
}

fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    refuse_phone_typing(inputs)?;
    refuse_own_window(inputs)?;
    // SAFETY: `inputs` is a valid slice of fully initialised INPUT structures.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err(KratosError::Denied(format!(
            "Windows rejected synthetic input ({}); an elevated window or the secure desktop may have focus",
            std::io::Error::last_os_error()
        )))
    }
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: KRATOS_SIGNATURE } },
    }
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: KRATOS_SIGNATURE } },
    }
}

fn scan_code(vk: u16) -> u16 {
    // SAFETY: pure keyboard-layout translation.
    unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_VSC, target_layout()) as u16 }
}

/// One key edge, remembered while the key is down.
fn key_edge(vk: u16, down: bool) -> Result<()> {
    let ext = if keys::is_extended(vk) { KEYEVENTF_EXTENDEDKEY } else { 0 };
    send(&[key_input(vk, scan_code(vk), if down { ext } else { ext | KEYEVENTF_KEYUP })])?;
    let mut held = held_keys();
    held.retain(|k| *k != vk);
    if down {
        held.push(vk);
    }
    Ok(())
}

/// Press `chord` key by key (asking `gate` before each), hold it for `hold`,
/// release in reverse order. What went down comes up however this ends: a
/// refused key, a Stop between two keys, or success.
fn play_chord(chord: &[u16], hold: Duration, gate: impl Fn() -> Result<()>, mut edge: impl FnMut(u16, bool) -> Result<()>) -> Result<()> {
    let mut down = 0;
    let mut outcome = Ok(());
    for &vk in chord {
        outcome = gate().and_then(|()| edge(vk, true));
        if outcome.is_err() {
            break;
        }
        down += 1;
    }
    if outcome.is_ok() {
        std::thread::sleep(hold);
    }
    for &vk in chord[..down].iter().rev() {
        outcome = outcome.and(edge(vk, false));
    }
    outcome
}

fn vk_down_up(vk: u16) -> [INPUT; 2] {
    let scan = scan_code(vk);
    let ext = if keys::is_extended(vk) { KEYEVENTF_EXTENDEDKEY } else { 0 };
    [key_input(vk, scan, ext), key_input(vk, scan, ext | KEYEVENTF_KEYUP)]
}

fn move_event(x: i32, y: i32, vd: (i32, i32, i32, i32)) -> INPUT {
    let nx = motion::normalize_axis(x, vd.0, vd.2);
    let ny = motion::normalize_axis(y, vd.1, vd.3);
    mouse_input(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)
}

/// Current pointer position in virtual-desktop pixels.
pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: writes into a local POINT.
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

/// Put the pointer exactly on (x, y) right now.
fn jump(x: i32, y: i32) -> Result<()> {
    hotkeys::note_synthetic_pointer(x, y);
    send(&[move_event(x, y, virtual_desktop())])?;
    // SAFETY: SetCursorPos takes virtual-desktop pixels; it corrects the
    // at most one-pixel rounding of the normalized move.
    unsafe { SetCursorPos(x, y) };
    Ok(())
}

/// Follow `path` at a steady cadence over `duration`, checking the safety
/// gate before every step.
fn follow(path: &[(i32, i32)], duration: Duration) -> Result<()> {
    let vd = virtual_desktop();
    let started = Instant::now();
    let step = duration / path.len().max(1) as u32;
    for (i, &(x, y)) in path.iter().enumerate() {
        check()?;
        hotkeys::note_synthetic_pointer(x, y);
        send(&[move_event(x, y, vd)])?;
        let due = started + step * (i as u32 + 1);
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
    }
    Ok(())
}

/// Move the pointer. `human`: an eased Bézier glide of ~120–260 ms (by
/// distance) at ~240 Hz; otherwise an instant jump. Returns elapsed ms.
pub fn move_to(x: i32, y: i32, human: bool) -> Result<u64> {
    check()?;
    let started = Instant::now();
    if human {
        let from = cursor_pos();
        let distance = motion::distance(from, (x, y));
        if distance >= 3.0 {
            let ms = motion::human_duration_ms(distance);
            let path = motion::bezier_path(from, (x, y), motion::steps_for(ms), 0.08);
            follow(&path, Duration::from_millis(ms))?;
        }
        hotkeys::note_synthetic_pointer(x, y);
        // SAFETY: pixel-exact landing after the glide.
        unsafe { SetCursorPos(x, y) };
    } else {
        jump(x, y)?;
    }
    Ok(started.elapsed().as_millis() as u64)
}

fn button_flags(button: Button) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS, u32) {
    match button {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 1),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 2),
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 4),
    }
}

/// Click `count` times (1 = click, 2 = double-click) at (x, y).
pub fn click(x: i32, y: i32, button: Button, count: u32) -> Result<()> {
    check()?;
    jump(x, y)?;
    let (down, up, _) = button_flags(button);
    // Well inside the double-click time so a double-click registers.
    // SAFETY: plain query of the user's double-click time.
    let gap = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() } / 8).clamp(15, 60));
    for i in 0..count.clamp(1, 3) {
        if i > 0 {
            std::thread::sleep(gap);
            check()?;
        }
        send(&[mouse_input(0, 0, 0, down), mouse_input(0, 0, 0, up)])?;
    }
    Ok(())
}

/// Press or release one button at the current position. Held buttons are
/// tracked and released automatically by the safety brakes.
pub fn button(button: Button, down: bool) -> Result<()> {
    let (down_flag, up_flag, bit) = button_flags(button);
    if down {
        check()?;
        send(&[mouse_input(0, 0, 0, down_flag)])?;
        HELD_BUTTONS.fetch_or(bit, Ordering::SeqCst);
    } else {
        // Releasing is always allowed, even while halted.
        send(&[mouse_input(0, 0, 0, up_flag)])?;
        HELD_BUTTONS.fetch_and(!bit, Ordering::SeqCst);
    }
    Ok(())
}

/// Release every key and mouse button Kratos holds. Called by the safety
/// brakes and by a soft Stop; returns how many were released. What Windows
/// refuses to release stays listed, so the next call tries it again.
pub fn release_held() -> usize {
    let held = HELD_BUTTONS.load(Ordering::SeqCst);
    let held_now: Vec<u16> = held_keys().clone();
    let mut released = 0;
    for vk in held_now.into_iter().rev() {
        if key_edge(vk, false).is_ok() {
            released += 1;
        }
    }
    for b in [Button::Left, Button::Right, Button::Middle] {
        let (_, up, bit) = button_flags(b);
        if held & bit != 0 && send(&[mouse_input(0, 0, 0, up)]).is_ok() {
            HELD_BUTTONS.fetch_and(!bit, Ordering::SeqCst);
            released += 1;
        }
    }
    released
}

/// Scroll at (x, y): `dy` > 0 scrolls up, `dx` > 0 scrolls right; 120 is one
/// notch. (0, 0) means "where the pointer is".
pub fn scroll(x: i32, y: i32, dx: i32, dy: i32) -> Result<()> {
    check()?;
    if (x, y) != (0, 0) {
        jump(x, y)?;
    }
    for (delta, flag) in [(dy, MOUSEEVENTF_WHEEL), (dx, MOUSEEVENTF_HWHEEL)] {
        for chunk in motion::wheel_chunks(delta) {
            check()?;
            send(&[mouse_input(0, 0, chunk as u32, flag)])?;
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    Ok(())
}

/// Press at `from`, glide to `to` over `duration_ms`, release.
pub fn drag(from: (i32, i32), to: (i32, i32), button_kind: Button, duration_ms: u64) -> Result<()> {
    check()?;
    jump(from.0, from.1)?;
    std::thread::sleep(Duration::from_millis(30));
    button(button_kind, true)?;
    std::thread::sleep(Duration::from_millis(40));
    let ms = duration_ms.clamp(60, 5_000);
    let path = motion::bezier_path(from, to, motion::steps_for(ms), 0.04);
    let glide = follow(&path, Duration::from_millis(ms));
    if glide.is_ok() {
        hotkeys::note_synthetic_pointer(to.0, to.1);
        // SAFETY: pixel-exact landing before the release.
        unsafe { SetCursorPos(to.0, to.1) };
        std::thread::sleep(Duration::from_millis(30));
    }
    // Always release, even when the brake interrupted the glide.
    let released = button(button_kind, false);
    glide.and(released)
}

/// Type text with Unicode key events (any layout, any script). Newlines and
/// tabs are sent as Enter and Tab. Returns the number of characters typed.
pub fn type_text(text: &str) -> Result<usize> {
    check()?;
    let count = text.chars().count();
    if count > MAX_TYPE_CHARS {
        return Err(KratosError::Denied(format!("text is too long to type ({count} characters, limit {MAX_TYPE_CHARS})")));
    }
    wait_for_free_modifiers()?;
    // the whole text goes to the window that has the keyboard now
    let window = windows_mgmt::keyboard_hwnd()?;
    let mut typed = 0;
    let send_there = |batch: &[INPUT], typed: usize| -> Result<()> {
        if windows_mgmt::keyboard_hwnd()? != window {
            return Err(KratosError::Denied(format!("typed {typed} of {count} characters, then another window came up")));
        }
        send(batch)
    };
    let mut in_batch = 0;
    let mut batch: Vec<INPUT> = Vec::with_capacity(64);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        in_batch += 1;
        match c {
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    batch.extend(vk_down_up(keys::VK_RETURN));
                }
            }
            '\n' => batch.extend(vk_down_up(keys::VK_RETURN)),
            '\t' => batch.extend(vk_down_up(keys::VK_TAB)),
            _ => {
                let mut units = [0u16; 2];
                for &unit in c.encode_utf16(&mut units).iter() {
                    batch.push(key_input(0, unit, KEYEVENTF_UNICODE));
                    batch.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
        // Small batches keep slow apps from dropping characters while a long
        // text still types in well under a second.
        if batch.len() >= 48 {
            send_there(&batch, typed)?;
            typed += std::mem::take(&mut in_batch);
            batch.clear();
            std::thread::sleep(Duration::from_millis(2));
            check()?;
        }
    }
    check()?;
    send_there(&batch, typed)?;
    Ok(count)
}

/// Resolve a key name to its virtual key plus the modifiers the current
/// keyboard layout needs to produce it (e.g. `?` = Shift + `/`).
fn resolve_key(name: &str) -> Result<Vec<u16>> {
    let mut chars = name.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if !ch.is_ascii_alphanumeric() && !ch.is_whitespace() && (ch as u32) <= 0xFFFF {
            // SAFETY: pure keyboard-layout translation of one UTF-16 unit.
            let scan = unsafe { VkKeyScanExW(ch as u16, target_layout()) };
            if scan != -1 {
                let vk = (scan & 0xFF) as u16;
                let shift_state = ((scan >> 8) & 0xFF) as u8;
                let mut out = Vec::new();
                if shift_state & 1 != 0 {
                    out.push(keys::VK_SHIFT);
                }
                if shift_state & 2 != 0 {
                    out.push(keys::VK_CONTROL);
                }
                if shift_state & 4 != 0 {
                    out.push(keys::VK_MENU);
                }
                out.push(vk);
                return Ok(out);
            }
        }
    }
    keys::vk_from_name(name).map(|vk| vec![vk]).ok_or_else(|| KratosError::Denied(format!("unknown key name `{name}`")))
}

/// Press and release one key (with any layout modifiers it needs).
pub fn press_key(name: &str) -> Result<()> {
    hotkey(&[name.to_string()])
}

/// Press a chord such as `["ctrl", "shift", "s"]` (a single entry may also
/// be a combo string like `"ctrl+shift+s"`): modifiers down, keys down, then
/// everything released in reverse order.
pub fn hotkey(names: &[String]) -> Result<()> {
    check()?;
    let names: Vec<String> =
        if names.len() == 1 && names[0].len() > 1 && names[0].contains('+') { keys::split_combo(&names[0]) } else { names.to_vec() };
    if names.is_empty() {
        return Err(KratosError::Denied("a hotkey needs at least one key".into()));
    }
    wait_for_free_modifiers()?;
    let mut vks = Vec::new();
    for name in &names {
        vks.extend(resolve_key(name)?);
    }
    let chord = keys::order_chord(&vks);
    let hold = Duration::from_millis(if chord.len() > 1 { 25 } else { 8 });
    play_chord(&chord, hold, check, key_edge)
}

/// Send a media or volume key.
pub fn media_key(action: MediaAction) -> Result<String> {
    check()?;
    send(&vk_down_up(keys::media_vk(action)))?;
    let label = match action {
        MediaAction::PlayPause => "play/pause",
        MediaAction::Next => "next track",
        MediaAction::Previous => "previous track",
        MediaAction::Stop => "stop",
        MediaAction::VolumeUp => "volume up",
        MediaAction::VolumeDown => "volume down",
        MediaAction::Mute => "mute toggle",
    };
    Ok(format!("media key sent: {label}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn run(chord: &[u16], stop_after: usize, refuse: Option<u16>) -> (bool, Vec<(u16, bool)>) {
        let (asked, log) = (Cell::new(0), RefCell::new(Vec::new()));
        let gate = || {
            asked.set(asked.get() + 1);
            if asked.get() > stop_after {
                return Err(halted());
            }
            Ok(())
        };
        let edge = |vk: u16, down: bool| {
            if down && refuse == Some(vk) {
                return Err(halted());
            }
            log.borrow_mut().push((vk, down));
            Ok(())
        };
        let ok = play_chord(chord, Duration::ZERO, gate, edge).is_ok();
        (ok, log.into_inner())
    }

    #[test]
    fn a_chord_releases_in_reverse_order() {
        let (ok, log) = run(&[17, 16, 83], 9, None);
        assert!(ok);
        assert_eq!(log, [(17, true), (16, true), (83, true), (83, false), (16, false), (17, false)]);
    }

    #[test]
    fn a_stop_or_refusal_mid_chord_leaves_nothing_held() {
        // Stop lands after the two modifiers: the letter is never pressed.
        let (ok, log) = run(&[17, 16, 83], 2, None);
        assert!(!ok);
        assert_eq!(log, [(17, true), (16, true), (16, false), (17, false)]);
        let (ok, log) = run(&[17, 83], 9, Some(83));
        assert!(!ok);
        assert_eq!(log, [(17, true), (17, false)]);
    }
}

#[cfg(test)]
mod own_window_tests {
    use super::*;

    #[test]
    fn a_phones_task_types_nothing() {
        let _phone = autopilot::enter(Origin::Phone);
        // F24: harmless even if the guard ever broke
        assert!(send(&[key_input(0x87, 0, 0)]).is_err());
        assert!(refuse_phone_typing(&[key_input(0x87, 0, KEYEVENTF_KEYUP)]).is_ok(), "releases go through");
    }

    #[test]
    fn the_motor_itself_sends_nothing_that_needs_a_hold() {
        // unapproved, whoever calls it: the gate is asked again right here
        let run = Action::Hotkey { keys: vec!["win+r".into()] };
        if windows_mgmt::keyboard_surface().is_ok() {
            assert!(permit(&run).is_err());
            assert!(permit(&Action::Key { key: "shift+delete".into() }).is_err());
        }
        let _approved = gate::approve();
        assert!(permit(&run).is_ok());
        let _elsewhere = gate::expect_window(1);
        assert!(permit(&run).is_err(), "keys for another window");
        assert!(permit(&Action::Scroll { x: 0, y: 0, dx: 0, dy: 1 }).is_ok());
    }

    #[test]
    fn only_presses_are_guarded() {
        let (left_down, left_up) = (mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN), mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP));
        assert_eq!(presses(&[key_input(0x0D, 0, 0)]), (true, false));
        assert_eq!(presses(&[key_input(0, u16::from(b'y'), KEYEVENTF_UNICODE)]), (true, false));
        assert_eq!(presses(&[left_down]), (false, true));
        assert_eq!(presses(&[left_up, key_input(0x0D, 0, KEYEVENTF_KEYUP)]), (false, false), "releases always go through");
        assert_eq!(presses(&[key_input(0xAF, 0, 0), mouse_input(5, 5, 0, MOUSEEVENTF_MOVE)]), (false, false), "volume and moves");
    }
}
