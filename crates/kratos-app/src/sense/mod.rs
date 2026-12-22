//! The app side of the sense features: what needs a device or its own thread.

mod sound;

use crate::runtime::KratosRuntime;
use kratos_actions::CapabilityEngine;
use kratos_core::autopilot::Origin;
use std::sync::Arc;

/// Is this request the answer to an offer KRATOS made? Then handle it here.
pub fn claim(engine: &CapabilityEngine, text: &str, origin: Origin) -> Option<String> {
    let _origin = kratos_core::autopilot::enter(origin);
    engine.sense.answer_offer(engine, text)
}

/// The owner's request has been carried out.
pub fn done(engine: &CapabilityEngine, text: &str) {
    engine.sense.request_done(engine, text, kratos_core::unix_secs());
}

/// Started with the HUD session; everything here sleeps until there is work.
pub fn start(rt: &Arc<KratosRuntime>) {
    // tests drive the runtime with mock hooks: they must never make a noise
    if cfg!(not(test)) {
        sound::start(rt);
    }
}
