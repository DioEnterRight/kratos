//! The ghost cursor's lead: before KRATOS injects input, tell the HUD where
//! and what ([`KratosEvent::AgentPointer`]) and give the ghost up to
//! [`LEAD_MAX`] to glide there, so the user sees each step before it lands.
//! Without a ghost overlay on screen this is a no-op (no event, no wait).

use super::CapabilityEngine;
use kratos_core::agent_pointer::{caveman_label, mask_typed, ArrivalBoard, PointerKind, LEAD_MAX};
use kratos_core::{Action, Button, FeedKind, KratosEvent};
use serde_json::Value;

/// One ghost step: what, where (`None` = where the pointer is now) and
/// whether the input waits for the ghost to arrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lead {
    pub kind: PointerKind,
    pub at: Option<(i32, i32)>,
    pub wait: bool,
}

/// The ghost steps that precede `action` (empty for non-input actions).
pub(crate) fn leads_for(action: &Action) -> Vec<Lead> {
    let step = |kind: PointerKind, at: Option<(i32, i32)>| Lead { kind, at, wait: true };
    let label = |kind: PointerKind| Lead { kind, at: None, wait: false };
    match action {
        Action::Move { x, y } => vec![step(PointerKind::Move, Some((*x, *y)))],
        Action::Click { x, y, button } => {
            let kind = if *button == Button::Right { PointerKind::RightClick } else { PointerKind::Click };
            vec![step(kind, Some((*x, *y)))]
        }
        Action::DoubleClick { x, y, .. } => vec![step(PointerKind::DoubleClick, Some((*x, *y)))],
        Action::ButtonDown { .. } => vec![step(PointerKind::DragStart, None)],
        Action::ButtonUp { .. } => vec![step(PointerKind::DragEnd, None)],
        Action::Scroll { x, y, dy, .. } => {
            // (0, 0) is how `desktop_control scroll` says "where the pointer is"
            let at = (*x != 0 || *y != 0).then_some((*x, *y));
            vec![step(PointerKind::Scroll { dy: *dy }, at)]
        }
        Action::Drag { from_x, from_y, to_x, to_y, .. } => vec![
            step(PointerKind::DragStart, Some((*from_x, *from_y))),
            // the drop glides alongside the real drag (it already leads by the grab)
            Lead { kind: PointerKind::DragEnd, at: Some((*to_x, *to_y)), wait: false },
        ],
        // Keyboard input does not depend on where the pointer is: the label
        // shows at the cursor but never delays the keystrokes.
        Action::Type { text } => vec![label(PointerKind::Type { text: mask_typed(text) })],
        Action::Key { key } => vec![label(PointerKind::Key { combo: key.clone() })],
        Action::Hotkey { keys } => vec![label(PointerKind::Key { combo: keys.join("+") })],
        _ => Vec::new(),
    }
}

#[cfg(test)]
thread_local! {
    /// Per-test board so a registered test presenter never slows other tests.
    // the windows-gnu build-std clippy flags the `const` expansion anyway
    #[allow(clippy::missing_const_for_thread_local)]
    static TEST_BOARD: std::cell::Cell<Option<&'static ArrivalBoard>> = const { std::cell::Cell::new(None) };
}

fn board() -> &'static ArrivalBoard {
    #[cfg(test)]
    if let Some(b) = TEST_BOARD.with(|c| c.get()) {
        return b;
    }
    ArrivalBoard::global()
}

#[cfg(test)]
pub(crate) fn use_test_board(board: &'static ArrivalBoard) {
    TEST_BOARD.with(|c| c.set(Some(board)));
}

