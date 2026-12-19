//! MCP prompts: user-selectable templates that ground a client model in live
//! KRATOS state (session, telemetry, memory, manual) as embedded resources.

use crate::protocol::{ProtocolVersion, RpcError};
use crate::resources::{self, MANUAL_URI, MEMORY_RECENT_URI, SESSION_URI, TELEMETRY_URI};
use crate::DesktopBridge;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy)]
pub struct PromptArg {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub required: bool,
}

#[derive(Debug, Clone)]
pub struct PromptSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub arguments: Vec<PromptArg>,
}

impl PromptSpec {
    pub fn to_value(&self, version: ProtocolVersion) -> Value {
        let mut map = Map::new();
        map.insert("name".into(), json!(self.name));
        if version.has_structured_output() {
            map.insert("title".into(), json!(self.title));
        }
        map.insert("description".into(), json!(self.description));
        let args: Vec<Value> = self
            .arguments
            .iter()
            .map(|a| {
                let mut arg = Map::new();
                arg.insert("name".into(), json!(a.name));
                if version.has_structured_output() {
                    arg.insert("title".into(), json!(a.title));
                }
                arg.insert("description".into(), json!(a.description));
                arg.insert("required".into(), json!(a.required));
                Value::Object(arg)
            })
            .collect();
        map.insert("arguments".into(), Value::Array(args));
        Value::Object(map)
    }
}

pub fn catalog() -> Vec<PromptSpec> {
    vec![
        PromptSpec {
            name: "briefing",
            title: "Stark-style briefing",
            description: "A concise J.A.R.V.I.S.-style briefing grounded in the live session, telemetry and recent memory.",
            arguments: vec![PromptArg {
                name: "focus",
                title: "Focus",
                description: "full, system, work, security or memory (default full)",
                required: false,
            }],
        },
        PromptSpec {
            name: "status_report",
            title: "System status report",
            description: "Health report of the PC and the KRATOS safety state, with anything that needs attention first.",
            arguments: vec![PromptArg { name: "detail", title: "Detail", description: "brief or full (default brief)", required: false }],
        },
        PromptSpec {
            name: "plan_task",
            title: "Plan a desktop task",
            description:
                "Turn a goal into a step-by-step plan of KRATOS capability calls, flagging which steps need local HUD confirmation.",
            arguments: vec![
                PromptArg { name: "goal", title: "Goal", description: "What you want done on this PC", required: true },
                PromptArg {
                    name: "constraints",
                    title: "Constraints",
                    description: "Limits to respect (apps to avoid, time, folders)",
                    required: false,
                },
                PromptArg {
                    name: "dry_run",
                    title: "Dry run",
                    description: "yes = plan only, do not call tools (default no)",
                    required: false,
                },
            ],
        },
    ]
}

pub fn find(name: &str) -> Option<PromptSpec> {
    catalog().into_iter().find(|p| p.name == name)
}

pub fn definitions(version: ProtocolVersion) -> Vec<Value> {
    catalog().iter().map(|p| p.to_value(version)).collect()
}

/// Completion candidates for a prompt argument.
pub fn suggestions(prompt: &str, argument: &str) -> Vec<&'static str> {
    match (prompt, argument) {
        ("briefing", "focus") => vec!["full", "system", "work", "security", "memory"],
        ("status_report", "detail") => vec!["brief", "full"],
        ("plan_task", "dry_run") => vec!["no", "yes"],
        ("plan_task", "goal") => vec![
            "set up my coding workspace",
            "free up memory and speed up this PC",
            "organize my Downloads folder",
            "find large duplicate files",
            "summarize what is on my screen",
            "prepare a focus session for the next hour",
            "check my network for unknown devices",
        ],
        ("plan_task", "constraints") => vec!["do not close any windows", "no shell commands", "only touch my Documents folder"],
        _ => Vec::new(),
    }
}

fn text(role: &str, body: String) -> Value {
    json!({ "role": role, "content": { "type": "text", "text": body } })
}

/// Embeds a live resource, or a short note when the backend cannot serve it.
fn embedded<B: DesktopBridge + ?Sized>(bridge: &B, uri: &str) -> Value {
    match resources::read(bridge, uri) {
        Ok(mut contents) if !contents.is_empty() => {
            json!({ "role": "user", "content": { "type": "resource", "resource": contents.remove(0) } })
        }
        Ok(_) => text("user", format!("[{uri} is empty]")),
        Err(err) => text("user", format!("[{uri} unavailable: {}]", err.message)),
    }
}

