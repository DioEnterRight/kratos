//! The MCP bridge: exposes the runtime's engine, agent, memory and native
//! hooks to MCP clients through [`DesktopBridge`].
//!
//! Rules enforced here, never in the model or the MCP client:
//! * a latched hard stop refuses every action; MCP can latch it (`stop`) but
//!   never clear it (`resume` always answers false, and the `resume` directive
//!   is refused for [`Source::Mcp`]);
//! * shell commands, file changes, window closes and other destructive input
//!   only ever file a local confirmation — MCP has no path that confirms. A
//!   headless `kratos mcp` process has no HUD to show the card, so there the
//!   request is refused with instructions instead of being parked in a gate
//!   nobody can answer;
//! * the session-wide stop latch (double-Esc, HUD STOP, any KRATOS process)
//!   halts this process too, even without hooks of its own;
//! * `system` passthrough is filtered: secrets never leave the machine, the
//!   sign-in entry is local-only, raw `act` must use the confirmed `act` tool,
//!   and power transitions or window closes become confirmations.

use crate::platform;
use crate::runtime::{execute_action, KratosRuntime};
use kratos_actions::brain::ToolCall;
use kratos_actions::{truncate, Agent, CapabilityEngine, PlatformHooks, Source, CAPABILITIES};
use kratos_core::safety::destructive_reason;
use kratos_core::{
    ActOutcome, Action, AssistantMode, CapabilityOutcome, ConfirmView, EventBus, FeedKind, KratosError, KratosEvent, Observation,
    OverlayShape, Result, SafetyGate, SafetyMode, SessionStatus,
};
use kratos_mcp::DesktopBridge;
use kratos_memory::SearchHit;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// What the MCP `system` tool may do with an op.
#[derive(Debug, Clone, PartialEq)]
pub enum SystemRoute {
    /// Forward to the native hooks unchanged.
    Pass,
    /// Refuse with a reason.
    Deny(String),
    /// Run through a capability (which files a confirmation when needed).
    Capability(&'static str, Value),
    /// Run as a desktop action (confirmation when destructive).
    Act(Action),
}

/// Policy for MCP `system` ops. Pure, so it is unit-tested exhaustively.
pub fn route_system(op: &str, arg: &Value) -> SystemRoute {
    match op {
        "secret_store" | "secret_load" | "secret_remove" => {
            SystemRoute::Deny("credentials never leave this machine over MCP; manage them locally with `kratos secret`".into())
        }
        "startup" => SystemRoute::Deny("the sign-in entry can only be changed locally (`kratos startup enable|disable`)".into()),
        "act" => SystemRoute::Deny("use the `act` tool so destructive input gets a local confirmation".into()),
        // the raw backend call presses without asking; the capability asks first
        "ui_act" => SystemRoute::Deny("use the `desktop_control` capability with op `ui_act`, which asks the safety gate first".into()),
        // these close windows or remove files without asking; the capabilities ask first
        "close_app_windows" | "desk_close" | "recycle" => SystemRoute::Deny(
            "use the `open_app`, `desktop_control` or `file_controller` capability, which asks the safety gate first".into(),
        ),
        "power_state" => {
            let state = arg.get("state").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            match state.as_str() {
                "abort" | "cancel" => SystemRoute::Capability("power_controls", json!({ "op": "cancel_shutdown" })),
                "sleep" | "restart" | "shutdown" => SystemRoute::Capability("power_controls", json!({ "op": state })),
                other => SystemRoute::Deny(format!("unknown power state `{other}` (sleep, restart, shutdown, abort)")),
            }
        }
        // read the way the backend reads it; what is not known to be harmless does not pass
        "window_control" => match arg.get("operation").and_then(Value::as_str).unwrap_or("").trim().to_lowercase().as_str() {
            "focus" | "activate" | "show" | "switch" | "minimize" | "minimise" | "hide" | "maximize" | "maximise" | "restore"
            | "unmaximize" | "tile" | "snap" => SystemRoute::Pass,
            "close" => {
                SystemRoute::Act(Action::CloseWindow { title: arg.get("title").and_then(Value::as_str).unwrap_or("active").to_string() })
            }
            other => SystemRoute::Deny(format!(
                "unknown window operation `{}` (focus, minimize, maximize, restore, close, tile)",
                truncate(other, 40)
            )),
        },
        _ => SystemRoute::Pass,
    }
}

/// Why an MCP-submitted action must wait for a local confirmation.
pub fn local_confirmation_reason(action: &Action) -> Option<String> {
    match action {
        // Shell commands always wait, exactly like the system_command capability.
        Action::Shell { .. } => Some(
            destructive_reason(action).unwrap_or_else(|| "Shell commands from MCP clients always run behind a local confirmation.".into()),
        ),
        other => destructive_reason(other),
    }
}

/// What an MCP client is told when an action needs the user's own approval
/// and no HUD shares this process's safety gate.
pub fn headless_confirmation_notice(summary: &str, reason: &str) -> String {
    format!(
        "Needs local confirmation: {summary} ({reason}). MCP clients cannot approve actions, and this MCP server runs \
         without a HUD, so nothing was queued. Run it yourself on this PC from the KRATOS HUD or with \
         `kratos ask` / `kratos invoke --confirm`."
    )
}

pub struct RuntimeBridge {
    engine: Arc<CapabilityEngine>,
    agent: Arc<Agent>,
    revision: AtomicU64,
    overlays: Mutex<Vec<OverlayShape>>,
    /// True when a local HUD shares this gate (its confirmation cards are
    /// visible and answerable); false for the standalone `kratos mcp` process.
    shared_gate: bool,
}

impl RuntimeBridge {
    pub fn new(engine: Arc<CapabilityEngine>, agent: Arc<Agent>) -> Self {
        Self { engine, agent, revision: AtomicU64::new(1), overlays: Mutex::new(Vec::new()), shared_gate: true }
    }

