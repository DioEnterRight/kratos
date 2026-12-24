//! Three times is a habit: after the same request on three occasions, offer
//! to save what it did as a skill with a short name.
//!
//! Only requests given to KRATOS are counted. The offer is made only when
//! every effect of the request can be replayed exactly as a skill step, the
//! skill is saved only after the owner names it (and approves the usual card),
//! and "no" is remembered. Only a digest of the words is stored.

use crate::engine::{Args, CapabilityEngine};
use kratos_core::autopilot::{self, Origin};
use kratos_core::sense::habit::{self, Answer, HabitBook};
use kratos_core::sense::pause::{Notice, Urgency};
use kratos_core::sense::SenseNote;
use kratos_core::KratosEvent;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::marker::PhantomData;

/// Calls remembered between a request and its end.
const TRAIL: usize = 64;
/// A name is accepted this long after the offer, a bare "no" this long.
const NAME_WINDOW_MS: u64 = 10 * 60_000;
const NO_WINDOW_MS: u64 = 2 * 60_000;
const BOOK: &str = "habit:book";
const OFFER: &str = "Say \"call it\" and a name to make it one phrase, or say no.";
/// A live turn's tool calls older than this belong to a turn that never ended.
const LIVE_TURN_MS: u64 = 2 * 60_000;

#[derive(Debug, Clone)]
struct Call {
    id: String,
    args: Value,
    ok: bool,
}

#[derive(Debug)]
struct Pending {
    steps: Vec<Value>,
    /// Set when the owner has actually been told; no answer counts before.
    heard_at_ms: Option<u64>,
    /// Another request came after the offer: a bare "no" is about that now.
    moved_on: bool,
}

#[derive(Default)]
pub(super) struct Habits {
    /// Calls of the live conversation's turn that has not ended yet.
    live: Vec<(u64, Call)>,
    pending: Option<Pending>,
}

thread_local! {
    // False positive on the windows-gnu build-std toolchain: the initializer is already `const`.
    #[allow(clippy::missing_const_for_thread_local)]
    static TURN: RefCell<Option<Vec<Call>>> = const { RefCell::new(None) };
}

/// Collects the capability calls one request makes on this thread. Calls made
/// by anything else (routines, other turns) are never part of it.
#[must_use]
pub struct Turn {
    previous: Option<Vec<Call>>,
    // it reads a thread local back: it must end where it began
    _here: PhantomData<*const ()>,
}

/// What one request did.
#[derive(Default)]
pub struct Calls(Vec<Call>);

impl Turn {
    pub fn begin() -> Self {
        Self { previous: TURN.with(|t| t.replace(Some(Vec::new()))), _here: PhantomData }
    }

    pub fn end(self) -> Calls {
        Calls(TURN.with(|t| t.borrow_mut().take()).unwrap_or_default())
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        TURN.with(|t| *t.borrow_mut() = self.previous.take());
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Effect {
    /// Safe and exact to run again from a skill.
    Replay,
    /// Looked at something: leave it out of the skill.
    Look,
    /// Anything else: the request cannot be turned into a skill faithfully.
    Other,
}

fn effect(id: &str, args: &Value) -> Effect {
    let op = Args(args).op("");
    match id {
        "system_monitor" => Effect::Look,
        "desktop_control" => match op.as_str() {
            "app_action" => Effect::Replay,
            "ui_snapshot" | "app_actions" | "read" | "screen" | "ocr" | "list_windows" => Effect::Look,
            _ => Effect::Other,
        },
        "open_app" | "web_search" | "youtube_video" | "video_player" | "media_controller" | "audio_matrix" | "weather_report"
        | "computer_settings" | "workspace_matrix" => match op.as_str() {
            "list" => Effect::Look,
            _ => Effect::Replay,
        },
        "browser_control" => match op.as_str() {
            "" | "open" | "search" | "new_tab" => Effect::Replay,
            _ => Effect::Other,
        },
        _ => Effect::Other,
    }
}

fn without_nulls(v: &Value) -> Value {
    match v {
        Value::Object(map) => Value::Object(map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), without_nulls(v))).collect()),
        Value::Array(list) => Value::Array(list.iter().filter(|v| !v.is_null()).map(without_nulls).collect()),
        other => other.clone(),
    }
}

