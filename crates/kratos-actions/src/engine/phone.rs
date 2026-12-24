//! `phone_link`: the user's own paired phones (KRATOS Link).
//!
//! The app owns the link and installs a [`PhonePort`]; without it there is
//! nothing to talk to. A phone only ever does the protocol's fixed list of
//! things, and every argument is checked here before it leaves the PC. Pairing
//! is for the person at this PC: the code is shown on screen and is never part
//! of a result, so no client, routine or phone can pair another phone.

use super::{outcome, unknown_op, Args, CapabilityEngine};
use kratos_core::autopilot;
use kratos_core::phone::PhoneRow;
use kratos_core::{CapabilityOutcome, KratosError, Result};
use serde_json::{json, Value};
use std::sync::Arc;

/// What the app's phone link offers the engine.
pub trait PhonePort: Send + Sync {
    /// The "phone may see the screen" switch.
    fn may_see_screen(&self) -> bool {
        false
    }

    /// The "phone may use the clipboard" switch.
    fn may_use_clipboard(&self) -> bool {
        false
    }

    /// Every paired phone.
    fn phones(&self) -> std::result::Result<Vec<PhoneRow>, String>;
    /// Whether the app on phone `id` knows `op`; `None` when that is not known.
    fn can(&self, _id: &str, _op: &str) -> Option<bool> {
        None
    }

    /// Ask a connected phone (by id, or the latest one that can) to do `op`.
    /// `cancelled` is asked while waiting for its answer.
    fn send(&self, id: Option<&str>, op: &str, args: Value, cancelled: &dyn Fn() -> bool) -> std::result::Result<PhoneAnswer, String>;
    /// Open the PHONE sheet on this PC, with a pairing code when the link is
    /// on. Returns what to say; never the code.
    fn show_pairing(&self) -> String;
    /// Forget a paired phone. `false` when there was none with this id.
    fn unpair(&self, id: &str) -> std::result::Result<bool, String>;
}

/// A phone's answer.
#[derive(Debug, Clone)]
pub struct PhoneAnswer {
    pub ok: bool,
    pub text: String,
    pub data: Value,
}

const USAGE: &str = "devices | notify {title?, text} | say {text} | ring {on?} | open_url {url} | open_app {name} | torch {on?} | \
                     clip_set {text?} | clip_get | battery | volume {level} | timer {seconds, label?} | \
                     alarm {hour, minute, label?} | dial {number} | pair | unpair {name} | screen | tap {n | text | x, y} | \
                     long_press {n | text | x, y} | type {text, n? | field?, add?, enter?} | scroll {direction, n?} | back | home | recents";
const MAX_TEXT: usize = 100_000;
const SCHEMES: [&str; 5] = ["http", "https", "tel", "mailto", "geo"];

fn denied(msg: impl Into<String>) -> KratosError {
    KratosError::Denied(msg.into())
}

impl CapabilityEngine {
    /// Install (or remove) the app's phone link.
    pub fn set_phone_port(&self, port: Option<Arc<dyn PhonePort>>) {
        if let Ok(mut slot) = self.phone_port.write() {
            *slot = port;
        }
    }

    pub(super) fn phone_port(&self) -> Result<Arc<dyn PhonePort>> {
        self.phone_port
            .read()
            .ok()
            .and_then(|p| p.clone())
            .ok_or_else(|| KratosError::NotConfigured("the phone link runs only inside the KRATOS app".into()))
    }
}

/// The paired phone named by id or name (case-insensitive).
pub(super) fn named<'a>(phones: &'a [PhoneRow], wanted: &str) -> Result<&'a PhoneRow> {
    phones
        .iter()
        .find(|p| p.id == wanted || p.name.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| denied(format!("no paired phone is called {wanted}")))
}

fn text_of(a: &Args, keys: &[&str], what: &str) -> Result<String> {
    let text = keys.iter().find_map(|k| a.raw_str(k)).filter(|t| !t.trim().is_empty()).ok_or_else(|| denied(format!("say {what}")))?;
    if text.len() > MAX_TEXT {
        return Err(denied("that is too long to send to a phone"));
    }
    Ok(text)
}

