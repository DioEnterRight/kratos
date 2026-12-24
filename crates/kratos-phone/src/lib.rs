//! KRATOS Link, the PC side: pairs phones on the local network and talks to
//! them over an authenticated, encrypted WebSocket. The contract with the
//! Android and iPhone apps is `mobile/protocol/PROTOCOL.md`.
//!
//! Nothing here touches the operating system: the desktop app supplies a
//! [`LinkHost`] (what a phone may ask for) and a [`DeviceStore`] (where the
//! device keys live). With no server started there is no thread and no socket;
//! an idle link sleeps in the socket until a frame or a deadline arrives.

#[cfg(feature = "client")]
pub mod client;
pub mod crypto;
mod gate;
pub mod message;
mod pairing;
mod server;
mod store;

pub use message::{EventKind, PcMessage, PhoneMessage, State};
pub use pairing::{allowed_host, pairing_link, Pairing, PAIRING_TTL};
pub use server::{AskReply, CallError, Did, Limits, LinkHost, LinkServer, PhoneInfo, Shot};
pub use store::{clean_name, Device, DeviceBook, DeviceStore, MemoryStore, MAX_DEVICES};

/// The port phones look for unless `[phone] port` says otherwise.
pub const DEFAULT_PORT: u16 = 47815;

/// What a phone can be asked to do (`do` ops of the protocol).
pub const PHONE_OPS: &[&str] = &[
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
