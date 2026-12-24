//! A cheap fingerprint of a frame: one hash per tile, so "did anything
//! meaningful change" and "is that button still there" cost about a
//! millisecond and never need the old pixels to be kept.

use crate::Bgra;

pub const COLS: usize = 32;
pub const ROWS: usize = 18;

/// One hash per tile, row by row.
#[derive(Clone, PartialEq, Eq)]
pub struct TileGrid {
    hashes: Vec<u64>,
}

impl std::fmt::Debug for TileGrid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TileGrid({COLS}x{ROWS})")
    }
}

impl TileGrid {
    /// Hash every other pixel of every other row. The low three bits of each
    /// channel are ignored so dithering is not a change. `None` for a picture
    /// smaller than the grid or a short buffer.
    pub fn of(frame: Bgra<'_>) -> Option<Self> {
        let (w, h) = (frame.width as usize, frame.height as usize);
        if !frame.is_valid() || w < COLS || h < ROWS {
            return None;
        }
        let mut hashes = vec![0xcbf2_9ce4_8422_2325_u64; COLS * ROWS];
        for y in (0..h).step_by(2) {
            let row = &frame.data[y * w * 4..(y + 1) * w * 4];
            let gy = y * ROWS / h;
            for gx in 0..COLS {
                let (x0, x1) = (gx * w / COLS, (gx + 1) * w / COLS);
                let hash = &mut hashes[gy * COLS + gx];
                for px in row[x0 * 4..x1 * 4].chunks(8) {
                    let v = u32::from_le_bytes([px[0], px[1], px[2], 0]) & 0x00f8_f8f8;
                    *hash = (*hash ^ u64::from(v)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        Some(Self { hashes })
    }

    /// How many tiles differ.
    pub fn changed_tiles(&self, other: &Self) -> usize {
        self.hashes.iter().zip(&other.hashes).filter(|(a, b)| a != b).count()
    }

    /// The tiles that differ, row by row (`row * COLS + column`).
    pub fn changed(&self, other: &Self) -> Vec<usize> {
        self.hashes.iter().zip(&other.hashes).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect()
    }

    /// Whether the tile under `(x, y)` (0..1000 across and down) or any tile
    /// touching it differs.
    pub fn changed_near(&self, other: &Self, x: f32, y: f32) -> bool {
        let cell = |v: f32, n: usize| ((v.clamp(0.0, 999.9) / 1000.0) * n as f32) as usize;
        let (cx, cy) = (cell(x, COLS), cell(y, ROWS));
        (cy.saturating_sub(1)..=(cy + 1).min(ROWS - 1))
            .any(|gy| (cx.saturating_sub(1)..=(cx + 1).min(COLS - 1)).any(|gx| self.hashes[gy * COLS + gx] != other.hashes[gy * COLS + gx]))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn flat(w: u32, h: u32, v: u8) -> Vec<u8> {
        vec![v; (w * h * 4) as usize]
    }

    pub(crate) fn paint(buf: &mut [u8], w: u32, x: u32, y: u32, side: u32, v: u8) {
        for yy in y..y + side {
            for xx in x..x + side {
                let i = ((yy * w + xx) * 4) as usize;
                buf[i..i + 3].fill(v);
            }
        }
    }

    fn grid(buf: &[u8], w: u32, h: u32) -> TileGrid {
        TileGrid::of(Bgra { data: buf, width: w, height: h }).unwrap()
    }

    #[test]
    fn only_touched_tiles_change() {
        let (w, h) = (640, 360);
        let a = flat(w, h, 200);
        let mut b = a.clone();
        assert_eq!(grid(&a, w, h).changed_tiles(&grid(&b, w, h)), 0);
        paint(&mut b, w, 0, 0, 16, 0);
        assert_eq!(grid(&a, w, h).changed_tiles(&grid(&b, w, h)), 1);
        // a square across four tiles
        let mut c = a.clone();
        paint(&mut c, w, 310, 170, 20, 0);
        assert_eq!(grid(&a, w, h).changed_tiles(&grid(&c, w, h)), 4);
    }

    #[test]
    fn dithering_is_not_a_change() {
        let (w, h) = (320, 180);
        assert_eq!(grid(&flat(w, h, 200), w, h).changed_tiles(&grid(&flat(w, h, 201), w, h)), 0);
    }

    #[test]
    fn a_change_near_the_target_is_seen_and_far_away_is_not() {
        let (w, h) = (640, 360);
        let a = flat(w, h, 200);
        let mut b = a.clone();
        paint(&mut b, w, 600, 340, 10, 0);
        let (ga, gb) = (grid(&a, w, h), grid(&b, w, h));
        assert!(ga.changed_near(&gb, 945.0, 950.0));
        assert!(!ga.changed_near(&gb, 100.0, 100.0));
        assert!(!ga.changed_near(&ga, 945.0, 950.0));
    }

    #[test]
    fn tiny_or_short_pictures_have_no_grid() {
        assert!(TileGrid::of(Bgra { data: &[0; 16], width: 2, height: 2 }).is_none());
        assert!(TileGrid::of(Bgra { data: &[0; 16], width: 640, height: 360 }).is_none());
    }
}
