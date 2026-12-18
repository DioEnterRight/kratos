use serde::{Deserialize, Serialize};

/// A rectangle in physical desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TileZone {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
    Center,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// One low-level desktop operation. These are the only operations the model and
/// MCP clients can ask the motor to perform directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Move { x: i32, y: i32 },
    Click { x: i32, y: i32, #[serde(default)] button: Button },
    DoubleClick { x: i32, y: i32, #[serde(default)] button: Button },
    ButtonDown { #[serde(default)] button: Button },
    ButtonUp { #[serde(default)] button: Button },
    Scroll { x: i32, y: i32, dx: i32, dy: i32 },
    Drag { from_x: i32, from_y: i32, to_x: i32, to_y: i32, #[serde(default)] button: Button, #[serde(default = "default_duration_ms")] duration_ms: u64 },
    Type { text: String },
    Key { key: String },
    Hotkey { keys: Vec<String> },
    Wait { ms: u64 },
    FocusWindow { title: String },
    MinimizeWindow { title: String },
    MaximizeWindow { title: String },
    CloseWindow { title: String },
    TileWindow { title: String, #[serde(default)] zone: TileZone },
    OpenApp { app: String, #[serde(default)] args: Vec<String> },
    Shell { command: String, #[serde(default)] cwd: Option<String> },
    ClipboardWrite { text: String },
    ClipboardRead,
    FileDelete { path: String, #[serde(default)] permanent: bool },
    FileMove { from: String, to: String },
    Media { action: MediaAction },
}

fn default_duration_ms() -> u64 { 120 }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    PlayPause,
    Next,
    Previous,
    Stop,
    VolumeUp,
    VolumeDown,
    Mute,
}

impl Action {
    /// A short human-readable summary shown in the HUD and confirmation pill.
    pub fn summary(&self) -> String {
        match self {
            Action::Move { x, y } => format!("Move pointer to {x}, {y}"),
            Action::Click { x, y, button } => format!("{button:?}-click at {x}, {y}"),
            Action::DoubleClick { x, y, .. } => format!("Double-click at {x}, {y}"),
            Action::ButtonDown { button } => format!("Hold {button:?} mouse button"),
            Action::ButtonUp { button } => format!("Release {button:?} mouse button"),
            Action::Scroll { x, y, dx, dy } => format!("Scroll at {x}, {y} by {dx}, {dy}"),
            Action::Drag { from_x, from_y, to_x, to_y, .. } => format!("Drag ({from_x}, {from_y}) to ({to_x}, {to_y})"),
            Action::Type { text } => format!("Type {} characters", text.chars().count()),
            Action::Key { key } => format!("Press {key}"),
            Action::Hotkey { keys } => format!("Press {}", keys.join("+")),
            Action::Wait { ms } => format!("Wait {ms} ms"),
            Action::FocusWindow { title } => format!("Focus window matching \"{title}\""),
            Action::MinimizeWindow { title } => format!("Minimize window matching \"{title}\""),
            Action::MaximizeWindow { title } => format!("Maximize window matching \"{title}\""),
            Action::CloseWindow { title } => format!("Close window matching \"{title}\""),
            Action::TileWindow { title, zone } => format!("Tile window matching \"{title}\" to {zone:?}"),
            Action::OpenApp { app, .. } => format!("Open application {app}"),
            Action::Shell { command, .. } => format!("Run command: {command}"),
            Action::ClipboardWrite { text } => format!("Write {} characters to clipboard", text.chars().count()),
            Action::ClipboardRead => "Read clipboard".into(),
            Action::FileDelete { path, permanent } => format!("{} {path}", if *permanent { "Permanently delete" } else { "Move to trash" }),
            Action::FileMove { from, to } => format!("Move {from} to {to}"),
            Action::Media { action } => format!("Media: {action:?}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WindowInfo {
    pub title: String,
    pub app: String,
    pub rect: Rect,
    pub focused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub revision: u64,
    pub monitor_index: usize,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub cursor: (i32, i32),
    pub active_window: Option<WindowInfo>,
    pub monitors: Vec<Rect>,
    pub captured_ms: f32,
    /// PNG bytes. The MCP layer base64-encodes this; the HUD sends it to the model.
    #[serde(skip)]
    pub png: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActOutcome {
    pub ok: bool,
    pub summary: String,
    pub elapsed_ms: f32,
    pub revision: u64,
    pub pending_confirmation: Option<ConfirmView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmView {
    pub id: String,
    pub summary: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum OverlayShape {
    Box { x: i32, y: i32, width: i32, height: i32, label: Option<String> },
    Circle { x: i32, y: i32, radius: i32, label: Option<String> },
    Arrow { from_x: i32, from_y: i32, to_x: i32, to_y: i32, label: Option<String> },
    Clear,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SystemSnapshot {
    pub cpu_percent: f32,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub swap_used_mb: u64,
    pub process_count: usize,
    pub uptime_secs: u64,
    pub download_kbps: f64,
    pub upload_kbps: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StreamStats {
    pub stream: String,
    pub frames: u64,
    pub p50_ms: f32,
    pub p95_ms: f32,
    pub max_ms: f32,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HealthLevel {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheck {
    pub id: String,
    pub label: String,
    pub level: HealthLevel,
    pub detail: String,
}

impl HealthCheck {
    pub fn ok(id: impl Into<String>, label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), level: HealthLevel::Ok, detail: detail.into() }
    }
    pub fn warn(id: impl Into<String>, label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), level: HealthLevel::Warn, detail: detail.into() }
    }
    pub fn fail(id: impl Into<String>, label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), level: HealthLevel::Fail, detail: detail.into() }
    }
}

/// Result returned by a native workstation capability.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityOutcome {
    pub ok: bool,
    pub summary: String,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub needs_confirmation: bool,
}

impl CapabilityOutcome {
    pub fn ok(summary: impl Into<String>) -> Self {
        Self { ok: true, summary: summary.into(), data: serde_json::Value::Null, needs_confirmation: false }
    }
    pub fn with_data(summary: impl Into<String>, data: serde_json::Value) -> Self {
        Self { ok: true, summary: summary.into(), data, needs_confirmation: false }
    }
    pub fn error(summary: impl Into<String>) -> Self {
        Self { ok: false, summary: summary.into(), data: serde_json::Value::Null, needs_confirmation: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStatus {
    pub mode: crate::safety::SafetyMode,
    pub revision: u64,
    pub pending_confirmation: Option<ConfirmView>,
    pub capabilities: usize,
    pub engine: String,
    pub model: String,
    pub memory_entries: u64,
}
