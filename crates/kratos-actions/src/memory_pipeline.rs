//! Long-term memory, wired into the agent and the voice route.
//!
//! * **Capture** — every finished exchange (typed turns through the agent,
//!   Gemini Live turns through `on_live_turn`) reaches [`MemoryPipeline::capture`].
//!   English + Hinglish rule facts are extracted, reconciled and applied at
//!   once; with a language model available, exchanges are batched (3 turns
//!   or 60 s idle) for model extraction and Mem0-style ADD/UPDATE/DELETE/NOOP
//!   reconciliation on a background thread.
//! * **Nudge** — every 10 turns the model reviews the window: "anything
//!   worth remembering?" (Hermes-style).
//! * **Consolidate** — once a day (long-term mode): yesterday's turns become
//!   one `episode` memory, near-duplicates merge, unused notes fade.
//! * **Commands** — "what do you remember about X", "remember that …",
//!   "forget X", "forget everything", "switch to short-term memory", "off
//!   the record" map to local `cerebro_memory` operations ([`command_intent`]).
//!
//! Everything goes through the [`MemoryRouter`], so `[memory] mode` decides
//! where (or whether) anything is kept. Text is redacted by the callers
//! before it gets here, and the extractors refuse anything credential-like.

use crate::brain::{Brain, ChatMessage, FallbackBrain};
use crate::intent::Intent;
use kratos_core::config::MemoryConfig;
use kratos_memory::pipeline::{self, Applied, Decision, Fact, MemoryCommand};
use kratos_memory::{MemoryMode, MemoryRouter, NewMemory, RecallOptions};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Exchanges per model extraction batch.
pub const BATCH_TURNS: usize = 3;
/// The "anything worth remembering?" review runs every this many turns.
pub const NUDGE_EVERY: u64 = 10;
/// An unfinished batch is extracted after this long without a new turn.
const IDLE_FLUSH: Duration = Duration::from_secs(60);
/// Facts one model extraction may apply.
const MAX_MODEL_FACTS: usize = 6;
/// Disk `kv` key holding the last consolidation date.
const CONSOLIDATED_KEY: &str = "memory:consolidated";
/// Budget of the memory block in every prompt, text and Live voice alike:
/// profile (pinned core facts) plus the facts relevant now, about 600 tokens.
pub const PROMPT_BUDGET: usize = 2400;

/// Pipeline switches, changeable at runtime (Settings save / hot reload).
#[derive(Debug)]
pub struct PipelineOptions {
    auto_capture: AtomicBool,
    extract_with_model: AtomicBool,
    consolidate_daily: AtomicBool,
    max_entries: AtomicU64,
}

impl PipelineOptions {
    fn from_config(cfg: &MemoryConfig) -> Self {
        Self {
            auto_capture: AtomicBool::new(cfg.auto_capture),
            extract_with_model: AtomicBool::new(cfg.extract_with_model),
            consolidate_daily: AtomicBool::new(cfg.consolidate_daily),
            max_entries: AtomicU64::new(cfg.max_entries),
        }
    }
}

enum Job {
    /// One exchange and the memory epoch it belongs to.
    Turn(u64, String, String),
    Consolidate,
    Flush(Sender<()>),
}

/// Capture, extraction, reconciliation and consolidation for one agent.
pub struct MemoryPipeline {
    router: Arc<MemoryRouter>,
    brain: Arc<FallbackBrain>,
    opts: Arc<PipelineOptions>,
    worker: Mutex<Option<Sender<Job>>>,
}

impl MemoryPipeline {
    pub fn new(router: Arc<MemoryRouter>, brain: Arc<FallbackBrain>, cfg: &MemoryConfig) -> Self {
        Self { router, brain, opts: Arc::new(PipelineOptions::from_config(cfg)), worker: Mutex::new(None) }
    }

    pub fn router(&self) -> &Arc<MemoryRouter> {
        &self.router
    }

    /// Apply `[memory]` after a settings save: mode (no restart) and switches.
    pub fn configure(&self, cfg: &MemoryConfig) {
        self.opts.auto_capture.store(cfg.auto_capture, Ordering::SeqCst);
        self.opts.extract_with_model.store(cfg.extract_with_model, Ordering::SeqCst);
        self.opts.consolidate_daily.store(cfg.consolidate_daily, Ordering::SeqCst);
        self.opts.max_entries.store(cfg.max_entries, Ordering::SeqCst);
        if let Some(mode) = MemoryMode::parse(&cfg.mode) {
            if self.router.mode() != mode {
                self.router.set_mode(mode);
                tracing::info!(mode = mode.as_str(), "memory mode switched");
            }
        }
    }

