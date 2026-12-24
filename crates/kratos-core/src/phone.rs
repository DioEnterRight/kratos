//! The phone link as people see it: what the PHONE sheet can ask for, what it
//! shows and the words it uses. The app fills it in and the HUD only draws it,
//! so a different settings layout can reuse all of this.

use crate::settings::SecretValue;
use serde::{Deserialize, Serialize};

/// What a phone can be asked to do (the protocol's `do` ops).
pub const OPS: &[&str] = &[
    "notify",
    "say",
    "ring",
    "open_url",
    "open_app",
    "torch",
    "clip_set",
    "clip_get",
    "battery",
    "volume",
    "timer",
    "alarm",
    "dial",
    "screen",
    "tap",
    "long_press",
    "type",
    "scroll",
    "back",
    "home",
    "recents",
];

/// The ones that look at the phone's screen or use it (KRATOS control in the phone app).
pub const CONTROL_OPS: &[&str] = &["screen", "tap", "long_press", "type", "scroll", "back", "home", "recents"];

/// The ability a PC lists for the phone app when it knows [`CONTROL_OPS`].
pub const CONTROL: &str = "control";

/// A paired phone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneRow {
    pub id: String,
    pub name: String,
    /// `android` or `ios`.
    pub platform: String,
    pub online: bool,
}

impl PhoneRow {
    pub fn kind(&self) -> &'static str {
        if self.platform == "ios" {
            "iPhone"
        } else {
            "Android"
        }
    }

    pub fn status(&self) -> &'static str {
        if self.online {
            "Connected"
        } else {
            "Not connected"
        }
    }
}

/// A pairing code on screen. The link carries the one-time secret: it is
/// never serialized, logged or put in the activity feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub link: SecretValue,
    pub expires_unix_ms: u64,
}

impl PairingCode {
    /// Whole seconds left, rounded up; 0 once it has expired.
    pub fn seconds_left(&self, now_unix_ms: u64) -> u64 {
        self.expires_unix_ms.saturating_sub(now_unix_ms).div_ceil(1000)
    }
}

/// Everything the PHONE sheet shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneView {
    /// `[phone] enabled`.
    pub enabled: bool,
    /// The port is open and phones can connect.
    pub listening: bool,
    pub port: u16,
    /// `[phone] allow_screen`.
    pub allow_screen: bool,
    /// `[phone] allow_clipboard`.
    pub allow_clipboard: bool,
    pub phones: Vec<PhoneRow>,
    #[serde(skip)]
    pub pairing: Option<PairingCode>,
    /// What went wrong, as a sentence for the user.
    pub error: Option<String>,
}

impl PhoneView {
    /// The code that can still be scanned.
    pub fn code(&self, now_unix_ms: u64) -> Option<&PairingCode> {
        self.pairing.as_ref().filter(|c| c.seconds_left(now_unix_ms) > 0)
    }

    /// The one state line, in plain words.
    pub fn headline(&self, now_unix_ms: u64) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        if !self.enabled {
            return "Phone link is off".into();
        }
        if self.pairing.is_some() {
            return match self.code(now_unix_ms) {
                Some(_) => "Waiting for your phone".into(),
                None => "Code expired, make a new one".into(),
            };
        }
        let online: Vec<&PhoneRow> = self.phones.iter().filter(|p| p.online).collect();
        match (online.as_slice(), self.phones.as_slice()) {
            ([one], _) => format!("Linked: {}, on your network", one.name),
            ([first, rest @ ..], _) => format!("Linked: {} and {} more, on your network", first.name, rest.len()),
            ([], []) => "No phone paired yet".into(),
            ([], [one]) => format!("{} is not connected", one.name),
            ([], all) => format!("{} phones paired, none connected", all.len()),
        }
    }

    /// What to do next.
    pub fn hint(&self, now_unix_ms: u64) -> String {
        if !self.enabled {
            "Turn it on to use your Android phone or iPhone with this PC. Both need the same network.".into()
        } else if let Some(left) = self.code(now_unix_ms).map(|c| c.seconds_left(now_unix_ms)) {
            format!("Open KRATOS on your phone and scan the code. It works once and expires in {}:{:02}.", left / 60, left % 60)
        } else if self.phones.is_empty() {
            "Pair a phone to ask KRATOS from anywhere at home.".into()
        } else {
            "Your phone can ask KRATOS to do things. Approvals still happen on this PC.".into()
        }
    }
}

/// What the PHONE sheet asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneCommand {
    /// Send a fresh [`PhoneView`] and show the sheet.
    Open,
    Enable(bool),
    AllowScreen(bool),
    AllowClipboard(bool),
    /// Make a new pairing code.
    Pair,
    /// The sheet closed: the code dies.
    EndPairing,
    CopyLink,
    Remove(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(name: &str, online: bool) -> PhoneRow {
        PhoneRow { id: name.into(), name: name.into(), platform: "android".into(), online }
    }

    #[test]
    fn the_state_line_is_plain_words() {
        let mut view = PhoneView::default();
        assert_eq!(view.headline(0), "Phone link is off");
        view.enabled = true;
        assert_eq!(view.headline(0), "No phone paired yet");
        view.pairing = Some(PairingCode { link: SecretValue::new("x"), expires_unix_ms: 300_000 });
        assert_eq!(view.headline(1_000), "Waiting for your phone");
        assert!(view.hint(1_000).ends_with("4:59."), "{}", view.hint(1_000));
        assert_eq!(view.headline(300_000), "Code expired, make a new one");
        assert!(view.code(300_000).is_none());
        view.pairing = None;
        view.phones = vec![phone("Pixel 8", false)];
        assert_eq!(view.headline(0), "Pixel 8 is not connected");
        view.phones.push(phone("iPhone", false));
        assert_eq!(view.headline(0), "2 phones paired, none connected");
        view.phones[0].online = true;
        assert_eq!(view.headline(0), "Linked: Pixel 8, on your network");
        view.phones[1].online = true;
        assert_eq!(view.headline(0), "Linked: Pixel 8 and 1 more, on your network");
        view.error = Some("Port 47815 is in use. Close the other program or change the port.".into());
        assert!(view.headline(0).starts_with("Port 47815"));
    }

    #[test]
    fn a_pairing_code_never_prints_or_serializes() {
        let view = PhoneView {
            pairing: Some(PairingCode { link: SecretValue::new("kratos://pair?secret"), expires_unix_ms: 1 }),
            ..PhoneView::default()
        };
        assert!(!format!("{view:?}").contains("secret"));
        assert!(!serde_json::to_string(&view).unwrap().contains("secret"));
    }
}
