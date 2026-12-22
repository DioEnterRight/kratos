//! Which frames the model was shown, and whether a point it names in one of
//! them still means the same thing on screen.

use crate::tiles::TileGrid;
use std::collections::VecDeque;

/// Frames remembered (metadata and tile hashes only, never pixels).
const KEPT: usize = 8;
/// A target older than this is stale whatever the screen looks like.
pub const MAX_AGE_MS: u64 = 15_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMeta {
    pub id: u64,
    pub monitor: isize,
    /// Virtual-desktop position of the frame's top-left corner.
    pub origin: (i32, i32),
    /// Size of the captured screen area in physical pixels.
    pub screen: (u32, u32),
    /// Size of the picture that was sent.
    pub image: (u32, u32),
    pub captured_ms: u64,
}

impl FrameMeta {
    /// Physical pixels per picture pixel.
    pub fn scale(&self) -> f32 {
        if self.image.0 == 0 {
            1.0
        } else {
            self.screen.0 as f32 / self.image.0 as f32
        }
    }

    /// `(x, y)` in 0..1000 of the picture as a virtual-desktop pixel.
    pub fn to_screen(&self, x: f32, y: f32) -> (i32, i32) {
        let axis = |v: f32, size: u32| ((v / 1000.0 * size as f32) as i64).clamp(0, i64::from(size.max(1)) - 1) as i32;
        (self.origin.0 + axis(x, self.screen.0), self.origin.1 + axis(y, self.screen.1))
    }
}

/// Why a target is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stale {
    /// No frame has been shown, or not that one.
    NoFrame,
    TooOld,
    OutsideFrame,
    /// The display moved, resized or a different one is in front now.
    DisplayChanged,
    /// What was at that spot is not there any more.
    TargetChanged,
    /// The screen cannot be checked right now (locked, private window).
    CannotCheck,
}

impl Stale {
    pub fn reason(self) -> &'static str {
        match self {
            Stale::NoFrame => "there is no live picture to take that position from",
            Stale::TooOld => "that picture is too old",
            Stale::OutsideFrame => "that position is outside the picture (use 0 to 1000)",
            Stale::DisplayChanged => "the display changed since that picture",
            Stale::TargetChanged => "the screen changed at that spot since that picture",
            Stale::CannotCheck => "the screen cannot be checked right now",
        }
    }
}

#[derive(Default)]
pub struct FrameBook {
    frames: VecDeque<(FrameMeta, TileGrid, bool)>,
}

impl FrameBook {
    pub fn add(&mut self, meta: FrameMeta, grid: TileGrid) {
        self.frames.push_back((meta, grid, false));
        while self.frames.len() > KEPT {
            self.frames.pop_front();
        }
    }

    /// The link sent frame `id`: only sent frames can be referred to.
    pub fn sent(&mut self, id: u64) {
        if let Some(f) = self.frames.iter_mut().find(|f| f.0.id == id) {
            f.2 = true;
        }
    }

    pub fn last_sent(&self) -> Option<&FrameMeta> {
        self.frames.iter().rev().find(|f| f.2).map(|f| &f.0)
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }

