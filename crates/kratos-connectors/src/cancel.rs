//! Stop for a running connector call. The call works on a thread of its own, so
//! a slow server never holds the caller back: when the owner says stop, the
//! caller returns at once and the thread finds the door shut before its next
//! request. A request that changes something and stop exclude each other
//! ([`begin_write`]): nothing leaves after a stop was accepted.

use crate::{CResult, ConnError};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How often a waiting call looks for a stop.
const STEP: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Stop {
    stopped: AtomicBool,
    /// A request that changes something has been let out.
    writing: Mutex<bool>,
}

impl Stop {
    /// Shut the door; true when a write had already left.
    fn stop(&self) -> bool {
        let writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        self.stopped.store(true, Ordering::SeqCst);
        *writing
    }
}

thread_local! {
    /// The call this thread works for (none outside [`run`]).
    static CURRENT: RefCell<Option<Arc<Stop>>> = const { RefCell::new(None) };
}

fn current() -> Option<Arc<Stop>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// `Err(Cancelled)` once the call this thread works for was stopped.
pub fn check() -> CResult<()> {
    match current() {
        Some(s) if s.stopped.load(Ordering::SeqCst) => Err(ConnError::Cancelled),
        _ => Ok(()),
    }
}

/// Call right before a request that changes something is sent.
pub fn begin_write() -> CResult<()> {
    let Some(stop) = current() else { return Ok(()) };
    let mut writing = stop.writing.lock().unwrap_or_else(PoisonError::into_inner);
    if stop.stopped.load(Ordering::SeqCst) {
        return Err(ConnError::Cancelled);
    }
    *writing = true;
    Ok(())
}

/// Sleep that ends early with `Err(Cancelled)`.
pub fn pause(total: Duration) -> CResult<()> {
    let end = Instant::now() + total;
    loop {
        check()?;
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(STEP));
    }
}

/// Run `f` so that `cancel` ends the wait for it at once. `f` receives the flag
/// to hand on. Without `cancel` it simply runs here.
pub fn run<T: Send + 'static>(
    cancel: Option<&AtomicBool>,
    f: impl FnOnce(Option<&AtomicBool>) -> CResult<T> + Send + 'static,
) -> CResult<T> {
    let Some(cancel) = cancel else { return f(None) };
    if cancel.load(Ordering::SeqCst) {
        return Err(ConnError::Cancelled);
    }
    let stop = Arc::new(Stop::default());
    let own = stop.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("kratos-connector".into())
        .spawn(move || {
            CURRENT.with(|c| *c.borrow_mut() = Some(own.clone()));
            let _ = tx.send(f(Some(&own.stopped)));
        })
        .map_err(|e| ConnError::Transport(format!("could not start the call: {e}")))?;
    loop {
        match rx.recv_timeout(STEP) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) if cancel.load(Ordering::SeqCst) => {
                let sent = stop.stop();
                return match rx.try_recv() {
                    Ok(result) => result,
                    Err(_) if sent => {
                        Err(ConnError::Transport("stopped, but the request had already left; check whether it went through".into()))
                    }
                    Err(_) => Err(ConnError::Cancelled),
                };
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(ConnError::Transport("the call ended unexpectedly".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_shuts_the_door_for_writes_and_says_when_one_had_left() {
        assert!(check().is_ok() && begin_write().is_ok(), "no call, no stop");
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::SeqCst);
            });
            let out: CResult<()> = run(Some(&cancel), move |_| {
                let paused = pause(Duration::from_secs(20));
                let _ = tx.send((paused.is_err(), begin_write().is_err()));
                Ok(())
            });
            assert!(matches!(out, Err(ConnError::Cancelled)));
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), (true, true));

        let cancel = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                cancel.store(true, Ordering::SeqCst);
            });
            let out: CResult<()> = run(Some(&cancel), |_| {
                begin_write()?;
                std::thread::sleep(Duration::from_secs(3));
                Ok(())
            });
            assert!(matches!(&out, Err(ConnError::Transport(m)) if m.contains("already left")), "{out:?}");
        });
    }
}
