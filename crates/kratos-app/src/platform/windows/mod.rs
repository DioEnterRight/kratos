//! Native Windows 11 backend (compiled only for `cfg(windows)`).
//!
//! Pure Win32/WinRT through `windows-sys`/`windows`: no PowerShell, no
//! Python, no web view. Modules:
//!
//! * `input` — the `SendInput` motor (virtual-desktop pointer with Bézier
//!   glides, buttons, wheel, Unicode typing, chords, media keys);
//! * `windows_mgmt` — window list/focus/minimize/maximize/close/tile,
//!   whole-desktop tiling, monitors with DPI scale;
//! * `hotkeys` — wake hotkey, double-Esc kill switch, physical takeover brake;
//! * `capture` — GDI capture with the cursor, fast PNG;
//! * `power` — plans/overlays, battery, lock, sleep, graceful shutdown;
//! * `shell` — `ShellExecuteExW` launching with App Paths/PATH resolution;
//! * `console`, `system`, `clipboard`, `secrets` (DPAPI);
//! * Contract G media modules: `ocr`, `camera`, `media`, `tts`, `audio`, `wlan`.
//!
//! [`system_control`] is the JSON dispatcher behind `NativeHooks`.

pub mod access;
mod appsfolder;
mod audio;
mod camera;
mod capture;
mod clipboard;
pub mod console;
pub mod crashdump;
mod deskwin;
pub mod hotkeys;
mod input;
mod media;
mod ocr;
pub mod onecore_tts;
mod pointat;
mod power;
pub(crate) mod secrets;
mod sense;
pub use sense::{watch_clipboard, ClipboardWatch};
mod shell;
pub mod speech_rec;
mod sysctl;
mod system;
pub mod triggers;
pub mod tts;
pub(crate) mod uia;
mod windows_mgmt;
mod winwatch;
mod wlan;
pub mod zorder;

pub(crate) use crate::platform::logic::wide;
pub use shell::shell_open;
pub use system::{accept_requests, activate_existing_hud, claim_hud_instance, exclude_from_capture, message_box, set_startup};
// test builds keep the stop latch per thread (platform::TEST_STOP)
#[cfg(not(test))]
pub use system::{global_stop_active, set_global_stop};
pub use winwatch::watch_window;

use crate::platform::logic::{keys, layout, power as power_logic};
use base64::Engine as _;
use kratos_actions::{CameraFrame, PlatformHooks, PortableHooks};
use kratos_core::{Action, Button, HealthCheck, KratosError, Result};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// Open camera `index`, grab `frames` frames `interval_ms` apart, release it.
pub fn camera_capture(index: u32, frames: u32, interval_ms: u64) -> Result<Vec<CameraFrame>> {
    camera::capture(index, frames.clamp(1, 120), interval_ms.min(60_000))
}

fn require_str<'a>(arg: &'a Value, key: &str) -> Result<&'a str> {
    arg.get(key).and_then(Value::as_str).ok_or_else(|| KratosError::Denied(format!("`{key}` must be a string")))
}

fn require_i32(arg: &Value, key: &str) -> Result<i32> {
    arg.get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64)))
        .map(|v| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
        .ok_or_else(|| KratosError::Denied(format!("`{key}` must be a number")))
}

fn button_name(button: Button) -> &'static str {
    match button {
        Button::Left => "left",
        Button::Right => "right",
        Button::Middle => "middle",
    }
}

fn volume(arg: &Value) -> Result<Value> {
    if let Some(set) = arg.get("set") {
        let percent = set
            .as_u64()
            .or_else(|| set.as_f64().map(|f| f.max(0.0).round() as u64))
            .ok_or_else(|| KratosError::Denied("`set` must be a percentage".into()))?
            .min(100) as u8;
        let now = audio::set_volume(percent)?;
        return Ok(json!({ "summary": format!("volume set to {now}%"), "percent": now }));
    }
    if let Some(mute) = arg.get("mute") {
        // `null` toggles.
        let muted = audio::set_mute(mute.as_bool())?;
        return Ok(json!({ "summary": if muted { "audio muted" } else { "audio unmuted" }, "muted": muted }));
    }
    let (percent, muted) = audio::volume()?;
    Ok(json!({ "percent": percent, "muted": muted, "device": audio::default_device_name().unwrap_or_default() }))
}

