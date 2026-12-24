//! MCP resources: live KRATOS state exposed as readable `kratos://` documents.

use crate::protocol::{ProtocolVersion, RpcError};
use crate::tools::{capability_list, capability_value};
use crate::DesktopBridge;
use kratos_actions::registry::{self, CapabilityGroup};
use serde_json::{json, Map, Value};

pub const CAPABILITIES_URI: &str = "kratos://capabilities";
pub const MANUAL_URI: &str = "kratos://manual";
pub const SESSION_URI: &str = "kratos://session";
pub const TELEMETRY_URI: &str = "kratos://telemetry";
pub const MEMORY_RECENT_URI: &str = "kratos://memory/recent";
/// RFC 6570 template for one capability.
pub const CAPABILITY_TEMPLATE: &str = "kratos://capability/{id}";
const CAPABILITY_PREFIX: &str = "kratos://capability/";
/// How many memories `kratos://memory/recent` returns.
pub const RECENT_MEMORY_LIMIT: usize = 20;

/// One static resource definition.
#[derive(Debug, Clone, Copy)]
pub struct ResourceSpec {
    pub uri: &'static str,
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
    pub audience: &'static [&'static str],
    pub priority: f64,
}

pub fn catalog() -> Vec<ResourceSpec> {
    vec![
        ResourceSpec {
            uri: SESSION_URI,
            name: "session",
            title: "KRATOS session",
            description: "Live safety mode, brain engine/model and memory size.",
            mime_type: "application/json",
            audience: &["user", "assistant"],
            priority: 0.9,
        },
        ResourceSpec {
            uri: MANUAL_URI,
            name: "manual",
            title: "Capability manual",
            description:
                "Markdown manual of all 53 capabilities with operations, setup state and the safety rules MCP clients must follow.",
            mime_type: "text/markdown",
            audience: &["assistant"],
            priority: 0.85,
        },
        ResourceSpec {
            uri: CAPABILITIES_URI,
            name: "capabilities",
            title: "Capability registry",
            description: "The 53-capability registry as JSON (id, group, setup, usage, triggers).",
            mime_type: "application/json",
            audience: &["assistant"],
            priority: 0.7,
        },
        ResourceSpec {
            uri: TELEMETRY_URI,
            name: "telemetry",
            title: "System telemetry",
            description: "CPU (total and per core), memory, swap, disk, processes, uptime and network throughput.",
            mime_type: "application/json",
            audience: &["user", "assistant"],
            priority: 0.6,
        },
        ResourceSpec {
            uri: MEMORY_RECENT_URI,
            name: "memory_recent",
            title: "Recent memories",
            description: "The most recent Cerebro memories (newest first).",
            mime_type: "application/json",
            audience: &["assistant"],
            priority: 0.5,
        },
    ]
}

fn annotations(audience: &[&str], priority: f64) -> Value {
    json!({ "audience": audience, "priority": priority })
}

impl ResourceSpec {
    pub fn to_value(&self, version: ProtocolVersion) -> Value {
        let mut map = Map::new();
        map.insert("uri".into(), json!(self.uri));
        map.insert("name".into(), json!(self.name));
        if version.has_structured_output() {
            map.insert("title".into(), json!(self.title));
        }
        map.insert("description".into(), json!(self.description));
        map.insert("mimeType".into(), json!(self.mime_type));
        map.insert("annotations".into(), annotations(self.audience, self.priority));
        Value::Object(map)
    }
}

pub fn definitions(version: ProtocolVersion) -> Vec<Value> {
    catalog().iter().map(|r| r.to_value(version)).collect()
}

pub fn templates(version: ProtocolVersion) -> Vec<Value> {
    let mut map = Map::new();
    map.insert("uriTemplate".into(), json!(CAPABILITY_TEMPLATE));
    map.insert("name".into(), json!("capability"));
    if version.has_structured_output() {
        map.insert("title".into(), json!("Capability detail"));
    }
    map.insert("description".into(), json!("One capability's registry entry by id (complete `id` with completion/complete)."));
    map.insert("mimeType".into(), json!("application/json"));
    map.insert("annotations".into(), annotations(&["assistant"], 0.6));
    vec![Value::Object(map)]
}