    /// Capture one finished exchange (both sides already redacted). Rule
    /// facts are applied now and returned; model work is queued.
    /// `legacy_gate` keeps the older broad keyword capture ("I work …",
    /// "my wife …") for statements no specific pattern understood.
    pub fn capture(&self, user: &str, reply: &str, legacy_gate: bool) -> Vec<Applied> {
        let epoch = self.router.epoch();
        let skip = self.router.take_skip_capture();
        if skip || !self.router.mode().stores() || !self.opts.auto_capture.load(Ordering::SeqCst) {
            return Vec::new();
        }
        let user = user.trim();
        if user.is_empty() || user.contains("[redacted") {
            return Vec::new();
        }
        let mut applied = match pipeline::capture_rules(&self.router, user, "conversation") {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!("memory capture failed: {e}");
                Vec::new()
            }
        };
        if applied.is_empty() && legacy_gate {
            let mut fact = Fact::new(user.to_string(), "preference");
            fact.importance = 0.75;
            let decision = match pipeline::similar_to(&self.router, &fact) {
                Ok(similar) => pipeline::reconcile_rules(&fact, &similar),
                Err(_) => Decision::Add,
            };
            if let Ok(a) = pipeline::apply(&self.router, &fact, &decision, "conversation") {
                applied.push(a);
            }
        }
        self.send(Job::Turn(epoch, user.to_string(), reply.trim().to_string()));
        applied
    }

    /// Queue the daily consolidation now (the worker checks the date itself too).
    pub fn request_consolidation(&self) {
        self.send(Job::Consolidate);
    }

    /// Wait until queued work is done (tests, shutdown).
    pub fn flush(&self, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        if !self.send(Job::Flush(tx)) {
            return false;
        }
        rx.recv_timeout(timeout).is_ok()
    }

    fn send(&self, job: Job) -> bool {
        let Ok(mut slot) = self.worker.lock() else { return false };
        if slot.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let mut worker = Worker {
                router: self.router.clone(),
                brain: self.brain.clone(),
                opts: self.opts.clone(),
                batch: Vec::new(),
                window: VecDeque::new(),
                turns: 0,
            };
            let spawned = std::thread::Builder::new().name("kratos-memory".into()).spawn(move || loop {
                match rx.recv_timeout(IDLE_FLUSH) {
                    Ok(job) => worker.handle(job),
                    Err(RecvTimeoutError::Timeout) => worker.idle(),
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            });
            match spawned {
                Ok(_) => *slot = Some(tx),
                Err(e) => {
                    tracing::warn!("memory worker did not start: {e}");
                    return false;
                }
            }
        }
        slot.as_ref().is_some_and(|tx| tx.send(job).is_ok())
    }
}

struct Worker {
    router: Arc<MemoryRouter>,
    brain: Arc<FallbackBrain>,
    opts: Arc<PipelineOptions>,
    batch: Vec<(u64, (String, String))>,
    window: VecDeque<(u64, (String, String))>,
    turns: u64,
}

impl Worker {
    fn handle(&mut self, job: Job) {
        match job {
            Job::Turn(epoch, user, reply) => {
                self.window.push_back((epoch, (user.clone(), reply.clone())));
                while self.window.len() > NUDGE_EVERY as usize {
                    self.window.pop_front();
                }
                self.batch.push((epoch, (user, reply)));
                self.turns += 1;
                self.daily();
                if self.batch.len() >= BATCH_TURNS {
                    self.extract_batch();
                }
                if self.turns.is_multiple_of(NUDGE_EVERY) {
                    let epoch = self.router.epoch();
                    self.window.retain(|(e, _)| *e == epoch);
                    let window: Vec<(String, String)> = self.window.iter().map(|(_, x)| x.clone()).collect();
                    if !window.is_empty() {
                        let known = self.router.summary_bundle(&joined(&window), 700).unwrap_or_default();
                        self.model_facts(&pipeline::nudge_prompt(&window, &known), "nudge", epoch);
                    }
                }
            }
            Job::Consolidate => {
                if let Err(e) = consolidate(&self.router, Some(&self.brain), &self.opts, true) {
                    tracing::warn!("memory consolidation failed: {e}");
                }
            }
            Job::Flush(done) => {
                self.extract_batch();
                let _ = done.send(());
            }
        }
    }

