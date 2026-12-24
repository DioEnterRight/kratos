//! The first hour of a new owner, wired to the runtime: the welcome without a
//! key, checking a key the moment it is pasted, the voice state told before
//! the first attempt fails, and the daily look for a newer version.
//!
//! Every sentence and every decision lives in [`kratos_core::firsthour`]; this
//! file only asks Windows and the providers, and says what came back.

use crate::platform;
use crate::runtime::{vault_load, KratosRuntime};
use kratos_core::firsthour::{self as words, Errand, KeyVerdict, Listening, VoiceBlock};
use kratos_core::settings::{key_env, validate_key, KEY_SLOTS};
use kratos_core::{configstore, FeedKind, KratosConfig, KratosEvent, SafetyMode, SecretValue, Speaker, ToastLevel};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a provider may take to answer for a key.
const KEY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the local model's port may take to accept a connection.
const LOCAL_MODEL_PROBE: Duration = Duration::from_millis(300);
/// Start-up work that can wait until the HUD has settled.
const AFTER_START: Duration = Duration::from_secs(20);
const DAY_SECS: i64 = 24 * 3600;

const WELCOMED: &str = "firsthour:welcomed";
const UNCHECKED: &str = "firsthour:unchecked_keys";
const UPDATE_LOOKED: &str = "firsthour:update_looked";

const LATEST_API: &str = "https://api.github.com/repos/DioEnterRight/kratos/releases/latest";
const LATEST_PAGE: &str = "https://github.com/DioEnterRight/kratos/releases/latest";

// ---------------------------------------------------------------------------
// Configuration of a new or an older installation
// ---------------------------------------------------------------------------

/// Before the HUD reads its configuration: a new PC gets a marked, otherwise
/// empty kratos.toml; an installation from before today's defaults gets its
/// old ones written down, so nothing it is used to changes.
pub fn settle_config(path: &Path) -> Result<(), String> {
    let existing = configstore::read(path)?;
    let used_before = existing.is_some() || KratosConfig::default().resolved_memory_db(path).exists();
    if used_before && words::pin_old_defaults(existing.as_deref().unwrap_or_default())?.is_none() {
        return Ok(());
    }
    // decided again on what is there under the lock: another KRATOS may be starting too
    let settled = configstore::update(path, |old| match old {
        None if !used_before => Ok(words::fresh_config()),
        old => {
            let old = old.unwrap_or_default();
            Ok(words::pin_old_defaults(old)?.unwrap_or_else(|| old.to_string()))
        }
    });
    settled.map(|_| ())
}

// ---------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------

/// Asks a provider about a key: `(slot, key) -> verdict`.
pub type KeyCheck = fn(&str, &str) -> KeyVerdict;

/// One free, one-item model list request with the key. The key travels in a
/// header, never in the URL, and no error text is logged.
pub fn ask_provider(slot: &str, key: &str) -> KeyVerdict {
    let (url, header, value) = match slot {
        "gemini" => ("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1", "x-goog-api-key", key.to_string()),
        "openai" => ("https://api.openai.com/v1/models", "authorization", format!("Bearer {key}")),
        "groq" => ("https://api.groq.com/openai/v1/models", "authorization", format!("Bearer {key}")),
        "cerebras" => ("https://api.cerebras.ai/v1/models", "authorization", format!("Bearer {key}")),
        // its model list is public: this one looks at the key itself
        "openrouter" => ("https://openrouter.ai/api/v1/key", "authorization", format!("Bearer {key}")),
        _ => return KeyVerdict::Unchecked,
    };
    let answer = reqwest::blocking::Client::builder()
        .timeout(KEY_TIMEOUT)
        .build()
        .and_then(|http| http.get(url).header(header, value).send())
        .map(|r| (r.status().as_u16(), r.text().unwrap_or_default()));
    match answer {
        Ok((status, body)) => words::key_verdict(status, &body),
        Err(_) => KeyVerdict::Unchecked,
    }
}

