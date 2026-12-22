//! When a frame may go out. Time is passed in as milliseconds, so every rule
//! is testable.
//!
//! The Live API takes at most one video frame per second, so that one slot is
//! spent on the frames that matter, not on a clock:
//!
//! * **wanted** frames (KRATOS just acted, the owner starts to speak) may use
//!   the one-second floor and go out even if the screen looks the same;
//! * **ambient** changes are paced slower, which keeps the slot free for the
//!   next wanted frame; an unchanged screen sends nothing at all;
//! * a slow link or a quota warning means slower and smaller.

use crate::tiles::TileGrid;

/// The documented ceiling: one frame per second. Never broken.
pub const FLOOR_MS: u64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Gap between ambient frames while the owner or KRATOS is busy.
    pub busy_gap_ms: u64,
    /// Gap between ambient frames when nothing has happened for
    /// [`Policy::busy_for_ms`].
    pub idle_gap_ms: u64,
    pub busy_for_ms: u64,
    /// Gap under pressure (wanted frames included).
    pub pressure_gap_ms: u64,
    pub pressure_for_ms: u64,
    /// Tiles that must differ before a change is worth a frame (a blinking
    /// caret changes one).
    pub min_tiles: usize,
    pub long_edge: u32,
    pub pressure_long_edge: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            busy_gap_ms: 2_000,
            idle_gap_ms: 4_000,
            busy_for_ms: 12_000,
            pressure_gap_ms: 4_000,
            pressure_for_ms: 30_000,
            min_tiles: 2,
            long_edge: 1280,
            pressure_long_edge: 768,
        }
    }
}

/// Why a frame is wanted now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Acted,
    Speech,
    /// A session just opened and has seen nothing.
    Opening,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Encode at this longer edge and hand it over.
    Send {
        long_edge: u32,
    },
    /// Too soon: look again in this many milliseconds.
    Wait(u64),
    Unchanged,
}

#[derive(Debug, Clone)]
pub struct Scheduler {
    policy: Policy,
    last_sent_ms: Option<u64>,
    last_grid: Option<TileGrid>,
    wanted: Option<Want>,
    busy_until_ms: u64,
    pressure_until_ms: u64,
}

impl Scheduler {
    pub fn new(policy: Policy) -> Self {
        Self { policy, last_sent_ms: None, last_grid: None, wanted: None, busy_until_ms: 0, pressure_until_ms: 0 }
    }

    /// Something is going on: keep the quicker pace for a while.
    pub fn activity(&mut self, now_ms: u64) {
        self.busy_until_ms = now_ms + self.policy.busy_for_ms;
    }

    /// The next frame matters: send it as soon as the floor allows.
    pub fn want(&mut self, why: Want, now_ms: u64) {
        self.activity(now_ms);
        self.wanted = Some(why);
    }

    pub fn wanted(&self) -> Option<Want> {
        self.wanted
    }

    /// A slow send or a quota warning.
    pub fn pressure(&mut self, now_ms: u64) {
        self.pressure_until_ms = now_ms + self.policy.pressure_for_ms;
    }

    pub fn under_pressure(&self, now_ms: u64) -> bool {
        now_ms < self.pressure_until_ms
    }

    /// A new session has seen nothing yet. The floor still applies.
    pub fn reset(&mut self, now_ms: u64) {
        self.last_grid = None;
        self.want(Want::Opening, now_ms);
    }

    fn gap(&self, now_ms: u64) -> u64 {
        let pace = if self.under_pressure(now_ms) {
            self.policy.pressure_gap_ms
        } else if self.wanted.is_some() {
            FLOOR_MS
        } else if now_ms < self.busy_until_ms {
            self.policy.busy_gap_ms
        } else {
            self.policy.idle_gap_ms
        };
        pace.max(FLOOR_MS)
    }

    /// Milliseconds until a frame may go out.
    pub fn wait_ms(&self, now_ms: u64) -> u64 {
        match self.last_sent_ms {
            Some(last) => (last + self.gap(now_ms)).saturating_sub(now_ms),
            None => 0,
        }
    }

