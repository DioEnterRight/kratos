//! `orb.json` persistence (position + colour) and the placement math of the
//! overlay window: corner placement in a monitor work area, keeping the orb on
//! screen and magnetic corner snapping after a drag.
//!
//! All coordinates are physical pixels in virtual-desktop space; rectangles are
//! `[left, top, right, bottom]` like Win32 `RECT`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// File name inside the KRATOS data directory.
pub const STORE_FILE: &str = "orb.json";
/// Gap between the orb window and the work-area edge (logical px).
pub const CORNER_MARGIN: f64 = 24.0;
/// Distance (logical px) within which a released orb snaps to a corner.
pub const SNAP_DISTANCE: f64 = 56.0;

/// Starting corner of the work area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::BottomRight, Corner::BottomLeft, Corner::TopRight, Corner::TopLeft];

    /// Parses `orb.corner`; unknown values fall back to bottom-right.
    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "bottom-left" => Corner::BottomLeft,
            "top-right" => Corner::TopRight,
            "top-left" => Corner::TopLeft,
            _ => Corner::BottomRight,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Corner::BottomRight => "bottom-right",
            Corner::BottomLeft => "bottom-left",
            Corner::TopRight => "top-right",
            Corner::TopLeft => "top-left",
        }
    }
}

/// Top-left position of a `size` window in `corner` of `work`, `margin` px from both edges.
pub fn corner_position(work: [i32; 4], size: (u32, u32), corner: Corner, margin: i32) -> [i32; 2] {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let left = work[0] + margin;
    let top = work[1] + margin;
    let right = work[2] - margin - w;
    let bottom = work[3] - margin - h;
    match corner {
        Corner::BottomRight => [right.max(work[0]), bottom.max(work[1])],
        Corner::BottomLeft => [left, bottom.max(work[1])],
        Corner::TopRight => [right.max(work[0]), top],
        Corner::TopLeft => [left, top],
    }
}

/// Moves `pos` so a `size` window lies fully inside `work` (when it fits).
pub fn clamp_into(work: [i32; 4], pos: [i32; 2], size: (u32, u32)) -> [i32; 2] {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let max_x = (work[2] - w).max(work[0]);
    let max_y = (work[3] - h).max(work[1]);
    [pos[0].clamp(work[0], max_x), pos[1].clamp(work[1], max_y)]
}

/// The corner position to snap to when the window rests within `threshold` px
/// of one (measured between the window and the corner slot), if any.
pub fn snap_target(work: [i32; 4], pos: [i32; 2], size: (u32, u32), margin: i32, threshold: i32) -> Option<[i32; 2]> {
    Corner::ALL
        .iter()
        .map(|c| corner_position(work, size, *c, margin))
        .map(|slot| {
            let dx = f64::from(slot[0] - pos[0]);
            let dy = f64::from(slot[1] - pos[1]);
            (slot, (dx * dx + dy * dy).sqrt())
        })
        .filter(|(_, d)| *d <= f64::from(threshold))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(slot, _)| slot)
}

/// Whether the centre of a `size` window at `pos` lies on one of `monitors`
/// (rects in virtual-desktop px). An empty list counts as visible.
pub fn position_visible(pos: [i32; 2], size: (u32, u32), monitors: &[[i32; 4]]) -> bool {
    if monitors.is_empty() {
        return true;
    }
    let cx = pos[0] + size.0 as i32 / 2;
    let cy = pos[1] + size.1 as i32 / 2;
    monitors.iter().any(|m| cx >= m[0] && cx < m[2] && cy >= m[1] && cy < m[3])
}

/// Where the orb belongs after the monitors changed: the place the owner gave it as soon
/// as that is on a screen again, else where it stands, else `corner` of the main screen.
pub fn place_after_change(
    current: [i32; 2],
    chosen: Option<[i32; 2]>,
    corner: [i32; 2],
    size: (u32, u32),
    monitors: &[[i32; 4]],
) -> [i32; 2] {
    match chosen {
        Some(at) if position_visible(at, size, monitors) => at,
        _ if position_visible(current, size, monitors) => current,
        _ => corner,
    }
}

/// `#RRGGBB` for an sRGB colour (components clamped to 0..1).
pub fn hex_color(color: [f32; 3]) -> String {
    let c = color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// Contents of `orb.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrbStore {
    pub version: u32,
    /// Window top-left (physical px) after the last drag.
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// Colour picked from the radial menu (`#RRGGBB`).
    pub color: Option<String>,
    /// `orb.color` from kratos.toml when the colour was picked: if the config
    /// changes later, the config wins again.
    pub config_color: Option<String>,
    /// `orb.corner` from kratos.toml when the position was saved.
    pub corner: Option<String>,
}

