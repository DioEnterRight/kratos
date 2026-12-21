//! Runtime side of the CONNECTORS sheet: run a request on the engine's
//! connector hub (off the HUD thread — a sign-in waits for the browser) and
//! publish the snapshot back as [`KratosEvent::Connectors`].

use crate::runtime::KratosRuntime;
use kratos_core::connectors::ConnectorRequest;
use kratos_core::{FeedKind, KratosEvent, ToastLevel};

/// Long operations first show "working" so the sheet never looks frozen.
fn is_slow(req: &ConnectorRequest) -> bool {
    matches!(req, ConnectorRequest::Connect(_) | ConnectorRequest::SignIn(_) | ConnectorRequest::AddCustom { .. })
}

/// Handle one request and publish the result (`open` = show the sheet).
pub fn handle(rt: &KratosRuntime, req: ConnectorRequest, open: bool) {
    let engine = &rt.agent.engine;
    if is_slow(&req) {
        rt.bus.feed(FeedKind::Info, "Connectors", "Connecting… finish any sign-in in your browser.", None, None);
    }
    let snapshot = engine.connector_request(req);
    if let Some((msg, ok)) = &snapshot.message {
        rt.bus.toast(if *ok { ToastLevel::Success } else { ToastLevel::Warning }, msg.clone());
        rt.bus.feed(if *ok { FeedKind::Result } else { FeedKind::Error }, "Connectors", msg.clone(), Some(*ok), None);
    }
    rt.bus.emit(KratosEvent::Connectors { snapshot: Box::new(snapshot), open });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_requests_are_flagged() {
        assert!(is_slow(&ConnectorRequest::SignIn("google".into())));
        assert!(!is_slow(&ConnectorRequest::Refresh));
        assert!(!is_slow(&ConnectorRequest::Disconnect("x".into())));
    }
}