    /// Turn `(x, y)` (0..1000) of frame `id` (or the last one sent) into a
    /// screen pixel, checking it against `current`, a capture taken now.
    pub fn resolve(
        &self,
        id: Option<u64>,
        x: f32,
        y: f32,
        now_ms: u64,
        current: Option<(&FrameMeta, &TileGrid)>,
    ) -> Result<(i32, i32), Stale> {
        let (meta, grid) =
            self.frames.iter().rev().find(|f| f.2 && id.is_none_or(|id| f.0.id == id)).map(|f| (&f.0, &f.1)).ok_or(Stale::NoFrame)?;
        if !(0.0..=1000.0).contains(&x) || !(0.0..=1000.0).contains(&y) {
            return Err(Stale::OutsideFrame);
        }
        if now_ms.saturating_sub(meta.captured_ms) > MAX_AGE_MS {
            return Err(Stale::TooOld);
        }
        let (now_meta, now_grid) = current.ok_or(Stale::CannotCheck)?;
        if now_meta.monitor != meta.monitor || now_meta.origin != meta.origin || now_meta.screen != meta.screen {
            return Err(Stale::DisplayChanged);
        }
        if grid.changed_near(now_grid, x, y) {
            return Err(Stale::TargetChanged);
        }
        Ok(meta.to_screen(x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::tests::{flat, paint};
    use crate::Bgra;

    fn grid(mark: Option<(u32, u32)>) -> TileGrid {
        let (w, h) = (640, 360);
        let mut buf = flat(w, h, 200);
        if let Some((x, y)) = mark {
            paint(&mut buf, w, x, y, 10, 0);
        }
        TileGrid::of(Bgra { data: &buf, width: w, height: h }).unwrap()
    }

    fn meta(id: u64) -> FrameMeta {
        FrameMeta { id, monitor: 1, origin: (-1920, 0), screen: (1920, 1080), image: (1280, 720), captured_ms: 1_000 }
    }

    #[test]
    fn a_fresh_sent_frame_maps_to_the_right_screen_pixel() {
        let mut book = FrameBook::default();
        book.add(meta(1), grid(None));
        let now = meta(9);
        assert_eq!(book.resolve(None, 500.0, 500.0, 2_000, Some((&now, &grid(None)))), Err(Stale::NoFrame), "not sent yet");
        book.sent(1);
        assert_eq!(book.resolve(None, 500.0, 500.0, 2_000, Some((&now, &grid(None)))), Ok((-960, 540)));
        assert_eq!(book.resolve(Some(1), 1000.0, 1000.0, 2_000, Some((&now, &grid(None)))), Ok((-1, 1079)));
        assert!((meta(1).scale() - 1.5).abs() < 1e-6);
    }

    #[test]
    fn stale_targets_are_refused() {
        let mut book = FrameBook::default();
        book.add(meta(1), grid(None));
        book.sent(1);
        let now = meta(9);
        let same = grid(None);
        let ok = Some((&now, &same));
        assert_eq!(book.resolve(Some(7), 500.0, 500.0, 2_000, ok), Err(Stale::NoFrame));
        assert_eq!(book.resolve(None, 1500.0, 500.0, 2_000, ok), Err(Stale::OutsideFrame));
        assert_eq!(book.resolve(None, 500.0, f32::NAN, 2_000, ok), Err(Stale::OutsideFrame));
        assert_eq!(book.resolve(None, 500.0, 500.0, 1_000 + MAX_AGE_MS + 1, ok), Err(Stale::TooOld));
        assert_eq!(book.resolve(None, 500.0, 500.0, 2_000, None), Err(Stale::CannotCheck));
        let moved = FrameMeta { origin: (0, 0), ..now };
        assert_eq!(book.resolve(None, 500.0, 500.0, 2_000, Some((&moved, &same))), Err(Stale::DisplayChanged));
        let popup = grid(Some((320, 180)));
        assert_eq!(book.resolve(None, 500.0, 500.0, 2_000, Some((&now, &popup))), Err(Stale::TargetChanged));
        assert!(book.resolve(None, 50.0, 50.0, 2_000, Some((&now, &popup))).is_ok(), "a change elsewhere is fine");
    }

    #[test]
    fn only_the_last_frames_are_kept() {
        let mut book = FrameBook::default();
        for id in 1..=20 {
            book.add(meta(id), grid(None));
            book.sent(id);
        }
        assert_eq!(book.last_sent().map(|m| m.id), Some(20));
        let now = meta(99);
        assert_eq!(book.resolve(Some(1), 1.0, 1.0, 2_000, Some((&now, &grid(None)))), Err(Stale::NoFrame));
        book.clear();
        assert!(book.last_sent().is_none());
    }
}
