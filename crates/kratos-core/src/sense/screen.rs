//! Throw: where a window lands on the next screen.
//!
//! All rectangles are physical virtual-desktop pixels. A window keeps its
//! relative place and size within the work area, so a half-width window stays
//! half width whatever the two screens' resolutions and scales are.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The screen after `current` (wrapping), or the 1-based `wanted` one.
/// `None` when there is nowhere else to go.
pub fn destination(current: usize, count: usize, wanted: Option<usize>) -> Option<usize> {
    let target = match wanted {
        Some(n) => n.checked_sub(1).filter(|i| *i < count)?,
        None if count == 0 => return None,
        None => (current + 1) % count,
    };
    (count > 1 && target != current).then_some(target)
}

/// The place on `to` that matches `window`'s place on `from` (both work areas).
/// The result always lies inside `to`.
pub fn transfer(window: Frame, from: Frame, to: Frame) -> Frame {
    let scale = |value: i32, old: i32, new: i32| (f64::from(value) * f64::from(new) / f64::from(old.max(1))).round() as i32;
    let w = scale(window.w, from.w, to.w).clamp(1, to.w.max(1));
    let h = scale(window.h, from.h, to.h).clamp(1, to.h.max(1));
    let x = to.x + scale(window.x - from.x, from.w, to.w);
    let y = to.y + scale(window.y - from.y, from.h, to.h);
    Frame { x: x.clamp(to.x, to.x + to.w - w), y: y.clamp(to.y, to.y + to.h - h), w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_HD: Frame = Frame { x: 0, y: 0, w: 1920, h: 1040 };
    const QHD_LEFT: Frame = Frame { x: -2560, y: -200, w: 2560, h: 1400 };

    #[test]
    fn relative_place_and_size_survive_a_different_resolution() {
        let half = Frame { x: 960, y: 0, w: 960, h: 1040 };
        assert_eq!(transfer(half, FULL_HD, QHD_LEFT), Frame { x: -1280, y: -200, w: 1280, h: 1400 });
        // and back again
        assert_eq!(transfer(Frame { x: -1280, y: -200, w: 1280, h: 1400 }, QHD_LEFT, FULL_HD), half);
    }

    #[test]
    fn a_window_hanging_off_the_edge_lands_fully_on_screen() {
        let off = Frame { x: 1800, y: -40, w: 800, h: 600 };
        let out = transfer(off, FULL_HD, QHD_LEFT);
        assert!(out.x >= QHD_LEFT.x && out.x + out.w <= QHD_LEFT.x + QHD_LEFT.w, "{out:?}");
        assert!(out.y >= QHD_LEFT.y && out.y + out.h <= QHD_LEFT.y + QHD_LEFT.h, "{out:?}");
        let huge = transfer(Frame { x: 0, y: 0, w: 4000, h: 3000 }, FULL_HD, QHD_LEFT);
        assert_eq!((huge.w, huge.h), (QHD_LEFT.w, QHD_LEFT.h));
    }

    #[test]
    fn three_screens_wrap_and_one_screen_has_nowhere_to_go() {
        assert_eq!(destination(0, 2, None), Some(1));
        assert_eq!(destination(2, 3, None), Some(0));
        assert_eq!(destination(0, 3, Some(3)), Some(2));
        assert_eq!(destination(0, 1, None), None);
        assert_eq!(destination(0, 0, None), None);
        assert_eq!(destination(1, 2, Some(2)), None, "already there");
        assert_eq!(destination(0, 2, Some(5)), None);
        assert_eq!(destination(0, 2, Some(0)), None);
    }
}