    fn idle(&mut self) {
        self.extract_batch();
        self.daily();
    }

    fn daily(&mut self) {
        if let Err(e) = consolidate(&self.router, Some(&self.brain), &self.opts, false) {
            tracing::warn!("daily memory consolidation failed: {e}");
        }
    }

    fn model_ready(&self) -> bool {
        self.router.mode().stores() && self.opts.extract_with_model.load(Ordering::SeqCst) && self.brain.has_language_model()
    }

    fn extract_batch(&mut self) {
        if self.batch.is_empty() {
            return;
        }
        // what was said before a forget or a mode switch is not learned after it
        let epoch = self.router.epoch();
        let batch: Vec<(String, String)> =
            std::mem::take(&mut self.batch).into_iter().filter(|(e, _)| *e == epoch).map(|(_, x)| x).collect();
        if batch.is_empty() || !self.model_ready() {
            return;
        }
        let known = self.router.summary_bundle(&joined(&batch), 700).unwrap_or_default();
        self.model_facts(&pipeline::extraction_prompt(&batch, &known), "model", epoch);
    }

    /// One extraction call, then reconcile and apply each fact.
    fn model_facts(&self, prompt: &str, source: &str, epoch: u64) {
        if !self.model_ready() {
            return;
        }
        let Some(text) = ask(&self.brain, prompt, "Return the JSON array now.") else { return };
        for fact in pipeline::parse_facts(&text).into_iter().take(MAX_MODEL_FACTS) {
            let similar = match pipeline::similar_to(&self.router, &fact) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("memory recall failed: {e}");
                    continue;
                }
            };
            let decision = if similar.is_empty() {
                pipeline::reconcile_rules(&fact, &similar)
            } else {
                ask(&self.brain, &pipeline::reconcile_prompt(&fact, &similar), "Return the JSON object now.")
                    .and_then(|t| pipeline::parse_decision(&t, &similar))
                    .unwrap_or_else(|| pipeline::reconcile_rules(&fact, &similar))
            };
            if self.router.epoch() != epoch {
                return; // forgotten, or another mode, while the model was thinking
            }
            match pipeline::apply(&self.router, &fact, &decision, source) {
                Ok(a) if a.action != "noop" => {
                    tracing::info!(action = %a.action, "memory {}: {}", a.action, crate::host::truncate(&a.content, 80))
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("memory apply failed: {e}"),
            }
        }
    }
}

fn joined(exchanges: &[(String, String)]) -> String {
    exchanges.iter().map(|(u, _)| u.as_str()).collect::<Vec<_>>().join(" ")
}

/// One tool-less model call; `None` when only the offline engine answered.
fn ask(brain: &FallbackBrain, system: &str, user: &str) -> Option<String> {
    let reply = brain.chat(&[ChatMessage::system(system), ChatMessage::user(user)], &[]).ok()?;
    (!reply.provider.starts_with("offline") && !reply.text.trim().is_empty()).then_some(reply.text)
}

/// What one consolidation did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Consolidation {
    pub episode: Option<String>,
    pub merged: usize,
    pub pruned: u64,
}

