//! Shared, platform-neutral types for Kratos.
//!
//! Everything in this crate is deterministic and safe to unit test on every OS.
//! Win32, DXGI, X11, audio devices and GPU code live in the platform crates.

pub mod agent_pointer;
pub mod announce;
pub mod appearance;
pub mod autopilot;
pub mod config;
pub mod configstore;
pub mod connectors;
pub mod events;
pub mod fence;
pub mod firsthour;
pub mod gate;
pub mod history;
pub mod ink;
pub mod keys;
pub mod latency;
pub mod memview;
pub mod moments;
pub mod persona;
pub mod phone;
pub mod phrases;
pub mod presence;
pub mod proactive;
pub mod reasoning;
pub mod safety;
pub mod sense;
pub mod settings;
pub mod task;
pub mod tool_lane;
pub mod types;
pub mod vigil;
pub mod voicelock;
pub mod wakeprefs;

pub use config::{KratosConfig, Secrets};
pub use events::{
    ActiveContext, EventBus, FeedEntry, FeedKind, KratosEvent, LiveLevels, LiveStats, Speaker, ToastLevel, WakeSource, SPECTRUM_BINS,
};
pub use safety::{stop_command, stop_partial, ConfirmTicket, PendingConfirmation, SafetyGate, SafetyMode, StopWord};
pub use settings::{SecretValue, SettingsSnapshot, SettingsUpdate};
pub use types::*;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum KratosError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("desktop backend error: {0}")]
    Backend(String),
    #[error("action denied: {0}")]
    Denied(String),
    #[error("not configured: {0}")]
    NotConfigured(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, KratosError>;

/// Milliseconds since the Unix epoch (0 if the clock is before 1970).
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Seconds since the Unix epoch (0 if the clock is before 1970).
pub fn unix_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
