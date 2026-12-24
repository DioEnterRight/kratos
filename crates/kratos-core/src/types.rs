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
    Move {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: Button,
    },
    DoubleClick {
        x: i32,
        y: i32,
        #[serde(default)]
        button: Button,
    },
    ButtonDown {
        #[serde(default)]
        button: Button,
    },
    ButtonUp {
        #[serde(default)]
        button: Button,
    },
    Scroll {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
    },
    Drag {
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        #[serde(default)]
        button: Button,
        #[serde(default = "default_duration_ms")]
        duration_ms: u64,
    },
    Type {
        text: String,
    },
    Key {
        key: String,
    },
    Hotkey {
        keys: Vec<String>,
    },
    Wait {
        ms: u64,
    },
    FocusWindow {
        title: String,
    },
    MinimizeWindow {
        title: String,
    },
    MaximizeWindow {
        title: String,
    },
    CloseWindow {
        title: String,
    },
    TileWindow {
        title: String,
        #[serde(default)]
        zone: TileZone,
    },
    OpenApp {
        app: String,
        #[serde(default)]
        args: Vec<String>,
    },
    Shell {
        command: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    ClipboardWrite {
        text: String,
    },
    ClipboardRead,
    FileDelete {
        path: String,
        #[serde(default)]
        permanent: bool,
    },
    FileMove {
        from: String,
        to: String,
    },
    Media {
        action: MediaAction,
    },
    /// Run one of the 53 native capabilities. The capability engine decides
    /// whether a specific invocation is destructive and needs confirmation.
    Capability {
        id: String,
        #[serde(default)]
        args: serde_json::Value,
        #[serde(default)]
        summary: String,
    },
}

fn default_duration_ms() -> u64 {
    120
}

/// The assistant's visible state. The HUD shaders receive [`AssistantMode::code`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AssistantMode {
    #[default]
    Idle,
    Listening,
    Thinking,
    Executing,
    Halted,
    Speaking,
}

impl AssistantMode {
    pub const ALL: [AssistantMode; 6] = [Self::Idle, Self::Listening, Self::Thinking, Self::Executing, Self::Speaking, Self::Halted];

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "idle" | "standby" => Some(Self::Idle),
            "listening" | "listen" => Some(Self::Listening),
            "thinking" | "think" => Some(Self::Thinking),
            "executing" | "execute" | "working" => Some(Self::Executing),
            "halted" | "stopped" | "halt" => Some(Self::Halted),
            "speaking" | "speak" => Some(Self::Speaking),
            _ => None,
        }
    }

    /// Shader code: 0 idle, 1 listening, 2 thinking, 3 executing, 4 halted, 5 speaking.
    pub fn code(self) -> f32 {
        match self {
            Self::Idle => 0.0,
            Self::Listening => 1.0,
            Self::Thinking => 2.0,
            Self::Executing => 3.0,
            Self::Halted => 4.0,
            Self::Speaking => 5.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "STANDBY",
            Self::Listening => "LISTENING",
            Self::Thinking => "THINKING",
            Self::Executing => "EXECUTING",
            Self::Halted => "HALTED",
            Self::Speaking => "SPEAKING",
        }
    }
}

/// A physical display in virtual-desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct MonitorInfo {
    pub index: usize,
    pub bounds: Rect,
    /// The area not covered by the taskbar.
    pub work: Rect,
    pub primary: bool,
    pub scale: f32,
}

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
            Action::OpenApp { app, args } if args.is_empty() => format!("Open application {app}"),
            Action::OpenApp { app, args } => format!("Open application {app} with arguments {}", args.join(" ")),
            Action::Shell { command, .. } => format!("Run command: {command}"),
            Action::ClipboardWrite { text } => format!("Write {} characters to clipboard", text.chars().count()),
            Action::ClipboardRead => "Read clipboard".into(),
            Action::FileDelete { path, permanent } => format!("{} {path}", if *permanent { "Permanently delete" } else { "Move to trash" }),
            Action::FileMove { from, to } => format!("Move {from} to {to}"),
            Action::Media { action } => format!("Media: {action:?}"),
            Action::Capability { id, summary, .. } => {
                if summary.trim().is_empty() {
                    format!("Run capability {id}")
                } else {
                    summary.clone()
                }
            }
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
    /// Virtual-desktop position of the frame's top-left pixel (the captured
    /// display's real origin, so frame pixels map back to desktop pixels).
    #[serde(default)]
    pub origin: (i32, i32),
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