/// Daily consolidation (long-term only): yesterday's episode, dedupe,
/// decay, prune. Runs once per local day unless `force`.
pub fn consolidate(
    router: &MemoryRouter,
    brain: Option<&FallbackBrain>,
    opts: &PipelineOptions,
    force: bool,
) -> kratos_memory::Result<Option<Consolidation>> {
    if router.mode() != MemoryMode::LongTerm || !(force || opts.consolidate_daily.load(Ordering::SeqCst)) {
        return Ok(None);
    }
    let today = chrono::Local::now().date_naive();
    let stamp = today.format("%Y-%m-%d").to_string();
    let disk = router.disk();
    if !force && disk.kv_get(CONSOLIDATED_KEY)?.and_then(|v| v.as_str().map(str::to_string)).as_deref() == Some(stamp.as_str()) {
        return Ok(None);
    }
    disk.kv_set(CONSOLIDATED_KEY, &json!(stamp))?;
    let mut out = Consolidation::default();
    if let Some(yesterday) = today.pred_opt() {
        let day = yesterday.format("%Y-%m-%d").to_string();
        let tag = format!("day-{day}");
        let start = local_midnight(yesterday);
        let end = local_midnight(today);
        let already = !router.recall(&day, &RecallOptions::new(3).no_touch()).unwrap_or_default().iter().all(|h| !h.tags.contains(&tag));
        if let (Some(start), Some(end), false) = (start, end, already) {
            let epoch = router.epoch();
            let turns = router.turns_between(start, end, 600)?;
            let model = brain
                .filter(|b| {
                    opts.extract_with_model.load(Ordering::SeqCst)
                        && b.has_language_model()
                        && turns.iter().filter(|t| t.role == "user").count() >= 2
                })
                .and_then(|b| ask(b, &pipeline::episode_prompt(&day, &turns), "Write the summary now."))
                .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|t| t.len() >= 20 && t.len() <= 1200 && !pipeline::looks_sensitive(t))
                .map(|t| format!("On {day}: {t}"));
            if router.epoch() != epoch {
                // something was forgotten meanwhile: summarise again from what is left
                disk.kv_delete(CONSOLIDATED_KEY)?;
                return Ok(None);
            }
            if let Some(text) = model.or_else(|| pipeline::episode_digest(&day, &turns)) {
                router.remember(
                    NewMemory::new(text.clone())
                        .kind("episode")
                        .source("consolidation")
                        .importance(0.6)
                        .tag("episode")
                        .tag(tag)
                        .no_dedupe(),
                )?;
                out.episode = Some(text);
            }
        }
    }
    if let Some((report, merged)) = router.consolidate(opts.max_entries.load(Ordering::SeqCst))? {
        out.merged = merged;
        out.pruned = report.pruned;
    }
    Ok(Some(out))
}

fn local_midnight(day: chrono::NaiveDate) -> Option<i64> {
    use chrono::TimeZone;
    let naive = day.and_hms_opt(0, 0, 0)?;
    chrono::Local.from_local_datetime(&naive).earliest().map(|t| t.timestamp())
}

// ---------------------------------------------------------------------------
// Commands, explicit remember and mode switches
// ---------------------------------------------------------------------------

/// A memory command as a local `cerebro_memory` call (no model involved).
pub fn command_intent(text: &str) -> Option<Intent> {
    let args = match pipeline::parse_command(text)? {
        MemoryCommand::Recall(q) => json!({ "op": "recall", "query": q }),
        MemoryCommand::Remember(fact) => json!({ "op": "remember", "content": fact, "kind": "note", "importance": 0.7 }),
        MemoryCommand::Forget(q) => json!({ "op": "forget", "query": q }),
        MemoryCommand::ForgetEverything => json!({ "op": "forget_all" }),
        MemoryCommand::SetMode(mode) => json!({ "op": "mode", "mode": mode.as_str() }),
        MemoryCommand::OffTheRecord => json!({ "op": "off_record" }),
    };
    Some(Intent::Capability { id: "cerebro_memory", args })
}

/// "Remember that …": understood facts are reconciled (so "I moved to Pune"
/// replaces the old city); anything else is kept as a note. `None` = off.
pub fn remember_explicit(router: &MemoryRouter, content: &str, kind: &str, importance: f32) -> kratos_memory::Result<Option<Vec<Applied>>> {
    if !router.mode().stores() {
        return Ok(None);
    }
    let facts = pipeline::extract_rules(content);
    let mut out = Vec::new();
    if facts.is_empty() {
        let fact = Fact {
            content: content.trim().to_string(),
            kind: kind.to_string(),
            slot: None,
            importance,
            pin: false,
            negated: false,
            tentative: false,
        };
        let report = router.remember(NewMemory::new(fact.content.clone()).kind(kind).source("user").importance(importance))?;
        out.push(Applied { action: "add".into(), id: report.map(|r| r.id), content: fact.content });
        return Ok(Some(out));
    }
    for mut fact in facts {
        fact.importance = fact.importance.max(importance);
        // asked for in so many words: it may replace what was known
        fact.pin |= fact.tentative;
        fact.tentative = false;
        let similar = pipeline::similar_to(router, &fact)?;
        let decision = pipeline::reconcile_rules(&fact, &similar);
        out.push(pipeline::apply(router, &fact, &decision, "user")?);
    }
    Ok(Some(out))
}

