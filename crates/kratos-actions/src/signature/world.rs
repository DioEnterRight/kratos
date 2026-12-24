//! Windows on the desktop as the signature features see them, and the few
//! native operations they need. Every call goes through
//! [`PlatformHooks::system_control`], so tests run on a scripted desktop.

use crate::host::PlatformHooks;
use kratos_core::{KratosError, MonitorInfo, Rect, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How a window is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WinState {
    #[default]
    Normal,
    Minimized,
    Maximized,
}

/// One application window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Win {
    /// The native window handle: stable for the life of the window.
    pub id: u64,
    pub pid: u32,
    /// Executable file name, e.g. `chrome.exe`.
    pub app: String,
    /// Full executable path, empty when it cannot be read.
    pub exe: String,
    pub title: String,
    /// The visible frame; the restore frame while minimised or maximised.
    pub rect: Rect,
    pub state: WinState,
    pub focused: bool,
    /// Folder shown by an Explorer window (only when asked for).
    pub folder: String,
    /// Address of a browser window, when it could be read (only when asked for).
    pub url: String,
}

impl Win {
    /// Lowercase executable name without `.exe`.
    pub fn stem(&self) -> String {
        let lower = self.app.to_ascii_lowercase();
        lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
    }

    /// The title shows the usual "not saved yet" marks.
    pub fn unsaved(&self) -> bool {
        let t = self.title.trim();
        t.starts_with('*') || t.starts_with('●') || t.starts_with('•') || t.ends_with('*') || t.contains(" * ") || t.contains(" ● ")
    }

    /// What a person calls this window: `Chrome`, `Notepad`, the folder name.
    pub fn name(&self) -> String {
        app_name(&self.app, &self.title)
    }

    /// The same window as before (handles are reused, so check the process too).
    pub fn is(&self, other: &Win) -> bool {
        self.id == other.id && self.pid == other.pid
    }

    /// The window without what it shows (title, folder, address): identity and
    /// place are all a record kept on disk needs.
    pub fn bare(&self) -> Win {
        Win { title: self.name(), folder: String::new(), url: String::new(), ..self.clone() }
    }

    /// Still where `other` says it was. A maximised window keeps its restore
    /// frame on the screen it fills, so that frame tells the screens apart.
    pub fn same_place(&self, other: &Win) -> bool {
        self.state == other.state && (self.state == WinState::Minimized || near(self.rect, other.rect))
    }
}

/// Two frames that only differ by the invisible borders Windows adds.
pub fn near(a: Rect, b: Rect) -> bool {
    a.x.abs_diff(b.x) <= 16 && a.y.abs_diff(b.y) <= 16 && a.width.abs_diff(b.width) <= 24 && a.height.abs_diff(b.height) <= 24
}

/// `msedge.exe` → `Edge`, `notepad.exe` → `Notepad`.
pub fn app_name(app: &str, title: &str) -> String {
    let lower = app.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    let known = match stem {
        "msedge" => "Edge",
        "chrome" => "Chrome",
        "firefox" => "Firefox",
        "code" => "VS Code",
        "explorer" => "File Explorer",
        "winword" => "Word",
        "excel" => "Excel",
        "powerpnt" => "PowerPoint",
        "windowsterminal" => "Terminal",
        "applicationframehost" => "",
        "" => "",
        _ => return capital(stem),
    };
    if known.is_empty() {
        let last = title.rsplit(" - ").next().unwrap_or(title).trim();
        return if last.is_empty() { "that window".into() } else { crate::host::truncate(last, 40) };
    }
    known.to_string()
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// What is under one point of the screen. Never carries a field's contents.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spot {
    pub x: i32,
    pub y: i32,
    /// The application window there, if any (not the desktop).
    pub window: Option<Win>,
    /// The point is on one of KRATOS's own surfaces.
    pub own: bool,
    /// Accessible name of the control, empty for password fields.
    pub name: String,
    /// Control type in plain words: `button`, `link`, `file`, `text field`.
    pub kind: String,
    /// The file or folder under the pointer (Explorer and the desktop).
    pub path: String,
    /// The folder a drop there would land in.
    pub folder: String,
    /// The address of a link under the pointer.
    pub url: String,
    pub password: bool,
}