/// One mark on the click-through overlay, in physical virtual-desktop px.
/// `color` is `#RRGGBB`, `#RGB` or a colour name ([`crate::ink::parse_color`]);
/// left out, the orb's accent is used. Every field added after the first
/// three shapes is optional, so older JSON keeps deserializing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum OverlayShape {
    Box {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// A ring around `(x, y)`; `ry` (vertical radius) makes it an ellipse.
    Circle {
        x: i32,
        y: i32,
        radius: i32,
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ry: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Arrow {
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// A freehand pen stroke through `points`; `width` is the pen in px (default 4).
    Stroke {
        points: Vec<[i32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// Handwritten text; `(x, y)` is the top-left of the line, `size` its height in px (default 26).
    Text {
        x: i32,
        y: i32,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// A translucent marker-pen swipe over a rectangle.
    Highlight {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// A pen line under something, from `(x, y)` rightwards over `width`.
    Underline {
        x: i32,
        y: i32,
        width: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Clear,
}

impl OverlayShape {
    /// The shape's colour as written (`None` = the orb accent).
    pub fn color(&self) -> Option<&str> {
        match self {
            Self::Box { color, .. }
            | Self::Circle { color, .. }
            | Self::Arrow { color, .. }
            | Self::Stroke { color, .. }
            | Self::Text { color, .. }
            | Self::Highlight { color, .. }
            | Self::Underline { color, .. } => color.as_deref(),
            Self::Clear => None,
        }
    }

    /// The label drawn next to the shape, if any.
    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Box { label, .. }
            | Self::Circle { label, .. }
            | Self::Arrow { label, .. }
            | Self::Highlight { label, .. }
            | Self::Underline { label, .. } => label.as_deref(),
            Self::Stroke { .. } | Self::Text { .. } | Self::Clear => None,
        }
    }

    /// The point the shape is about (where its label and monitor are chosen).
    pub fn anchor(&self) -> [i32; 2] {
        match self {
            Self::Box { x, y, width, height, .. } | Self::Highlight { x, y, width, height, .. } => [x + width / 2, y + height / 2],
            Self::Circle { x, y, .. } | Self::Text { x, y, .. } => [*x, *y],
            Self::Arrow { to_x, to_y, .. } => [*to_x, *to_y],
            Self::Stroke { points, .. } => points.first().copied().unwrap_or([0, 0]),
            Self::Underline { x, y, width, .. } => [x + width / 2, *y],
            Self::Clear => [0, 0],
        }
    }
}

/// The shapes that stay on screen: `Clear` drops everything before it, and
/// only the last [`MAX_MARKS`] shapes are kept.
pub fn visible_marks(shapes: Vec<OverlayShape>) -> Vec<OverlayShape> {
    let start = shapes.iter().rposition(|s| matches!(s, OverlayShape::Clear)).map_or(0, |i| i + 1);
    let kept: Vec<OverlayShape> = shapes.into_iter().skip(start).collect();
    let skip = kept.len().saturating_sub(MAX_MARKS);
    kept.into_iter().skip(skip).collect()
}

/// Most marks on screen at once (more is noise, not guidance).
pub const MAX_MARKS: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SystemSnapshot {
    pub cpu_percent: f32,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub swap_used_mb: u64,
    pub process_count: usize,
    pub uptime_secs: u64,
    pub download_kbps: f64,
    pub upload_kbps: f64,
    /// Per-core usage (0..100), used by the HUD telemetry ring.
    #[serde(default)]
    pub cpu_cores: Vec<f32>,
    /// Used and total space across fixed disks, in GB.
    #[serde(default)]
    pub disk_used_gb: f64,
    #[serde(default)]
    pub disk_total_gb: f64,
}

impl SystemSnapshot {
    pub fn memory_fraction(&self) -> f32 {
        if self.memory_total_mb == 0 {
            0.0
        } else {
            (self.memory_used_mb as f64 / self.memory_total_mb as f64) as f32
        }
    }

    pub fn disk_fraction(&self) -> f32 {
        if self.disk_total_gb <= 0.0 {
            0.0
        } else {
            (self.disk_used_gb / self.disk_total_gb) as f32
        }
    }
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
    /// The invocation is held for a local, hardware-gated confirmation.
    pub fn pending(view: ConfirmView) -> Self {
        let summary = format!("Awaiting your confirmation in the HUD: {}", view.summary);
        Self { ok: false, summary, data: serde_json::to_value(&view).unwrap_or_default(), needs_confirmation: true }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_after_the_last_clear_stay_and_are_capped() {
        let dot = |x: i32| OverlayShape::Circle { x, y: 0, radius: 4, label: None, ry: None, color: None };
        assert!(visible_marks(vec![]).is_empty());
        assert!(visible_marks(vec![dot(1), OverlayShape::Clear]).is_empty());
        assert_eq!(visible_marks(vec![dot(1), OverlayShape::Clear, dot(2)]), vec![dot(2)]);
        let many: Vec<OverlayShape> = (0..20).map(dot).collect();
        let kept = visible_marks(many);
        assert_eq!(kept.len(), MAX_MARKS);
        assert_eq!(kept[0], dot(8), "the newest marks win");
    }

    #[test]
    fn older_marks_json_still_deserializes_and_new_shapes_round_trip() {
        let old: Vec<OverlayShape> = serde_json::from_value(serde_json::json!([
            {"shape": "box", "x": 1, "y": 2, "width": 3, "height": 4, "label": "hi"},
            {"shape": "circle", "x": 5, "y": 6, "radius": 7, "label": null},
            {"shape": "arrow", "from_x": 0, "from_y": 0, "to_x": 9, "to_y": 9},
            {"shape": "clear"}
        ]))
        .unwrap();
        assert_eq!(old[0], OverlayShape::Box { x: 1, y: 2, width: 3, height: 4, label: Some("hi".into()), color: None });
        assert_eq!(old[1], OverlayShape::Circle { x: 5, y: 6, radius: 7, label: None, ry: None, color: None });
        assert!(matches!(old[2], OverlayShape::Arrow { to_x: 9, label: None, color: None, .. }));
        assert_eq!(old[3], OverlayShape::Clear);
        // an uncoloured shape writes exactly the old fields (old readers keep working)
        let wire = serde_json::to_value(&old[0]).unwrap();
        assert!(wire.get("color").is_none(), "{wire}");
        let new: Vec<OverlayShape> = serde_json::from_value(serde_json::json!([
            {"shape": "stroke", "points": [[1, 2], [3, 4]], "color": "red"},
            {"shape": "text", "x": 10, "y": 20, "text": "look", "size": 30.0},
            {"shape": "highlight", "x": 0, "y": 0, "width": 50, "height": 12, "color": "#ff0"},
            {"shape": "underline", "x": 0, "y": 14, "width": 50}
        ]))
        .unwrap();
        assert_eq!(new[0].color(), Some("red"));
        assert_eq!(new[1].anchor(), [10, 20]);
        assert_eq!(new[3].anchor(), [25, 14]);
        for s in &new {
            let back: OverlayShape = serde_json::from_value(serde_json::to_value(s).unwrap()).unwrap();
            assert_eq!(&back, s);
        }
    }

    #[test]
    fn assistant_modes_parse_and_map_to_shader_codes() {
        assert_eq!(AssistantMode::parse("LISTENING"), Some(AssistantMode::Listening));
        assert_eq!(AssistantMode::parse("stopped"), Some(AssistantMode::Halted));
        assert_eq!(AssistantMode::parse("nonsense"), None);
        let codes: Vec<f32> = AssistantMode::ALL.iter().map(|m| m.code()).collect();
        let mut unique = codes.clone();
        unique.sort_by(f32::total_cmp);
        unique.dedup();
        assert_eq!(codes.len(), unique.len());
        assert_eq!(AssistantMode::Halted.code(), 4.0);
    }

    #[test]
    fn capability_action_roundtrips_and_summarises() {
        let action: Action = serde_json::from_value(serde_json::json!({
            "type": "capability", "id": "process_manager", "args": {"op": "kill", "pid": 42}, "summary": "End chrome.exe (pid 42)"
        }))
        .unwrap();
        assert_eq!(action.summary(), "End chrome.exe (pid 42)");
        let bare: Action = serde_json::from_value(serde_json::json!({"type": "capability", "id": "purge_protocol"})).unwrap();
        assert_eq!(bare.summary(), "Run capability purge_protocol");
    }

    #[test]
    fn snapshot_fractions_are_safe() {
        let snap = SystemSnapshot {
            memory_used_mb: 4096,
            memory_total_mb: 16384,
            disk_used_gb: 250.0,
            disk_total_gb: 1000.0,
            ..Default::default()
        };
        assert!((snap.memory_fraction() - 0.25).abs() < 1e-6);
        assert!((snap.disk_fraction() - 0.25).abs() < 1e-6);
        assert_eq!(SystemSnapshot::default().memory_fraction(), 0.0);
    }
}
