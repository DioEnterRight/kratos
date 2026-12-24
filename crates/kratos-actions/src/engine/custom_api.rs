//! `connectors` ops for auto-built API connectors ("make a connector for X"):
//! `build`, `custom`, `custom_show`, `custom_enable`, `custom_disable`,
//! `custom_remove`. See [`kratos_connectors::apiconn`] for how a site is
//! explored and turned into a connector.
//!
//! * `build` always files the local HUD confirmation naming the exact site
//!   (MCP clients can never confirm), and nothing is launched before it.
//! * Turning a connector on, and removing it, also need the local
//!   confirmation; turning one off does not.
//! * A build stops on Stop, on the hard stop and on the stop fence, and
//!   within its attempt and time budgets.

use super::{outcome, Args, CapabilityEngine};
use kratos_connectors::apiconn::{self, explore, BuildRequest};
use kratos_core::{CapabilityOutcome, KratosError, Result};
use serde_json::{json, Value};

/// Folder of custom connector specs, under the data dir.
pub(crate) fn custom_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("connectors").join("custom")
}

fn spec_rows(specs: &[std::sync::Arc<apiconn::ConnectorSpec>]) -> Vec<Value> {
    specs
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "site": s.site,
                "enabled": s.enabled,
                "endpoints": s.endpoints.len(),
                "read": s.reads(),
                "auth": s.auth.style.label(),
                "created": s.created,
            })
        })
        .collect()
}

impl CapabilityEngine {
    /// Why a running build must end now, if it must: Stop (soft stop
    /// generation), the hard stop, or the stop fence's epoch moving on. The
    /// user's own mouse and keyboard do not end it: they may be signing in.
    fn build_stop_reason(&self, generation: u64) -> Option<String> {
        if self.guard.stop_generation() != generation {
            return Some("Stop arrived".into());
        }
        if self.ctx.gate.mode() == kratos_core::SafetyMode::Stopped {
            return Some("the hard stop is latched".into());
        }
        if let Some((gate, epoch)) = kratos_core::fence::armed_epoch() {
            if gate.mode() == kratos_core::SafetyMode::Stopped || gate.epoch() != epoch {
                return Some("Stop arrived (or a newer directive took over)".into());
            }
        }
        None
    }

    fn build_connector(&self, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
        let hub = self.connectors.clone();
        let store = hub.custom_store().ok_or_else(|| KratosError::NotConfigured("custom connectors are not available here".into()))?;
        let raw = a.req_any(&["site", "url", "domain"])?;
        let site = apiconn::normalize_site(&raw)?;
        let host = site.host_str().unwrap_or_default().to_string();
        let name = match a.str("name") {
            Some(n) => {
                let n = n.trim().to_ascii_lowercase();
                if !kratos_core::connectors::valid_name(&n) {
                    return Err(KratosError::Denied(format!(
                        "`{n}` is not a valid connector name (a-z, 0-9, - or _, starting with a letter, up to 24)"
                    )));
                }
                if hub.name_taken(&n) {
                    return Err(KratosError::Denied(format!("a connector named {n} already exists; remove it first or pick another name")));
                }
                n
            }
            None => apiconn::suggest_name(&site, &|n| hub.name_taken(n)),
        };
        let max_attempts = a.u64("max_attempts").map(|n| n.clamp(1, u64::from(explore::MAX_ATTEMPTS)) as u32);
        let max_secs = a.u64("max_seconds").or_else(|| a.u64("max_secs")).map(|n| n.clamp(10, explore::MAX_SECS));
        let signin_secs = a.u64("signin_secs").map(|n| n.min(300));
        let attempts_shown = max_attempts.unwrap_or(explore::DEFAULT_ATTEMPTS);
        let minutes = max_secs.unwrap_or(explore::DEFAULT_SECS).div_ceil(60);
        // The confirmation pins exactly this site, name and budget.
        let mut pinned = json!({ "op": "build", "site": site.as_str(), "name": name });
        for (k, v) in [("max_attempts", max_attempts.map(u64::from)), ("max_seconds", max_secs), ("signin_secs", signin_secs)] {
            if let Some(v) = v {
                pinned[k] = json!(v);
            }
        }
        let summary = format!(
            "Build an API connector “{name}” for {host}: open {} in a separate Chrome/Edge window, let you sign in, then explore it \
             read-only (up to {attempts_shown} steps, {minutes} min) and record its API calls. Only do this for a site you use, and \
             respect its Terms of Service.",
            site.as_str()
        );
        let reason =
            format!("Opens and explores {host} in your browser; nothing is sent that changes data. Respect the site's Terms of Service.");
        if let Some(pending) = self.confirm_always(confirmed, "connectors", &pinned, summary, reason) {
            return Ok(pending);
        }
        if hub.name_taken(&name) {
            return Err(KratosError::Denied(format!("a connector named {name} already exists")));
        }
        let generation = self.guard.stop_generation();
        if let Some(why) = self.build_stop_reason(generation) {
            return Err(KratosError::Denied(format!("not started: {why}")));
        }
        let capture_root = self.subdir("connectors")?.join("capture");
        std::fs::create_dir_all(&capture_root)?;
        let req = BuildRequest { site, name, max_attempts, max_secs, signin_secs };
        let report = apiconn::build(&req, &store, hub.host().as_ref(), &capture_root, &|| self.build_stop_reason(generation));
        hub.reload_custom();
        let report = report?;
        let endpoints: Vec<Value> = report
            .spec
            .endpoints
            .iter()
            .map(|e| json!({ "tool": kratos_connectors::safety::tool_name(&report.spec.name, &e.name), "method": e.method, "path": e.path, "read": e.read }))
            .collect();
        outcome(
            report.line(),
            json!({
                "connector": report.spec.name,
                "site": report.spec.site,
                "enabled": false,
                "auth": report.spec.auth.style.label(),
                "auth_saved": report.auth_saved,
                "attempts": report.attempts,
                "pages": report.pages,
                "requests": report.requests,
                "blocked": report.blocked,
                "skipped_controls": report.skipped_controls,
                "ended_early": report.ended,
                "endpoints": endpoints,
            }),
        )
    }

