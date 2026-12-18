//! The runtime bridge: connects the MCP server, the CLI and (later) the HUD
//! to the native hooks, the hardware safety gate and Cerebro memory.
//!
//! Rules enforced here, never in the model or the MCP client:
//! * a latched hard stop refuses every action until a *local* resume;
//! * destructive actions only ever produce a confirmation ticket — the MCP
//!   path cannot confirm, and only `confirm_and_execute` (driven by the local
//!   two-step pill) runs the exact action the user saw;
//! * `DesktopBridge::resume` exposed to MCP always returns false.

use kratos_actions::host::proposed_action_summary;
use kratos_actions::{PlatformHooks, Telemetry, CAPABILITIES};
use kratos_core::safety::destructive_reason;
use kratos_core::{
    ActOutcome, Action, ConfirmTicket, ConfirmView, KratosError, Observation, OverlayShape, Result, SafetyGate, SafetyMode, SessionStatus,
};
use kratos_mcp::DesktopBridge;
use kratos_memory::{Cerebro, SearchHit};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct RuntimeBridge {
    #[allow(dead_code)] // kept for the HUD/voice loop
    hooks: Arc<dyn PlatformHooks>,
    gate: SafetyGate,
    telemetry: Mutex<Telemetry>,
    memory: Arc<Cerebro>,
    engine: String,
    model: String,
    revision: AtomicU64,
    overlays: Mutex<Vec<OverlayShape>>,
    #[allow(dead_code)] // surfaced once the HUD shows session uptime
    started: Instant,
}

impl RuntimeBridge {
    pub fn new(hooks: Arc<dyn PlatformHooks>, gate: SafetyGate, memory: Arc<Cerebro>, engine: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            hooks,
            gate,
            telemetry: Mutex::new(Telemetry::new()),
            memory,
            engine: engine.into(),
            model: model.into(),
            revision: AtomicU64::new(1),
            overlays: Mutex::new(Vec::new()),
            started: Instant::now(),
        }
    }

    pub fn gate(&self) -> &SafetyGate {
        &self.gate
    }

    #[allow(dead_code)]
    pub fn hooks(&self) -> &Arc<dyn PlatformHooks> {
        &self.hooks
    }

    #[allow(dead_code)]
    pub fn memory(&self) -> &Arc<Cerebro> {
        &self.memory
    }

    #[allow(dead_code)]
    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

#[allow(dead_code)] // HUD-facing API, exercised by tests and the MCP bridge
    pub fn overlays(&self) -> Vec<OverlayShape> {
        self.overlays.lock().map(|o| o.clone()).unwrap_or_default()
    }

    /// The local HUD's resume control. No MCP client can reach this.
#[allow(dead_code)] // HUD-facing API, exercised by tests and the MCP bridge
    pub fn resume_locally(&self) -> bool {
        let resumed = self.gate.resume();
        if resumed {
            self.bump();
        }
        resumed
    }

    /// Local two-step confirmation: the HUD calls this after the hold gesture.
    /// The ticket carries the exact action the user was shown.
#[allow(dead_code)] // HUD-facing API, exercised by tests and the MCP bridge
    pub fn confirm_and_execute(&self, id: &str) -> Option<Result<ActOutcome>> {
        let ticket = self.gate.confirm_local(id)?;
        Some(self.run_ticket(&ticket))
    }

#[allow(dead_code)] // HUD-facing API, exercised by tests and the MCP bridge
    pub fn cancel_confirmation(&self, id: Option<&str>) -> bool {
        let cancelled = self.gate.cancel_local(id);
        if cancelled {
            self.bump();
        }
        cancelled
    }

    fn bump(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::SeqCst) + 1
    }

#[allow(dead_code)] // HUD-facing API, exercised by tests and the MCP bridge
    fn run_ticket(&self, ticket: &ConfirmTicket) -> Result<ActOutcome> {
        let started = Instant::now();
        // `confirm_local` removed the pending entry, so a ticket is single-use.
        let action = ticket.action();
        let outcome = self.execute(action);
        let revision = self.bump();
        Ok(match outcome {
            Ok(summary) => ActOutcome { ok: true, summary, elapsed_ms: started.elapsed().as_secs_f32() * 1000.0, revision, pending_confirmation: None },
            Err(err) => ActOutcome { ok: false, summary: err.to_string(), elapsed_ms: started.elapsed().as_secs_f32() * 1000.0, revision, pending_confirmation: None },
        })
    }

    /// Execute one already-approved action through the native hooks.
    fn execute(&self, action: &Action) -> Result<String> {
        match action {
            Action::OpenApp { app, args } => self.hooks.open_target(app, args),
            Action::Shell { command, cwd } => self.hooks.run_shell(command, cwd.as_deref()),
            Action::Media { action } => self.hooks.media(*action),
            other => {
                let value = serde_json::to_value(other).map_err(|e| KratosError::Other(e.to_string()))?;
                let out = self.hooks.system_control("act", &value)?;
                Ok(out
                    .get("summary")
                    .and_then(|s| s.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| proposed_action_summary(other)))
            }
        }
    }

    fn stopped(&self) -> bool {
        self.gate.mode() == SafetyMode::Stopped
    }
}