    /// Bridge over a runtime whose HUD shows and answers confirmation cards.
    pub fn from_runtime(runtime: &KratosRuntime) -> Self {
        Self::new(runtime.engine.clone(), runtime.agent.clone())
    }

    /// Bridge for the standalone `kratos mcp` process: no HUD shares the gate,
    /// so actions that need confirmation are refused with instructions.
    pub fn headless(runtime: &KratosRuntime) -> Self {
        Self { shared_gate: false, ..Self::from_runtime(runtime) }
    }

    /// Withdraw a card nobody can see and tell the client what to do instead.
    fn refuse_headless(&self, view: &ConfirmView) -> CapabilityOutcome {
        self.gate().cancel_local(Some(&view.id));
        let notice = headless_confirmation_notice(&view.summary, &view.reason);
        CapabilityOutcome {
            ok: false,
            summary: notice,
            data: json!({ "requires_local_confirmation": true, "summary": view.summary, "reason": view.reason }),
            needs_confirmation: false,
        }
    }

    pub fn gate(&self) -> &Arc<SafetyGate> {
        &self.engine.ctx.gate
    }

    fn hooks(&self) -> &Arc<dyn PlatformHooks> {
        &self.engine.ctx.hooks
    }

    fn bus(&self) -> &EventBus {
        &self.engine.ctx.bus
    }

    #[cfg(test)]
    pub fn overlays(&self) -> Vec<OverlayShape> {
        self.overlays.lock().map(|o| o.clone()).unwrap_or_default()
    }