    fn custom_toggle(&self, name: &str, enabled: bool, confirmed: bool, a: &Args) -> Result<CapabilityOutcome> {
        let hub = self.connectors.clone();
        let spec = hub.custom_spec(name).ok_or_else(|| KratosError::Denied(format!("there is no custom connector named {name}")))?;
        if enabled && !spec.enabled {
            let n = spec.endpoints.len();
            let summary = format!(
                "Turn on custom connector {name} ({}): {n} tools for the assistant — {} read, {} change data (each change asks you again).",
                spec.site,
                spec.reads(),
                n - spec.reads()
            );
            let mut pinned = a.0.clone();
            pinned["op"] = json!("custom_enable");
            pinned["name"] = json!(name);
            if let Some(p) = self.confirm_always(confirmed, "connectors", &pinned, summary, "Gives the assistant this site's API".into()) {
                return Ok(p);
            }
        }
        let spec = hub.set_custom_enabled(name, enabled)?;
        let line = if enabled {
            format!("{name} is on: {} tools available.", spec.endpoints.len())
        } else {
            format!("{name} is off; its tools are no longer offered.")
        };
        outcome(line, json!({ "connector": name, "enabled": enabled }))
    }

    fn custom_remove(&self, name: &str, confirmed: bool) -> Result<CapabilityOutcome> {
        let hub = self.connectors.clone();
        let spec = hub.custom_spec(name).ok_or_else(|| KratosError::Denied(format!("there is no custom connector named {name}")))?;
        let pinned = json!({ "op": "custom_remove", "name": name });
        let summary = format!("Delete custom connector {name} ({}): its spec, capture log and stored sign-in.", spec.site);
        if let Some(p) =
            self.confirm_always(confirmed, "connectors", &pinned, summary, "Deletes the connector and its vault sign-in".into())
        {
            return Ok(p);
        }
        hub.remove_custom(name)?;
        outcome(format!("{name} removed, with its stored sign-in."), json!({ "connector": name, "removed": true }))
    }
}

