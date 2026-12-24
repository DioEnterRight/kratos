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
                     alarm {hour, minute, label?} | dial {number} | pair | unpair {name}";
/// What the phone apps take, in characters: they cut anything longer without
/// a word, so it is refused here.
const MAX_CLIP: usize = 20_000;
const MAX_SPOKEN: usize = 600;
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

    fn phone_port(&self) -> Result<Arc<dyn PhonePort>> {
        self.phone_port
            .read()
            .ok()
            .and_then(|p| p.clone())
            .ok_or_else(|| KratosError::NotConfigured("the phone link runs only inside the KRATOS app".into()))
    }
}

/// The paired phones named by id or name (case-insensitive). A phone that was
/// paired twice is in the list twice under one name.
fn named<'a>(phones: &'a [PhoneRow], wanted: &str) -> Result<Vec<&'a PhoneRow>> {
    if let Some(exact) = phones.iter().find(|p| p.id == wanted) {
        return Ok(vec![exact]);
    }
    let found: Vec<&PhoneRow> = phones.iter().filter(|p| p.name.eq_ignore_ascii_case(wanted)).collect();
    if found.is_empty() {
        return Err(denied(format!("no paired phone is called {wanted}")));
    }
    Ok(found)
}

/// The phone to talk to: of several with one name, the one that is connected.
fn reachable<'a>(phones: &'a [PhoneRow], wanted: &str) -> Result<&'a PhoneRow> {
    let found = named(phones, wanted)?;
    let mut online = found.iter().copied().filter(|p| p.online);
    match (online.next(), online.next()) {
        (Some(_), Some(_)) => Err(denied(format!("two connected phones are called {wanted}; rename one, or give its id"))),
        (Some(one), None) => Ok(one),
        _ => Ok(found[0]),
    }
}

/// The phone to forget: with several of one name the owner says which.
fn only_one<'a>(phones: &'a [PhoneRow], wanted: &str) -> Result<&'a PhoneRow> {
    match named(phones, wanted)?.as_slice() {
        [one] => Ok(*one),
        many => {
            let list: Vec<String> = many.iter().map(|p| format!("{} ({}, id {})", p.kind(), p.status().to_lowercase(), p.id)).collect();
            Err(denied(format!("{} paired phones are called {wanted}: {}. Say which id to remove", many.len(), list.join("; "))))
        }
    }
}

/// A whole number, also as text ("7"). "7 pm" and "7:30" are not one.
fn whole(a: &Args, key: &str) -> Option<u64> {
    match a.0.get(key)? {
        Value::String(s) => s.trim().parse().ok(),
        v => v.as_u64().or_else(|| v.as_f64().filter(|f| *f >= 0.0 && f.fract() == 0.0).map(|f| f as u64)),
    }
}

fn text_of(a: &Args, keys: &[&str], what: &str, max: usize) -> Result<String> {
    let text = keys.iter().find_map(|k| a.raw_str(k)).filter(|t| !t.trim().is_empty()).ok_or_else(|| denied(format!("say {what}")))?;
    if text.chars().count() > max {
        return Err(denied(format!("that is too long to send to a phone (at most {max} characters)")));
    }
    Ok(text)
}

/// A link a phone may open: web, call, mail or map, nothing else.
fn phone_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() || url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(denied("that is not a link a phone can open"));
    }
    // a colon behind the first slash belongs to the page: "en.wikipedia.org/wiki/Help:Contents"
    let head = url.find(['/', '?', '#']).map_or(url, |end| &url[..end]);
    match head.split_once(':') {
        Some((scheme, _)) if SCHEMES.iter().any(|s| scheme.eq_ignore_ascii_case(s)) => Ok(url.to_string()),
        // "example.com/page" or "example.com:8080"
        Some((host, port)) if host.contains('.') && port.starts_with(|c: char| c.is_ascii_digit()) => Ok(format!("https://{url}")),
        None if head.contains('.') => Ok(format!("https://{url}")),
        _ => Err(denied("phones only open web, call, mail and map links")),
    }
}

