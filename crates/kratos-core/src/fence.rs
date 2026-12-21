//! The stop fence for synthetic input.
//!
//! Every Stop (soft "stop"/"bas", the double-Esc hard stop, a physical
//! takeover, a new directive) bumps the [`SafetyGate`] epoch. Work that was
//! queued before that bump must never reach `SendInput`, even when it is
//! already past the agent loop's own check: waiting for the ghost cursor,
//! between typing or drag chunks, or a late voice tool callback.
//!
//! A dispatcher [`arm`]s the fence on its thread with the epoch its work
//! belongs to. The input motor and the dispatcher call [`check`] right before
//! each injection; once the gate's epoch has moved on, the check fails and
//! nothing more is sent. A cancelled task never resumes: a new directive
//! starts a new epoch and arms again.
//!
//! The fence is per thread and nests: an inner `arm` keeps the outer (older)
//! epoch, so a turn's actions stay bound to the turn that queued them.

use crate::safety::{SafetyGate, SafetyMode};
use crate::{KratosError, Result};
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    static ARMED: RefCell<Option<(Arc<SafetyGate>, u64)>> = const { RefCell::new(None) };
}

/// Restores the previous fence of this thread when dropped.
#[must_use = "the fence is disarmed as soon as this guard is dropped"]
pub struct Armed {
    prev: Option<(Arc<SafetyGate>, u64)>,
}

impl Drop for Armed {
    fn drop(&mut self) {
        let prev = self.prev.take();
        ARMED.with(|a| *a.borrow_mut() = prev);
    }
}

/// Bind this thread's input to `epoch` of `gate` until the guard drops. If
/// the thread is already armed for the same gate, the outer epoch is kept.
pub fn arm(gate: &Arc<SafetyGate>, epoch: u64) -> Armed {
    ARMED.with(|a| {
        let mut slot = a.borrow_mut();
        let prev = slot.clone();
        let keep_outer = prev.as_ref().is_some_and(|(g, _)| Arc::ptr_eq(g, gate));
        if !keep_outer {
            *slot = Some((Arc::clone(gate), epoch));
        }
        Armed { prev }
    })
}

/// Arm with the gate's current epoch (or keep an outer fence). Returns the
/// guard and the epoch this thread is bound to.
pub fn arm_now(gate: &Arc<SafetyGate>) -> (Armed, u64) {
    let guard = arm(gate, gate.epoch());
    let epoch = armed_epoch().map_or_else(|| gate.epoch(), |(_, e)| e);
    (guard, epoch)
}

/// The gate and epoch this thread is bound to, if any.
pub fn armed_epoch() -> Option<(Arc<SafetyGate>, u64)> {
    ARMED.with(|a| a.borrow().clone())
}

/// Why `gate` no longer allows input bound to `epoch`, if it doesn't.
pub fn cancelled_reason(gate: &SafetyGate, epoch: u64) -> Option<&'static str> {
    if gate.mode() == SafetyMode::Stopped {
        Some("the hard stop is latched; resume locally from the HUD")
    } else if gate.mode() == SafetyMode::PausedPhysical {
        Some("you took over the mouse or keyboard; the task was cancelled")
    } else if gate.epoch() != epoch {
        Some("Stop arrived (or a newer directive took over); the cancelled task does not resume")
    } else {
        None
    }
}

/// Ok while this thread's armed work may still inject input. An unarmed
/// thread is not fenced here (the motor's hard-stop latch still applies).
pub fn check() -> Result<()> {
    match armed_epoch() {
        Some((gate, epoch)) => match cancelled_reason(&gate, epoch) {
            Some(why) => Err(KratosError::Denied(format!("input cancelled: {why}"))),
            None => Ok(()),
        },
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unarmed_threads_pass_and_armed_threads_stop_at_the_next_epoch() {
        assert!(check().is_ok());
        let gate = Arc::new(SafetyGate::default());
        let epoch = gate.begin_run().expect("a run starts");
        let fence = arm(&gate, epoch);
        assert!(check().is_ok());
        gate.cancel_run();
        let err = check().expect_err("a soft stop fences armed input");
        assert!(err.to_string().contains("does not resume"), "{err}");
        drop(fence);
        assert!(check().is_ok(), "disarmed when the guard drops");
    }

    #[test]
    fn nested_arms_keep_the_outer_epoch_and_hard_stop_and_takeover_fence() {
        let gate = Arc::new(SafetyGate::default());
        let epoch = gate.begin_run().expect("run");
        let _outer = arm(&gate, epoch);
        let next = gate.begin_run().expect("a newer run");
        {
            let (_inner, bound) = arm_now(&gate);
            assert_eq!(bound, epoch, "the inner arm keeps the turn that queued the work");
            assert!(check().is_err(), "the newer directive superseded the old turn");
        }
        let _ = next;
        let gate2 = Arc::new(SafetyGate::default());
        let e2 = gate2.begin_run().expect("run");
        {
            let _g = arm(&gate2, e2);
            gate2.on_physical_activity();
            assert!(check().unwrap_err().to_string().contains("took over"));
        }
        let gate3 = Arc::new(SafetyGate::default());
        let e3 = gate3.begin_run().expect("run");
        let _g3 = arm(&gate3, e3);
        gate3.hard_stop();
        assert!(check().unwrap_err().to_string().contains("hard stop"));
    }
}