/// Sleep for `ms`, waking early (with an error) if a safety brake fires.
fn wait(ms: u64) -> Result<()> {
    let until = Instant::now() + Duration::from_millis(ms.min(60_000));
    loop {
        if hotkeys::input_blocked() {
            return Err(KratosError::Denied("wait interrupted by the safety brake".into()));
        }
        let now = Instant::now();
        if now >= until {
            return Ok(());
        }
        std::thread::sleep((until - now).min(Duration::from_millis(50)));
    }
}

/// Execute one `kratos_core::Action`. The capability engine has asked the
/// safety gate and approved this thread; without that approval only what
/// needs no hold runs ([`input::permit`]).
fn act(base: &PortableHooks, raw: &Value) -> Result<Value> {
    let action: Action = serde_json::from_value(raw.clone()).map_err(|e| KratosError::Denied(format!("invalid action: {e}")))?;
    input::permit(&action)?;
    let summary = match action {
        Action::Move { x, y } => {
            let ms = input::move_to(x, y, true)?;
            format!("pointer moved to {x}, {y} in {ms} ms")
        }
        Action::Click { x, y, button } => {
            input::click(x, y, button, 1)?;
            format!("{}-click at {x}, {y}", button_name(button))
        }
        Action::DoubleClick { x, y, button } => {
            input::click(x, y, button, 2)?;
            format!("{} double-click at {x}, {y}", button_name(button))
        }
        Action::ButtonDown { button } => {
            input::button(button, true)?;
            format!("{} button held", button_name(button))
        }
        Action::ButtonUp { button } => {
            input::button(button, false)?;
            format!("{} button released", button_name(button))
        }
        Action::Scroll { x, y, dx, dy } => {
            input::scroll(x, y, dx, dy)?;
            format!("scrolled by {dx}, {dy}")
        }
        Action::Drag { from_x, from_y, to_x, to_y, button, duration_ms } => {
            input::drag((from_x, from_y), (to_x, to_y), button, duration_ms)?;
            format!("dragged from {from_x}, {from_y} to {to_x}, {to_y}")
        }
        Action::Type { text } => {
            let n = input::type_text(&text)?;
            format!("typed {n} characters")
        }
        Action::Key { key } => {
            input::press_key(&key)?;
            format!("pressed {key}")
        }
        Action::Hotkey { keys } => {
            input::hotkey(&keys)?;
            format!("pressed {}", keys.join("+"))
        }
        Action::Wait { ms } => {
            wait(ms)?;
            format!("waited {} ms", ms.min(60_000))
        }
        Action::FocusWindow { title } => windows_mgmt::control(&title, "focus", None)?,
        Action::MinimizeWindow { title } => windows_mgmt::control(&title, "minimize", None)?,
        Action::MaximizeWindow { title } => windows_mgmt::control(&title, "maximize", None)?,
        Action::CloseWindow { title } => windows_mgmt::control(&title, "close", None)?,
        Action::TileWindow { title, zone } => windows_mgmt::control(&title, "tile", Some(layout::zone_label(zone)))?,
        Action::ClipboardWrite { text } => clipboard::set_text(&text)?,
        Action::ClipboardRead => {
            let text = clipboard::get_text()?;
            return Ok(json!({ "summary": format!("clipboard holds {} characters", text.chars().count()), "text": text }));
        }
        Action::Media { action } => input::media_key(action)?,
        Action::OpenApp { app, args } => shell::shell_open(&app, &args)?,
        Action::Shell { command, cwd } => base.run_shell(&command, cwd.as_deref())?,
        Action::FileDelete { .. } | Action::FileMove { .. } => {
            return Err(KratosError::Denied(
                "file operations run through the capability engine (file manager), which applies the trash and confirmation rules".into(),
            ));
        }
        Action::Capability { id, .. } => {
            return Err(KratosError::Denied(format!("capability `{id}` runs through the capability engine, not the input backend")));
        }
    };
    Ok(json!({ "summary": summary }))
}

