//! The app side of the sense features: what needs a device or its own thread.

mod sound;

use crate::platform::ClipboardWatch;
use crate::runtime::KratosRuntime;
use kratos_actions::sense::Calls;
use kratos_actions::CapabilityEngine;
use kratos_core::autopilot::Origin;
use std::sync::Arc;
use std::time::Duration;

/// Is this request the answer to an offer KRATOS made? Then handle it here.
pub fn claim(engine: &CapabilityEngine, text: &str, origin: Origin) -> Option<String> {
    let _origin = kratos_core::autopilot::enter(origin);
    engine.sense.answer_offer(engine, text)
}

/// The owner's request has been carried out with `calls`.
pub fn done(engine: &CapabilityEngine, text: &str, calls: Calls) {
    engine.sense.request_done(engine, text, calls, kratos_core::unix_secs());
}

/// A turn of the live conversation has ended.
pub fn live_done(engine: &CapabilityEngine, text: &str) {
    engine.sense.live_done(engine, text, kratos_core::unix_secs());
}

/// The `sense` worker of a HUD session: starts what needs a device or its own
/// thread, then sleeps until shutdown and takes it all down again.
pub fn run(rt: Arc<KratosRuntime>) {
    // tests drive the runtime with mock hooks: they must never make a noise
    if cfg!(test) {
        return;
    }
    let sounds = sound::start(&rt);
    let clipboard = guard_clipboard(&rt);
    while !rt.wait_stop(Duration::from_secs(3600)) {}
    drop((sounds, clipboard));
}

fn guard_clipboard(rt: &Arc<KratosRuntime>) -> Option<ClipboardWatch> {
    let (wanted, copied) = (Arc::downgrade(rt), Arc::downgrade(rt));
    let started = crate::platform::watch_clipboard(
        move || wanted.upgrade().is_some_and(|rt| rt.engine.sense.config().clipboard_guard),
        move |text, idle_ms, own| {
            if let Some(rt) = copied.upgrade() {
                rt.engine.sense.clipboard_changed(&rt.engine, &text, idle_ms, own);
            }
        },
    );
    started.inspect_err(|e| tracing::warn!("clipboard guard unavailable: {e}")).ok()
}