/// The arguments of one `do`, checked. The PC clipboard stands in for a
/// missing `clip_set` text.
fn do_args(e: &CapabilityEngine, op: &str, a: &Args) -> Result<Value> {
    Ok(match op {
        "notify" => json!({
            "title": a.str("title").unwrap_or_else(|| "KRATOS".into()),
            "text": text_of(a, &["text", "message", "body"], "what the notification should read", MAX_SPOKEN)?,
        }),
        "say" => json!({ "text": text_of(a, &["text", "message"], "what the phone should say", MAX_SPOKEN)? }),
        "ring" | "torch" => json!({ "on": a.bool("on").unwrap_or(true) }),
        "open_url" => json!({ "url": phone_url(&a.req_any(&["url", "link"])?)? }),
        "open_app" => json!({ "name": a.req_any(&["name", "app"])? }),
        "clip_set" => match a.raw_str("text") {
            Some(_) => json!({ "text": text_of(a, &["text"], "what to send", MAX_CLIP)? }),
            None => {
                let pc = e.ctx.hooks.system_control("clipboard", &json!({ "op": "get" }))?;
                let text = pc.get("text").and_then(Value::as_str).unwrap_or("");
                if text.trim().is_empty() {
                    return Err(denied("there is no text on the clipboard to send"));
                }
                if text.chars().count() > MAX_CLIP {
                    return Err(denied(format!("the clipboard is too large to send to a phone (at most {MAX_CLIP} characters)")));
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
        "alarm" => {
            let minute = if a.0.get("minute").is_none_or(Value::is_null) { Some(0) } else { whole(a, "minute") };
            match (whole(a, "hour"), minute) {
                (Some(hour @ 0..=23), Some(minute @ 0..=59)) => {
                    json!({ "hour": hour, "minute": minute, "label": a.str("label").unwrap_or_default() })
                }
                _ => return Err(denied("give the alarm an hour from 0 to 23 and a minute from 0 to 59, as plain numbers")),
            }
        }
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

/// What to say once the phone did it. Android may only have posted a
/// notification to tap, and an iPhone sets a notification instead of a Clock
/// alarm: for those the phone's own sentence is the answer.
fn done(op: &str, args: &Value, answer: &PhoneAnswer) -> String {
    let own = answer.text.trim();
    if matches!(op, "open_url" | "open_app" | "timer" | "alarm" | "dial") && !own.is_empty() {
        return format!("Your phone says: {}", crate::host::truncate(own, 300));
    }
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
        "alarm" => {
            let part = |k: &str| args.get(k).and_then(Value::as_u64).unwrap_or(0);
            format!("Alarm set for {:02}:{:02} on your phone.", part("hour"), part("minute"))
        }
        "dial" => "The number is ready in your phone's dialer.".into(),
        _ => answer.text.clone(),
    }
}

pub(super) fn phone_link(e: &CapabilityEngine, a: &Args, confirmed: bool) -> Result<CapabilityOutcome> {
    let op = a.op("devices");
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
                (Some(wanted), all) => only_one(all, wanted)?,
                (None, [only]) => only,
                (None, []) => return Err(denied("no phone is paired")),
                (None, _) => return Err(denied("say which phone to remove")),
            };
            // the card pins the phone that was reviewed, not a name that may move
            let pinned = json!({ "op": "unpair", "id": phone.id });
            let summary = format!("Remove the paired phone {} ({}, {})", phone.name, phone.kind(), phone.status().to_lowercase());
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
                op => op,
            };
            if !kratos_core::phone::OPS.contains(&other) {
                return Err(unknown_op("phone_link", other, USAGE));
            }
            let id = match a.any_str(&["phone", "device"]) {
                Some(wanted) => Some(reachable(&port.phones().map_err(denied)?, &wanted)?.id.clone()),
                None => None,
            };
            let args = do_args(e, other, a)?;
            let fence = kratos_core::fence::armed_epoch();
            let cancelled = || fence.as_ref().is_some_and(|(gate, epoch)| kratos_core::fence::cancelled_reason(gate, *epoch).is_some());
            let answer = port.send(id.as_deref(), other, args.clone(), &cancelled).map_err(denied)?;
            if !answer.ok {
                let why = if answer.text.trim().is_empty() { "it could not do that" } else { answer.text.trim() };
                return Err(denied(format!("the phone said: {}", crate::host::truncate(why, 300))));
            }
            outcome(done(other, &args, &answer), json!({ "data": answer.data, "text": answer.text }))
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
    fn a_link_with_a_colon_in_its_path_is_a_web_page() {
        assert_eq!(phone_url("en.wikipedia.org/wiki/Help:Contents").unwrap(), "https://en.wikipedia.org/wiki/Help:Contents");
        assert_eq!(phone_url("example.com:8080/a").unwrap(), "https://example.com:8080/a");
        assert_eq!(phone_url("https://example.com/a:b").unwrap(), "https://example.com/a:b");
        assert_eq!(phone_url("tel:123").unwrap(), "tel:123");
        for bad in ["intent://x/y:z", "javascript:alert(1)", "file:///c:/x", "nothing"] {
            assert!(phone_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_phone_paired_twice_is_found_by_its_live_entry_and_never_removed_by_guess() {
        let row = |id: &str, online| PhoneRow { id: id.into(), name: "Pixel 9".into(), platform: "android".into(), online };
        let phones = [row("old", false), row("new", true)];
        assert_eq!(reachable(&phones, "pixel 9").unwrap().id, "new");
        assert_eq!(reachable(&phones, "old").unwrap().id, "old", "an id is exact");
        assert_eq!(only_one(&phones, "new").unwrap().id, "new");
        let err = only_one(&phones, "Pixel 9").unwrap_err().to_string();
        assert!(err.contains("id old") && err.contains("id new"), "{err}");
        assert!(reachable(&[row("a", true), row("b", true)], "Pixel 9").is_err());
    }

    #[test]
    fn an_alarm_needs_plain_numbers_and_long_text_is_refused_not_cut() {
        let (_dir, e) = engine();
        let ask = |op: &str, v: Value| do_args(&e, op, &Args(&v));
        assert_eq!(ask("alarm", json!({ "hour": "19", "minute": 5 })).unwrap()["hour"], 19);
        assert_eq!(ask("alarm", json!({ "hour": 7 })).unwrap()["minute"], 0);
        for bad in [json!({ "hour": "7 pm" }), json!({ "hour": "7:30" }), json!({ "hour": 7, "minute": "half" }), json!({ "hour": 7.5 })] {
            assert!(ask("alarm", bad.clone()).is_err(), "{bad}");
        }
        assert!(ask("clip_set", json!({ "text": "x".repeat(20_000) })).is_ok());
        assert!(ask("clip_set", json!({ "text": "x".repeat(20_001) })).is_err());
        assert!(ask("say", json!({ "text": "x".repeat(601) })).is_err());
    }

    #[test]
    fn what_the_phone_really_did_is_what_is_said() {
        let args = json!({ "hour": 7, "minute": 0 });
        let waiting = PhoneAnswer { ok: true, text: "Alarm set: 07:00. (tap the notification)".into(), data: Value::Null };
        assert!(done("alarm", &args, &waiting).contains("tap the notification"));
        let silent = PhoneAnswer { text: String::new(), ..waiting };
        assert_eq!(done("alarm", &args, &silent), "Alarm set for 07:00 on your phone.");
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