fn parse<T: serde::de::DeserializeOwned>(v: Value, what: &str) -> Result<T> {
    serde_json::from_value(v).map_err(|e| KratosError::Backend(format!("bad {what}: {e}")))
}

/// Application windows, front to back. `detail` also reads Explorer folders
/// and browser addresses (slower; only when saving or opening a desk).
pub fn windows(hooks: &dyn PlatformHooks, detail: bool) -> Result<Vec<Win>> {
    parse(hooks.system_control("desk_windows", &json!({ "detail": detail }))?, "window list")
}

/// Move a window and set how it is shown. `None` leaves that part alone.
pub fn place(hooks: &dyn PlatformHooks, id: u64, rect: Option<Rect>, state: Option<WinState>) -> Result<()> {
    hooks.system_control("desk_place", &json!({ "id": id, "rect": rect, "state": state })).map(|_| ())
}

/// Bring a window to the front; an error when Windows kept another one there.
pub fn focus(hooks: &dyn PlatformHooks, id: u64) -> Result<()> {
    let seen = hooks.system_control("desk_focus", &json!({ "id": id }))?;
    if seen.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(KratosError::Denied("Windows kept another window in front".into()));
    }
    Ok(())
}

/// Ask a window to close (the app may still ask to save).
pub fn close(hooks: &dyn PlatformHooks, id: u64) -> Result<()> {
    hooks.system_control("desk_close", &json!({ "id": id })).map(|_| ())
}

/// Send a file or folder to the Recycle Bin. Errors when the drive has none,
/// so the caller can keep it somewhere else; never deletes for good.
pub fn recycle(hooks: &dyn PlatformHooks, path: &std::path::Path) -> Result<()> {
    hooks.system_control("recycle", &json!({ "path": path })).map(|_| ())
}

pub fn element_at(hooks: &dyn PlatformHooks, x: i32, y: i32) -> Result<Spot> {
    parse(hooks.system_control("element_at", &json!({ "x": x, "y": y }))?, "element")
}

/// Where the pointer is now.
pub fn cursor(hooks: &dyn PlatformHooks) -> Option<(i32, i32)> {
    let v = hooks.system_control("cursor", &Value::Null).ok()?;
    Some((v.get("x")?.as_i64()? as i32, v.get("y")?.as_i64()? as i32))
}

/// The monitor holding the point, or the primary one.
pub fn monitor_of(monitors: &[MonitorInfo], x: i32, y: i32) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|m| {
            let b = m.bounds;
            x >= b.x
                && y >= b.y
                && i64::from(x) < i64::from(b.x) + i64::from(b.width)
                && i64::from(y) < i64::from(b.y) + i64::from(b.height)
        })
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or_else(|| monitors.first())
}

/// The centre of a frame.
pub fn centre(r: Rect) -> (i32, i32) {
    (r.x.saturating_add((r.width / 2) as i32), r.y.saturating_add((r.height / 2) as i32))
}

/// `r` shrunk and shifted so it lies inside `area`.
pub fn clamp_into(r: Rect, area: Rect) -> Rect {
    let width = r.width.min(area.width).max(1);
    let height = r.height.min(area.height).max(1);
    let max_x = area.x + (area.width - width) as i32;
    let max_y = area.y + (area.height - height) as i32;
    Rect { x: r.x.clamp(area.x, max_x), y: r.y.clamp(area.y, max_y), width, height }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_marks_and_clamping() {
        let w = |app: &str, title: &str| Win { app: app.into(), title: title.into(), ..Win::default() };
        assert_eq!(w("msedge.exe", "x").name(), "Edge");
        assert_eq!(w("notepad.exe", "x").name(), "Notepad");
        assert_eq!(w("ApplicationFrameHost.exe", "Display - Settings").name(), "Settings");
        assert!(w("a.exe", "*notes.txt - Notepad").unsaved());
        assert!(w("Code.exe", "● main.rs - app").unsaved());
        assert!(!w("a.exe", "notes.txt - Notepad").unsaved());
        let area = Rect { x: 0, y: 0, width: 1000, height: 800 };
        let big = Rect { x: -50, y: 700, width: 4000, height: 300 };
        assert_eq!(clamp_into(big, area), Rect { x: 0, y: 500, width: 1000, height: 300 });
        assert_eq!(centre(area), (500, 400));
    }
}
