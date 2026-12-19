//! Window tiling geometry: snap zones, grid/column layouts and DWM frame
//! compensation. All rectangles are virtual-desktop pixels.

use kratos_core::{Rect, TileZone};

/// A rectangle with signed size, convenient for layout arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// From Win32 `RECT` edges.
    pub fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { x: left, y: top, w: right - left, h: bottom - top }
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    #[cfg(test)]
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    #[cfg(test)]
    pub fn contains(&self, p: (i32, i32)) -> bool {
        p.0 >= self.x && p.0 < self.right() && p.1 >= self.y && p.1 < self.bottom()
    }

    pub fn to_rect(self) -> Rect {
        Rect { x: self.x, y: self.y, width: self.w.max(0) as u32, height: self.h.max(0) as u32 }
    }
}

/// Parse a zone name: `left`, `top-right`, `upper left`, `centre`, ...
pub fn parse_zone(name: &str) -> Option<TileZone> {
    let key: String = name.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).collect::<String>().to_lowercase();
    Some(match key.as_str() {
        "left" | "lefthalf" | "west" => TileZone::Left,
        "right" | "righthalf" | "east" => TileZone::Right,
        "top" | "tophalf" | "upper" | "north" => TileZone::Top,
        "bottom" | "bottomhalf" | "lower" | "south" => TileZone::Bottom,
        "center" | "centre" | "middle" => TileZone::Center,
        "topleft" | "upperleft" | "northwest" => TileZone::TopLeft,
        "topright" | "upperright" | "northeast" => TileZone::TopRight,
        "bottomleft" | "lowerleft" | "southwest" => TileZone::BottomLeft,
        "bottomright" | "lowerright" | "southeast" => TileZone::BottomRight,
        _ => return None,
    })
}

/// Human label for a zone ("top left").
pub fn zone_label(zone: TileZone) -> &'static str {
    match zone {
        TileZone::Left => "left",
        TileZone::Right => "right",
        TileZone::Top => "top",
        TileZone::Bottom => "bottom",
        TileZone::Center => "center",
        TileZone::TopLeft => "top left",
        TileZone::TopRight => "top right",
        TileZone::BottomLeft => "bottom left",
        TileZone::BottomRight => "bottom right",
    }
}

/// The rectangle of a snap zone inside a monitor's work area. Halves and
/// quarters split on integer boundaries so neighbours never overlap or leave
/// a gap; `center` is a comfortable 64% × 72% window.
pub fn zone_area(work: Area, zone: TileZone) -> Area {
    let half_w = work.w / 2;
    let half_h = work.h / 2;
    let (l, r) = (Area::new(work.x, work.y, half_w, work.h), Area::new(work.x + half_w, work.y, work.w - half_w, work.h));
    match zone {
        TileZone::Left => l,
        TileZone::Right => r,
        TileZone::Top => Area::new(work.x, work.y, work.w, half_h),
        TileZone::Bottom => Area::new(work.x, work.y + half_h, work.w, work.h - half_h),
        TileZone::TopLeft => Area::new(work.x, work.y, half_w, half_h),
        TileZone::TopRight => Area::new(work.x + half_w, work.y, work.w - half_w, half_h),
        TileZone::BottomLeft => Area::new(work.x, work.y + half_h, half_w, work.h - half_h),
        TileZone::BottomRight => Area::new(work.x + half_w, work.y + half_h, work.w - half_w, work.h - half_h),
        TileZone::Center => {
            let (w, h) = (work.w * 64 / 100, work.h * 72 / 100);
            Area::new(work.x + (work.w - w) / 2, work.y + (work.h - h) / 2, w, h)
        }
    }
}

/// How `tile_all` arranges the windows of one monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridLayout {
    /// Near-square grid; the last row stretches to fill the width.
    Grid,
    /// Side-by-side full-height columns (wraps to two rows above 4 windows).
    Columns,
    /// Stacked full-width rows (wraps to two columns above 4 windows).
    Rows,
}

impl GridLayout {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "" | "grid" | "auto" | "tile" | "tiles" => Some(Self::Grid),
            "columns" | "column" | "cols" | "vertical" | "side_by_side" | "side-by-side" => Some(Self::Columns),
            "rows" | "row" | "horizontal" | "stacked" | "stack" => Some(Self::Rows),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Columns => "columns",
            Self::Rows => "rows",
        }
    }
}

