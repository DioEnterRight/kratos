//! Scheduling of Gemini Live function calls.
//!
//! Calls start the moment they arrive, but not all at once blindly:
//! read-only calls ([`Lane::Read`]) overlap, at most [`MAX_READS`] at a time,
//! while side-effecting calls ([`Lane::Effect`]) take a ticket in arrival order
//! and run one after another, so "open Notepad" always finishes before the
//! "type hello" the model sent right behind it. A cancelled call still passes
//! its turn on (it never blocks the calls queued after it).

use std::sync::{Condvar, Mutex};
use std::time::Duration;

pub use kratos_core::tool_lane::Lane;

/// Read-only Live calls running at the same time.
pub const MAX_READS: usize = 4;

#[derive(Default)]
struct State {
    next_ticket: u64,
    /// The oldest effect ticket not finished yet.
    serving: u64,
    /// Finished tickets ahead of `serving` (a cancelled call left early).
    done: std::collections::BTreeSet<u64>,
    reads: usize,
}

/// Per-session lanes.
#[derive(Default)]
pub struct ToolLanes {
    state: Mutex<State>,
    changed: Condvar,
}

/// A place in a lane, taken when the call arrives (in arrival order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Read,
    Effect(u64),
}

/// Held while a call runs; dropping it lets the next call go.
pub struct Turn<'a> {
    lanes: &'a ToolLanes,
    slot: Slot,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut s = self.lanes.state.lock().unwrap_or_else(|p| p.into_inner());
        match self.slot {
            Slot::Read => s.reads = s.reads.saturating_sub(1),
            Slot::Effect(t) => {
                s.done.insert(t);
                loop {
                    let next = s.serving;
                    if !s.done.remove(&next) {
                        break;
                    }
                    s.serving += 1;
                }
            }
        }
        self.lanes.changed.notify_all();
    }
}

impl ToolLanes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve a slot; call this on the session thread as calls arrive.
    pub fn admit(&self, lane: Lane) -> Slot {
        match lane {
            Lane::Read => Slot::Read,
            Lane::Effect => {
                let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let t = s.next_ticket;
                s.next_ticket += 1;
                Slot::Effect(t)
            }
        }
    }

    /// Block (on the worker) until `slot` may run. `cancelled` is polled so a
    /// stop never leaves a worker waiting.
    pub fn enter(&self, slot: Slot, cancelled: &dyn Fn() -> bool) -> Turn<'_> {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            let ready = match slot {
                Slot::Read => s.reads < MAX_READS,
                Slot::Effect(t) => s.serving == t,
            };
            if ready || cancelled() {
                break;
            }
            s = self.changed.wait_timeout(s, Duration::from_millis(50)).map(|(g, _)| g).unwrap_or_else(|p| p.into_inner().0);
        }
        if slot == Slot::Read {
            s.reads += 1;
        }
        Turn { lanes: self, slot }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;

    #[test]
    fn effects_run_in_arrival_order_and_reads_overlap() {
        let lanes = Arc::new(ToolLanes::new());
        let log = Arc::new(Mutex::new(Vec::new()));
        // Effects admitted 0,1,2 but started in reverse thread order.
        let slots: Vec<Slot> = (0..3).map(|_| lanes.admit(Lane::Effect)).collect();
        let mut handles = Vec::new();
        for (i, slot) in slots.into_iter().enumerate().rev() {
            let (lanes, log) = (lanes.clone(), log.clone());
            handles.push(std::thread::spawn(move || {
                let _turn = lanes.enter(slot, &|| false);
                log.lock().unwrap().push(i);
                std::thread::sleep(Duration::from_millis(10));
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(*log.lock().unwrap(), vec![0, 1, 2]);

        let live = Arc::new(AtomicU32::new(0));
        let peak = Arc::new(AtomicU32::new(0));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (lanes, live, peak) = (lanes.clone(), live.clone(), peak.clone());
                let slot = lanes.admit(Lane::Read);
                std::thread::spawn(move || {
                    let _turn = lanes.enter(slot, &|| false);
                    let n = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    live.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak >= 2 && peak <= MAX_READS as u32, "reads overlap within the bound ({peak})");
    }

    #[test]
    fn a_cancelled_wait_returns_and_passes_its_turn_on() {
        let lanes = ToolLanes::new();
        let first = lanes.admit(Lane::Effect);
        let second = lanes.admit(Lane::Effect);
        let third = lanes.admit(Lane::Effect);
        let held = lanes.enter(first, &|| false);
        let stop = AtomicBool::new(true);
        // The second call is cancelled while the first still runs: it does not block.
        let skipped = lanes.enter(second, &|| stop.load(Ordering::SeqCst));
        drop(skipped);
        // The third still waits for the first, which is running.
        let blocked = std::time::Instant::now();
        let gave_up = AtomicBool::new(false);
        let _ = lanes.enter(third, &|| {
            let late = blocked.elapsed() > Duration::from_millis(120);
            gave_up.store(late, Ordering::SeqCst);
            late
        });
        assert!(gave_up.load(Ordering::SeqCst), "no overlap with the running effect");
        drop(held);
        let lanes2 = ToolLanes::new();
        let a = lanes2.admit(Lane::Effect);
        let b = lanes2.admit(Lane::Effect);
        drop(lanes2.enter(a, &|| true));
        let started = std::time::Instant::now();
        let _t = lanes2.enter(b, &|| false);
        assert!(started.elapsed() < Duration::from_millis(200), "the queue keeps moving");
    }
}