/// The check a runtime starts with; tests never reach a provider.
pub fn default_check() -> KeyCheck {
    if cfg!(test) {
        |_, _| KeyVerdict::Unchecked
    } else {
        ask_provider
    }
}

fn slot_of(cfg: &KratosConfig, env: &str) -> Option<&'static str> {
    KEY_SLOTS.iter().map(|s| s.id).find(|id| key_env(cfg, id).as_deref() == Some(env))
}

/// Check `keys` (vault name, value) with their providers, then store them. A
/// refused key stores nothing at all, so what worked before keeps working.
/// Returns what to tell the owner, when there is something to tell.
pub fn store_keys(rt: &KratosRuntime, keys: &[(String, SecretValue)]) -> Result<Vec<(&'static str, KeyVerdict)>, String> {
    let cfg = rt.live_config();
    let mut verdicts = Vec::new();
    for (name, value) in keys {
        let Some(slot) = slot_of(&cfg, name) else { continue };
        let verdict = if words::key_provider(slot).is_some() { (rt.key_check())(slot, value.expose()) } else { KeyVerdict::Unchecked };
        if verdict == KeyVerdict::Refused {
            return Err(words::key_line(slot, verdict, ""));
        }
        verdicts.push((slot, verdict));
    }
    for (name, value) in keys {
        rt.engine
            .ctx
            .hooks
            .system_control("secret_store", &json!({ "name": name, "value": value.expose() }))
            .map_err(|e| format!("Windows could not store the key: {e}"))?;
    }
    if !verdicts.is_empty() {
        let mut open = unchecked(rt);
        open.retain(|slot| !verdicts.iter().any(|(s, _)| *s == slot.as_str()));
        open.extend(
            verdicts.iter().filter(|(s, v)| *v == KeyVerdict::Unchecked && words::key_provider(s).is_some()).map(|(s, _)| s.to_string()),
        );
        let _ = rt.memory.kv_set(UNCHECKED, &json!(open));
    }
    Ok(verdicts)
}