/// Switch `[memory] mode` now and persist it in kratos.toml (no restart).
/// Never deletes anything.
pub fn switch_mode(router: &MemoryRouter, config_path: &std::path::Path, mode: MemoryMode) -> Result<String, String> {
    kratos_core::configstore::update(config_path, |old| kratos_core::memview::set_memory_mode_in_toml(old, mode.as_str()))?;
    router.set_mode(mode);
    Ok(match mode {
        MemoryMode::LongTerm => "Long-term memory on. I'll keep what I learn on this PC.".to_string(),
        MemoryMode::ShortTerm => "Short-term memory. I'll remember this session only and write nothing to disk.".to_string(),
        MemoryMode::Off => "Memory off. I won't store or recall anything. Reminders still work.".to_string(),
    })
}

/// The line the system prompt adds about memory in the current mode.
pub fn prompt_rule(mode: MemoryMode, address: &str) -> String {
    match mode {
        MemoryMode::LongTerm => format!(
            "- Cerebro is your long-term memory: the core facts below are always true about {address}; recall before answering personal questions, and remember durable facts {address} shares."
        ),
        MemoryMode::ShortTerm => format!(
            "- Memory is session-only (short-term): you remember what {address} said since KRATOS started, nothing from earlier sessions, and nothing is written to disk."
        ),
        MemoryMode::Off => format!(
            "- Memory is off: you keep nothing between turns beyond this conversation. If {address} asks what you remember, say memory is off."
        ),
    }
}

