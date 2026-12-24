//! Keeping KRATOS's overlays (the orb and its glass panel, the ghost cursor,
//! the marks) on top of other windows without stealing focus.
//!
//! Windows lets other topmost windows, shell flyouts and freshly activated
//! apps slide above a topmost window. The overlays therefore re-check their
//! place now and then (and right after every interaction or foreground
//! change) and lift themselves with `SetWindowPos(…, SWP_NOACTIVATE)` when a
//! foreign window covers them. This module is the pure part: *when* to check
//! ([`TopmostGuard`]) and *where* to go ([`raise_plan`]).

/// One window above ours in the z-order, as seen by the check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Above {
    /// Belongs to this process (the HUD, the ghost, the marks…): never fought.
    pub own: bool,
    /// Has `WS_EX_TOPMOST`.
    pub topmost: bool,
    /// Visible, not cloaked and overlapping our window rect.
    pub covers: bool,
}

/// Where to put the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raise {
    /// `HWND_TOPMOST`: the top of the topmost band.
    Top,
    /// Top of the band, then right under `above[i]` (one of our own topmost
    /// overlays, which stays in front: the ghost cursor over the orb).
    Under(usize),
}

/// Where the overlay should go, given the windows `above` it (frontmost
/// first) and whether it still has `WS_EX_TOPMOST`. `None`: it is where it
/// belongs (no foreign window covers it). Our own windows are never fought:
/// the overlay lands just under the lowest own topmost window that sits above
/// the frontmost foreign cover.
pub fn raise_plan(above: &[Above], topmost: bool) -> Option<Raise> {
    let cover = above.iter().position(|a| a.covers && !a.own);
    let limit = match (cover, topmost) {
        (Some(i), _) => i,
        (None, false) => above.len(),
        (None, true) => return None,
    };
    let under = above[..limit].iter().rposition(|a| a.own && a.topmost);
    Some(under.map_or(Raise::Top, Raise::Under))
}

/// Regular check interval (seconds).
pub const CHECK_SECS: f64 = 0.5;
/// Raises within [`FIGHT_WINDOW`] that mean another app fights for the top.
pub const FIGHT_LIMIT: usize = 6;
/// Window over which raises are counted (seconds): longer than [`FIGHT_LIMIT`]
/// raises take at one per [`FIGHT_SECS`], or the fight would be forgotten while
/// it goes on.
pub const FIGHT_WINDOW: f64 = 13.0;
/// Check interval while fighting: yield instead of a z-order war (seconds).
pub const FIGHT_SECS: f64 = 2.0;

/// Decides when an overlay re-checks its z-order: right after one of our own
/// interactions (a click, a drag, the panel opening or closing, showing the
/// window), when the foreground window changes, and every [`CHECK_SECS`]
/// otherwise. When another app keeps putting itself on top, the guard backs
/// off to [`FIGHT_SECS`] instead of flickering with it.
#[derive(Clone, Debug, Default)]
pub struct TopmostGuard {
    last_check: Option<f64>,
    foreground: Option<isize>,
    nudged: bool,
    raises: Vec<f64>,
}