fn unchecked(rt: &KratosRuntime) -> Vec<String> {
    rt.memory.kv_get(UNCHECKED).ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// What to say after [`store_keys`], once the new key is in use.
pub fn stored_line(rt: &KratosRuntime, verdicts: &[(&'static str, KeyVerdict)]) -> Option<String> {
    // the key that needed attention speaks first
    let (slot, verdict) = verdicts.iter().find(|(_, v)| *v == KeyVerdict::Unchecked).or(verdicts.first())?;
    Some(words::key_line(slot, *verdict, &talk_hint(rt)))
}

/// A key typed or pasted into the command line: checked, stored and in use,
/// without ever reaching a caption, the memory or a model.
pub fn accept_key(rt: &KratosRuntime, raw: &str) {
    let slot = words::pasted_slot(raw.trim());
    let who = words::key_provider(slot).map_or("the provider", |(who, _)| who);
    let title = if slot == "gemini" { "Gemini key".to_string() } else { format!("{who} key") };
    let said = |line: String, ok: bool| {
        rt.bus.feed(FeedKind::Info, title.as_str(), line.clone(), Some(ok), None);
        if ok && slot == "gemini" {
            rt.bus.feed(FeedKind::Info, "What a key changes", words::WHAT_LEAVES, None, None);
        } else if ok {
            let leaves = format!("When the other models are used up, what you ask goes to {who}.");
            rt.bus.feed(FeedKind::Info, "What a key changes", leaves, None, None);
        }
        rt.announce(&line, rt.speak_replies());
    };
    rt.announce(&format!("One moment, I'm checking the key with {who}."), false);
    let name = key_env(&rt.live_config(), slot).unwrap_or_else(|| "GEMINI_API_KEY".into());
    let stored = validate_key(raw).and_then(|key| store_keys(rt, &[(name, SecretValue::new(key))]));
    match stored {
        Ok(verdicts) => {
            // a PC without a kratos.toml gets one with its first key
            let reloaded = rt.save_config_with(|text| Ok(text.map_or_else(words::fresh_config, str::to_string)));
            if let Err(e) = reloaded {
                tracing::warn!("key stored, reload failed: {e}");
                return said("The key is saved. Please restart me to use it.".into(), true);
            }
            // no setting changed, only the key: ask for the new voice and answers
            rt.rebuild_engine();
            said(stored_line(rt, &verdicts).unwrap_or_else(|| "Key saved.".into()), true);
        }
        Err(e) => said(e, false),
    }
    rt.publish_settings(false);
}

/// Keys that could not be checked when they were saved are checked now.
fn check_waiting_keys(rt: &KratosRuntime) {
    let waiting = unchecked(rt);
    if waiting.is_empty() {
        return;
    }
    let cfg = rt.live_config();
    let mut still = Vec::new();
    for slot in waiting {
        let key = key_env(&cfg, &slot).and_then(|name| vault_load(rt.engine.ctx.hooks.as_ref(), &name));
        let Some(key) = key.filter(|k| !k.is_empty()) else { continue };
        match (rt.key_check())(&slot, &key) {
            KeyVerdict::Works => {}
            KeyVerdict::Unchecked => still.push(slot),
            KeyVerdict::Refused => {
                let line = words::saved_key_refused(&slot);
                rt.bus.feed(FeedKind::Error, "Key refused", line.clone(), Some(false), None);
                rt.bus.toast(ToastLevel::Warning, line);
            }
        }
    }
    let _ = rt.memory.kv_set(UNCHECKED, &json!(still));
}

// ---------------------------------------------------------------------------
// Voice readiness
// ---------------------------------------------------------------------------

/// What the last look at Windows speech found (it is looked at whenever the
/// voice route is chosen, and again when a blocked microphone is asked for).
static BLOCK: Mutex<Option<VoiceBlock>> = Mutex::new(None);

/// Look at Windows speech and remember the answer.
pub fn look_at_speech() -> platform::SpeechAvailability {
    let status = platform::speech_recognition_status();
    if let Ok(mut block) = BLOCK.lock() {
        *block = status.ready.as_ref().err().copied();
    }
    status
}

/// What the microphone would do right now.
pub fn listening(rt: &KratosRuntime) -> Listening {
    let route = rt.voice_route();
    if rt.voice().is_none() || route.starts_with("unavailable") {
        return Listening::Off;
    }
    let block = BLOCK.lock().ok().and_then(|b| *b);
    if let Some(block) = block.filter(|_| route.starts_with("windows_speech")) {
        return Listening::Blocked(block);
    }
    let cfg = rt.live_config();
    match cfg.voice.voice_mode.trim().to_ascii_lowercase().as_str() {
        "wake_word" if crate::wakeword::exists() => Listening::WakeWord(cfg.general.wake_word.clone()),
        "continuous" | "auto" => Listening::Continuous,
        _ => Listening::HoldKey,
    }
}

/// The true "how to talk to me" line for this moment.
pub fn talk_hint(rt: &KratosRuntime) -> String {
    let cfg = rt.live_config();
    words::talk_hint(&listening(rt), &cfg.voice.ptt_hotkey, &cfg.general.hotkey)
}

/// Why the microphone cannot open now, with the way out, or `None`. Windows is
/// asked again first: the owner may just have changed the setting.
pub fn mic_refusal(rt: &KratosRuntime) -> Option<String> {
    if rt.gate.mode() == SafetyMode::Stopped {
        return Some(words::STOPPED.into());
    }
    if !matches!(listening(rt), Listening::Blocked(_)) {
        return None;
    }
    let block = look_at_speech().ready.err();
    if block.is_none() {
        rt.publish_settings(false);
    }
    block.map(VoiceBlock::line)
}

// ---------------------------------------------------------------------------
// Welcome
// ---------------------------------------------------------------------------

/// Something can answer questions: a key is in use, or a local model answers its port.
fn can_answer(rt: &KratosRuntime) -> bool {
    let labels = rt.brain.labels();
    let local = |l: &String| l.starts_with("ollama") || l.starts_with("lmstudio");
    if labels.iter().any(|l| !local(l) && !l.starts_with("offline")) {
        return true;
    }
    let cfg = rt.live_config();
    labels.iter().any(local) && kratos_voice::whisper_reachable(&cfg.brain.base_url, LOCAL_MODEL_PROBE)
}

/// The greeting when the HUD opens: a welcome the first time on a PC without a
/// key, the briefing otherwise.
pub fn greet(rt: &KratosRuntime, speak: bool) {
    let listening = listening(rt);
    let welcomed = rt.memory.kv_get(WELCOMED).ok().flatten().is_some();
    if welcomed || can_answer(rt) {
        rt.run_briefing(true, speak, "Boot briefing");
        if let Listening::Blocked(block) = listening {
            rt.bus.feed(FeedKind::Voice, "Voice needs a setting", block.line(), Some(false), None);
            rt.bus.toast(ToastLevel::Info, block.line());
        }
        return;
    }
    let cfg = rt.live_config();
    let greeting = words::day_greeting(chrono::Timelike::hour(&chrono::Local::now()));
    let name = if cfg.general.user_name.trim().is_empty() { cfg.address() } else { cfg.general.user_name.trim().to_string() };
    let w = words::welcome(greeting, &cfg.general.assistant_name.to_uppercase(), &name, &listening, &talk_hint(rt));
    rt.bus.feed(FeedKind::Info, "Welcome", w.detail, None, None);
    rt.announce(&w.caption, false);
    if speak {
        rt.speak(&w.spoken);
    }
    let _ = rt.memory.kv_set(WELCOMED, &json!(true));
}

/// The typed one-liners the welcome offers.
pub fn run_errand(rt: &KratosRuntime, errand: Errand, text: &str) {
    rt.bus.caption(Speaker::User, text, false);
    if rt.gate.mode() == SafetyMode::Stopped {
        rt.announce(words::STOPPED, false);
        return;
    }
    let open = |target: &str| rt.engine.ctx.hooks.open_target(target, &[]).is_ok();
    let line = match errand {
        Errand::FreeKey => {
            rt.bus.feed(FeedKind::Info, "What a key changes", words::WHAT_LEAVES, None, None);
            if open(words::KEY_PAGE) {
                "The page is open. Create a key there, copy it, and paste it here.".to_string()
            } else {
                format!("I couldn't open the browser. The page is {}.", words::KEY_PAGE)
            }
        }
        Errand::FixVoice => match look_at_speech().ready {
            Err(block) => match block.page() {
                Some(page) if open(page) => format!("{} The page is open; hold the talk key again when it's done.", block.problem()),
                _ => block.problem().to_string(),
            },
            Ok(_) => {
                rt.publish_settings(false);
                open("ms-settings:privacy-microphone");
                "Windows speech is ready. If I still can't hear you, let desktop apps use the microphone on this page.".to_string()
            }
        },
        Errand::Update => match latest_version() {
            Ok(tag) if words::is_newer(&tag, env!("CARGO_PKG_VERSION")) => {
                if open(LATEST_PAGE) {
                    format!("Version {} is out. The download page is open.", tag.trim_start_matches('v'))
                } else {
                    format!("Version {} is out: {LATEST_PAGE}", tag.trim_start_matches('v'))
                }
            }
            Ok(_) => format!("You have the newest version, {}.", env!("CARGO_PKG_VERSION")),
            Err(e) => {
                tracing::info!("update check: {e}");
                "I couldn't reach GitHub to look. Please try again later.".to_string()
            }
        },
    };
    rt.announce(&line, rt.speak_replies());
}

// ---------------------------------------------------------------------------
// After the start
// ---------------------------------------------------------------------------

fn latest_version() -> Result<String, String> {
    let body: Value = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("kratos")
        .build()
        .and_then(|http| http.get(LATEST_API).send())
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| e.to_string())?;
    body["tag_name"].as_str().map(str::to_string).ok_or_else(|| "the answer names no version".into())
}

/// Whether a day has passed since the last look (a clock set back counts as passed).
fn update_due(last: Option<i64>, now: i64) -> bool {
    last.is_none_or(|t| !(0..DAY_SECS).contains(&(now - t)))
}

/// Quiet work once the HUD is up: waiting keys, then one look for a newer version a day.
pub fn after_start(rt: &Arc<KratosRuntime>) {
    // tests never look anything up
    if rt.wait_stop(AFTER_START) || cfg!(test) {
        return;
    }
    check_waiting_keys(rt);
    let now = kratos_core::unix_secs();
    let last = rt.memory.kv_get(UPDATE_LOOKED).ok().flatten().and_then(|v| v.as_i64());
    if !rt.live_config().general.update_check || !update_due(last, now) {
        return;
    }
    match latest_version() {
        Ok(tag) => {
            let _ = rt.memory.kv_set(UPDATE_LOOKED, &json!(now));
            if words::is_newer(&tag, env!("CARGO_PKG_VERSION")) {
                let line = format!("Version {} is ready. Type “update kratos” and I'll open the page.", tag.trim_start_matches('v'));
                rt.bus.feed(FeedKind::Info, "New version", line.clone(), None, None);
                rt.bus.toast(ToastLevel::Info, line);
            }
        }
        Err(e) => tracing::info!("update check: {e}"),
    }
}

/// Bring the HUD forward with a refusal instead of failing in silence.
pub fn show_refusal(rt: &KratosRuntime, line: String) {
    rt.bus.emit(KratosEvent::Summon);
    rt.bus.toast(ToastLevel::Warning, line);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::HudCommand;
    use crate::platform::HotkeyEvent;
    use crate::runtime::testkit::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn fake_key() -> String {
        format!("AI{}{}", "za", "k".repeat(35))
    }

    fn gemini_set(rt: &KratosRuntime) -> bool {
        vault_load(rt.engine.ctx.hooks.as_ref(), "GEMINI_API_KEY").is_some_and(|v| !v.is_empty())
    }

    #[test]
    fn a_new_pc_and_an_old_one_get_the_right_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kratos.toml");
        std::fs::write(&path, "[orb]\ncolor = \"#00E5FF\"\n").unwrap();
        settle_config(&path).unwrap();
        let old = std::fs::read_to_string(&path).unwrap();
        let cfg = KratosConfig::from_toml(&old).unwrap();
        assert!(cfg.hud.lock_on_start && cfg.orb.system_cursor && cfg.orb.color == "#00E5FF", "{old}");
        settle_config(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old, "the second start changes nothing");
        std::fs::write(&path, "[orb").unwrap();
        assert!(settle_config(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[orb", "a broken file is never overwritten");
    }

    #[test]
    fn a_refused_key_changes_nothing_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        rt.set_key_check(|_, _| KeyVerdict::Refused);
        accept_key(&rt, &fake_key());
        let said = wait_for(
            &events,
            WAIT,
            |e| matches!(e, KratosEvent::Caption { who: Speaker::Kratos, text, .. } if text.contains("Google refused this key")),
        );
        assert!(said.is_some());
        assert!(!gemini_set(&rt), "a refused key never reaches the vault");
        let mut update = kratos_core::SettingsUpdate::from_snapshot(&rt.settings_snapshot());
        update.keys = vec![("GEMINI_API_KEY".into(), SecretValue::new(fake_key()))];
        let err = rt.apply_settings(update).unwrap_err();
        assert!(err.contains("refused"), "the settings tool hears the same: {err}");
        let err = rt.set_secret("GEMINI_API_KEY", Some(&SecretValue::new(fake_key()))).unwrap_err();
        assert!(err.contains("refused"), "and so does the key row in Settings: {err}");
        assert!(!gemini_set(&rt));
    }

    #[test]
    fn a_good_key_is_in_use_at_once_and_an_unchecked_one_is_checked_later() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        rt.set_key_check(|_, _| KeyVerdict::Works);
        accept_key(&rt, &fake_key());
        assert!(gemini_set(&rt));
        assert!(unchecked(&rt).is_empty());
        rt.set_key_check(|_, _| KeyVerdict::Unchecked);
        accept_key(&rt, &fake_key());
        assert_eq!(unchecked(&rt), ["gemini"]);
        rt.set_key_check(|_, _| KeyVerdict::Refused);
        check_waiting_keys(&rt);
        assert!(unchecked(&rt).is_empty());
        let seen: Vec<KratosEvent> = events.try_iter().collect();
        let captions = |needle: &str| seen.iter().any(|e| matches!(e, KratosEvent::Caption { text, .. } if text.contains(needle)));
        assert!(captions("The key works.") && captions("not checked yet"));
        assert!(seen.iter().any(|e| feed_titled(e, "Key refused")), "the later check speaks up");
        assert!(!format!("{seen:?}").contains(&fake_key()), "the key itself is never shown");
    }

    #[test]
    fn a_key_pasted_into_the_command_line_never_becomes_a_question() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        rt.set_key_check(|_, _| KeyVerdict::Works);
        let tx = start(&rt);
        tx.send(HudCommand::Directive(format!("my key is {}", fake_key()))).unwrap();
        assert!(wait_for(&events, WAIT, |e| {
            assert!(!format!("{e:?}").contains(&fake_key()), "the key leaked into {e:?}");
            matches!(e, KratosEvent::Caption { text, .. } if text.contains("The key works."))
        })
        .is_some());
        assert_eq!(rt.memory.stats().unwrap().turns, 0, "nothing was remembered");
        tx.send(HudCommand::Directive("free key".into())).unwrap();
        assert!(wait_for(&events, WAIT, |e| matches!(e, KratosEvent::Caption { text, .. } if text.contains("The page is open"))).is_some());
        rt.shutdown();
    }

    #[test]
    fn the_first_greeting_welcomes_once_without_looking_anything_up() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        greet(&rt, false);
        let seen: Vec<KratosEvent> = events.try_iter().collect();
        let text = seen
            .iter()
            .find_map(|e| match e {
                KratosEvent::Caption { who: Speaker::Kratos, text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("a greeting");
        assert!(text.contains("Without a key I can already") && text.contains("free key"), "{text}");
        assert!(!text.contains("Outside:") && !text.contains(", ."), "{text}");
        assert!(seen
            .iter()
            .any(|e| matches!(e, KratosEvent::Feed { entry } if entry.title == "Welcome" && entry.detail.contains("go to Google"))));
        greet(&rt, false);
        assert!(events.try_iter().any(|e| feed_titled(&e, "Boot briefing")), "the second start is an ordinary one");
    }

    #[test]
    fn the_talk_key_after_a_hard_stop_shows_the_way_out() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, events) = runtime(dir.path());
        rt.on_hotkey(HotkeyEvent::Kill, true);
        let _ = events.try_iter().count();
        rt.on_hotkey(HotkeyEvent::PushToTalk(true), true);
        let seen: Vec<KratosEvent> = events.try_iter().collect();
        assert!(seen.iter().any(|e| matches!(e, KratosEvent::Summon)), "the HUD comes forward");
        assert!(seen.iter().any(|e| matches!(e, KratosEvent::Toast { text, .. } if text == words::STOPPED)), "{seen:?}");
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped, "the talk key never lifts the stop");
        assert!(rt.resume_local());
        assert_eq!(mic_refusal(&rt), None);
    }

    #[test]
    fn one_look_for_updates_a_day() {
        assert!(update_due(None, 1_000_000));
        assert!(!update_due(Some(1_000_000), 1_000_000 + DAY_SECS - 1));
        assert!(update_due(Some(1_000_000), 1_000_000 + DAY_SECS));
        assert!(update_due(Some(2_000_000), 1_000_000), "a clock set back does not stop it for good");
    }
}