/// The query a prompt's memory block is built for: the directive, or, for
/// the Live setup (no directive), the last few user turns.
pub fn prompt_query(router: &MemoryRouter, query: &str) -> String {
    if !query.trim().is_empty() {
        return query.to_string();
    }
    router
        .recent_turns(8)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.role == "user")
        .rev()
        .take(3)
        .map(|t| t.content)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Answer for "what do you remember about X" (at most two sentences spoken,
/// the full list in `data`).
pub fn recall_answer(router: &MemoryRouter, query: &str) -> kratos_memory::Result<(String, Value)> {
    let mode = router.mode();
    if mode == MemoryMode::Off {
        return Ok(("Memory is off, so I keep nothing. Say switch to long-term memory to turn it on.".into(), json!([])));
    }
    let about_me = query.trim().is_empty() || query.trim() == "me";
    let items: Vec<(i64, String)> = if about_me {
        let mut v: Vec<(i64, String)> = router.pinned(8)?.into_iter().map(|r| (r.id, r.content)).collect();
        for h in router.recent(6)? {
            if !v.iter().any(|(id, _)| *id == h.id) {
                v.push((h.id, h.content));
            }
        }
        v
    } else {
        let mut v: Vec<(i64, String)> = router.search(query, 6)?.into_iter().map(|h| (h.id, h.content)).collect();
        for link in router.entity_links(query, 2)? {
            if !link.co_occurs_with.is_empty() {
                v.push((0, format!("{} is linked with {}.", link.entity, link.co_occurs_with.join(", "))));
            }
        }
        v
    };
    if items.is_empty() {
        let scope = if mode == MemoryMode::ShortTerm { " this session" } else { "" };
        return Ok((
            if about_me {
                format!("I haven't learned anything about you{scope} yet.")
            } else {
                format!("I have nothing on \"{query}\"{scope} yet.")
            },
            json!([]),
        ));
    }
    let spoken: Vec<String> = items.iter().take(2).map(|(_, c)| crate::host::truncate(c.trim_end_matches('.'), 140)).collect();
    let more = if items.len() > 2 { format!(" And {} more on the HUD.", items.len() - 2) } else { String::new() };
    let data = json!(items.iter().map(|(id, c)| json!({ "id": id, "content": c })).collect::<Vec<_>>());
    Ok((format!("I remember: {}.{more}", spoken.join(". ")), data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::{BrainReply, ToolSpec};
    use kratos_core::Result;
    use kratos_memory::Cerebro;

    /// Answers extraction with a fixed fact list and reconciliation with UPDATE.
    struct Scripted;
    impl Brain for Scripted {
        fn label(&self) -> String {
            "scripted".into()
        }
        fn chat(&self, messages: &[ChatMessage], _tools: &[ToolSpec]) -> Result<BrainReply> {
            let system = &messages[0].content;
            let text = if system.contains("Decide what to do with a NEW fact") {
                let id: i64 = system.split('#').nth(1).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse().ok()).unwrap_or(0);
                format!("{{\"decision\":\"UPDATE\",\"id\":{id},\"content\":\"User's main project is the KRATOS assistant in Rust.\"}}")
            } else if system.contains("Summarise what the user did") {
                "The user tuned the KRATOS memory pipeline.".into()
            } else {
                "[{\"content\":\"User's main project is KRATOS\",\"kind\":\"project\",\"importance\":0.8,\"slot\":\"main-project\"}]".into()
            };
            Ok(BrainReply { text, tool_calls: vec![], provider: "scripted".into(), raw: None, latency_ms: 1.0 })
        }
    }

    fn pipeline_with(brain: Arc<dyn Brain>, mode: MemoryMode) -> MemoryPipeline {
        let router = Arc::new(MemoryRouter::new(Arc::new(Cerebro::open_in_memory().unwrap()), mode));
        MemoryPipeline::new(router, Arc::new(FallbackBrain::new(vec![brain])), &MemoryConfig::default())
    }

    #[test]
    fn rule_capture_is_immediate_and_follows_the_mode() {
        let offline: Arc<dyn Brain> = Arc::new(crate::brain::OfflineBrain::new(crate::intent::IntentContext::default()));
        let p = pipeline_with(offline.clone(), MemoryMode::LongTerm);
        let a = p.capture("Mera naam Dexter hai", "Noted.", false);
        assert_eq!(a[0].action, "add");
        assert!(p.router().summary_bundle("", 600).unwrap().contains("User's name is Dexter."));
        p.router().skip_next_capture();
        assert!(p.capture("off the record", "Understood.", false).is_empty());
        assert!(p.capture("I live in Pune", "", false).is_empty(), "off the record");
        assert_eq!(p.capture("I work at Acme", "", false).len(), 1, "capture resumes after one exchange");
        let off = pipeline_with(offline, MemoryMode::Off);
        assert!(off.capture("My name is Dexter", "", true).is_empty());
        assert_eq!(off.router().disk().stats().unwrap().memories, 0);
    }

    #[test]
    fn model_extraction_reconciles_with_update() {
        let p = pipeline_with(Arc::new(Scripted), MemoryMode::LongTerm);
        let id = p
            .router()
            .remember(NewMemory::new("User's main project is a Roblox game").kind("project").tag("slot-main-project"))
            .unwrap()
            .unwrap()
            .id;
        for i in 0..BATCH_TURNS {
            p.capture(&format!("let's keep going on kratos part {i}"), "On it.", false);
        }
        assert!(p.flush(Duration::from_secs(10)));
        let rec = p.router().get(id).unwrap().unwrap();
        assert_eq!(rec.content, "User's main project is the KRATOS assistant in Rust.");
        assert_eq!(p.router().stats().unwrap().memories, 1, "UPDATE, not a duplicate ADD");
    }

    #[test]
    fn nothing_said_before_a_forget_or_a_mode_switch_is_learned_after_it() {
        let p = pipeline_with(Arc::new(Scripted), MemoryMode::LongTerm);
        p.capture("let's keep going on kratos", "On it.", false);
        p.router().forget_everything().unwrap();
        assert!(p.flush(Duration::from_secs(10)));
        assert_eq!(p.router().stats().unwrap().memories, 0, "the queued exchange went with the wipe");

        let p = pipeline_with(Arc::new(Scripted), MemoryMode::ShortTerm);
        p.capture("let's keep going on kratos", "On it.", false);
        p.router().set_mode(MemoryMode::LongTerm);
        assert!(p.flush(Duration::from_secs(10)));
        assert_eq!(p.router().disk().stats().unwrap().memories, 0, "a session-only exchange never reaches the disk");
    }

    #[test]
    fn consolidation_writes_one_episode_per_day() {
        let p = pipeline_with(Arc::new(Scripted), MemoryMode::LongTerm);
        let disk = p.router().disk().clone();
        let yesterday = chrono::Local::now().date_naive().pred_opt().unwrap();
        let noon = local_midnight(yesterday).unwrap() + 12 * 3600;
        disk.log_turn_at("user", "tune the memory pipeline", noon).unwrap();
        disk.log_turn_at("assistant", "Tuned.", noon + 5).unwrap();
        disk.log_turn_at("user", "run the router tests", noon + 60).unwrap();
        disk.log_turn("user", "today's turn is not part of yesterday").unwrap();
        let opts = PipelineOptions::from_config(&MemoryConfig::default());
        let done = consolidate(p.router(), Some(&p.brain), &opts, false).unwrap().unwrap();
        let day = yesterday.format("%Y-%m-%d").to_string();
        assert_eq!(done.episode.as_deref(), Some(format!("On {day}: The user tuned the KRATOS memory pipeline.").as_str()));
        assert!(consolidate(p.router(), Some(&p.brain), &opts, false).unwrap().is_none(), "once per day");
        let again = consolidate(p.router(), Some(&p.brain), &opts, true).unwrap().unwrap();
        assert!(again.episode.is_none(), "one episode per day even when forced");
        // without a model the extractive digest is used
        let plain = pipeline_with(Arc::new(crate::brain::OfflineBrain::new(crate::intent::IntentContext::default())), MemoryMode::LongTerm);
        plain.router().disk().log_turn_at("user", "open roblox studio", noon).unwrap();
        plain.router().disk().log_turn_at("user", "build the lobby map", noon + 30).unwrap();
        let digest = consolidate(plain.router(), Some(&plain.brain), &opts, false).unwrap().unwrap().episode.unwrap();
        assert!(digest.contains("open roblox studio; build the lobby map"), "{digest}");
        let off = pipeline_with(Arc::new(Scripted), MemoryMode::ShortTerm);
        assert!(consolidate(off.router(), None, &opts, true).unwrap().is_none(), "short-term never consolidates");
    }

    #[test]
    fn commands_map_to_local_cerebro_calls() {
        let op = |t: &str| match command_intent(t) {
            Some(Intent::Capability { id: "cerebro_memory", args }) => args["op"].as_str().unwrap().to_string(),
            other => format!("{other:?}"),
        };
        assert_eq!(op("forget everything"), "forget_all");
        assert_eq!(op("forget my old address"), "forget");
        assert_eq!(op("what do you remember about roblox"), "recall");
        assert_eq!(op("remember that the wifi is on channel 6"), "remember");
        assert_eq!(op("switch to short term memory"), "mode");
        assert_eq!(op("off the record"), "off_record");
        assert!(command_intent("open chrome").is_none());
        assert!(command_intent("remember to call mom at five").is_none(), "a reminder, not a memory");
    }

    #[test]
    fn explicit_remember_reconciles_and_switch_mode_persists() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("kratos.toml");
        let router = MemoryRouter::new(Arc::new(Cerebro::open_in_memory().unwrap()), MemoryMode::LongTerm);
        remember_explicit(&router, "I live in Delhi", "note", 0.7).unwrap();
        let moved = remember_explicit(&router, "I moved to Pune", "note", 0.7).unwrap().unwrap();
        assert_eq!(moved[0].action, "update");
        let note = remember_explicit(&router, "the wifi is on channel 6", "note", 0.7).unwrap().unwrap();
        assert_eq!(note[0].action, "add");
        assert_eq!(router.stats().unwrap().memories, 2);
        let line = switch_mode(&router, &cfg_path, MemoryMode::Off).unwrap();
        assert!(line.contains("Memory off"));
        assert_eq!(router.mode(), MemoryMode::Off);
        let cfg = kratos_core::KratosConfig::from_toml(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(cfg.memory.mode, "off");
        assert!(remember_explicit(&router, "x is y", "note", 0.7).unwrap().is_none());
        assert!(recall_answer(&router, "pune").unwrap().0.contains("Memory is off"));
        router.set_mode(MemoryMode::LongTerm);
        let (line, data) = recall_answer(&router, "me").unwrap();
        assert!(line.starts_with("I remember:"), "{line}");
        assert_eq!(data.as_array().unwrap().len(), 2);
    }
}