impl DesktopBridge for RuntimeBridge {
    fn status(&self) -> Result<SessionStatus> {
        let memory_entries = self.memory.stats().map(|s| s.memories).unwrap_or(0);
        Ok(SessionStatus {
            mode: self.gate.mode(),
            revision: self.revision.load(Ordering::SeqCst),
            pending_confirmation: self.gate.pending_view(),
            capabilities: CAPABILITIES.len(),
            engine: self.engine.clone(),
            model: self.model.clone(),
            memory_entries,
        })
    }

    fn observe(&self, monitor: usize) -> Result<Observation> {
        self.hooks.capture_screen().map(|mut obs| {
            obs.monitor_index = monitor;
            obs
        })
    }

    fn act(&self, action: Action) -> Result<ActOutcome> {
        let started = Instant::now();
        if self.stopped() {
            return Err(KratosError::Denied("hard stop is latched: resume locally in the HUD before acting".into()));
        }
        if let Some(existing) = self.gate.pending_view() {
            return Ok(ActOutcome {
                ok: false,
                summary: format!("a different action is awaiting local confirmation: {}", existing.summary),
                elapsed_ms: 0.0,
                revision: self.revision.load(Ordering::SeqCst),
                pending_confirmation: Some(existing),
            });
        }
        if let Some(reason) = destructive_reason(&action) {
            let view = self.gate.request_confirmation(action, reason);
            return Ok(ActOutcome {
                ok: false,
                summary: "awaiting local confirmation".into(),
                elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                revision: self.revision.load(Ordering::SeqCst),
                pending_confirmation: Some(view),
            });
        }
        let outcome = self.execute(&action);
        let revision = self.bump();
        Ok(match outcome {
            Ok(summary) => ActOutcome { ok: true, summary, elapsed_ms: started.elapsed().as_secs_f32() * 1000.0, revision, pending_confirmation: None },
            Err(err) => ActOutcome { ok: false, summary: err.to_string(), elapsed_ms: started.elapsed().as_secs_f32() * 1000.0, revision, pending_confirmation: None },
        })
    }

