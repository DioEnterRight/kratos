//! Custom (auto-built API) connectors inside the hub: off by default,
//! endpoints exposed only once turned on (GET = read lane, others = write
//! lane), calls carry the vault sign-in, removal also clears the vault.

use kratos_connectors::apiconn::spec::{AuthSpec, AuthStyle, SPEC_VERSION};
use kratos_connectors::apiconn::{ConnectorSpec, CustomStore, EndpointSpec};
use kratos_connectors::hub::CUSTOM_KIND;
use kratos_connectors::{ConnectorHost, Hub, MemoryHost};
use kratos_core::connectors::ConnState;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;

fn endpoint(origin: &str, name: &str, method: &str, path: &str, params: &[&str], read: bool) -> EndpointSpec {
    EndpointSpec {
        name: name.into(),
        method: method.into(),
        origin: origin.into(),
        path: path.into(),
        path_params: params.iter().map(|p| p.to_string()).collect(),
        query: vec![],
        body: None,
        response: json!({}),
        samples: 2,
        read,
        description: "seen during exploration".into(),
    }
}

fn spec(origin: &str) -> ConnectorSpec {
    ConnectorSpec {
        version: SPEC_VERSION,
        name: "shop".into(),
        site: origin.into(),
        created: "2026-12-21T00:00:00Z".into(),
        generator: "test".into(),
        enabled: false,
        auth: AuthSpec { style: AuthStyle::Cookie, name: String::new() },
        endpoints: vec![
            endpoint(origin, "get_orders_by_order_id", "GET", "/api/orders/{order_id}", &["order_id"], true),
            endpoint(origin, "delete_orders_by_order_id", "DELETE", "/api/orders/{order_id}", &["order_id"], false),
        ],
        notes: vec![],
    }
}

fn one_shot(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            head.push_str(&line);
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        let mut s = s;
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            .unwrap();
        head
    });
    (format!("http://127.0.0.1:{port}"), h)
}

#[test]
fn custom_connectors_are_off_until_turned_on_then_callable_and_removable() {
    let (origin, server) = one_shot(r#"{"id":5,"total":12}"#);
    let dir = tempfile::tempdir().unwrap();
    let store = CustomStore::new(dir.path());
    store.save(&spec(&origin)).unwrap();
    let cookie = format!("sid={}", "Vq4".repeat(9));
    let host = Arc::new(MemoryHost::new().with_secret("Kratos:apiconn:shop", &json!({ "cookie": cookie }).to_string()));
    let hub = Hub::with_builtins(host.clone(), &[], vec![]);
    assert!(hub.custom_specs().is_empty(), "no store set: nothing offered");
    hub.set_custom_dir(dir.path());
    assert!(hub.name_taken("shop"));

    // Default off: listed in the sheet, no tools.
    assert!(hub.tools().is_empty());
    let row = hub.snapshot().items.into_iter().find(|i| i.id == "shop").unwrap();
    assert_eq!((row.kind.as_str(), row.state, row.tools), (CUSTOM_KIND, ConnState::Disabled, 0));
    assert!(hub.call("shop__get_orders_by_order_id", &json!({"order_id": "5"}), None).is_err());

    // On: both endpoints exposed in their lanes.
    hub.set_custom_enabled("shop", true).unwrap();
    let tools = hub.tools();
    let get = tools.iter().find(|t| t.name == "shop__get_orders_by_order_id").unwrap();
    let del = tools.iter().find(|t| t.name == "shop__delete_orders_by_order_id").unwrap();
    assert!(!get.write && del.write, "GET reads; DELETE needs the local confirmation");
    assert_eq!(get.schema["required"], json!(["order_id"]));
    assert_eq!(hub.snapshot().items.into_iter().find(|i| i.id == "shop").unwrap().state, ConnState::Connected);
    assert!(store.load("shop").unwrap().enabled, "the switch is saved in the spec");

    let out = hub.call("shop__get_orders_by_order_id", &json!({"order_id": "5"}), None).unwrap();
    let req = server.join().unwrap();
    assert!(req.starts_with("GET /api/orders/5 "), "{req}");
    assert!(req.contains(&cookie), "the vault sign-in is sent");
    assert_eq!(out.data["structured"]["total"], 12);
    assert!(hub.doctor_lines(false).iter().any(|l| l.1 == "connector shop (custom)"));

    // Off again, then removed with its vault entry.
    hub.set_custom_enabled("shop", false).unwrap();
    assert!(hub.tools().is_empty());
    hub.remove_custom("shop").unwrap();
    assert!(host.secret("Kratos:apiconn:shop").is_none());
    assert!(!store.exists("shop") && hub.custom_specs().is_empty());
    assert!(hub.remove_custom("shop").is_err());
}