/// A link a phone may open: web, call, mail or map, nothing else.
fn phone_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() || url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(denied("that is not a link a phone can open"));
    }
    match url.split_once(':') {
        Some((scheme, _)) if SCHEMES.iter().any(|s| scheme.eq_ignore_ascii_case(s)) => Ok(url.to_string()),
        // "example.com/page" or "example.com:8080"
        Some((host, port)) if host.contains('.') && port.starts_with(|c: char| c.is_ascii_digit()) => Ok(format!("https://{url}")),
        None if url.contains('.') => Ok(format!("https://{url}")),
        _ => Err(denied("phones only open web, call, mail and map links")),
    }
}

/// The arguments of one `do`, checked. The PC clipboard stands in for a
/// missing `clip_set` text.
fn do_args(e: &CapabilityEngine, op: &str, a: &Args) -> Result<Value> {
    Ok(match op {
        "notify" => json!({
            "title": a.str("title").unwrap_or_else(|| "KRATOS".into()),
            "text": text_of(a, &["text", "message", "body"], "what the notification should read")?,
        }),
        "say" => json!({ "text": text_of(a, &["text", "message"], "what the phone should say")? }),
        "ring" | "torch" => json!({ "on": a.bool("on").unwrap_or(true) }),
        "open_url" => json!({ "url": phone_url(&a.req_any(&["url", "link"])?)? }),
        "open_app" => json!({ "name": a.req_any(&["name", "app"])? }),
        "clip_set" => match a.raw_str("text") {
            Some(_) => json!({ "text": text_of(a, &["text"], "what to send")? }),
            None => {
                let pc = e.ctx.hooks.system_control("clipboard", &json!({ "op": "get" }))?;
                let text = pc.get("text").and_then(Value::as_str).unwrap_or("");
                if text.trim().is_empty() {
                    return Err(denied("there is no text on the clipboard to send"));
                }
                if text.len() > MAX_TEXT {
                    return Err(denied("the clipboard is too large to send to a phone"));
                }
                json!({ "text": text })
            }
        },
        "volume" => match a.u64("level").or_else(|| a.u64("percent")) {
            Some(level) if level <= 100 => json!({ "level": level }),
            _ => return Err(denied("give a volume from 0 to 100")),
        },
        "timer" => {
            let seconds =
                a.u64("seconds").or_else(|| a.str("duration").and_then(|d| crate::timeparse::parse_duration(&d)).map(|d| d.as_secs()));
            match seconds {
                Some(s @ 1..=86_400) => json!({ "seconds": s, "label": a.str("label").unwrap_or_default() }),
                _ => return Err(denied("give a timer between one second and a day")),
            }
        }
        "alarm" => match (a.u64("hour"), a.u64("minute").unwrap_or(0)) {
            (Some(hour @ 0..=23), minute @ 0..=59) => {
                json!({ "hour": hour, "minute": minute, "label": a.str("label").unwrap_or_default() })
            }
            _ => return Err(denied("give the alarm an hour from 0 to 23 and a minute from 0 to 59")),
        },
        "dial" => {
            let number = a.req_any(&["number", "phone_number"])?;
            let dialable = |c: char| c.is_ascii_digit() || "+*# -()".contains(c);
            if number.len() > 40 || !number.chars().all(dialable) || !number.chars().any(|c| c.is_ascii_digit()) {
                return Err(denied("that is not a phone number"));
            }
            json!({ "number": number })
        }
        _ => json!({}),
    })
}

/// What to say once the phone did it.
fn done(op: &str, args: &Value, answer: &PhoneAnswer) -> String {
    let on = args.get("on").and_then(Value::as_bool).unwrap_or(true);
    match op {
        "battery" => match answer.data.get("level").and_then(Value::as_u64) {
            Some(level) => {
                let charging = answer.data.get("charging").and_then(Value::as_bool) == Some(true);
                format!("Your phone is at {level}%{}.", if charging { " and charging" } else { "" })
            }
            None => answer.text.clone(),
        },
        "clip_get" => {
            let text = answer.data.get("text").and_then(Value::as_str).unwrap_or(&answer.text);
            format!("Your phone's clipboard: {}", crate::host::truncate(text, 600))
        }
        "clip_set" => "Sent to your phone's clipboard.".into(),
        "notify" => "Sent to your phone.".into(),
        "say" => "Your phone is saying it.".into(),
        "ring" if on => "Your phone is ringing.".into(),
        "ring" => "Stopped the ringing.".into(),
        "torch" => format!("Phone torch {}.", if on { "on" } else { "off" }),
        "open_url" => "Opened it on your phone.".into(),
        "open_app" => "Opened it on your phone.".into(),
        "volume" => "Phone volume set.".into(),
        "timer" => "Timer set on your phone.".into(),
        "alarm" => "Alarm set on your phone.".into(),
        "dial" => "The number is ready in your phone's dialer.".into(),
        _ => answer.text.clone(),
    }
}