fn argument(args: &Map<String, Value>, name: &str) -> Option<String> {
    match args.get(name) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

/// `prompts/get` result.
pub fn get<B: DesktopBridge + ?Sized>(bridge: &B, name: &str, args: &Map<String, Value>) -> Result<Value, RpcError> {
    let spec =
        find(name).ok_or_else(|| RpcError::invalid_params(format!("Unknown prompt: {name}")).with_data(json!({ "prompt": name })))?;
    for arg in spec.arguments.iter().filter(|a| a.required) {
        if argument(args, arg.name).is_none() {
            return Err(RpcError::invalid_params(format!("Prompt {name} requires argument `{}`", arg.name))
                .with_data(json!({ "prompt": name, "argument": arg.name })));
        }
    }
    let messages = match name {
        "briefing" => {
            let focus = argument(args, "focus").unwrap_or_else(|| "full".into()).to_ascii_lowercase();
            let mut messages = vec![text(
                "user",
                format!(
                    "Brief me the way J.A.R.V.I.S. briefs Tony Stark: crisp, confident, under 120 words, spoken style. Focus: {focus}. \
Lead with anything that needs my attention (a pending HUD confirmation, a latched hard stop, CPU/memory/disk pressure), then the essentials. \
Use the live KRATOS data embedded below; call system_snapshot, memory_search or capabilities_list if you need more. Do not invent numbers."
                ),
            )];
            messages.push(embedded(bridge, SESSION_URI));
            if focus != "memory" {
                messages.push(embedded(bridge, TELEMETRY_URI));
            }
            if matches!(focus.as_str(), "full" | "memory" | "work") {
                messages.push(embedded(bridge, MEMORY_RECENT_URI));
            }
            messages
        }
        "status_report" => {
            let detail = argument(args, "detail").unwrap_or_else(|| "brief".into()).to_ascii_lowercase();
            let shape = if detail == "full" {
                "Give a full report: safety state, pending confirmation, CPU (total and busiest cores), memory, swap, disk, network, uptime and process count, then recommendations."
            } else {
                "Give a brief report: one line on safety state, one on resources, one recommendation."
            };
            vec![
                text(
                    "user",
                    format!("Write a KRATOS system status report. {shape} Flag anything above 85% utilisation. Use only the data below."),
                ),
                embedded(bridge, SESSION_URI),
                embedded(bridge, TELEMETRY_URI),
            ]
        }
        "plan_task" => {
            let goal = argument(args, "goal").unwrap_or_default();
            let constraints = argument(args, "constraints").map(|c| format!("\nConstraints: {c}")).unwrap_or_default();
            let dry_run = argument(args, "dry_run").is_some_and(|d| matches!(d.to_ascii_lowercase().as_str(), "yes" | "true" | "1" | "y"));
            let execution = if dry_run {
                "Only produce the plan. Do not call any tools."
            } else {
                "After presenting the plan, execute it step by step with capability_invoke (or desktop_act for raw input), checking each result before the next step."
            };
            vec![
                text(
                    "user",
                    format!(
                        "Plan this task on my Windows PC using KRATOS capabilities.\nGoal: {goal}{constraints}\n\n\
Return numbered steps. For each step give the exact `capability_invoke` call ({{\"id\": ..., \"args\": {{\"op\": ...}}}}) and mark steps that are destructive — \
those return needs_confirmation and wait for me to confirm locally in the HUD; never try to confirm them yourself. Prefer reversible operations (trash over delete, dry_run first). {execution}"
                    ),
                ),
                embedded(bridge, MANUAL_URI),
                embedded(bridge, SESSION_URI),
            ]
        }
        other => return Err(RpcError::invalid_params(format!("Unknown prompt: {other}"))),
    };
    Ok(json!({ "description": spec.description, "messages": messages }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_prompt_argument_has_suggestions_or_is_free_text() {
        for prompt in catalog() {
            for arg in &prompt.arguments {
                let s = suggestions(prompt.name, arg.name);
                assert!(!s.is_empty(), "{}.{} has no completion candidates", prompt.name, arg.name);
            }
        }
    }

    #[test]
    fn titles_only_for_new_revisions() {
        let old = definitions(ProtocolVersion::V2025_03_26);
        assert!(old.iter().all(|p| p.get("title").is_none()));
        let new = definitions(ProtocolVersion::V2025_11_25);
        assert!(new.iter().all(|p| p.get("title").is_some()));
        assert_eq!(new[2]["arguments"][0]["required"], true);
    }
}
