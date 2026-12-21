//! Multi-action rounds: run a model's batch of tool calls fast but in order.
//!
//! The calls of one round are split into batches: each maximal run of
//! consecutive read-only calls ([`Lane::Read`]) is one batch whose calls run
//! side by side on at most [`MAX_PARALLEL`] scoped threads; every
//! side-effecting call ([`Lane::Effect`]) is a batch of its own. Batches run
//! strictly in order, so a launch still happens before the typing that
//! follows it, and a read listed after a write sees the write. Before every
//! call starts the caller's `allowed` check runs (safety gate epoch, soft
//! stop), and a result for which `halts` is true (a step waiting for the HUD
//! confirmation, a runaway halt) ends the round: nothing after it starts.
//! Results come back in the model's order; `None` marks a call that never ran.

use kratos_core::tool_lane::Lane;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Upper bound on calls of one batch running at the same time.
pub const MAX_PARALLEL: usize = 4;

/// Split a round into ordered batches (see the module docs).
pub fn batches(lanes: &[Lane]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lanes.len() {
        let start = i;
        if lanes[i] == Lane::Read {
            while i < lanes.len() && lanes[i] == Lane::Read {
                i += 1;
            }
        } else {
            i += 1;
        }
        out.push(start..i);
    }
    out
}

/// Run jobs `0..lanes.len()` batch by batch (see the module docs).
pub fn run<T: Send>(
    lanes: &[Lane],
    max_parallel: usize,
    allowed: &(dyn Fn() -> bool + Sync),
    exec: &(dyn Fn(usize) -> T + Sync),
    halts: &(dyn Fn(&T) -> bool + Sync),
) -> Vec<Option<T>> {
    let mut results: Vec<Option<T>> = (0..lanes.len()).map(|_| None).collect();
    for batch in batches(lanes) {
        if !allowed() {
            break;
        }
        let width = batch.len().min(max_parallel.max(1));
        if width <= 1 {
            let mut halted = false;
            for i in batch {
                if !allowed() {
                    halted = true;
                    break;
                }
                let r = exec(i);
                let stop = halts(&r);
                results[i] = Some(r);
                if stop {
                    halted = true;
                    break;
                }
            }
            if halted {
                break;
            }
            continue;
        }
        let next = AtomicUsize::new(batch.start);
        let halted = AtomicBool::new(false);
        let slots: Mutex<Vec<(usize, T)>> = Mutex::new(Vec::with_capacity(batch.len()));
        let end = batch.end;
        std::thread::scope(|scope| {
            for _ in 0..width {
                scope.spawn(|| loop {
                    if halted.load(Ordering::SeqCst) || !allowed() {
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= end {
                        break;
                    }
                    let r = exec(i);
                    if halts(&r) {
                        halted.store(true, Ordering::SeqCst);
                    }
                    slots.lock().unwrap_or_else(|p| p.into_inner()).push((i, r));
                });
            }
        });
        for (i, r) in slots.into_inner().unwrap_or_else(|p| p.into_inner()) {
            results[i] = Some(r);
        }
        if halted.load(Ordering::SeqCst) {
            break;
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::{Duration, Instant};
    use Lane::{Effect as E, Read as R};

    #[test]
    fn consecutive_reads_batch_and_effects_stand_alone() {
        assert_eq!(batches(&[R, R, E, R, E, E, R, R, R]), vec![0..2, 2..3, 3..4, 4..5, 5..6, 6..9]);
        assert!(batches(&[]).is_empty());
    }

    #[test]
    fn reads_overlap_effects_keep_their_order() {
        let log = Mutex::new(Vec::<(usize, &str)>::new());
        let live = AtomicU32::new(0);
        let peak = AtomicU32::new(0);
        let lanes = [E, R, R, R, R, R, E, R];
        let started = Instant::now();
        let out = run(
            &lanes,
            MAX_PARALLEL,
            &|| true,
            &|i| {
                let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                log.lock().unwrap().push((i, "start"));
                std::thread::sleep(Duration::from_millis(40));
                log.lock().unwrap().push((i, "end"));
                live.fetch_sub(1, Ordering::SeqCst);
                i * 10
            },
            &|_| false,
        );
        assert_eq!(out, (0..8).map(|i| Some(i * 10)).collect::<Vec<_>>(), "results in the model's order");
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak >= 2 && peak <= MAX_PARALLEL as u32, "reads overlap within the bound (peak {peak})");
        // 8 serial calls would take 320 ms; five reads in ≤ 2 waves + 3 singles is ≤ ~200 ms.
        assert!(started.elapsed() < Duration::from_millis(300), "{:?}", started.elapsed());
        let log = log.into_inner().unwrap();
        let pos = |i: usize, what: &str| log.iter().position(|e| *e == (i, what)).unwrap();
        assert!(pos(0, "end") < pos(1, "start"), "the first effect finishes before reads start");
        for r in 1..=5 {
            assert!(pos(r, "end") < pos(6, "start"), "the second effect waits for every read before it");
        }
        assert!(pos(6, "end") < pos(7, "start"));
    }

    #[test]
    fn a_halting_result_ends_the_round() {
        let ran = Mutex::new(Vec::new());
        let out = run(
            &[R, E, E, R],
            MAX_PARALLEL,
            &|| true,
            &|i| {
                ran.lock().unwrap().push(i);
                i
            },
            &|r| *r == 1,
        );
        assert_eq!(out, vec![Some(0), Some(1), None, None]);
        assert_eq!(*ran.lock().unwrap(), vec![0, 1]);
    }

    #[test]
    fn cancellation_stops_calls_that_have_not_started() {
        let stop = AtomicBool::new(false);
        let ran = AtomicU32::new(0);
        let out = run(
            &[E, E, R, R, R, R, R, R],
            2,
            &|| !stop.load(Ordering::SeqCst),
            &|i| {
                ran.fetch_add(1, Ordering::SeqCst);
                if i == 1 {
                    stop.store(true, Ordering::SeqCst);
                }
                i
            },
            &|_| false,
        );
        assert_eq!(out[0], Some(0));
        assert_eq!(out[1], Some(1));
        assert!(out[2..].iter().all(Option::is_none), "nothing starts after the stop: {out:?}");
        assert_eq!(ran.load(Ordering::SeqCst), 2);
        // A stop raised inside a parallel batch: running reads finish, queued ones never start.
        let stop = AtomicBool::new(false);
        let out = run(
            &[R; 8],
            2,
            &|| !stop.load(Ordering::SeqCst),
            &|i| {
                stop.store(true, Ordering::SeqCst);
                i
            },
            &|_| false,
        );
        let done = out.iter().filter(|r| r.is_some()).count();
        assert!((1..=2).contains(&done), "only the calls already running finish ({done})");
    }
}
