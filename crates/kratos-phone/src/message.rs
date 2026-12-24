//! The JSON messages of KRATOS Link (`mobile/protocol/PROTOCOL.md`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Handshake text frames from the phone.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PhoneHandshake {
    Hello { v: u32, mode: String, id: String, epk: String, n: String },
    Auth { mac: String },
}

/// Handshake text frames from the PC.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PcHandshake {
    Hello { v: u32, epk: String, n: String, mac: String },
    Error { code: String },
}

/// Sealed messages from the phone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PhoneMessage {
    Pair {
        name: String,
        #[serde(default)]
        platform: String,
        #[serde(default)]
        app: String,
    },
    Hi {
        name: String,
        #[serde(default)]
        platform: String,
        #[serde(default)]
        app: String,
        #[serde(default)]
        can: Vec<String>,
    },
    Ask {
        id: u64,
        text: String,
    },
    Cancel,
    HardStop,
    Screen {
        id: u64,
    },
    ClipSet {
        id: u64,
        text: String,
    },
    ClipGet {
        id: u64,
    },
    Ping,
    /// The answer to the PC's own [`PcMessage::Ping`].
    Pong,
    Did {
        id: u64,
        ok: bool,
        #[serde(default)]
        text: String,
        #[serde(default)]
        data: Value,
    },
    /// A message type this version does not know: ignored.
    #[serde(other)]
    Unknown,
}

/// What a phone shows about the PC.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    /// idle, listening, thinking, executing, speaking or halted.
    pub mode: String,
    pub brain: String,
    pub cpu: u8,
    pub ram: u8,
    pub battery: Option<u8>,
    pub halted: bool,
    /// The action waiting for a confirmation at the PC.
    pub pending: Option<String>,
    /// The phone may ask for the screen.
    pub screen: bool,
    /// Optional abilities of this PC, by name.
    #[serde(default)]
    pub can: Vec<String>,
}

impl State {
    /// Worth waking the phone's radio for: small load changes are not.
    pub fn differs(&self, sent: &State) -> bool {
        let load = |a: u8, b: u8| a.abs_diff(b) >= 5;
        load(self.cpu, sent.cpu) || load(self.ram, sent.ram) || *self != State { cpu: self.cpu, ram: self.ram, ..sent.clone() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Alert,
    Confirm,
    Info,
}

/// Sealed messages from the PC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PcMessage {
    Paired {
        id: String,
        key: Key,
        name: String,
    },
    State(State),
    Reply {
        id: u64,
        text: String,
        ok: bool,
    },
    Screen {
        id: u64,
        w: u32,
        h: u32,
        jpeg: String,
    },
    Ok {
        id: u64,
    },
    Clip {
        id: u64,
        text: String,
    },
    Pong,
    /// Is the phone still there? Its arrival also wakes a phone that sleeps.
    Ping,
    Event {
        kind: EventKind,
        title: String,
        text: String,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        code: String,
        text: String,
    },
    Unpaired,
    Do {
        id: u64,
        op: String,
        args: Value,
    },
    /// Nobody waits for `Do` number `id` any more: end it, or never start it.
    Drop {
        id: u64,
    },
    #[serde(other)]
    Unknown,
}

/// The new device key on its way to the phone. Never printed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Key(pub String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

impl PcMessage {
    pub fn error(id: Option<u64>, code: &str, text: impl Into<String>) -> Self {
        Self::Error { id, code: code.into(), text: text.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_match_the_protocol_text() {
        let phone = |v: Value| serde_json::from_value::<PhoneMessage>(v).unwrap();
        assert_eq!(phone(json!({"t":"hard_stop"})), PhoneMessage::HardStop);
        assert_eq!(phone(json!({"t":"clip_set","id":3,"text":"x","later":1})), PhoneMessage::ClipSet { id: 3, text: "x".into() });
        assert_eq!(phone(json!({"t":"from_the_future","id":"?"})), PhoneMessage::Unknown);
        assert!(serde_json::from_value::<PhoneMessage>(json!({"t":"ask","id":1})).is_err(), "a known message without its fields");
        let state = serde_json::to_value(PcMessage::State(State { mode: "idle".into(), ..State::default() })).unwrap();
        assert_eq!((&state["t"], &state["battery"], &state["pending"]), (&json!("state"), &Value::Null, &Value::Null));
        assert!(state.as_object().unwrap().contains_key("battery"), "null, not missing");
        assert_eq!(
            serde_json::to_value(PcMessage::error(Some(2), "screen_off", "off")).unwrap(),
            json!({"t":"error","id":2,"code":"screen_off","text":"off"})
        );
        assert_eq!(serde_json::to_value(PcMessage::error(None, "x", "y")).unwrap(), json!({"t":"error","code":"x","text":"y"}));
        assert_eq!(
            serde_json::to_value(PcMessage::Do { id: 7, op: "torch".into(), args: json!({"on":true}) }).unwrap(),
            json!({"t":"do","id":7,"op":"torch","args":{"on":true}})
        );
    }

    #[test]
    fn small_load_changes_are_not_worth_a_push() {
        let sent = State { cpu: 10, ram: 40, mode: "idle".into(), ..State::default() };
        assert!(!State { cpu: 13, ram: 42, ..sent.clone() }.differs(&sent));
        assert!(State { cpu: 15, ..sent.clone() }.differs(&sent));
        assert!(State { pending: Some("Run: dir".into()), ..sent.clone() }.differs(&sent));
    }
}