fn capture_json(arg: &Value) -> Result<Value> {
    let with_cursor = arg.get("cursor").and_then(Value::as_bool).unwrap_or(true);
    let frame = match arg.get("monitor").and_then(Value::as_u64) {
        Some(index) => capture::capture_monitor(index as usize, with_cursor)?,
        None => capture::capture_primary(with_cursor)?,
    };
    let png = capture::encode_png(&frame)?;
    Ok(json!({
        "width": frame.width,
        "height": frame.height,
        "png_base64": base64::engine::general_purpose::STANDARD.encode(&png),
        "captured_ms": frame.captured_ms,
        "cursor": [frame.cursor.0, frame.cursor.1],
        "origin": [frame.origin.0, frame.origin.1],
    }))
}

/// The system alert sound ("attention": exclamation, "notice": asterisk),
/// e.g. when a CAPTCHA needs the user.
fn beep(arg: &Value) -> Result<Value> {
    use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONASTERISK, MB_ICONEXCLAMATION};
    let kind = arg.get("kind").and_then(Value::as_str).unwrap_or("attention");
    let style = if kind == "notice" { MB_ICONASTERISK } else { MB_ICONEXCLAMATION };
    // SAFETY: MessageBeep takes a plain flag and only queues the sound.
    if unsafe { MessageBeep(style) } == 0 {
        return Err(KratosError::Backend(format!("MessageBeep failed: {}", std::io::Error::last_os_error())));
    }
    Ok(json!({ "summary": "beeped" }))
}