/// Split `total` pixels starting at `start` into `n` integer spans that
/// cover the range exactly.
fn spans(start: i32, total: i32, n: usize) -> Vec<(i32, i32)> {
    let n = n.max(1) as i64;
    (0..n)
        .map(|i| {
            let a = start as i64 + total as i64 * i / n;
            let b = start as i64 + total as i64 * (i + 1) / n;
            (a as i32, (b - a) as i32)
        })
        .collect()
}

/// `rows` rows where row `r` holds `per_row[r]` cells, each row full width.
fn rows_of(work: Area, per_row: &[usize]) -> Vec<Area> {
    let mut out = Vec::new();
    for (r, (y, h)) in spans(work.y, work.h, per_row.len()).into_iter().enumerate() {
        for (x, w) in spans(work.x, work.w, per_row[r]) {
            out.push(Area::new(x, y, w, h));
        }
    }
    out
}

/// Distribute `n` cells over `lines` lines as evenly as possible, extra
/// cells going to the first lines.
fn distribute(n: usize, lines: usize) -> Vec<usize> {
    let lines = lines.clamp(1, n.max(1));
    (0..lines).map(|i| n / lines + usize::from(i < n % lines)).collect()
}

/// Cell rectangles for `n` windows on one monitor, in reading order.
pub fn grid_areas(work: Area, n: usize, layout: GridLayout) -> Vec<Area> {
    if n == 0 {
        return Vec::new();
    }
    match layout {
        GridLayout::Grid => {
            let cols = (n as f64).sqrt().ceil() as usize;
            let rows = n.div_ceil(cols);
            // Full rows first, the remainder stretched across the last row.
            let mut per_row = vec![cols; rows];
            let last = n - cols * (rows - 1);
            per_row[rows - 1] = last;
            rows_of(work, &per_row)
        }
        GridLayout::Columns => {
            let lines = if n > 4 { 2 } else { 1 };
            rows_of(work, &distribute(n, lines))
        }
        GridLayout::Rows => {
            if n > 4 {
                // Two columns of stacked rows.
                let per_col = distribute(n, 2);
                let mut out = Vec::new();
                for (c, (x, w)) in spans(work.x, work.w, 2).into_iter().enumerate() {
                    for (y, h) in spans(work.y, work.h, per_col[c]) {
                        out.push(Area::new(x, y, w, h));
                    }
                }
                out
            } else {
                spans(work.y, work.h, n).into_iter().map(|(y, h)| Area::new(work.x, y, work.w, h)).collect()
            }
        }
    }
}