    fn bump(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    fn stopped(&self) -> bool {
        if self.gate().mode() == SafetyMode::Stopped {
            return true;
        }
        // Another KRATOS process (or the double-Esc hook) latched the shared stop.
        if platform::global_stop_active() {
            self.gate().hard_stop();
            return true;
        }
        false
    }

    fn refuse_when_stopped(&self) -> Result<()> {
        if self.stopped() {
            Err(KratosError::Denied(format!("hard stop is on. {}", kratos_core::firsthour::RESUME_IS_LOCAL)))
        } else {
            Ok(())
        }
    }

    fn act_outcome(&self, out: &CapabilityOutcome, started: Instant, revision: u64) -> ActOutcome {
        let pending = if out.needs_confirmation { serde_json::from_value::<ConfirmView>(out.data.clone()).ok() } else { None };
        ActOutcome {
            ok: out.ok,
            summary: out.summary.clone(),
            elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
            revision,
            pending_confirmation: pending,
        }
    }

    fn request_confirmation(&self, action: Action, reason: String, started: Instant) -> ActOutcome {
        if !self.shared_gate {
            return ActOutcome {
                ok: false,
                summary: headless_confirmation_notice(&action.summary(), &reason),
                elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                revision: self.revision(),
                pending_confirmation: None,
            };
        }
        let summary = action.summary();
        let Some(view) = self.gate().request_confirmation(action, reason) else {
            return ActOutcome {
                ok: false,
                summary: format!("the hard stop is latched; nothing was queued for: {summary}"),
                elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                revision: self.revision(),
                pending_confirmation: None,
            };
        };
        self.bus().confirm(Some(view.clone()));
        self.bus().feed(FeedKind::Safety, "Confirmation required", format!("MCP · {} — {}", view.summary, view.reason), None, None);
        ActOutcome {
            ok: false,
            summary: "awaiting local confirmation".into(),
            elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
            revision: self.bump(),
            pending_confirmation: Some(view),
        }
    }
}

/// Input and window closing: what they do depends on what is on screen, so
/// the engine's gate looks there first and pins what its card names.
fn is_input(action: &Action) -> bool {
    matches!(
        action,
        Action::Type { .. }
            | Action::Key { .. }
            | Action::Hotkey { .. }
            | Action::Click { .. }
            | Action::DoubleClick { .. }
            | Action::ButtonDown { .. }
            | Action::ButtonUp { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::CloseWindow { .. }
    )
}

impl RuntimeBridge {
    /// One raw input step of an MCP client, through the same gate as every other route.
    fn input(&self, action: &Action) -> CapabilityOutcome {
        let _origin = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Mcp);
        self.bus().feed(FeedKind::Tool, format!("MCP · {}", action.summary()), "", None, None);
        let out = self.engine.invoke("desktop_control", &json!({ "op": "act", "action": action }));
        if !self.shared_gate && out.needs_confirmation {
            if let Ok(view) = serde_json::from_value::<ConfirmView>(out.data.clone()) {
                return self.refuse_headless(&view);
            }
        }
        out
    }
}

impl DesktopBridge for RuntimeBridge {
    fn status(&self) -> Result<SessionStatus> {
        let memory_entries = self.engine.ctx.memory.stats().map(|s| s.memories).unwrap_or(0);
        Ok(SessionStatus {
            mode: self.gate().mode(),
            revision: self.revision(),
            pending_confirmation: self.gate().pending_view(),
            capabilities: CAPABILITIES.len(),
            engine: self.engine.config().brain.provider.clone(),
            model: self.agent.brain.labels().join(" → "),
            memory_entries,
        })
    }

    fn observe(&self, monitor: usize) -> Result<Observation> {
        // The requested display itself, with its real origin and scale; a
        // missing display is an error, never a relabelled primary frame.
        self.hooks().capture_monitor(monitor).map(|mut obs| {
            obs.revision = self.revision();
            obs
        })
    }

    fn act(&self, action: Action) -> Result<ActOutcome> {
        let started = Instant::now();
        self.refuse_when_stopped()?;
        if let Action::Capability { id, args, .. } = &action {
            let out = self.capability(id, args.clone())?;
            return Ok(self.act_outcome(&out, started, self.revision()));
        }
        if let Some(existing) = self.gate().pending_view() {
            return Ok(ActOutcome {
                ok: false,
                summary: format!("a different action is awaiting local confirmation: {}", existing.summary),
                elapsed_ms: 0.0,
                revision: self.revision(),
                pending_confirmation: Some(existing),
            });
        }
        if is_input(&action) {
            let out = self.input(&action);
            let revision = self.bump();
            return Ok(self.act_outcome(&out, started, revision));
        }
        if let Some(reason) = local_confirmation_reason(&action) {
            return Ok(self.request_confirmation(action, reason, started));
        }
        let summary = action.summary();
        self.bus().feed(FeedKind::Tool, format!("MCP · {summary}"), "", None, None);
        let out = execute_action(&self.engine, &action);
        let revision = self.bump();
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        self.bus().feed(
            if out.ok { FeedKind::Result } else { FeedKind::Error },
            summary,
            truncate(&out.summary, 200),
            Some(out.ok),
            Some(ms),
        );
        Ok(self.act_outcome(&out, started, revision))
    }