/// JSON dispatcher behind `NativeHooks::system_control` (Contract B).
pub fn system_control(base: &PortableHooks, op: &str, arg: &Value) -> Result<Value> {
    system::ensure_dpi_awareness();
    match op {
        "speak" => {
            if arg.get("stop").and_then(Value::as_bool) == Some(true) {
                tts::stop_speaking()?;
                return Ok(json!({ "summary": "speech stopped" }));
            }
            let text = require_str(arg, "text")?;
            let hint = arg.get("voice").and_then(Value::as_str).unwrap_or("");
            Ok(json!({ "summary": tts::speak(text, hint)? }))
        }
        "release_input" => Ok(json!({ "summary": format!("released {} held keys/buttons", input::release_held()) })),
        "stop_speaking" => {
            tts::stop_speaking()?;
            Ok(json!({ "summary": "speech stopped" }))
        }
        "voices" => Ok(json!(tts::voices()?)),
        "beep" => beep(arg),
        "media" => {
            let action = keys::parse_media_action(arg).ok_or_else(|| KratosError::Denied(format!("invalid media action: {arg}")))?;
            Ok(json!({ "summary": input::media_key(action)? }))
        }
        "now_playing" => media::now_playing(),
        "volume" => volume(arg),
        "power_plan" => Ok(json!({ "summary": power::set_plan(arg.get("performance").and_then(Value::as_bool).unwrap_or(false))? })),
        "power_plan_state" => power::plan_state(),
        "power_plan_restore" => Ok(json!({ "summary": power::restore_plan(arg)? })),
        "trim_working_set" => Ok(json!({ "summary": power::trim_working_set()? })),
        "lock" => Ok(json!({ "summary": power::lock()? })),
        "power_state" => power::power_state(require_str(arg, "state")?),
        "battery" => power::battery(),
        "list_windows" => Ok(json!(windows_mgmt::list_windows())),
        "apps_folder" => appsfolder::list(),
        "window_control" => {
            let title = arg.get("title").and_then(Value::as_str).unwrap_or("active");
            let operation = require_str(arg, "operation")?;
            let zone = arg.get("zone").and_then(Value::as_str);
            let summary = match arg.get("hwnd").and_then(Value::as_i64).filter(|h| *h != 0) {
                Some(hwnd) => windows_mgmt::control_hwnd(hwnd, title, operation, zone)?,
                None => windows_mgmt::control(title, operation, zone)?,
            };
            Ok(json!({ "summary": summary }))
        }
        "close_app_windows" => {
            input::check()?;
            Ok(json!({ "asked": windows_mgmt::close_app(require_str(arg, "image")?) }))
        }
        "input_target" => windows_mgmt::input_target(arg),
        "focus_hwnd" => windows_mgmt::focus_hwnd(arg.get("hwnd").and_then(Value::as_i64).unwrap_or(0)),
        "find_window" => windows_mgmt::find_window(arg.get("title").and_then(Value::as_str).unwrap_or("active")),
        "front_monitor" => Ok(json!({ "index": windows_mgmt::front_monitor() })),
        "monitors" => Ok(json!(windows_mgmt::monitors())),
        "tile_all" => windows_mgmt::tile_all(arg.get("layout").and_then(Value::as_str).unwrap_or("grid")),
        "act" => act(base, arg),
        "pointer_move" => {
            let (x, y) = (require_i32(arg, "x")?, require_i32(arg, "y")?);
            let human = arg.get("human").and_then(Value::as_bool).unwrap_or(true);
            let ms = input::move_to(x, y, human)?;
            Ok(json!({ "summary": format!("pointer moved to {x}, {y}"), "x": x, "y": y, "ms": ms }))
        }
        "cursor" => {
            let (x, y) = input::cursor_pos();
            Ok(json!({ "x": x, "y": y }))
        }
        "clipboard" => match arg.get("op").and_then(Value::as_str).unwrap_or("get") {
            "get" | "read" => Ok(json!({ "text": clipboard::get_text()? })),
            "set" | "write" => Ok(json!({ "summary": clipboard::set_text(require_str(arg, "text")?)? })),
            other => Err(KratosError::Denied(format!("unknown clipboard op `{other}` (get, set)"))),
        },
        "capture_screen" => capture_json(arg),
        "pixel_probe" => {
            let (x, y) = (require_i32(arg, "x")?, require_i32(arg, "y")?);
            let (w, h) = (require_i32(arg, "w")?, require_i32(arg, "h")?);
            let (area, grid) = capture::pixel_probe(x, y, w, h)?;
            Ok(json!({ "rect": [area.x, area.y, area.w, area.h], "grid": grid }))
        }
        "ocr" => {
            // the screen of the window the owner works in, unless one is named
            let index = arg.get("monitor").and_then(Value::as_u64).map_or_else(windows_mgmt::front_monitor, |i| i as usize);
            // No cursor: it would hide the text under it.
            let frame = capture::capture_monitor(index, false)?;
            let mut read = ocr::recognize_bgra(&frame.bgra, frame.width, frame.height)?;
            if let Value::Object(map) = &mut read {
                // boxes are inside this frame; add the origin for desktop pixels
                let (x, y) = windows_mgmt::monitor_origin(index);
                map.insert("monitor".into(), json!(index));
                map.insert("origin".into(), json!([x, y]));
            }
            Ok(read)
        }
        "camera_devices" => Ok(json!({ "devices": camera::devices()? })),
        "wlan_scan" => wlan::scan(),
        "locale" => Ok(Value::String(system::locale()?)),
        "startup" => {
            let enabled = arg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let exe = arg
                .get("exe")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| std::env::current_exe().ok().map(|p| p.display().to_string()))
                .unwrap_or_else(|| "kratos.exe".into());
            Ok(json!({ "summary": set_startup(&exe, enabled)? }))
        }
        "secret_store" => Ok(json!({ "summary": secrets::store(require_str(arg, "name")?, require_str(arg, "value")?)? })),
        "secret_load" => {
            let name = require_str(arg, "name")?;
            Ok(json!({ "name": name, "value": secrets::load(name)? }))
        }
        "secret_remove" => Ok(json!({ "summary": secrets::remove(require_str(arg, "name")?)? })),
        "desk_windows" => deskwin::list(arg.get("detail").and_then(Value::as_bool).unwrap_or(false)),
        "desk_place" => deskwin::place(arg),
        "desk_focus" => deskwin::focus(arg),
        "desk_close" => deskwin::close(arg),
        "recycle" => deskwin::recycle(require_str(arg, "path")?),
        "element_at" => pointat::element_at(require_i32(arg, "x")?, require_i32(arg, "y")?),
        "ui_target" => uia::ui_target(),
        "ui_snapshot" => uia::ui_snapshot(arg),
        "ui_act" => uia::ui_act(arg),
        "ui_probe" => uia::ui_probe(arg),
        "brightness" => sysctl::brightness(arg),
        "theme" => sysctl::theme(arg),
        "radio" => sysctl::radio(arg),
        "mic_mute" => {
            let was = audio::capture_muted()?;
            if arg.get("read").and_then(Value::as_bool) == Some(true) {
                return Ok(json!({ "muted": was }));
            }
            let muted = audio::set_capture_mute(arg.get("mute").and_then(Value::as_bool))?;
            Ok(json!({ "muted": muted, "was": was, "summary": if muted { "microphone muted" } else { "microphone live" } }))
        }
        "notification_state" => sysctl::notification_state(),
        "input_idle" => sense::input_idle(),
        "active_app_window" => sense::active_app_window(),
        "place_window" => sense::place_window(arg),
        "audio_devices" => {
            let list = audio::endpoints()?;
            Ok(json!(list.iter().map(|(name, output)| json!({ "name": name, "output": output })).collect::<Vec<_>>()))
        }
        "bt_batteries" => {
            let list = sysctl::bluetooth_batteries();
            Ok(json!(list.iter().map(|(name, pct)| json!({ "name": name, "percent": pct })).collect::<Vec<_>>()))
        }
        other => base.system_control(other, arg),
    }
}

