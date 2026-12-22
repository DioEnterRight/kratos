//! The app side of the sense features: what needs a device or its own thread.

mod sound;

use crate::runtime::KratosRuntime;
use std::sync::Arc;

/// Started with the HUD session; everything here sleeps until there is work.
pub fn start(rt: &Arc<KratosRuntime>) {
    // tests drive the runtime with mock hooks: they must never make a noise
    if cfg!(not(test)) {
        sound::start(rt);
    }
}