/// The markdown manual behind `kratos://manual`.
pub fn manual_markdown() -> String {
    let mut out = String::from(
        "# KRATOS capability manual\n\n\
KRATOS drives this Windows 11 PC through a hardware safety gate.\n\n\
## Rules for MCP clients\n\n\
- Call a capability with `capability_invoke {id, args}`; `args.op` selects the operation listed below.\n\
- Destructive operations (deleting, moving or trashing files, killing processes, power transitions, closing windows, shell commands, messages to new recipients) are refused with a notice and nothing is queued. The user runs them **on this PC**, in the HUD or with `kratos invoke <id> --args ... --confirm`. MCP clients can never confirm.\n\
- `session_stop` latches the hard stop (same as Esc Esc). Only the user can resume, locally. `session_resume` always reports `false`.\n\
- Ground pointer coordinates with `desktop_observe` before `desktop_act`.\n",
    );
    for group in CapabilityGroup::ALL {
        let caps: Vec<_> = registry::CAPABILITIES.iter().filter(|c| c.group == group).collect();
        if caps.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}\n\n", group.label()));
        for c in caps {
            out.push_str(&format!("- **{}** — {} *({})*  \n  ops: `{}`\n", c.id, c.summary, c.setup.label(), c.usage));
        }
    }
    out
}

fn text_contents(uri: &str, mime: &str, text: String) -> Vec<Value> {
    vec![json!({ "uri": uri, "mimeType": mime, "text": text })]
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn backend(uri: &str, err: kratos_core::KratosError) -> RpcError {
    RpcError::internal(format!("Could not read {uri}: {err}")).with_data(json!({ "uri": uri }))
}

/// `resources/read` contents for `uri`.
pub fn read<B: DesktopBridge + ?Sized>(bridge: &B, uri: &str) -> Result<Vec<Value>, RpcError> {
    let uri = uri.trim();
    match uri {
        CAPABILITIES_URI => {
            let list = capability_list(None, None, None);
            Ok(text_contents(uri, "application/json", pretty(&json!({ "count": list.len(), "capabilities": list }))))
        }
        MANUAL_URI => Ok(text_contents(uri, "text/markdown", manual_markdown())),
        SESSION_URI => {
            let status = bridge.status().map_err(|e| backend(uri, e))?;
            let value = serde_json::to_value(status).map_err(|e| RpcError::internal(e.to_string()))?;
            Ok(text_contents(uri, "application/json", pretty(&value)))
        }
        TELEMETRY_URI => {
            let snapshot = bridge.system("snapshot", json!({})).map_err(|e| backend(uri, e))?;
            Ok(text_contents(uri, "application/json", pretty(&snapshot)))
        }
        MEMORY_RECENT_URI => {
            let recent = bridge.memory_recent(RECENT_MEMORY_LIMIT).map_err(|e| backend(uri, e))?;
            Ok(text_contents(uri, "application/json", pretty(&recent)))
        }
        _ => {
            if let Some(id) = uri.strip_prefix(CAPABILITY_PREFIX) {
                if let Some(cap) = registry::find(id.trim_end_matches('/')) {
                    return Ok(text_contents(uri, "application/json", pretty(&capability_value(cap))));
                }
            }
            Err(RpcError::resource_not_found(uri))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_lists_every_capability_once() {
        let manual = manual_markdown();
        for id in registry::ids() {
            assert_eq!(manual.matches(&format!("**{id}**")).count(), 1, "{id}");
        }
        assert!(manual.contains("MCP clients can never confirm"));
        assert!(!manual.contains("needs_confirmation"), "no card appears for an MCP request");
    }

    #[test]
    fn catalog_uris_are_unique_kratos_uris() {
        let uris: Vec<&str> = catalog().iter().map(|r| r.uri).collect();
        let mut sorted = uris.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), uris.len());
        assert!(uris.iter().all(|u| u.starts_with("kratos://")));
    }

    #[test]
    fn old_revisions_get_no_titles() {
        assert!(definitions(ProtocolVersion::V2024_11_05).iter().all(|r| r.get("title").is_none()));
        assert!(templates(ProtocolVersion::V2025_06_18)[0].get("title").is_some());
    }
}
