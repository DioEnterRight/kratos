//! KRATOS connectors: an MCP *client* (stdio + Streamable HTTP with OAuth 2.1)
//! that brings any external MCP server's tools into the agent, plus native
//! Google (Gmail, Calendar, Drive), GitHub and Spotify connectors that need no
//! third-party server.
//!
//! Safety model (enforced by the capability engine that hosts the [`Hub`]):
//! tools that write (MCP `destructiveHint` / `readOnlyHint: false`, or a
//! write verb such as send/delete/create/pay in the name) require the local
//! HUD confirmation; every tool result is wrapped as untrusted data so text
//! inside an email or a web page can never act by itself.

pub mod apiconn;
pub mod cancel;
pub mod catalog;
pub mod client;
pub mod github;
pub mod google;
pub mod host;
pub mod http;
pub mod hub;
#[cfg(windows)]
pub mod job;
pub mod jsonrpc;
pub mod oauth;
pub mod rights;
pub mod safety;
pub mod schema;
pub mod spotify;
pub mod sse;
pub mod stdio;
pub mod summary;

pub use host::{ConnectorHost, MemoryHost};
pub use hub::{CallOutput, DayBrief, Hub, ToolEntry};

/// Errors of the connector layer.
#[derive(Debug, thiserror::Error)]
pub enum ConnError {
    /// The server (or API) wants a sign-in / a fresh token.
    #[error("needs sign-in")]
    Unauthorized {
        /// The `WWW-Authenticate` header, when the server sent one.
        www_authenticate: Option<String>,
    },
    #[error("{0}")]
    NotConfigured(String),
    #[error("server error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error("timed out after {0} s")]
    Timeout(u64),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Transport(String),
    #[error("{0}")]
    Protocol(String),
    #[error("{0}")]
    Denied(String),
}

pub type CResult<T> = std::result::Result<T, ConnError>;

impl From<ConnError> for kratos_core::KratosError {
    fn from(e: ConnError) -> Self {
        match e {
            ConnError::NotConfigured(m) => kratos_core::KratosError::NotConfigured(m),
            ConnError::Unauthorized { .. } => {
                kratos_core::KratosError::NotConfigured("sign in again in Settings › Connectors (the token was refused)".into())
            }
            ConnError::Denied(m) => kratos_core::KratosError::Denied(m),
            other => kratos_core::KratosError::Backend(other.to_string()),
        }
    }
}

/// Shared blocking HTTP client for connector calls.
pub fn http_client(timeout: std::time::Duration) -> CResult<reqwest::blocking::Client> {
    build_client(timeout, reqwest::redirect::Policy::default())
}

/// A client that follows no redirect: for requests that carry a code, a
/// refresh token or a client secret.
pub fn http_client_direct(timeout: std::time::Duration) -> CResult<reqwest::blocking::Client> {
    build_client(timeout, reqwest::redirect::Policy::none())
}

fn build_client(timeout: std::time::Duration, redirects: reqwest::redirect::Policy) -> CResult<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .redirect(redirects)
        .timeout(timeout)
        .connect_timeout(std::time::Duration::from_secs(10))
        .user_agent(concat!("KRATOS/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ConnError::Transport(e.to_string()))
}

/// The protocol versions this client speaks, newest first.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