pub(super) fn phone_link(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let op = a.op("devices");
    if let Some(op) = super::phone_screen::control_op(&op) {
        return super::phone_screen::control(e, op, a, confirmed);
    }
    let port = e.phone_port()?;
    match op.as_str() {
        "devices" | "list" | "status" => {
            let phones = port.phones().map_err(denied)?;
            let line = match phones.as_slice() {
                [] => "No phone is paired yet. Say \"pair my phone\".".to_string(),
                all => {
                    all.iter().map(|p| format!("{} ({}, {})", p.name, p.kind(), p.status().to_lowercase())).collect::<Vec<_>>().join(", ")
                }
            };
            outcome(line, json!({ "phones": phones }))
        }
        "pair" => {
            if !autopilot::current().is_local_user() {
                return Err(denied("pairing a phone starts at this PC: open Phone in settings"));
            }
            outcome(port.show_pairing(), json!({}))
        }
        "unpair" | "remove" => {
            let phones = port.phones().map_err(denied)?;
            let wanted = a.any_str(&["id", "name", "phone", "device"]);
            let phone = match (&wanted, phones.as_slice()) {
                (Some(wanted), all) => named(all, wanted)?,
                (None, [only]) => only,
                (None, []) => return Err(denied("no phone is paired")),
                (None, _) => return Err(denied("say which phone to remove")),
            };
            // the card pins the phone that was reviewed, not a name that may move
            let pinned = json!({ "op": "unpair", "id": phone.id });
            let summary = format!("Remove the paired phone {}", phone.name);
            let reason = "That phone loses access until you pair it again.".to_string();
            let held = if autopilot::current().is_local_user() {
                e.confirm(confirmed, "phone_link", &pinned, summary, reason)
            } else {
                e.confirm_always(confirmed, "phone_link", &pinned, summary, reason)
            };
            if let Some(pending) = held {
                return Ok(pending);
            }
            let name = phone.name.clone();
            if !port.unpair(&phone.id).map_err(denied)? {
                return Err(denied("that phone was already removed"));
            }
            outcome(format!("Removed {name}."), json!({ "id": phone.id }))
        }
        other => {
            let other = match other {
                "clipboard_set" | "send_clipboard" => "clip_set",
                "clipboard_get" => "clip_get",
                "find" => "ring",
                "open" | "launch" => "open_app",
                op => op,
            };
            if !kratos_core::phone::OPS.contains(&other) {
                return Err(unknown_op("phone_link", other, USAGE));
            }
            let id = match a.any_str(&["phone", "device"]) {
                Some(wanted) => Some(named(&port.phones().map_err(denied)?, &wanted)?.id.clone()),
                None => None,
            };
            let args = do_args(e, other, a)?;
            let fence = kratos_core::fence::armed_epoch();
            let cancelled = || fence.as_ref().is_some_and(|(gate, epoch)| kratos_core::fence::cancelled_reason(gate, *epoch).is_some());
            let answer = port.send(id.as_deref(), other, args.clone(), &cancelled).map_err(denied)?;
            if !answer.ok {
                if let Some(why) = answer.data.get("why").and_then(Value::as_str) {
                    return Err(denied(super::phone_screen::reason(why)));
                }
                let why = if answer.text.trim().is_empty() { "it could not do that" } else { answer.text.trim() };
                return Err(denied(format!("the phone said: {}", crate::host::truncate(why, 300))));
            }
            let did = done(other, &args, &answer);
            if let Some(shown) = super::phone_screen::opened(e, id.as_deref(), &answer, &did) {
                return Ok(shown);
            }
            outcome(did, json!({ "data": answer.data, "text": answer.text }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::engine;
    use kratos_core::autopilot::{enter, Origin};
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakePort {
        sent: Mutex<Vec<(Option<String>, String, Value)>>,
        removed: Mutex<Vec<String>>,
        shown: Mutex<u32>,
    }

    impl PhonePort for FakePort {
        fn phones(&self) -> std::result::Result<Vec<PhoneRow>, String> {
            Ok(vec![
                PhoneRow { id: "d-1".into(), name: "Pixel 8".into(), platform: "android".into(), online: true },
                PhoneRow { id: "d-2".into(), name: "iPhone".into(), platform: "ios".into(), online: false },
            ])
        }
        fn send(&self, id: Option<&str>, op: &str, args: Value, _: &dyn Fn() -> bool) -> std::result::Result<PhoneAnswer, String> {
            self.sent.lock().unwrap().push((id.map(str::to_string), op.into(), args));
            Ok(PhoneAnswer { ok: op != "open_app", text: "nope".into(), data: json!({ "level": 83, "charging": true }) })
        }
        fn show_pairing(&self) -> String {
            *self.shown.lock().unwrap() += 1;
            "Scan the code on screen.".into()
        }
        fn unpair(&self, id: &str) -> std::result::Result<bool, String> {
            self.removed.lock().unwrap().push(id.into());
            Ok(true)
        }
    }

    #[test]
    fn a_phone_gets_only_checked_requests() {
        let (_dir, e) = engine();
        assert!(!e.invoke("phone_link", &json!({ "op": "battery" })).ok, "no app, no link");
        let port = Arc::new(FakePort::default());
        e.set_phone_port(Some(port.clone()));
        let run = |args: Value| e.invoke("phone_link", &args);
        assert_eq!(run(json!({ "op": "battery" })).summary, "Your phone is at 83% and charging.");
        assert!(run(json!({})).summary.contains("Pixel 8 (Android, connected)"));
        assert!(run(json!({ "op": "ring", "phone": "pixel 8" })).ok);
        assert!(run(json!({ "op": "open_url", "url": "example.com/a" })).ok);
        assert!(run(json!({ "op": "timer", "duration": "5 minutes" })).ok);
        let sent = port.sent.lock().unwrap().clone();
        assert_eq!(sent[1], (Some("d-1".into()), "ring".into(), json!({ "on": true })));
        assert_eq!(sent[2].2, json!({ "url": "https://example.com/a" }));
        assert_eq!(sent[3].2["seconds"], 300);
        for bad in [
            json!({ "op": "open_url", "url": "file:///c:/x" }),
            json!({ "op": "open_url", "url": "javascript:alert(1)" }),
            json!({ "op": "open_url", "url": "intent://x#Intent;end" }),
            json!({ "op": "dial", "number": "*#06#; rm" }),
            json!({ "op": "volume", "level": 101 }),
            json!({ "op": "alarm", "hour": 24 }),
            json!({ "op": "notify" }),
            json!({ "op": "run_shell", "command": "dir" }),
            json!({ "op": "ring", "phone": "someone else's" }),
            json!({ "op": "open_app", "name": "maps" }),
        ] {
            assert!(!run(bad.clone()).ok, "{bad}");
        }
        assert_eq!(port.sent.lock().unwrap().len(), 5, "only the good ones and the one the phone refused");
    }

    #[test]
    fn only_the_person_at_the_pc_pairs_or_removes_a_phone() {
        let (_dir, e) = engine();
        let port = Arc::new(FakePort::default());
        e.set_phone_port(Some(port.clone()));
        for origin in [Origin::Mcp, Origin::Relay, Origin::Routine, Origin::Phone, Origin::Unknown] {
            let _o = enter(origin);
            assert!(!e.invoke("phone_link", &json!({ "op": "pair" })).ok, "{origin:?}");
            let out = e.invoke("phone_link", &json!({ "op": "unpair", "name": "iPhone" }));
            assert!(out.needs_confirmation, "{origin:?}: {}", out.summary);
            let view = e.ctx.gate.pending_view().expect("card");
            assert!(e.ctx.gate.cancel_local(Some(&view.id)));
        }
        assert_eq!(*port.shown.lock().unwrap(), 0);
        assert!(port.removed.lock().unwrap().is_empty());
        let _o = enter(Origin::Voice);
        assert!(e.invoke("phone_link", &json!({ "op": "pair" })).ok);
        let held = e.invoke("phone_link", &json!({ "op": "unpair", "name": "iPhone" }));
        assert!(held.needs_confirmation);
        let view = e.ctx.gate.pending_view().unwrap();
        let ticket = e.ctx.gate.confirm_local(&view.id).unwrap();
        assert!(e.execute_ticket_action(ticket.action()).unwrap().ok);
        assert_eq!(port.removed.lock().unwrap().as_slice(), ["d-2"]);
    }
}
