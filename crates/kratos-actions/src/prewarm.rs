//! Side-effect-free pre-warming for speculative commands.
//!
//! While the user is still talking, the voice layer runs the local intent
//! matcher on the partial transcript and asks for a [`WarmPlan`]. Executing
//! a plan never acts on the desktop: it resolves where a launch would go and
//! pulls the executable into the file cache, resolves a URL's host (DNS), or
//! opens the pooled TLS connection to the brain. The real command still runs
//! only after the final transcript, through the normal agent path, the safety
//! gate and the guard.

use crate::brain::FallbackBrain;
use crate::engine::CapabilityEngine;
use crate::intent::{self, Intent, IntentContext};
use serde_json::Value;
use std::io::Read;
use std::time::Instant;

/// What a predicted command lets KRATOS prepare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarmKind {
    /// Resolve the launch target and read the executable into the cache.
    App(String),
    /// Resolve the URL's host name.
    Url(String),
    /// Open the brain connection (the command needs the model).
    Brain,
    /// A local command with nothing to prepare (volume, media keys…).
    Nothing,
}

/// A predicted command: `key` identifies the intent (equal keys = the same
/// command), `kind` what to prepare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmPlan {
    pub key: String,
    pub kind: WarmKind,
}

/// Bytes of an executable read ahead (enough for the loader's first pages
/// of most apps without thrashing the cache for huge binaries).
const EXE_READ_AHEAD: usize = 16 * 1024 * 1024;

/// The identity of an intent for speculation (same key = same command).
pub fn intent_key(intent: &Intent) -> Option<String> {
    match intent {
        Intent::Capability { id, args } if intent::is_reflex(intent) => Some(format!("{id}|{args}")),
        Intent::Capability { .. } | Intent::None => Some("brain".into()),
        // Safety words, feedback and canned replies are never speculated.
        _ => None,
    }
}

fn url_of(args: &Value) -> Option<String> {
    let url = args.get("url").and_then(Value::as_str)?;
    Some(if url.contains("://") { url.to_string() } else { format!("https://{url}") })
}

/// Predict what `text` (a partial or final transcript) will run.
pub fn plan(text: &str, ctx: &IntentContext) -> Option<WarmPlan> {
    let text = text.trim();
    if text.split_whitespace().count() < 2 || kratos_core::stop_command(text).is_some() {
        return None;
    }
    let parsed = intent::parse(text, ctx);
    let key = intent_key(&parsed)?;
    let kind = match &parsed {
        Intent::Capability { id, args } if key != "brain" => {
            let op = args.get("op").and_then(Value::as_str).unwrap_or("");
            if *id == "open_app" && matches!(op, "" | "open" | "launch" | "start" | "run") {
                match args.get("app").and_then(Value::as_str) {
                    Some(app) => WarmKind::App(app.to_string()),
                    None => WarmKind::Nothing,
                }
            } else if let Some(url) = url_of(args) {
                WarmKind::Url(url)
            } else if matches!(*id, "youtube_video") {
                WarmKind::Url("https://www.youtube.com/".into())
            } else if matches!(*id, "web_search" | "weather_report") {
                WarmKind::Brain
            } else {
                WarmKind::Nothing
            }
        }
        _ => WarmKind::Brain,
    };
    Some(WarmPlan { key, kind })
}

/// Prepare `kind` (never a side effect on the desktop). Returns what was
/// prepared and how long it took.
pub fn execute(engine: &CapabilityEngine, brain: &FallbackBrain, kind: &WarmKind) -> (String, f32) {
    let started = Instant::now();
    let detail = match kind {
        WarmKind::App(name) => match engine.resolve_app_target(name) {
            Some(target) => {
                let read = read_ahead(&target);
                format!("app {name} → {target} ({} KiB cached)", read / 1024)
            }
            None => format!("app {name} not resolved"),
        },
        WarmKind::Url(url) => {
            let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string));
            match host {
                Some(h) => {
                    use std::net::ToSocketAddrs;
                    let n = (h.as_str(), 443).to_socket_addrs().map(Iterator::count).unwrap_or(0);
                    format!("dns {h}: {n} address(es)")
                }
                None => format!("bad url {url}"),
            }
        }
        WarmKind::Brain => match brain.prewarm_now() {
            Some(ms) => format!("brain connection warm in {ms:.0} ms"),
            None => "brain: nothing to warm".into(),
        },
        WarmKind::Nothing => "nothing to prepare".into(),
    };
    (detail, started.elapsed().as_secs_f32() * 1000.0)
}

/// Read the start of an executable into the OS file cache. `.lnk` and
/// non-files are skipped (the shell resolves those itself).
fn read_ahead(target: &str) -> usize {
    let path = std::path::Path::new(target);
    let is_exe = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return 0;
    }
    let Ok(file) = std::fs::File::open(path) else { return 0 };
    let mut reader = file.take(EXE_READ_AHEAD as u64);
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0;
    while let Ok(n) = reader.read(&mut buf) {
        if n == 0 {
            break;
        }
        total += n;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_follow_the_local_intent() {
        let ctx = IntentContext::default();
        let p = plan("open notepad", &ctx).expect("plan");
        assert!(p.key.starts_with("open_app|"), "{p:?}");
        assert_eq!(p.kind, WarmKind::App("notepad".into()));
        assert!(plan("stop", &ctx).is_none(), "safety words are never speculated");
        assert!(plan("halt everything now", &ctx).is_none());
        assert!(plan("open", &ctx).is_none(), "a single word is too early");
        let q = plan("explain how black holes evaporate", &ctx).expect("plan");
        assert_eq!(q.key, "brain");
        assert_eq!(q.kind, WarmKind::Brain);
        assert_eq!(plan("open notepad", &ctx).unwrap().key, p.key, "the same words give the same key");
        assert_ne!(plan("open calculator", &ctx).unwrap().key, p.key);
    }

    #[test]
    fn pack_phrases_are_planned_through_the_same_matcher() {
        let ctx = IntentContext::default();
        let plan = plan("bluetooth settings kholo", &ctx).expect("pack intent is planned");
        assert_ne!(plan.key, "brain", "a pack intent is a local command, not a brain call");
        assert!(plan.kind != WarmKind::Brain);
    }

    #[test]
    fn executing_a_plan_never_touches_the_desktop() {
        use crate::brain::OfflineBrain;
        let (_d, engine, hooks) = crate::engine::test_support::mock_engine();
        let brain = FallbackBrain::new(vec![std::sync::Arc::new(OfflineBrain::new(IntentContext::default()))]);
        for kind in [WarmKind::App("notepad".into()), WarmKind::Url("https://127.0.0.1/".into()), WarmKind::Brain, WarmKind::Nothing] {
            let (detail, _ms) = execute(&engine, &brain, &kind);
            assert!(!detail.is_empty());
        }
        assert!(hooks.calls().is_empty(), "pre-warming made no platform call: {:?}", hooks.calls());
    }

    #[test]
    fn read_ahead_skips_non_executables() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, b"hello").unwrap();
        assert_eq!(read_ahead(&txt.to_string_lossy()), 0);
        let exe = dir.path().join("tool.exe");
        std::fs::write(&exe, vec![7u8; 300_000]).unwrap();
        assert_eq!(read_ahead(&exe.to_string_lossy()), 300_000);
    }
}