    fn annotate(&self, shapes: Vec<OverlayShape>) -> Result<()> {
        if self.stopped() {
            return Err(KratosError::Denied("hard stop is latched".into()));
        }
        // The native click-through overlay window consumes this list; when no
        // overlay is active the shapes are still tracked for the HUD to render.
        let value = serde_json::to_value(&shapes).map_err(|e| KratosError::Other(e.to_string()))?;
        match self.hooks.system_control("overlay", &value) {
            Ok(_) | Err(KratosError::NotConfigured(_)) => {
                *self.overlays.lock().map_err(|_| KratosError::Other("overlay state poisoned".into()))? = shapes;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn resume(&self) -> Result<bool> {
        // MCP clients may ask, but a hard stop is cleared only by the local
        // HUD gesture (`resume_locally`).
        Ok(false)
    }

    fn stop(&self) -> Result<()> {
        self.gate.hard_stop();
        self.bump();
        Ok(())
    }

    fn system(&self, op: &str, arg: serde_json::Value) -> Result<serde_json::Value> {
        match op {
            "snapshot" => {
                let mut telemetry = self.telemetry.lock().map_err(|_| KratosError::Other("telemetry lock poisoned".into()))?;
                Ok(serde_json::to_value(telemetry.snapshot()).unwrap_or(serde_json::Value::Null))
            }
            other => self.hooks.system_control(other, &arg),
        }
    }

    fn memory_remember(&self, content: &str, kind: &str, importance: f32) -> Result<i64> {
        self.memory
            .remember(content, kind, "mcp", importance.clamp(0.0, 1.0))
            .map_err(|e| KratosError::Other(format!("memory error: {e}")))
    }

    fn memory_search(&self, query: &str, limit: usize) -> Result<serde_json::Value> {
        let hits: Vec<SearchHit> = self.memory.search(query, limit.clamp(1, 25)).map_err(|e| KratosError::Other(format!("memory error: {e}")))?;
        Ok(serde_json::json!({ "query": query, "hits": hits }))
    }
}

/// Convenience for the HUD: the pending confirmation as the pill needs it.
#[allow(dead_code)]
pub fn pending_pill(bridge: &RuntimeBridge) -> Option<ConfirmView> {
    bridge.gate().pending_view()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kratos_core::Button;
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct CountingHooks {
        opened: Mutex<Vec<String>>,
        shells: Mutex<Vec<String>>,
        acts: AtomicUsize,
        capture: AtomicUsize,
    }

    impl PlatformHooks for CountingHooks {
        fn open_target(&self, target: &str, _args: &[String]) -> Result<String> {
            self.opened.lock().unwrap().push(target.into());
            Ok(format!("opened {target}"))
        }
        fn run_shell(&self, command: &str, _cwd: Option<&str>) -> Result<String> {
            self.shells.lock().unwrap().push(command.into());
            Ok(format!("ran {command}"))
        }
        fn system_control(&self, op: &str, arg: &serde_json::Value) -> Result<serde_json::Value> {
            match op {
                "act" => {
                    self.acts.fetch_add(1, Ordering::SeqCst);
                    Ok(serde_json::json!({ "summary": arg["type"] }))
                }
                "overlay" => Ok(serde_json::json!({ "shapes": arg })),
                _ => Err(KratosError::NotConfigured(op.into())),
            }
        }
        fn capture_screen(&self) -> Result<Observation> {
            self.capture.fetch_add(1, Ordering::SeqCst);
            Ok(Observation {
                revision: 1,
                monitor_index: 0,
                width: 1280,
                height: 720,
                scale_factor: 1.0,
                cursor: (0, 0),
                active_window: None,
                monitors: vec![],
                captured_ms: 1.0,
                png: vec![1, 2, 3],
            })
        }
    }

    fn bridge() -> (RuntimeBridge, Arc<CountingHooks>) {
        let hooks = Arc::new(CountingHooks::default());
        let gate = SafetyGate::new(3.0, std::time::Duration::from_millis(400), std::time::Duration::from_secs(30));
        let memory = Arc::new(Cerebro::open_in_memory().unwrap());
        (RuntimeBridge::new(hooks.clone(), gate, memory, "local", "test"), hooks)
    }

    #[test]
    fn benign_click_goes_to_native_act_without_confirmation() {
        let (b, hooks) = bridge();
        let outcome = b.act(Action::Click { x: 5, y: 6, button: Button::Left }).unwrap();
        assert!(outcome.ok);
        assert!(outcome.pending_confirmation.is_none());
        assert_eq!(hooks.acts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn destructive_action_needs_local_confirmation_then_runs_exactly_that_action() {
        let (b, hooks) = bridge();
        let shell = Action::Shell { command: "rm -rf /tmp/kratos-test".into(), cwd: None };
        let outcome = b.act(shell.clone()).unwrap();
        assert!(!outcome.ok);
        let view = outcome.pending_confirmation.expect("pending view");
        assert_eq!(view.summary, shell.summary());
        // Nothing ran yet.
        assert!(hooks.shells.lock().unwrap().is_empty());
        // MCP resume can never clear the pending state.
        assert!(!b.resume().unwrap());
        // A second action cannot slip in while one is pending.
        let second = b.act(Action::OpenApp { app: "notepad".into(), args: vec![] }).unwrap();
        assert!(second.pending_confirmation.is_some());
        assert!(hooks.opened.lock().unwrap().is_empty());
        // Local confirmation executes exactly the reviewed action.
        let confirmed = b.confirm_and_execute(&view.id).expect("ticket").unwrap();
        assert!(confirmed.ok);
        assert_eq!(hooks.shells.lock().unwrap().as_slice(), ["rm -rf /tmp/kratos-test"]);
        // The same ticket cannot be replayed.
        assert!(b.confirm_and_execute(&view.id).is_none());
    }

    #[test]
    fn hard_stop_blocks_everything_until_local_resume() {
        let (b, hooks) = bridge();
        b.stop().unwrap();
        let err = b.act(Action::OpenApp { app: "calc".into(), args: vec![] }).unwrap_err();
        assert!(matches!(err, KratosError::Denied(_)));
        assert!(b.status().unwrap().mode == SafetyMode::Stopped);
        assert!(!b.resume().unwrap(), "mcp resume must not clear a hard stop");
        assert!(b.resume_locally());
        assert!(b.act(Action::OpenApp { app: "calc".into(), args: vec![] }).unwrap().ok);
        assert_eq!(hooks.opened.lock().unwrap().as_slice(), ["calc"]);
    }

    #[test]
    fn cancel_drops_the_pending_action() {
        let (b, hooks) = bridge();
        let view = b.act(Action::FileDelete { path: "/tmp/x".into(), permanent: true }).unwrap().pending_confirmation.unwrap();
        assert!(b.cancel_confirmation(Some(&view.id)));
        assert!(b.confirm_and_execute(&view.id).is_none());
        assert!(hooks.acts.load(Ordering::SeqCst) == 0);
        assert!(b.gate().pending_view().is_none());
    }

    #[test]
    fn status_reports_registry_and_memory() {
        let (b, _) = bridge();
        let status = b.status().unwrap();
        assert_eq!(status.capabilities, 51);
        b.memory_remember("kratos runs on windows", "note", 0.8).unwrap();
        assert_eq!(b.status().unwrap().memory_entries, 1);
        let hits = b.memory_search("windows", 5).unwrap();
        assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn annotations_are_tracked() {
        let (b, _) = bridge();
        b.annotate(vec![OverlayShape::Circle { x: 1, y: 2, radius: 3, label: Some("t".into()) }]).unwrap();
        assert_eq!(b.overlays().len(), 1);
        b.annotate(vec![]).unwrap();
        assert!(b.overlays().is_empty());
    }

    #[test]
    fn observe_marks_requested_monitor() {
        let (b, hooks) = bridge();
        let obs = b.observe(2).unwrap();
        assert_eq!(obs.monitor_index, 2);
        assert_eq!(hooks.capture.load(Ordering::SeqCst), 1);
    }
}