impl CapabilityEngine {
    /// Shows the ghost cursor's lead for `action` and waits (≤ 250 ms) for it
    /// to arrive. `target` is the UI element's name when the caller knows it
    /// ("Search" → "click Search"). Call right before the input is injected.
    pub fn lead_pointer(&self, action: &Action, target: Option<&str>) {
        let board = board();
        if !board.presenter_active() {
            return;
        }
        for lead in leads_for(action) {
            let at = lead.at.or_else(|| {
                let v = self.ctx.hooks.system_control("cursor", &Value::Null).ok()?;
                Some((v["x"].as_i64()? as i32, v["y"].as_i64()? as i32))
            });
            let Some((x, y)) = at else { continue };
            let seq = board.next_seq();
            let label = caveman_label(&lead.kind, target);
            self.ctx.bus.emit(KratosEvent::AgentPointer { seq, x, y, kind: lead.kind, label });
            if lead.wait && !board.wait_arrival(seq, LEAD_MAX) {
                let late = board.note_late();
                tracing::warn!(seq, late, "ghost cursor did not arrive in time; input goes ahead");
                // once in the activity feed, not once per click
                if late == 1 {
                    let detail = format!("The ghost cursor was not there within {} ms; input went ahead.", LEAD_MAX.as_millis());
                    self.ctx.bus.feed(FeedKind::Info, "Ghost cursor late", detail, Some(false), None);
                }
            }
        }
    }

