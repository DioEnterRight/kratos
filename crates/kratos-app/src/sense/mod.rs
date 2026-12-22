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
        guard_clipboard(rt);
    }
}

fn guard_clipboard(rt: &Arc<KratosRuntime>) {
    let (wanted, copied) = (Arc::downgrade(rt), Arc::downgrade(rt));
    let started = crate::platform::watch_clipboard(
        move || wanted.upgrade().is_some_and(|rt| rt.engine.sense.config().clipboard_guard),
        move |text, idle_ms, own| {
            if let Some(rt) = copied.upgrade() {
                rt.engine.sense.clipboard_changed(&rt.engine, &text, idle_ms, own);
            }
        },
    );
    if let Err(e) = started {
        tracing::warn!("clipboard guard unavailable: {e}");
    }
}