/// Custom-connector ops of the `connectors` capability; `None` for other ops.
pub(crate) fn op(e: &CapabilityEngine, op: &str, a: &Args, confirmed: bool) -> Option<Result<CapabilityOutcome>> {
    let hub = e.connectors.clone();
    let name = || a.req_any(&["name", "id", "connector"]);
    Some(match op {
        "build" | "build_connector" | "make" => e.build_connector(a, confirmed),
        "custom" | "custom_list" => {
            let specs = hub.custom_specs();
            let rows = spec_rows(&specs);
            let on = specs.iter().filter(|s| s.enabled).count();
            outcome(format!("{} custom connectors ({on} on).", rows.len()), json!({ "custom": rows }))
        }
        "custom_show" => name().and_then(|n| {
            let spec = hub.custom_spec(&n).ok_or_else(|| KratosError::Denied(format!("there is no custom connector named {n}")))?;
            let endpoints: Vec<Value> = spec
                .endpoints
                .iter()
                .map(|ep| {
                    json!({
                        "tool": kratos_connectors::safety::tool_name(&spec.name, &ep.name),
                        "method": ep.method,
                        "origin": ep.origin,
                        "path": ep.path,
                        "read": ep.read,
                        "query": ep.query.iter().map(|q| q.name.clone()).collect::<Vec<_>>(),
                        "body": ep.body.as_ref().map(|b| b.kind.clone()),
                        "samples": ep.samples,
                    })
                })
                .collect();
            outcome(
                format!("{}: {} endpoints, {} ({}).", spec.name, spec.endpoints.len(), spec.site, if spec.enabled { "on" } else { "off" }),
                json!({ "connector": spec.name, "site": spec.site, "enabled": spec.enabled, "auth": spec.auth.style.label(), "endpoints": endpoints, "notes": spec.notes }),
            )
        }),
        "custom_enable" => name().and_then(|n| e.custom_toggle(&n, true, confirmed, a)),
        "custom_disable" => name().and_then(|n| e.custom_toggle(&n, false, confirmed, a)),
        "custom_remove" => name().and_then(|n| e.custom_remove(&n, confirmed)),
        // `connect` / `disconnect` / `remove` on a custom connector's name.
        "connect" | "enable" | "remove" | "disconnect" | "sign_out" | "signout" | "logout"
            if a.any_str(&["name", "id", "server"]).is_some_and(|n| hub.custom_spec(&n).is_some()) =>
        {
            let n = a.any_str(&["name", "id", "server"]).unwrap_or_default();
            match op {
                "connect" | "enable" => e.custom_toggle(&n, true, confirmed, a),
                "remove" => e.custom_remove(&n, confirmed),
                _ => e.custom_toggle(&n, false, confirmed, a),
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::mock_engine;
    use super::*;
    use kratos_connectors::apiconn::spec::{AuthSpec, AuthStyle, SPEC_VERSION};
    use kratos_connectors::apiconn::{ConnectorSpec, EndpointSpec};
    use kratos_core::connectors::{ConnState, ConnectorRequest};

    fn saved(e: &CapabilityEngine, name: &str) -> ConnectorSpec {
        let ep = |n: &str, m: &str, read: bool| EndpointSpec {
            name: n.into(),
            method: m.into(),
            origin: "https://shop.example".into(),
            path: "/api/items".into(),
            path_params: vec![],
            query: vec![],
            body: None,
            response: json!({}),
            samples: 1,
            read,
            description: String::new(),
        };
        let spec = ConnectorSpec {
            version: SPEC_VERSION,
            name: name.into(),
            site: "https://shop.example".into(),
            created: String::new(),
            generator: "test".into(),
            enabled: false,
            auth: AuthSpec { style: AuthStyle::Bearer, name: String::new() },
            endpoints: vec![ep("get_items", "GET", true), ep("post_items", "POST", false)],
            notes: vec![],
        };
        e.connectors().custom_store().unwrap().save(&spec).unwrap();
        e.connectors().reload_custom();
        spec
    }

    #[test]
    fn build_needs_the_local_confirmation_naming_the_site_and_launches_nothing_before() {
        let (_d, e, _m) = mock_engine();
        let out = e.invoke("connectors", &json!({"op": "build", "site": "Shop.Example", "max_attempts": 50}));
        assert!(out.needs_confirmation, "{}", out.summary);
        let view = e.ctx.gate.pending_view().expect("pending ticket");
        assert!(view.summary.contains("https://shop.example/"), "{}", view.summary);
        assert!(view.summary.contains("Terms of Service"), "{}", view.summary);
        assert!(view.summary.contains("50 steps"), "{}", view.summary);
        assert!(!e.data_dir().join("connectors").join("capture").exists(), "no browser profile before the confirmation");
        // The same call again (an MCP client cannot confirm) only files another hold.
        assert!(e.invoke("connectors", &json!({"op": "build", "site": "shop.example"})).needs_confirmation);
        // Bad sites are refused before any confirmation.
        let bad = e.invoke("connectors", &json!({"op": "build", "site": "http://shop.example"}));
        assert!(!bad.ok && !bad.needs_confirmation, "{}", bad.summary);
        let bad = e.invoke("connectors", &json!({"op": "build", "site": "shop.example", "name": "Bad Name"}));
        assert!(!bad.ok && !bad.needs_confirmation);
    }

    #[test]
    fn a_confirmed_build_does_not_start_after_stop() {
        let (_d, e, _m) = mock_engine();
        let generation = e.guard.stop_generation();
        assert!(e.build_stop_reason(generation).is_none());
        e.guard.stopped();
        assert_eq!(e.build_stop_reason(generation).as_deref(), Some("Stop arrived"));
        // Hard stop: the run is refused before anything launches.
        let (_d, e, _m) = mock_engine();
        e.ctx.gate.hard_stop();
        assert_eq!(e.build_stop_reason(e.guard.stop_generation()).as_deref(), Some("the hard stop is latched"));
        assert!(!e.data_dir().join("connectors").join("capture").exists());
    }

    #[test]
    fn names_avoid_existing_connectors() {
        let (_d, e, _m) = mock_engine();
        saved(&e, "shop");
        let out = e.invoke("connectors", &json!({"op": "build", "site": "shop.example"}));
        assert!(out.needs_confirmation);
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(view.summary.contains("“shop-2”"), "{}", view.summary);
        let taken = e.invoke("connectors", &json!({"op": "build", "site": "shop.example", "name": "github"}));
        assert!(!taken.ok && taken.summary.contains("already exists"), "{}", taken.summary);
    }

    #[test]
    fn custom_connectors_default_off_enable_needs_confirmation_disable_does_not() {
        let (_d, e, _m) = mock_engine();
        saved(&e, "shop");
        assert!(e.connectors().tools().is_empty(), "off by default");
        let list = e.invoke("connectors", &json!({"op": "custom"}));
        assert_eq!(list.data["custom"][0]["enabled"], false);
        let on = e.invoke("connectors", &json!({"op": "custom_enable", "name": "shop"}));
        assert!(on.needs_confirmation, "{}", on.summary);
        assert!(e.connectors().tools().is_empty(), "still off until confirmed");
        let view = e.ctx.gate.pending_view().unwrap();
        assert!(view.summary.contains("1 read, 1 change data"), "{}", view.summary);
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        let tools = e.connectors().tools();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().any(|t| t.name == "shop__post_items" && t.write));
        let off = e.invoke("connectors", &json!({"op": "disconnect", "name": "shop"}));
        assert!(off.ok && !off.needs_confirmation, "{}", off.summary);
        assert!(e.connectors().tools().is_empty());
        let show = e.invoke("connectors", &json!({"op": "custom_show", "name": "shop"}));
        assert_eq!(show.data["endpoints"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn autopilot_neither_builds_nor_turns_on_a_connector() {
        use kratos_core::autopilot::{enter, Origin};
        let (_d, e, _m) = mock_engine();
        saved(&e, "shop");
        e.ctx.gate.set_autopilot(true);
        let _me = enter(Origin::Voice);
        for args in [
            json!({"op": "connect", "name": "shop"}),
            json!({"op": "custom_enable", "name": "shop"}),
            json!({"op": "build", "site": "other.example"}),
            json!({"op": "make", "site": "other.example"}),
        ] {
            let out = e.invoke("connectors", &args);
            assert!(out.needs_confirmation, "{args}: {}", out.summary);
            e.ctx.gate.cancel_local(None);
        }
        assert!(e.connectors().tools().is_empty());
    }

    #[test]
    fn remove_needs_confirmation_and_clears_the_vault() {
        let (_d, e, m) = mock_engine();
        saved(&e, "shop");
        let out = e.invoke("connectors", &json!({"op": "custom_remove", "name": "shop"}));
        assert!(out.needs_confirmation);
        assert!(e.connectors().custom_spec("shop").is_some(), "nothing removed before the confirmation");
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        let done = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(done.ok, "{}", done.summary);
        assert!(e.connectors().custom_spec("shop").is_none());
        let removed = m.calls_of("secret_remove").iter().any(|a| a["name"] == "Kratos:apiconn:shop");
        assert!(removed, "{:?}", m.calls());
    }

    #[test]
    fn the_sheet_toggles_and_removes_custom_connectors() {
        let (_d, e, _m) = mock_engine();
        saved(&e, "shop");
        let snap = e.connector_request(ConnectorRequest::SetCustomEnabled { name: "shop".into(), enabled: true });
        let row = snap.items.iter().find(|i| i.id == "shop").unwrap();
        assert_eq!((row.kind.as_str(), row.state), (kratos_connectors::hub::CUSTOM_KIND, ConnState::Connected));
        let snap = e.connector_request(ConnectorRequest::SetCustomEnabled { name: "shop".into(), enabled: false });
        assert_eq!(snap.items.iter().find(|i| i.id == "shop").unwrap().state, ConnState::Disabled);
        let snap = e.connector_request(ConnectorRequest::Remove("shop".into()));
        assert!(!snap.items.iter().any(|i| i.id == "shop"));
        assert_eq!(snap.message.as_ref().map(|m| m.1), Some(true));
    }
}