    /// True while a ghost overlay is on screen (so a lead is worth preparing).
    pub(crate) fn ghost_on_screen(&self) -> bool {
        board().presenter_active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{engine_with, MockHooks};
    use kratos_core::EventBus;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn input_actions_map_to_ghost_steps() {
        let l = leads_for(&Action::Click { x: 5, y: 6, button: Button::Right });
        assert_eq!(l, vec![Lead { kind: PointerKind::RightClick, at: Some((5, 6)), wait: true }]);
        let l = leads_for(&Action::Drag { from_x: 1, from_y: 2, to_x: 3, to_y: 4, button: Button::Left, duration_ms: 300 });
        assert_eq!(l.len(), 2);
        assert!(l[0].wait && !l[1].wait);
        assert_eq!(l[1].at, Some((3, 4)));
        assert_eq!(leads_for(&Action::Scroll { x: 0, y: 0, dx: 0, dy: -120 })[0].at, None);
        assert_eq!(
            leads_for(&Action::Hotkey { keys: vec!["ctrl".into(), "s".into()] })[0].kind,
            PointerKind::Key { combo: "ctrl+s".into() }
        );
        let secret: String = ["Tr", "ee", "-H", "ou", "se", "42"].concat();
        match &leads_for(&Action::Type { text: secret.clone() })[0].kind {
            PointerKind::Type { text } => assert!(!text.contains(&secret) && text.starts_with('•')),
            other => panic!("unexpected {other:?}"),
        }
        assert!(leads_for(&Action::Wait { ms: 5 }).is_empty());
        for keyboard in [
            Action::Type { text: "hi".into() },
            Action::Key { key: "enter".into() },
            Action::Hotkey { keys: vec!["ctrl".into(), "t".into()] },
        ] {
            assert!(leads_for(&keyboard).iter().all(|l| !l.wait), "keyboard input never waits for the ghost cursor");
        }
        assert!(leads_for(&Action::OpenApp { app: "notepad".into(), args: vec![] }).is_empty(), "launches never wait");
    }

    /// The shortest of three runs: a wait for the ghost is in every one of
    /// them, a busy build machine is not.
    fn quickest(e: &CapabilityEngine, args: Value) -> Duration {
        let run = |_| {
            let t = std::time::Instant::now();
            assert!(e.invoke("desktop_control", &args).ok);
            t.elapsed()
        };
        (0..3).map(run).min().unwrap_or_default()
    }

    #[test]
    fn no_presenter_means_no_event_and_no_wait() {
        static BOARD: ArrivalBoard = ArrivalBoard::new();
        use_test_board(&BOARD);
        let hooks = Arc::new(MockHooks::default());
        let (_d, mut e) = engine_with(hooks.clone());
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        let waited = quickest(&e, json!({"op": "click", "x": 10, "y": 20}));
        assert!(waited < Duration::from_millis(200), "{waited:?}");
        assert!(rx.try_iter().all(|ev| !matches!(ev, KratosEvent::AgentPointer { .. })));
    }

    #[test]
    fn the_pointer_event_precedes_the_injected_input() {
        static BOARD: ArrivalBoard = ArrivalBoard::new();
        use_test_board(&BOARD);
        let _presenter = BOARD.register();
        let hooks = Arc::new(MockHooks::default());
        let (_d, mut e) = engine_with(hooks.clone());
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        let acts_seen_at_event = Arc::new(AtomicUsize::new(usize::MAX));
        let seen = acts_seen_at_event.clone();
        let watcher_hooks = hooks.clone();
        // the "overlay": sees the event, checks nothing was injected yet, then arrives
        let overlay = std::thread::spawn(move || {
            let ev = rx.recv_timeout(Duration::from_secs(5)).expect("pointer event");
            let KratosEvent::AgentPointer { seq, x, y, kind, label } = ev else { panic!("expected AgentPointer, got {ev:?}") };
            seen.store(watcher_hooks.calls_of("act").len(), Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            assert_eq!(watcher_hooks.calls_of("act").len(), 0, "input waits for the ghost");
            BOARD.mark_arrived(seq);
            (x, y, kind, label)
        });
        let out = e.invoke("desktop_control", &json!({"op": "click", "x": 300, "y": -40, "target": "Search"}));
        assert!(out.ok, "{}", out.summary);
        let (x, y, kind, label) = overlay.join().expect("overlay thread");
        assert_eq!((x, y, kind), (300, -40, PointerKind::Click));
        assert_eq!(label, "click Search");
        assert_eq!(acts_seen_at_event.load(Ordering::SeqCst), 0, "event before SendInput");
        assert_eq!(hooks.calls_of("act").len(), 1, "then the click is injected");
    }

    /// A fake presenter holds the ghost's arrival, `stop` lands during the
    /// glide, then the ghost arrives. Returns the outcome and the clicks sent.
    fn stop_while_the_ghost_glides(stop: fn(&kratos_core::safety::SafetyGate)) -> (kratos_core::CapabilityOutcome, usize) {
        let board: &'static ArrivalBoard = Box::leak(Box::new(ArrivalBoard::new()));
        use_test_board(board);
        let _presenter = board.register();
        let hooks = Arc::new(MockHooks::default());
        let (_d, mut e) = engine_with(hooks.clone());
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        let gate = e.ctx.gate.clone();
        gate.begin_run().expect("a run starts");
        let overlay = std::thread::spawn(move || {
            let ev = rx.recv_timeout(Duration::from_secs(5)).expect("pointer event");
            let KratosEvent::AgentPointer { seq, .. } = ev else { panic!("expected AgentPointer, got {ev:?}") };
            stop(&gate);
            board.mark_arrived(seq);
        });
        let out = e.invoke("desktop_control", &json!({"op": "click", "x": 300, "y": 200}));
        overlay.join().expect("overlay thread");
        (out, hooks.calls_of("act").len())
    }

    #[test]
    fn a_soft_stop_during_the_glide_sends_zero_clicks() {
        let (out, clicks) = stop_while_the_ghost_glides(|g| {
            g.cancel_run();
        });
        assert!(!out.ok, "{}", out.summary);
        assert_eq!(clicks, 0, "nothing reaches SendInput after Stop");
    }

    #[test]
    fn a_hard_stop_during_the_glide_sends_zero_clicks() {
        let (out, clicks) = stop_while_the_ghost_glides(|g| g.hard_stop());
        assert!(!out.ok, "{}", out.summary);
        assert_eq!(clicks, 0);
    }

    #[test]
    fn a_stop_while_the_arrival_is_held_past_the_timeout_sends_zero_clicks() {
        let board: &'static ArrivalBoard = Box::leak(Box::new(ArrivalBoard::new()));
        use_test_board(board);
        let _presenter = board.register();
        let hooks = Arc::new(MockHooks::default());
        let (_d, mut e) = engine_with(hooks.clone());
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        let gate = e.ctx.gate.clone();
        gate.begin_run().expect("a run starts");
        // the presenter never reports arrival: the lead gives up, the fence still holds
        let overlay = std::thread::spawn(move || {
            rx.recv_timeout(Duration::from_secs(5)).expect("pointer event");
            gate.cancel_run();
        });
        let out = e.invoke("desktop_control", &json!({"op": "click", "x": 300, "y": 200}));
        overlay.join().expect("overlay thread");
        assert!(!out.ok, "{}", out.summary);
        assert_eq!(hooks.calls_of("act").len(), 0);
        assert_eq!(board.late_count(), 1, "the missed arrival is recorded");
    }

    #[test]
    fn show_me_blocks_input_until_the_owner_says_do_it() {
        let hooks = Arc::new(MockHooks::default());
        let (_d, e) = engine_with(hooks.clone());
        let click = json!({"op": "click", "x": 3, "y": 4});
        e.guard.owner_said("show me how to save this");
        let out = e.invoke("desktop_control", &click);
        assert!(!out.ok && out.summary.contains("asked to be shown"), "{}", out.summary);
        assert!(!e.invoke("desktop_control", &json!({"op": "type", "text": "hi"})).ok);
        e.guard.owner_said("what is the next step");
        assert!(!e.invoke("desktop_control", &click).ok, "a follow-up question does not hand it back");
        assert_eq!(hooks.calls_of("act").len(), 0);
        e.guard.owner_said("okay do it");
        assert!(e.invoke("desktop_control", &click).ok);
        assert_eq!(hooks.calls_of("act").len(), 1);
    }

    #[test]
    fn a_soft_stop_asks_the_platform_to_release_what_it_holds() {
        let hooks = Arc::new(MockHooks::default());
        let (_d, e) = engine_with(hooks.clone());
        let brain = Arc::new(crate::brain::FallbackBrain::new(Vec::new()));
        let agent = crate::agent::Agent::new(Arc::new(e), brain);
        agent.stop("stop", crate::Source::Hud);
        assert_eq!(hooks.calls_of("release_input").len(), 1);
    }

    #[test]
    fn a_physical_takeover_during_the_glide_sends_zero_clicks() {
        let (out, clicks) = stop_while_the_ghost_glides(|g| {
            g.on_physical_activity();
        });
        assert!(!out.ok, "{}", out.summary);
        assert_eq!(clicks, 0);
    }

    #[test]
    fn a_late_callback_from_a_stopped_turn_never_clicks_and_never_resumes() {
        let board: &'static ArrivalBoard = Box::leak(Box::new(ArrivalBoard::new()));
        use_test_board(board);
        let hooks = Arc::new(MockHooks::default());
        let (_d, e) = engine_with(hooks.clone());
        let gate = e.ctx.gate.clone();
        let epoch = gate.begin_run().expect("run");
        let fence = kratos_core::fence::arm(&gate, epoch);
        gate.cancel_run();
        // the voice tool call of the stopped turn arrives late
        let out = e.invoke("desktop_control", &json!({"op": "click", "x": 1, "y": 2}));
        assert!(!out.ok && out.summary.contains("cancelled"), "{}", out.summary);
        let again = e.invoke("desktop_control", &json!({"op": "type", "text": "hello"}));
        assert!(!again.ok, "the cancelled task does not resume: {}", again.summary);
        assert_eq!(hooks.calls_of("act").len(), 0);
        drop(fence);
        // a new directive (new epoch, no stale fence) runs normally
        let fresh = e.invoke("desktop_control", &json!({"op": "click", "x": 1, "y": 2}));
        assert!(fresh.ok, "{}", fresh.summary);
        assert_eq!(hooks.calls_of("act").len(), 1);
    }

    #[test]
    fn keyboard_steps_appear_at_the_pointer_and_never_wait() {
        static BOARD: ArrivalBoard = ArrivalBoard::new();
        use_test_board(&BOARD);
        let _presenter = BOARD.register();
        let hooks = Arc::new(MockHooks::default());
        let (_d, mut e) = engine_with(hooks.clone());
        let (bus, rx) = EventBus::channel();
        e.ctx.bus = bus;
        let waited = quickest(&e, json!({"op": "type", "text": "chrome"}));
        assert!(waited < Duration::from_millis(200), "keyboard input does not wait for the ghost cursor: {waited:?}");
        let ev = rx.try_iter().find(|ev| matches!(ev, KratosEvent::AgentPointer { .. })).expect("pointer event");
        let KratosEvent::AgentPointer { x, y, kind, label, .. } = ev else { unreachable!() };
        assert_eq!((x, y), (640, 360), "the mock backend's cursor");
        assert_eq!(kind, PointerKind::Type { text: "chrome".into() });
        assert_eq!(label, "type 'chrome'");
    }
}