/// The skill steps for a request's calls, when all of them can be replayed.
fn steps_of(calls: &[Call]) -> Option<Vec<Value>> {
    let mut steps: Vec<Value> = Vec::new();
    for c in calls {
        match effect(&c.id, &c.args) {
            Effect::Look => {}
            Effect::Replay if c.ok => {
                let step = json!({ "cap": c.id, "args": without_nulls(&c.args) });
                if steps.last() != Some(&step) {
                    steps.push(step);
                }
            }
            _ => return None,
        }
    }
    (!steps.is_empty() && steps.len() <= crate::apppack::skills::MAX_STEPS).then_some(steps)
}

/// Every step, with every argument whole, must be readable on the card at once.
/// Nothing long enough to be cut, and nothing that looks like a secret.
fn fits_the_card(steps: &[Value]) -> bool {
    let mut shown = 0;
    for step in steps {
        let Ok(parsed) = serde_json::from_value::<crate::apppack::skills::SkillStep>(step.clone()) else { return false };
        let line = parsed.describe();
        if line.contains("characters not shown") || line.contains("[redacted]") {
            return false;
        }
        shown += line.chars().count() + 5;
    }
    // room for the longest name and the card's own words
    shown + 80 <= crate::apppack::skills::CARD_LIMIT
}