/// Per-feature checks for `kratos doctor`.
pub fn platform_checks() -> Vec<HealthCheck> {
    system::ensure_dpi_awareness();
    let mut checks = Vec::new();

    let monitors = windows_mgmt::monitors();
    if monitors.is_empty() {
        checks.push(HealthCheck::warn("displays", "Displays", "no display detected (headless or locked session?)"));
    } else {
        let list: Vec<String> = monitors
            .iter()
            .map(|m| {
                format!("{}x{} @{:.0}%{}", m.bounds.width, m.bounds.height, m.scale * 100.0, if m.primary { " (primary)" } else { "" })
            })
            .collect();
        checks.push(HealthCheck::ok("displays", "Displays", format!("{} display(s): {}", monitors.len(), list.join(", "))));
    }

    checks.push(match capture::capture_primary(false) {
        Ok(f) => HealthCheck::ok(
            "capture",
            "Screen capture",
            format!("GDI capture {}x{} in {:.0} ms (HUD excluded from capture)", f.width, f.height, f.captured_ms),
        ),
        Err(e) => HealthCheck::warn("capture", "Screen capture", e.to_string()),
    });

    checks.push(HealthCheck::ok(
        "input",
        "Input motor",
        "SendInput across the virtual desktop: Bézier glides, clicks, drags, wheel, Unicode typing, chords; halts on the safety brakes",
    ));

    checks.push(match hotkeys::wake_status() {
        Some(_) if !hotkeys::is_running() => HealthCheck::warn(
            "hotkeys",
            "Global hotkeys",
            "the safety hooks are not installed: double Esc cannot stop KRATOS; use Stop in the HUD",
        ),
        Some((label, true)) => {
            let renewed = match hotkeys::times_renewed() {
                0 => String::new(),
                n => format!(" (Windows dropped the hooks {n} times; renewed)"),
            };
            HealthCheck::ok("hotkeys", "Global hotkeys", format!("{label} wake registered; double-Esc kill switch armed{renewed}"))
        }

        Some((label, false)) => HealthCheck::warn(
            "hotkeys",
            "Global hotkeys",
            format!("{label} is taken by another app (watched via hook); double-Esc kill switch armed"),
        ),
        None if hotkeys::is_running() => HealthCheck::ok("hotkeys", "Global hotkeys", "listener running"),
        None => HealthCheck::ok("hotkeys", "Global hotkeys", "wake hotkey, double-Esc kill switch and takeover brake start with the HUD"),
    });

    checks.push(match tts::voices() {
        Ok(v) if !v.is_empty() => HealthCheck::ok(
            "speech",
            "Speech (SAPI)",
            format!("{} voice(s): {}", v.len(), v.iter().take(3).cloned().collect::<Vec<_>>().join(", ")),
        ),
        Ok(_) => HealthCheck::warn("speech", "Speech (SAPI)", "no voices installed (Settings > Time & language > Speech)"),
        Err(e) => HealthCheck::warn("speech", "Speech (SAPI)", e.to_string()),
    });

    checks.push(match audio::volume() {
        Ok((percent, muted)) => {
            let device = audio::default_device_name().unwrap_or_else(|_| "default output".into());
            HealthCheck::ok("audio", "Audio output", format!("{device} at {percent}%{}", if muted { " (muted)" } else { "" }))
        }
        Err(e) => HealthCheck::warn("audio", "Audio output", e.to_string()),
    });

    checks.push(if ocr::available() {
        HealthCheck::ok("ocr", "Screen OCR", "Windows.Media.Ocr ready")
    } else {
        HealthCheck::warn("ocr", "Screen OCR", "no OCR language is installed (Settings > Time & language > Language & region)")
    });

    checks.push(match camera::devices() {
        Ok(d) if !d.is_empty() => {
            HealthCheck::ok("camera", "Camera", format!("{} camera(s): {} (opened only on request)", d.len(), d.join(", ")))
        }
        Ok(_) => HealthCheck::warn("camera", "Camera", "no camera found"),
        Err(e) => HealthCheck::warn("camera", "Camera", e.to_string()),
    });

    checks.push(match media::now_playing() {
        Ok(v) => {
            let title = v.get("title").and_then(Value::as_str).unwrap_or("");
            HealthCheck::ok(
                "media",
                "Media sessions",
                if title.is_empty() { "GSMTC ready (nothing playing)".to_string() } else { format!("now playing: {title}") },
            )
        }
        Err(e) => HealthCheck::warn("media", "Media sessions", e.to_string()),
    });

    let plan = power::active_plan_name().unwrap_or_else(|| "unknown plan".into());
    let battery = power::battery().map(|v| power_logic::battery_summary(&v)).unwrap_or_else(|e| e.to_string());
    checks.push(HealthCheck::ok("power", "Power", format!("{plan} · {battery}")));

    checks.push(HealthCheck::ok("wlan", "Wi-Fi scan", "native WLAN API, on demand (airspace sentinel)"));
    checks.push(match system::locale() {
        Ok(l) => HealthCheck::ok("locale", "Locale", l),
        Err(e) => HealthCheck::warn("locale", "Locale", e.to_string()),
    });
    checks.push(HealthCheck::ok(
        "secrets",
        "DPAPI secret store",
        format!("%APPDATA%\\Kratos\\secrets ({})", if secrets::available() { "available" } else { "APPDATA not set" }),
    ));
    checks.push(HealthCheck::ok("clipboard", "Clipboard", "Unicode text read/write"));
    checks.push(match uia::available() {
        Ok(()) => HealthCheck::ok("uia", "UI Automation", "element grounding ready (MTA worker, cached walks, WinEvent invalidation)"),
        Err(e) => HealthCheck::warn("uia", "UI Automation", e),
    });
    checks
}