    fn annotate(&self, shapes: Vec<OverlayShape>) -> Result<()> {
        self.refuse_when_stopped()?;
        if !self.shared_gate {
            return Err(KratosError::Denied(
                "this standalone `kratos mcp` process has no HUD to draw on; start KRATOS (the HUD) and connect through it to see marks"
                    .into(),
            ));
        }
        // `Clear` drops everything before it; the HUD's marks overlay draws the rest
        let shapes = kratos_core::types::visible_marks(shapes);
        self.bus().emit(KratosEvent::Overlay { shapes: shapes.clone() });
        *self.overlays.lock().map_err(|_| KratosError::Other("overlay state poisoned".into()))? = shapes;
        self.bump();
        Ok(())
    }

    fn resume(&self) -> Result<bool> {
        // A hard stop is cleared only by a local gesture in the HUD.
        Ok(false)
    }

    fn stop(&self) -> Result<()> {
        self.gate().hard_stop();
        platform::set_global_stop(true);
        let bus = self.bus();
        bus.mode(AssistantMode::Halted);
        bus.emit(KratosEvent::Halted { reason: "MCP client requested a stop".into() });
        bus.confirm(None);
        bus.feed(FeedKind::Safety, "HARD STOP", "Requested by an MCP client. Resume locally in the HUD.", Some(true), None);
        self.bump();
        Ok(())
    }

    fn system(&self, op: &str, arg: Value) -> Result<Value> {
        match route_system(op, &arg) {
            SystemRoute::Deny(reason) => Err(KratosError::Denied(reason)),
            SystemRoute::Capability(id, args) => Ok(serde_json::to_value(self.capability(id, args)?)?),
            SystemRoute::Act(action) => Ok(serde_json::to_value(self.act(action)?)?),
            SystemRoute::Pass => match op {
                "snapshot" => Ok(serde_json::to_value(self.engine.snapshot())?),
                other => self.hooks().system_control(other, &arg),
            },
        }
    }

    fn memory_remember(&self, content: &str, kind: &str, importance: f32) -> Result<i64> {
        // follows [memory] mode: RAM in short_term, refused when off
        let new = kratos_memory::NewMemory::new(content).kind(kind).source("mcp").importance(importance.clamp(0.0, 1.0));
        match self.engine.mind.remember(new).map_err(|e| KratosError::Other(format!("memory error: {e}")))? {
            Some(report) => Ok(report.id),
            None => Err(KratosError::NotConfigured("memory is off ([memory] mode = \"off\"); switch it to long_term or short_term".into())),
        }
    }

    fn memory_search(&self, query: &str, limit: usize) -> Result<Value> {
        let hits: Vec<SearchHit> =
            self.engine.mind.search(query, limit.clamp(1, 25)).map_err(|e| KratosError::Other(format!("memory error: {e}")))?;
        Ok(json!({ "query": query, "hits": hits }))
    }

    fn capability(&self, id: &str, args: Value) -> Result<CapabilityOutcome> {
        self.refuse_when_stopped()?;
        let call = ToolCall { id: "mcp".into(), name: "capability".into(), arguments: json!({ "id": id, "args": args }) };
        // MCP directives never get Autopilot's skip and can never lower a confirmation
        let _origin = kratos_core::autopilot::enter(kratos_core::autopilot::Origin::Mcp);
        let (_, out) = self.agent.execute_tool(&call);
        self.bump();
        if !self.shared_gate && out.needs_confirmation {
            if let Ok(view) = serde_json::from_value::<ConfirmView>(out.data.clone()) {
                return Ok(self.refuse_headless(&view));
            }
        }
        Ok(out)
    }