impl OrbStore {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(STORE_FILE)
    }

    /// Loads `orb.json`; a missing or unreadable file yields the defaults.
    pub fn load(data_dir: &Path) -> Self {
        let path = Self::path(data_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
                tracing::warn!(path = %path.display(), "ignoring unreadable orb.json: {err}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Writes `orb.json` atomically (temp file + rename).
    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let path = Self::path(data_dir);
        let tmp = path.with_extension("json.tmp");
        let mut doc = self.clone();
        doc.version = 1;
        let text = serde_json::to_string_pretty(&doc).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)
    }

    /// Effective orb colour: the menu pick, unless kratos.toml changed since.
    pub fn resolve_color(&self, config_color: [f32; 3]) -> [f32; 3] {
        let config_hex = hex_color(config_color);
        match (&self.color, &self.config_color) {
            (Some(picked), Some(base)) if base.eq_ignore_ascii_case(&config_hex) => {
                kratos_core::config::parse_hex_color(picked).unwrap_or(config_color)
            }
            _ => config_color,
        }
    }

    /// Saved position, unless kratos.toml's corner changed since it was saved.
    pub fn resolve_position(&self, corner: Corner) -> Option<[i32; 2]> {
        match (self.x, self.y, &self.corner) {
            (Some(x), Some(y), Some(saved)) if Corner::parse(saved) == corner => Some([x, y]),
            _ => None,
        }
    }

    pub fn remember_color(&mut self, color: [f32; 3], config_color: [f32; 3]) {
        self.color = Some(hex_color(color));
        self.config_color = Some(hex_color(config_color));
    }

    pub fn remember_position(&mut self, pos: [i32; 2], corner: Corner) {
        self.x = Some(pos[0]);
        self.y = Some(pos[1]);
        self.corner = Some(corner.as_str().to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: [i32; 4] = [0, 0, 1920, 1032]; // 1080p minus a 48 px taskbar

    #[test]
    fn corners_respect_the_margin() {
        let size = (264, 264);
        assert_eq!(corner_position(WORK, size, Corner::BottomRight, 36), [1920 - 36 - 264, 1032 - 36 - 264]);
        assert_eq!(corner_position(WORK, size, Corner::BottomLeft, 36), [36, 1032 - 36 - 264]);
        assert_eq!(corner_position(WORK, size, Corner::TopRight, 36), [1920 - 36 - 264, 36]);
        assert_eq!(corner_position(WORK, size, Corner::TopLeft, 36), [36, 36]);
        // A work area that does not start at the origin (taskbar on the left, second monitor).
        let shifted = [-2560, 60, 0, 1440];
        assert_eq!(corner_position(shifted, (176, 176), Corner::TopLeft, 24), [-2536, 84]);
        assert_eq!(corner_position(shifted, (176, 176), Corner::BottomRight, 24), [-200, 1240]);
        // Tiny work areas never push the window above/left of the area.
        assert_eq!(corner_position([0, 0, 100, 100], (176, 176), Corner::BottomRight, 24), [0, 0]);
    }

    #[test]
    fn corner_names_round_trip() {
        for c in Corner::ALL {
            assert_eq!(Corner::parse(c.as_str()), c);
        }
        assert_eq!(Corner::parse(" Top-Left "), Corner::TopLeft);
        assert_eq!(Corner::parse("middle"), Corner::BottomRight);
    }

    #[test]
    fn clamping_keeps_the_orb_on_screen() {
        assert_eq!(clamp_into(WORK, [1900, 1020], (176, 176)), [1920 - 176, 1032 - 176]);
        assert_eq!(clamp_into(WORK, [-50, -10], (176, 176)), [0, 0]);
        assert_eq!(clamp_into(WORK, [400, 300], (176, 176)), [400, 300]);
    }

    #[test]
    fn snapping_picks_the_nearest_corner_within_reach() {
        let size = (176, 176);
        let slot = corner_position(WORK, size, Corner::BottomRight, 24);
        assert_eq!(snap_target(WORK, [slot[0] - 20, slot[1] + 15], size, 24, 56), Some(slot));
        assert_eq!(snap_target(WORK, [900, 400], size, 24, 56), None);
        let tl = corner_position(WORK, size, Corner::TopLeft, 24);
        assert_eq!(snap_target(WORK, [tl[0] + 3, tl[1] + 3], size, 24, 56), Some(tl));
    }

    #[test]
    fn visibility_uses_the_window_centre() {
        let monitors = [[0, 0, 1920, 1080], [1920, 0, 3840, 1080]];
        assert!(position_visible([1800, 900], (176, 176), &monitors));
        assert!(position_visible([1850, 100], (176, 176), &monitors), "straddling two monitors is fine");
        assert!(!position_visible([5000, 100], (176, 176), &monitors), "a monitor that was unplugged");
        assert!(!position_visible([100, -400], (176, 176), &monitors));
        assert!(position_visible([5000, 100], (176, 176), &[]));

        // the owner's place is on the second monitor; it is unplugged, then plugged in again
        let (size, corner) = ((176, 176), [1720, 840]);
        let chosen = Some([2500, 300]);
        let one = [monitors[0]];
        assert_eq!(place_after_change([2500, 300], chosen, corner, size, &one), corner);
        assert_eq!(place_after_change(corner, chosen, corner, size, &[monitors[0], [1920, 0, 3840, 1080]]), [2500, 300]);
        assert_eq!(place_after_change([400, 400], None, corner, size, &one), [400, 400], "still on screen: left alone");
    }

    #[test]
    fn hex_colours_round_trip() {
        assert_eq!(hex_color([0.0, 0.898, 1.0]), "#00E5FF");
        assert_eq!(hex_color([2.0, -1.0, 0.5]), "#FF0080");
        let parsed = kratos_core::config::parse_hex_color(&hex_color([0.2, 0.4, 0.6])).unwrap();
        assert!((parsed[0] - 0.2).abs() < 0.003 && (parsed[2] - 0.6).abs() < 0.003);
    }

    #[test]
    fn store_round_trips_through_orb_json() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(OrbStore::load(dir.path()), OrbStore::default(), "missing file = defaults");
        let mut store = OrbStore::default();
        store.remember_position([1500, 820], Corner::BottomRight);
        store.remember_color([1.0, 0.0, 0.0], [0.0, 0.898, 1.0]);
        store.save(dir.path()).unwrap();
        let loaded = OrbStore::load(dir.path());
        assert_eq!(loaded.version, 1);
        assert_eq!(loaded.x, Some(1500));
        assert_eq!(loaded.color.as_deref(), Some("#FF0000"));
        assert_eq!(loaded.resolve_position(Corner::BottomRight), Some([1500, 820]));
        assert_eq!(loaded.resolve_color([0.0, 0.898, 1.0]), [1.0, 0.0, 0.0]);
        assert!(!dir.path().join("orb.json.tmp").exists(), "temp file renamed away");
    }

    #[test]
    fn config_edits_win_over_stale_picks() {
        let mut store = OrbStore::default();
        store.remember_color([0.2, 1.0, 0.45], [0.0, 0.898, 1.0]);
        store.remember_position([10, 10], Corner::TopLeft);
        // kratos.toml still says cyan → the menu pick (green) wins.
        assert_eq!(store.resolve_color([0.0, 0.898, 1.0]), kratos_core::config::parse_hex_color("#33FF73").unwrap());
        // The user edited kratos.toml to gold → the config wins.
        assert_eq!(store.resolve_color([1.0, 0.76, 0.24]), [1.0, 0.76, 0.24]);
        // The corner changed in kratos.toml → the saved position is dropped.
        assert_eq!(store.resolve_position(Corner::BottomRight), None);
        assert_eq!(store.resolve_position(Corner::TopLeft), Some([10, 10]));
    }

    #[test]
    fn corrupt_files_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(STORE_FILE), "{ not json").unwrap();
        assert_eq!(OrbStore::load(dir.path()), OrbStore::default());
        std::fs::write(dir.path().join(STORE_FILE), r##"{"x": 5, "color": "#zzzzzz", "config_color": "#00E5FF"}"##).unwrap();
        let store = OrbStore::load(dir.path());
        assert_eq!(store.x, Some(5));
        assert_eq!(store.resolve_color([0.0, 0.898, 1.0]), [0.0, 0.898, 1.0], "bad hex keeps the config colour");
        assert_eq!(store.resolve_position(Corner::BottomRight), None, "half a position is no position");
    }
}