/// Windows 10/11 windows have invisible resize borders: `GetWindowRect`
/// includes them, the visible frame (`DWMWA_EXTENDED_FRAME_BOUNDS`) does not.
/// Expand `target` by those margins so the *visible* frame lands on it.
pub fn compensate_frame(target: Area, window_rect: Area, visible_frame: Area) -> Area {
    let left = (visible_frame.x - window_rect.x).clamp(0, 32);
    let top = (visible_frame.y - window_rect.y).clamp(0, 32);
    let right = (window_rect.right() - visible_frame.right()).clamp(0, 32);
    let bottom = (window_rect.bottom() - visible_frame.bottom()).clamp(0, 32);
    Area::new(target.x - left, target.y - top, target.w + left + right, target.h + top + bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total_area(areas: &[Area]) -> i64 {
        areas.iter().map(|a| a.w as i64 * a.h as i64).sum()
    }

    fn overlaps(a: &Area, b: &Area) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    fn assert_exact_tiling(work: Area, areas: &[Area]) {
        assert_eq!(total_area(areas), work.w as i64 * work.h as i64, "{areas:?}");
        for (i, a) in areas.iter().enumerate() {
            assert!(a.x >= work.x && a.y >= work.y && a.right() <= work.right() && a.bottom() <= work.bottom(), "{a:?} outside {work:?}");
            for b in &areas[i + 1..] {
                assert!(!overlaps(a, b), "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn zones_parse_from_loose_names() {
        assert_eq!(parse_zone("left"), Some(TileZone::Left));
        assert_eq!(parse_zone("Top-Right"), Some(TileZone::TopRight));
        assert_eq!(parse_zone("upper left"), Some(TileZone::TopLeft));
        assert_eq!(parse_zone("bottom_right"), Some(TileZone::BottomRight));
        assert_eq!(parse_zone("centre"), Some(TileZone::Center));
        assert_eq!(parse_zone("diagonal"), None);
        assert_eq!(zone_label(TileZone::BottomLeft), "bottom left");
    }

    #[test]
    fn halves_and_quarters_tile_the_work_area_exactly() {
        // Odd sizes and a negative origin (monitor left of the primary).
        let work = Area::new(-1921, 7, 1921, 1033);
        assert_exact_tiling(work, &[zone_area(work, TileZone::Left), zone_area(work, TileZone::Right)]);
        assert_exact_tiling(work, &[zone_area(work, TileZone::Top), zone_area(work, TileZone::Bottom)]);
        assert_exact_tiling(
            work,
            &[
                zone_area(work, TileZone::TopLeft),
                zone_area(work, TileZone::TopRight),
                zone_area(work, TileZone::BottomLeft),
                zone_area(work, TileZone::BottomRight),
            ],
        );
    }

    #[test]
    fn center_zone_is_centred_inside_the_work_area() {
        let work = Area::new(0, 0, 2560, 1400);
        let c = zone_area(work, TileZone::Center);
        assert_eq!((c.w, c.h), (1638, 1008));
        let (cx, cy) = c.center();
        assert!((cx - 1280).abs() <= 1 && (cy - 700).abs() <= 1);
    }

    #[test]
    fn grid_layouts_cover_the_monitor_without_overlap() {
        let work = Area::new(0, 0, 1920, 1040);
        for layout in [GridLayout::Grid, GridLayout::Columns, GridLayout::Rows] {
            for n in 1..=13 {
                let areas = grid_areas(work, n, layout);
                assert_eq!(areas.len(), n, "{layout:?} {n}");
                assert_exact_tiling(work, &areas);
            }
        }
        assert!(grid_areas(work, 0, GridLayout::Grid).is_empty());
    }

    #[test]
    fn grid_shapes_match_expectations() {
        let work = Area::new(0, 0, 1200, 800);
        let three = grid_areas(work, 3, GridLayout::Grid);
        // 2 columns: two cells on top, one stretched cell below.
        assert_eq!(three[0], Area::new(0, 0, 600, 400));
        assert_eq!(three[2], Area::new(0, 400, 1200, 400));
        let cols = grid_areas(work, 3, GridLayout::Columns);
        assert!(cols.iter().all(|a| a.h == 800));
        let rows = grid_areas(work, 2, GridLayout::Rows);
        assert!(rows.iter().all(|a| a.w == 1200));
        assert_eq!(GridLayout::parse("COLUMNS"), Some(GridLayout::Columns));
        assert_eq!(GridLayout::parse(""), Some(GridLayout::Grid));
        assert_eq!(GridLayout::parse("spiral"), None);
    }

    #[test]
    fn frame_compensation_adds_invisible_borders() {
        // Typical Windows 11 window: 7 px invisible borders left/right/bottom.
        let window = Area::new(93, 100, 1014, 707);
        let visible = Area::new(100, 100, 1000, 700);
        let target = Area::new(0, 0, 960, 1040);
        let placed = compensate_frame(target, window, visible);
        assert_eq!(placed, Area::new(-7, 0, 974, 1047));
        // Borderless windows are left alone; nonsense margins are clamped.
        assert_eq!(compensate_frame(target, visible, visible), target);
        let huge = compensate_frame(target, Area::new(0, 0, 4000, 4000), Area::new(1000, 1000, 10, 10));
        assert!(huge.w <= target.w + 64);
    }

    #[test]
    fn area_helpers() {
        let a = Area::from_edges(10, 20, 110, 220);
        assert_eq!((a.w, a.h, a.right(), a.bottom()), (100, 200, 110, 220));
        assert!(a.contains((10, 20)) && !a.contains((110, 50)));
        assert_eq!(a.to_rect(), Rect { x: 10, y: 20, width: 100, height: 200 });
        assert_eq!(Area::new(0, 0, -5, 3).to_rect().width, 0);
    }
}