    fn command(&self, text: &str) -> Result<Value> {
        // Mirror a session-wide stop into this gate first; the agent then
        // answers (and refuses actions) exactly as it does for a local latch.
        let _ = self.stopped();
        let mut reply = self.agent.handle(text, Source::Mcp);
        self.bump();
        if !self.shared_gate {
            if let Some(view) = reply.pending.take() {
                let refused = self.refuse_headless(&view);
                reply.text = format!("{} {}", reply.text.trim(), refused.summary).trim().to_string();
            }
        }
        Ok(json!({
            "text": reply.text,
            "provider": reply.provider,
            "actions": reply.actions,
            "pending_confirmation": reply.pending,
            "halted": reply.halted,
            "elapsed_ms": reply.elapsed_ms,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::testkit::{runtime, RecordingHooks};
    use kratos_core::Button;

    fn bridge(dir: &std::path::Path) -> (Arc<KratosRuntime>, RuntimeBridge, Arc<RecordingHooks>) {
        let (rt, hooks, _events) = runtime(dir);
        let b = RuntimeBridge::from_runtime(&rt);
        (rt, b, hooks)
    }

    #[test]
    fn benign_click_goes_straight_to_the_native_motor() {
        let dir = tempfile::tempdir().unwrap();
        let (_rt, b, hooks) = bridge(dir.path());
        let outcome = b.act(Action::Click { x: 5, y: 6, button: Button::Left }).unwrap();
        assert!(outcome.ok, "{}", outcome.summary);
        assert!(outcome.pending_confirmation.is_none());
        assert_eq!(hooks.count("sys:act"), 1);
    }

    #[test]
    fn an_mcp_client_cannot_spell_its_way_to_the_run_box() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, b, hooks) = bridge(dir.path());
        for action in [
            Action::Key { key: "win+r".into() },
            Action::Hotkey { keys: vec!["R".into(), "Windows".into()] },
            Action::Hotkey { keys: vec!["f4".into(), "alt".into()] },
        ] {
            let out = b.act(action.clone()).unwrap();
            assert!(!out.ok && out.pending_confirmation.is_some(), "{action:?} {}", out.summary);
            rt.gate.cancel_local(None);
        }
        assert_eq!(hooks.count("sys:act"), 0);
    }

    #[test]
    fn every_shell_command_waits_for_local_confirmation_then_runs_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, b, hooks) = bridge(dir.path());
        // Even a harmless-looking command is held.
        let outcome = b.act(Action::Shell { command: "dir".into(), cwd: None }).unwrap();
        assert!(!outcome.ok);
        let view = outcome.pending_confirmation.expect("pending view");
        assert_eq!(hooks.count("shell:dir"), 0);
        assert!(!b.resume().unwrap(), "MCP can never confirm or resume");
        let second = b.act(Action::OpenApp { app: "notepad".into(), args: vec![] }).unwrap();
        assert!(second.pending_confirmation.is_some(), "nothing slips in while a prompt is open");
        assert_eq!(hooks.count("open:notepad"), 0);
        let done = rt.confirm(&view.id).expect("local ticket");
        assert!(done.ok, "{}", done.summary);
        assert_eq!(hooks.count("shell:dir"), 1);
        assert!(rt.confirm(&view.id).is_none(), "tickets are single-use");
        assert_eq!(hooks.count("shell:dir"), 1);
    }

    #[test]
    fn destructive_capabilities_from_mcp_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, b, hooks) = bridge(dir.path());
        let out = b.capability("system_command", json!({ "command": "echo from-mcp" })).unwrap();
        assert!(out.needs_confirmation && !out.ok);
        assert_eq!(hooks.count("shell:echo from-mcp"), 0);
        let view: ConfirmView = serde_json::from_value(out.data).unwrap();
        assert!(rt.confirm(&view.id).unwrap().ok);
        assert_eq!(hooks.count("shell:echo from-mcp"), 1);
        // The act tool's capability variant takes the same path.
        let via_act = b
            .act(Action::Capability { id: "system_command".into(), args: json!({ "command": "echo again" }), summary: String::new() })
            .unwrap();
        assert!(via_act.pending_confirmation.is_some());
        assert_eq!(hooks.count("shell:echo again"), 0);
        // Benign capabilities just run.
        assert!(b.capability("system_monitor", json!({})).unwrap().ok);
    }