impl TopmostGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Our own interaction just happened: check on the next frame.
    pub fn nudge(&mut self) {
        self.nudged = true;
    }

    /// Another app keeps taking the top.
    pub fn fighting(&self, now: f64) -> bool {
        self.raises.iter().filter(|t| now - **t <= FIGHT_WINDOW).count() >= FIGHT_LIMIT
    }

    /// Whether to check now (`foreground`: the current foreground window).
    /// Records the check.
    pub fn due(&mut self, now: f64, foreground: Option<isize>) -> bool {
        let since = self.last_check.map_or(f64::INFINITY, |t| now - t);
        let changed = foreground != self.foreground;
        self.foreground = foreground;
        let fighting = self.fighting(now);
        let due = if fighting {
            // our own clicks still win at once; everything else waits
            self.nudged || since >= FIGHT_SECS
        } else {
            self.nudged || changed || since >= CHECK_SECS
        };
        if due {
            self.nudged = false;
            self.last_check = Some(now);
        }
        due
    }

    /// The check found the overlay covered and lifted it.
    pub fn raised(&mut self, now: f64) {
        self.raises.retain(|t| now - *t <= FIGHT_WINDOW);
        self.raises.push(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOREIGN_COVER: Above = Above { own: false, topmost: true, covers: true };
    const FOREIGN_ASIDE: Above = Above { own: false, topmost: true, covers: false };
    const GHOST: Above = Above { own: true, topmost: true, covers: true };
    const HUD: Above = Above { own: true, topmost: false, covers: true };

    #[test]
    fn nothing_foreign_on_top_means_no_move() {
        assert_eq!(raise_plan(&[], true), None);
        assert_eq!(raise_plan(&[FOREIGN_ASIDE, GHOST], true), None, "a window elsewhere or our own ghost is fine");
    }

    #[test]
    fn a_covering_window_lifts_the_overlay_to_the_top() {
        assert_eq!(raise_plan(&[FOREIGN_COVER], true), Some(Raise::Top));
        assert_eq!(raise_plan(&[FOREIGN_ASIDE, FOREIGN_COVER], true), Some(Raise::Top));
    }

    #[test]
    fn our_own_overlays_stay_in_front() {
        // ghost, then a foreign cover: land under the ghost, over the cover
        assert_eq!(raise_plan(&[GHOST, FOREIGN_COVER], true), Some(Raise::Under(0)));
        // the lowest own overlay above the cover wins (ghost, marks, cover)
        assert_eq!(raise_plan(&[GHOST, GHOST, FOREIGN_ASIDE, FOREIGN_COVER], true), Some(Raise::Under(1)));
        // own windows below the cover do not count
        assert_eq!(raise_plan(&[FOREIGN_COVER, GHOST], true), Some(Raise::Top));
        // never slot under a non-topmost window (that would drop the topmost band)
        assert_eq!(raise_plan(&[HUD, FOREIGN_COVER], true), Some(Raise::Top));
    }

    #[test]
    fn a_lost_topmost_bit_is_restored() {
        assert_eq!(raise_plan(&[], false), Some(Raise::Top));
        assert_eq!(raise_plan(&[GHOST, FOREIGN_ASIDE], false), Some(Raise::Under(0)));
        assert_eq!(raise_plan(&[HUD], false), Some(Raise::Top));
    }

    #[test]
    fn checks_run_periodically_and_on_change() {
        let mut g = TopmostGuard::new();
        assert!(g.due(0.0, Some(1)), "first frame checks");
        assert!(!g.due(0.1, Some(1)));
        assert!(g.due(0.2, Some(2)), "the foreground changed");
        assert!(!g.due(0.3, Some(2)));
        g.nudge();
        assert!(g.due(0.35, Some(2)), "our own click checks at once");
        assert!(!g.due(0.4, Some(2)));
        assert!(g.due(0.35 + CHECK_SECS, Some(2)), "periodic check");
    }

    #[test]
    fn a_long_z_order_war_stays_slow() {
        let mut g = TopmostGuard::new();
        let mut raises: Vec<f64> = Vec::new();
        for frame in 0..3_600 {
            let now = f64::from(frame) / 120.0;
            // covered again at once, every time
            if g.due(now, None) {
                g.raised(now);
                raises.push(now);
            }
        }
        let gaps: Vec<f64> = raises.windows(2).map(|w| w[1] - w[0]).skip(FIGHT_LIMIT - 1).collect();
        assert!(gaps.len() >= 10, "{raises:?}");
        assert!(gaps.iter().all(|g| *g >= FIGHT_SECS - 1e-6), "{gaps:?}");
    }

    #[test]
    fn a_z_order_war_backs_off_but_our_clicks_still_win() {
        let mut g = TopmostGuard::new();
        let mut t = 0.0;
        for _ in 0..FIGHT_LIMIT {
            assert!(g.due(t, None));
            g.raised(t);
            t += CHECK_SECS;
        }
        assert!(g.fighting(t));
        assert!(!g.due(t, Some(9)), "a foreground change waits while fighting");
        assert!(!g.due(t + 1.0, Some(9)));
        g.nudge();
        assert!(g.due(t + 1.1, Some(9)), "a click on the orb lifts it regardless");
        assert!(g.due(t + 1.1 + FIGHT_SECS, Some(9)));
        assert!(!g.fighting(t + FIGHT_WINDOW + 10.0), "the fight is forgotten");
    }
}