    /// Judge the newest picture.
    pub fn judge(&self, now_ms: u64, grid: &TileGrid) -> Verdict {
        let wait = self.wait_ms(now_ms);
        if wait > 0 {
            return Verdict::Wait(wait);
        }
        let changed = self.last_grid.as_ref().is_none_or(|last| last.changed_tiles(grid) >= self.policy.min_tiles);
        if !changed && self.wanted.is_none() {
            return Verdict::Unchanged;
        }
        let long_edge = if self.under_pressure(now_ms) { self.policy.pressure_long_edge } else { self.policy.long_edge };
        Verdict::Send { long_edge }
    }

    /// A frame with this grid was handed to the link.
    pub fn sent(&mut self, now_ms: u64, grid: TileGrid) {
        self.last_sent_ms = Some(now_ms);
        self.last_grid = Some(grid);
        self.wanted = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::tests::{flat, paint};
    use crate::Bgra;

    fn grid(marks: u32) -> TileGrid {
        let (w, h) = (640, 360);
        let mut buf = flat(w, h, 200);
        for i in 0..marks {
            paint(&mut buf, w, i * 40, 0, 10, 0);
        }
        TileGrid::of(Bgra { data: &buf, width: w, height: h }).unwrap()
    }

    const SEND: Verdict = Verdict::Send { long_edge: 1280 };

    #[test]
    fn first_frame_goes_out_then_only_meaningful_changes() {
        let mut s = Scheduler::new(Policy::default());
        assert_eq!(s.judge(10_000, &grid(0)), SEND);
        s.sent(10_000, grid(0));
        assert_eq!(s.judge(20_000, &grid(0)), Verdict::Unchanged);
        assert_eq!(s.judge(20_000, &grid(1)), Verdict::Unchanged, "one tile is a caret");
        assert_eq!(s.judge(20_000, &grid(3)), SEND);
    }

    #[test]
    fn a_wanted_frame_uses_the_floor_and_never_less() {
        let mut s = Scheduler::new(Policy::default());
        s.activity(10_000);
        s.sent(10_000, grid(0));
        assert_eq!(s.judge(10_100, &grid(3)), Verdict::Wait(1_900), "ambient changes wait");
        s.want(Want::Acted, 10_100);
        assert_eq!(s.judge(10_100, &grid(3)), Verdict::Wait(900));
        assert_eq!(s.judge(10_999, &grid(3)), Verdict::Wait(1));
        assert_eq!(s.judge(11_000, &grid(0)), SEND, "wanted: sent although nothing changed");
        s.sent(11_000, grid(0));
        assert_eq!(s.wanted(), None);
        assert_eq!(s.judge(13_000, &grid(0)), Verdict::Unchanged);
    }

    #[test]
    fn an_idle_screen_is_paced_slowest() {
        let mut s = Scheduler::new(Policy::default());
        s.sent(100_000, grid(0));
        assert_eq!(s.judge(101_500, &grid(3)), Verdict::Wait(2_500));
        s.activity(101_500);
        assert_eq!(s.judge(101_500, &grid(3)), Verdict::Wait(500));
        assert_eq!(s.judge(102_000, &grid(3)), SEND);
    }

    #[test]
    fn pressure_means_slower_and_smaller_then_recovers() {
        let mut s = Scheduler::new(Policy::default());
        s.sent(100_000, grid(0));
        s.pressure(100_000);
        s.want(Want::Speech, 100_500);
        assert_eq!(s.judge(101_500, &grid(3)), Verdict::Wait(2_500));
        assert_eq!(s.judge(104_000, &grid(3)), Verdict::Send { long_edge: 768 });
        assert_eq!(s.judge(131_000, &grid(3)), SEND);
    }

    #[test]
    fn a_policy_cannot_go_under_the_floor_and_a_reset_resends() {
        let mut s = Scheduler::new(Policy { busy_gap_ms: 10, ..Policy::default() });
        s.sent(5_000, grid(0));
        s.activity(5_000);
        assert_eq!(s.wait_ms(5_100), 900);
        s.reset(5_100);
        assert_eq!(s.judge(6_000, &grid(0)), SEND);
    }
}