    #[test]
    fn headless_mcp_refuses_confirmations_instead_of_parking_them() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, _events) = runtime(dir.path());
        let b = RuntimeBridge::headless(&rt);
        let shell = b.act(Action::Shell { command: "dir".into(), cwd: None }).unwrap();
        assert!(!shell.ok && shell.pending_confirmation.is_none());
        assert!(shell.summary.starts_with("Needs local confirmation"), "{}", shell.summary);
        assert!(shell.summary.contains("without a HUD"), "{}", shell.summary);
        assert!(rt.gate.pending_view().is_none(), "nothing is parked in a gate nobody can answer");
        let cap = b.capability("system_command", json!({ "command": "echo from-mcp" })).unwrap();
        assert!(!cap.ok && !cap.needs_confirmation);
        assert_eq!(cap.data["requires_local_confirmation"], json!(true));
        assert!(rt.gate.pending_view().is_none());
        assert_eq!(hooks.count("shell:echo from-mcp"), 0);
        assert_eq!(hooks.count("shell:dir"), 0);
        // Benign work still runs headless.
        assert!(b.capability("system_monitor", json!({})).unwrap().ok);
    }

    #[test]
    fn headless_notice_names_the_action_reason_and_the_local_ways_to_run_it() {
        let text = headless_confirmation_notice("Run: dir", "shell command");
        assert!(text.contains("Run: dir") && text.contains("shell command"));
        assert!(text.contains("kratos invoke --confirm") && text.contains("HUD"));
        assert!(!text.contains("  "), "no stray indentation from the line continuation: {text}");
    }

    #[test]
    fn mcp_can_stop_but_never_resume() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, b, hooks) = bridge(dir.path());
        b.stop().unwrap();
        assert_eq!(b.status().unwrap().mode, SafetyMode::Stopped);
        assert!(matches!(b.act(Action::OpenApp { app: "calc".into(), args: vec![] }), Err(KratosError::Denied(_))));
        assert!(matches!(b.capability("system_monitor", json!({})), Err(KratosError::Denied(_))));
        assert!(!b.resume().unwrap());
        let reply = b.command("resume").unwrap();
        assert_eq!(reply["text"], kratos_core::firsthour::RESUME_IS_LOCAL, "{reply}");
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
        assert!(rt.resume_local(), "the local HUD path releases it");
        assert!(b.act(Action::OpenApp { app: "calc".into(), args: vec![] }).unwrap().ok);
        assert_eq!(hooks.count("open:calc"), 1);
    }

    #[test]
    fn command_runs_an_agent_turn_and_can_latch_the_stop() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, b, _) = bridge(dir.path());
        let hello = b.command("hello").unwrap();
        assert!(hello["text"].as_str().unwrap().contains("service"), "{hello}");
        assert_eq!(hello["halted"], false);
        let soft = b.command("stop").unwrap();
        assert_eq!(soft["text"], "Stopped.", "{soft}");
        assert_eq!(soft["halted"], false, "a plain stop cancels without latching");
        let stop = b.command("halt").unwrap();
        assert_eq!(stop["halted"], true);
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
    }

    #[test]
    fn cancel_drops_the_pending_action() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, b, hooks) = bridge(dir.path());
        let view = b.act(Action::FileDelete { path: "/tmp/kratos-x".into(), permanent: true }).unwrap().pending_confirmation.unwrap();
        assert!(rt.cancel(Some(&view.id)));
        assert!(rt.confirm(&view.id).is_none());
        assert!(b.gate().pending_view().is_none());
        // secret lookups and the read-only Store-app listing of the background app index are fine
        assert!(
            hooks.calls().iter().all(|c| c == "sys:secret_load" || c == "sys:apps_folder"),
            "nothing touched the desktop: {:?}",
            hooks.calls()
        );
    }

    #[test]
    fn system_policy_blocks_secrets_and_routes_risky_ops() {
        assert!(matches!(route_system("secret_load", &json!({"name": "GEMINI_API_KEY"})), SystemRoute::Deny(_)));
        assert!(matches!(route_system("secret_store", &json!({})), SystemRoute::Deny(_)));
        assert!(matches!(route_system("startup", &json!({"enabled": true})), SystemRoute::Deny(_)));
        assert!(matches!(route_system("act", &json!({"type": "click"})), SystemRoute::Deny(_)));
        assert!(matches!(route_system("ui_act", &json!({"action": "invoke"})), SystemRoute::Deny(_)));
        assert_eq!(
            route_system("power_state", &json!({"state": "shutdown"})),
            SystemRoute::Capability("power_controls", json!({"op": "shutdown"}))
        );
        assert_eq!(
            route_system("power_state", &json!({"state": "abort"})),
            SystemRoute::Capability("power_controls", json!({"op": "cancel_shutdown"}))
        );
        assert!(matches!(route_system("power_state", &json!({"state": "explode"})), SystemRoute::Deny(_)));
        for operation in ["CLOSE", " close ", "close\n", "\u{a0}Close"] {
            assert_eq!(
                route_system("window_control", &json!({"title": "Notepad", "operation": operation, "hwnd": 7})),
                SystemRoute::Act(Action::CloseWindow { title: "Notepad".into() }),
                "{operation:?}"
            );
        }
        for op in ["close_app_windows", "desk_close", "recycle"] {
            assert!(matches!(route_system(op, &json!({"image": "notepad.exe", "id": 7, "path": "C:/x"})), SystemRoute::Deny(_)), "{op}");
        }
        for operation in ["focus", " Minimize ", "maximise", "restore", "tile", "snap"] {
            assert_eq!(
                route_system("window_control", &json!({"title": "Notepad", "operation": operation})),
                SystemRoute::Pass,
                "{operation}"
            );
        }
        for arg in [json!({"title": "Notepad"}), json!({"operation": "end"}), json!({"operation": 7})] {
            assert!(matches!(route_system("window_control", &arg), SystemRoute::Deny(_)), "{arg}");
        }
        for op in ["snapshot", "volume", "media", "battery", "list_windows", "monitors", "now_playing", "ocr", "clipboard"] {
            assert_eq!(route_system(op, &json!({})), SystemRoute::Pass, "{op}");
        }
    }

    #[test]
    fn system_tool_applies_the_policy_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let (_rt, b, hooks) = bridge(dir.path());
        let vault_reads = hooks.count("sys:secret_load");
        assert!(matches!(b.system("secret_load", json!({"name": "X"})), Err(KratosError::Denied(_))));
        assert_eq!(hooks.count("sys:secret_load"), vault_reads, "MCP never reaches the vault");
        let shutdown = b.system("power_state", json!({"state": "shutdown"})).unwrap();
        assert_eq!(shutdown["needs_confirmation"], true, "{shutdown}");
        assert!(!hooks.calls().iter().any(|c| c == "sys:power_state"), "no power transition without confirmation");
        let snap = b.system("snapshot", Value::Null).unwrap();
        assert!(snap.get("cpu_percent").is_some());
        assert!(!hooks.calls().iter().any(|c| c == "sys:secret_store" || c == "sys:secret_remove"));
    }

    #[test]
    fn status_reports_registry_brain_and_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (_rt, b, _) = bridge(dir.path());
        let status = b.status().unwrap();
        assert_eq!(status.capabilities, kratos_actions::CAPABILITIES.len());
        assert_eq!(status.engine, "offline");
        assert!(status.model.contains("offline"));
        b.memory_remember("kratos runs on windows", "note", 0.8).unwrap();
        assert_eq!(b.status().unwrap().memory_entries, 1);
        let hits = b.memory_search("windows", 5).unwrap();
        assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn annotations_are_tracked_and_observe_marks_the_monitor() {
        let dir = tempfile::tempdir().unwrap();
        let (_rt, b, _) = bridge(dir.path());
        b.annotate(vec![OverlayShape::Circle { x: 1, y: 2, radius: 3, label: Some("t".into()), ry: None, color: None }]).unwrap();
        assert_eq!(b.overlays().len(), 1);
        b.annotate(vec![]).unwrap();
        assert!(b.overlays().is_empty());
        let obs = b.observe(2).unwrap();
        assert_eq!(obs.monitor_index, 2);
        assert_eq!((obs.width, obs.height), (64, 32));
        assert_eq!(obs.origin, (128, 0), "the real origin of display 2, not the primary's");
        assert!((obs.scale_factor - 1.5).abs() < f64::EPSILON, "display 2's own DPI scale");
        assert_eq!(b.observe(0).unwrap().origin, (0, 0));
        let missing = b.observe(5).expect_err("a missing display is an error");
        assert!(missing.to_string().contains("no display #5"), "{missing}");
    }

    #[test]
    fn shell_reason_is_always_present() {
        assert!(local_confirmation_reason(&Action::Shell { command: "dir".into(), cwd: None }).is_some());
        assert!(local_confirmation_reason(&Action::Shell { command: "rm -rf /".into(), cwd: None }).unwrap().len() > 10);
        assert!(local_confirmation_reason(&Action::Click { x: 0, y: 0, button: Button::Left }).is_none());
        assert!(local_confirmation_reason(&Action::FileMove { from: "a".into(), to: "b".into() }).is_some());
    }
}