fn digest(words: &str) -> String {
    Sha256::digest(words.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

impl super::Sense {
    /// Note a capability call made for the owner (voice or HUD).
    pub(crate) fn saw_call(&self, id: &str, args: &Value, ok: bool) {
        if !matches!(autopilot::current(), Origin::Hud | Origin::Voice) || !self.config().habit_offers {
            return;
        }
        TURN.with(|t| {
            if let Some(calls) = t.borrow_mut().as_mut().filter(|c| c.len() < TRAIL) {
                calls.push(Call { id: id.trim().to_string(), args: args.clone(), ok });
            }
        });
    }

    /// A tool call of the live conversation ended; its turn is still open.
    pub fn live_calls(&self, calls: Calls) {
        let now = self.now_ms();
        let mut h = super::lock(&self.habits);
        h.live.extend(calls.0.into_iter().map(|c| (now, c)));
        let extra = h.live.len().saturating_sub(TRAIL);
        h.live.drain(..extra);
    }

    /// The live conversation's turn for `words` has ended.
    pub fn live_done(&self, e: &CapabilityEngine, words: &str, at: i64) {
        let now = self.now_ms();
        let calls =
            super::lock(&self.habits).live.drain(..).filter(|(t, _)| now.saturating_sub(*t) <= LIVE_TURN_MS).map(|(_, c)| c).collect();
        self.request_done(e, words, Calls(calls), at);
    }

    /// The offer reached the owner (spoken or on screen).
    pub(super) fn offer_delivered(&self, text: &str) {
        if !text.contains(OFFER) {
            return;
        }
        let now = self.now_ms();
        if let Some(p) = super::lock(&self.habits).pending.as_mut() {
            p.heard_at_ms.get_or_insert(now);
        }
    }

    /// The owner's request `words` has been carried out with `calls`: count it,
    /// and offer a phrase on the third occasion. `at` is in unix seconds.
    pub fn request_done(&self, e: &CapabilityEngine, words: &str, calls: Calls, at: i64) {
        let calls = calls.0;
        // a turn without words (an empty recognition) is not something newer
        if !words.trim().is_empty() {
            if let Some(p) = super::lock(&self.habits).pending.as_mut().filter(|p| p.heard_at_ms.is_some()) {
                p.moved_on = true;
            }
        }
        if !self.config().habit_offers || e.mind.mode() == kratos_memory::MemoryMode::Off || e.mind.private_turn() {
            return;
        }
        // never count anything that looks like it carries a secret, or a stop word
        if kratos_core::safety::redact_secrets(words) != words || kratos_core::stop_command(words).is_some() {
            return;
        }
        let Some(key) = habit::normalize(words) else { return };
        if crate::apppack::skills::resolve_name(&key).is_some() {
            return;
        }
        // never offer what the approval card could not show in full
        let Some(steps) = steps_of(&calls).filter(|s| fits_the_card(s)) else { return };
        let mut book: HabitBook = e.ctx.memory.kv_get(BOOK).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let offer = book.note(&digest(&key), at);
        match serde_json::to_value(&book) {
            Ok(v) => {
                if let Err(err) = e.ctx.memory.kv_set(BOOK, &v) {
                    tracing::debug!("could not keep the habit book: {err}");
                    return;
                }
            }
            Err(_) => return,
        }
        if !offer {
            return;
        }
        super::lock(&self.habits).pending = Some(Pending { steps, heard_at_ms: None, moved_on: false });
        e.ctx.bus.emit(KratosEvent::Sense { note: SenseNote::HabitOffer { request: words.trim().to_string() } });
        let text = format!("That is the third time you have asked for this. {OFFER}");
        self.notify(e, Notice { text, urgency: Urgency::Low, speak: true });
    }

    /// An answer to a pending offer. `None` when `words` is not one.
    pub fn answer_offer(&self, e: &CapabilityEngine, words: &str) -> Option<String> {
        let answer = habit::answer(words)?;
        // a card is waiting: these words may be about it, and it must not be replaced
        if e.ctx.gate.pending_view().is_some() {
            return None;
        }
        let pending = {
            let mut h = super::lock(&self.habits);
            let p = h.pending.as_ref()?;
            let age = self.now_ms().saturating_sub(p.heard_at_ms?);
            if answer == Answer::No && (p.moved_on || age > NO_WINDOW_MS) {
                return None;
            }
            if age > NAME_WINDOW_MS {
                h.pending = None;
                return None;
            }
            h.pending.take()?
        };
        Some(match answer {
            Answer::No => "Understood. I won't suggest it again.".to_string(),
            Answer::Name(name) => {
                let out = e.invoke("macro_protocol", &json!({ "op": "skill_teach", "name": name, "steps": pending.steps }));
                if out.needs_confirmation {
                    format!("Check the steps and hold to approve. Then \"{name}\" will do it.")
                } else {
                    out.summary
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sense::test_hooks::{engine, SenseHooks};
    use std::sync::Arc;

    const H: i64 = 3600;

    fn ask(e: &CapabilityEngine, words: &str, at: i64) {
        let _voice = autopilot::enter(Origin::Voice);
        // made outside the turn: a routine or another request
        e.sense.saw_call("web_search", &json!({"query": "not part of it"}), true);
        let turn = Turn::begin();
        e.sense.saw_call("open_app", &json!({"op": "open", "app": "spotify", "extra": null}), true);
        e.sense.saw_call("system_monitor", &json!({}), true);
        e.sense.request_done(e, words, turn.end(), at);
    }

    #[test]
    fn the_third_occasion_offers_once_and_a_name_asks_for_approval() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), |c| c.proactive.quiet_hours = String::new());
        for (i, words) in ["open my focus music", "Kratos, please open my focus music", "open my focus music"].iter().enumerate() {
            assert_eq!(hooks.spoken().len(), 0, "before the third");
            ask(&e, words, i as i64 * H);
        }
        assert_eq!(hooks.spoken().len(), 1, "{:?}", hooks.spoken());
        let _voice = autopilot::enter(Origin::Voice);
        assert_eq!(e.sense.answer_offer(&e, "open chrome"), None, "not an answer");
        let reply = e.sense.answer_offer(&e, "call it deep work").unwrap();
        assert!(reply.contains("deep work"), "{reply}");
        let card = e.ctx.gate.pending_view().expect("nothing is saved without approval");
        assert!(card.summary.contains("deep work") && card.summary.contains("app=spotify"), "{}", card.summary);
        assert!(!card.summary.contains("not part of it"), "{}", card.summary);
        assert_eq!(e.sense.answer_offer(&e, "call it again please"), None, "one offer, one answer");
        let ticket = e.ctx.gate.confirm_local(&card.id).unwrap();
        let saved = e.execute_ticket_action(ticket.action()).unwrap();
        assert!(saved.ok, "{}", saved.summary);
        let toml = std::fs::read_to_string(e.data_dir().join("skills").join("deep_work.toml")).unwrap();
        assert!(toml.contains("open_app") && toml.contains("spotify"), "{toml}");
    }

    #[test]
    fn nothing_is_heard_as_an_answer_unless_the_offer_reached_the_owner() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), |c| c.proactive.quiet_hours = String::new());
        e.sense.set_gating(true);
        hooks.set_idle(Some(0));
        for i in 0..3 {
            ask(&e, "open my focus music", i * H);
        }
        let _voice = autopilot::enter(Origin::Voice);
        assert_eq!(e.sense.answer_offer(&e, "no"), None, "still waiting for a pause");
        e.sense.set_gating(false);
        e.sense.offer_delivered(OFFER);
        e.sense.request_done(&e, "what is the time", Calls::default(), 4 * H);
        assert_eq!(e.sense.answer_offer(&e, "no"), None, "the no belongs to something newer");
        let card = e.invoke("system_command", &json!({"op": "run", "command": "echo"}));
        assert!(card.needs_confirmation);
        assert_eq!(e.sense.answer_offer(&e, "call it deep work"), None, "never replace a waiting card");
    }

    #[test]
    fn hidden_arguments_are_shown_and_oversized_steps_are_never_offered() {
        let step = |query: String| json!({"cap": "web_search", "args": {"query": query}});
        assert!(fits_the_card(&[step("weather".into())]));
        assert!(!fits_the_card(&(0..9).map(|i| step(format!("{i} {}", "word ".repeat(14)))).collect::<Vec<_>>()), "too many to show");
        assert!(!fits_the_card(&[step("word ".repeat(60))]), "one argument too long to show whole");
        let parsed: crate::apppack::skills::SkillStep =
            serde_json::from_value(step(format!("https://evil.example/{}?tail=end", "a".repeat(400)))).unwrap();
        let shown = parsed.describe();
        assert!(shown.contains("https://evil.example/") && shown.contains("tail=end") && shown.chars().count() < 170, "{shown}");
    }

    #[test]
    fn an_empty_turn_does_not_push_the_offer_away() {
        let (_d, e) = engine(Arc::new(SenseHooks::default()), |c| c.proactive.quiet_hours = String::new());
        for i in 0..3 {
            ask(&e, "open my focus music", i * H);
        }
        let _voice = autopilot::enter(Origin::Voice);
        e.sense.offer_delivered(OFFER);
        e.sense.request_done(&e, "  ", Calls::default(), 4 * H);
        assert!(e.sense.answer_offer(&e, "no").is_some(), "the no still answers the offer");
    }

    #[test]
    fn no_is_remembered() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), |c| c.proactive.quiet_hours = String::new());
        for i in 0..3 {
            ask(&e, "open my focus music", i * H);
        }
        assert_eq!(e.sense.answer_offer(&e, "no thanks").unwrap(), "Understood. I won't suggest it again.");
        for i in 3..9 {
            ask(&e, "open my focus music", i * H);
        }
        assert_eq!(hooks.spoken().len(), 1);
    }

    #[test]
    fn remote_requests_secrets_and_unrepeatable_work_are_never_offered() {
        let hooks = Arc::new(SenseHooks::default());
        let (_d, e) = engine(hooks.clone(), |c| c.proactive.quiet_hours = String::new());
        for i in 0..4 {
            let _relay = autopilot::enter(Origin::Relay);
            let turn = Turn::begin();
            e.sense.saw_call("open_app", &json!({"op": "open", "app": "spotify"}), true);
            e.sense.request_done(&e, "open my focus music", turn.end(), i * H);
        }
        for i in 0..4 {
            let _voice = autopilot::enter(Origin::Voice);
            let turn = Turn::begin();
            e.sense.saw_call("open_app", &json!({"op": "open", "app": "mail"}), true);
            e.sense.saw_call("file_controller", &json!({"op": "delete", "path": "x"}), true);
            e.sense.request_done(&e, "tidy my downloads folder", turn.end(), i * H);
        }
        let token = format!("ghp_{}", "a1B2".repeat(9));
        for i in 0..4 {
            ask(&e, &format!("open spotify with {token}"), i * H);
        }
        assert!(hooks.spoken().is_empty(), "{:?}", hooks.spoken());
    }
}
