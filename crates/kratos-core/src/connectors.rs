//! `[[connectors]]` configuration, the CONNECTORS sheet snapshot and the
//! requests the HUD sends for it. The connector runtime itself lives in the
//! `kratos-connectors` crate; this module only holds the plain data both the
//! HUD and the runtime need.

use crate::settings::SecretValue;
use serde::{Deserialize, Serialize};

/// Vault names of the built-in connectors' credentials (values live only in
/// the DPAPI vault, never in `kratos.toml`).
pub const GOOGLE_CLIENT_ID: &str = "KRATOS_GOOGLE_CLIENT_ID";
pub const GOOGLE_CLIENT_SECRET: &str = "KRATOS_GOOGLE_CLIENT_SECRET";
pub const GITHUB_TOKEN: &str = "GITHUB_TOKEN";
pub const SPOTIFY_CLIENT_ID: &str = "SPOTIFY_CLIENT_ID";

/// Vault name holding the OAuth token set of connector `name`.
pub fn token_secret_name(name: &str) -> String {
    format!("Kratos:connector:{name}")
}

/// One external MCP server (`[[connectors]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectorConfig {
    /// Short id: lowercase letters, digits, `-` and `_` (tools appear as `<name>__<tool>`).
    pub name: String,
    /// `stdio` (spawn a local command) or `http` (Streamable HTTP endpoint).
    pub kind: String,
    /// stdio: the executable or command (`npx`, `C:\tools\server.exe`).
    pub command: String,
    pub args: Vec<String>,
    /// stdio: vault / environment names passed to the child as environment variables.
    pub env_secret_names: Vec<String>,
    /// http: the MCP endpoint URL.
    pub url: String,
    /// http: vault name of a static bearer token (empty = OAuth sign-in when the server asks).
    pub token_secret: String,
    pub enabled: bool,
    /// Per-call timeout.
    pub timeout_secs: u64,
}

impl Default for ConnectorConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: "stdio".into(),
            command: String::new(),
            args: Vec::new(),
            env_secret_names: Vec::new(),
            url: String::new(),
            token_secret: String::new(),
            enabled: true,
            timeout_secs: 60,
        }
    }
}

/// True for a usable connector name.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 24
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !name.contains("__")
        && name.as_bytes()[0].is_ascii_lowercase()
}

/// True for an MCP HTTP endpoint KRATOS will talk to: HTTPS anywhere, plain
/// HTTP only on the loopback interface.
pub fn valid_http_url(url: &str) -> bool {
    let u = url.trim();
    if let Some(rest) = u.strip_prefix("https://") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    if let Some(rest) = u.strip_prefix("http://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
        return matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    }
    false
}

impl ConnectorConfig {
    pub fn is_http(&self) -> bool {
        self.kind.eq_ignore_ascii_case("http")
    }

    pub fn validate(&self) -> crate::Result<()> {
        let bad = |m: String| Err(crate::KratosError::Config(m));
        if !valid_name(&self.name) {
            return bad(format!("connector name `{}` must be 1-24 chars of a-z, 0-9, - or _ (starting with a letter)", self.name));
        }
        match self.kind.to_ascii_lowercase().as_str() {
            "stdio" if self.command.trim().is_empty() => bad(format!("connector `{}`: stdio needs `command`", self.name)),
            "stdio" => Ok(()),
            "http" if !valid_http_url(&self.url) => {
                bad(format!("connector `{}`: url must be https:// (http:// only for 127.0.0.1/localhost)", self.name))
            }
            "http" => Ok(()),
            other => bad(format!("connector `{}`: kind must be stdio or http, not `{other}`", self.name)),
        }?;
        if self.timeout_secs == 0 || self.timeout_secs > 600 {
            return bad(format!("connector `{}`: timeout_secs must be 1..=600", self.name));
        }
        Ok(())
    }
}

/// Validate a whole `[[connectors]]` list (names unique).
pub fn validate_all(list: &[ConnectorConfig]) -> crate::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for c in list {
        c.validate()?;
        if !seen.insert(c.name.as_str()) {
            return Err(crate::KratosError::Config(format!("connector `{}` is listed twice", c.name)));
        }
        if matches!(c.name.as_str(), "google" | "github" | "spotify") {
            return Err(crate::KratosError::Config(format!("connector name `{}` is reserved for the built-in connector", c.name)));
        }
    }
    Ok(())
}

/// Parse "Add custom MCP server" input: an `https://` URL becomes an http
/// connector, anything else a stdio command line (`npx -y pkg arg`).
pub fn custom_from_input(name: &str, target: &str) -> crate::Result<ConnectorConfig> {
    let target = target.trim();
    let mut cfg = ConnectorConfig { name: name.trim().to_ascii_lowercase(), ..Default::default() };
    if target.starts_with("http://") || target.starts_with("https://") {
        cfg.kind = "http".into();
        cfg.url = target.to_string();
    } else {
        let parts = split_command_line(target);
        let Some((cmd, rest)) = parts.split_first() else {
            return Err(crate::KratosError::Config("enter a command or an https:// URL".into()));
        };
        cfg.command = cmd.clone();
        cfg.args = rest.to_vec();
    }
    cfg.validate()?;
    Ok(cfg)
}

/// Split a command line on whitespace, honouring double quotes.
pub fn split_command_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

fn connector_table(c: &ConnectorConfig) -> toml_edit::Table {
    let mut t = toml_edit::Table::new();
    t["name"] = toml_edit::value(c.name.clone());
    t["kind"] = toml_edit::value(c.kind.to_ascii_lowercase());
    if c.is_http() {
        t["url"] = toml_edit::value(c.url.clone());
        if !c.token_secret.is_empty() {
            t["token_secret"] = toml_edit::value(c.token_secret.clone());
        }
    } else {
        t["command"] = toml_edit::value(c.command.clone());
        let mut args = toml_edit::Array::new();
        for a in &c.args {
            args.push(a.as_str());
        }
        t["args"] = toml_edit::value(args);
        if !c.env_secret_names.is_empty() {
            let mut env = toml_edit::Array::new();
            for a in &c.env_secret_names {
                env.push(a.as_str());
            }
            t["env_secret_names"] = toml_edit::value(env);
        }
    }
    t["enabled"] = toml_edit::value(c.enabled);
    t
}

fn parse_doc(text: &str) -> crate::Result<toml_edit::DocumentMut> {
    text.parse::<toml_edit::DocumentMut>().map_err(|e| crate::KratosError::Config(e.to_string()))
}

/// Add (or replace, by name) one `[[connectors]]` entry, keeping comments.
pub fn upsert_in_toml(text: &str, c: &ConnectorConfig) -> crate::Result<String> {
    c.validate()?;
    let mut doc = parse_doc(text)?;
    let item = doc.entry("connectors").or_insert(toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()));
    let Some(arr) = item.as_array_of_tables_mut() else {
        return Err(crate::KratosError::Config("`connectors` must be an array of tables ([[connectors]])".into()));
    };
    let existing = arr.iter().position(|t| t.get("name").and_then(|v| v.as_str()) == Some(c.name.as_str()));
    match existing {
        Some(i) => {
            if let Some(t) = arr.get_mut(i) {
                *t = connector_table(c);
            }
        }
        None => arr.push(connector_table(c)),
    }
    Ok(doc.to_string())
}

/// Turn a connector on or off. Returns `None` when it is not configured.
pub fn set_enabled_in_toml(text: &str, name: &str, enabled: bool) -> crate::Result<Option<String>> {
    let mut doc = parse_doc(text)?;
    let Some(arr) = doc.get_mut("connectors").and_then(|i| i.as_array_of_tables_mut()) else { return Ok(None) };
    let mut found = false;
    for t in arr.iter_mut() {
        if t.get("name").and_then(|v| v.as_str()) == Some(name) {
            t["enabled"] = toml_edit::value(enabled);
            found = true;
        }
    }
    Ok(found.then(|| doc.to_string()))
}

/// Remove a connector by name. Returns `None` when it is not configured.
pub fn remove_from_toml(text: &str, name: &str) -> crate::Result<Option<String>> {
    let mut doc = parse_doc(text)?;
    let Some(arr) = doc.get_mut("connectors").and_then(|i| i.as_array_of_tables_mut()) else { return Ok(None) };
    let before = arr.len();
    arr.retain(|t| t.get("name").and_then(|v| v.as_str()) != Some(name));
    let removed = arr.len() != before;
    if arr.is_empty() {
        doc.remove("connectors");
    }
    Ok(removed.then(|| doc.to_string()))
}

/// Connection state shown as a status chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConnState {
    Connected,
    Connecting,
    NeedsSignIn,
    NeedsSetup,
    Error,
    Disabled,
    /// A catalog entry that is not configured yet.
    #[default]
    Available,
}

impl ConnState {
    pub fn chip(self) -> &'static str {
        match self {
            Self::Connected => "connected ✓",
            Self::Connecting => "connecting…",
            Self::NeedsSignIn => "needs sign-in",
            Self::NeedsSetup => "needs setup",
            Self::Error => "error",
            Self::Disabled => "off",
            Self::Available => "available",
        }
    }
}

/// One row of the CONNECTORS sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConnectorStatus {
    /// Connector or catalog id.
    pub id: String,
    pub name: String,
    /// `builtin`, `stdio`, `http` or `catalog`.
    pub kind: String,
    pub state: ConnState,
    /// Short detail ("12 tools", "token expired", the error).
    pub detail: String,
    /// What it needs, after the word "Needs" ("a GitHub token", "Node.js installed").
    pub needs: String,
    pub tools: usize,
}

/// What the CONNECTORS sheet shows (never any secret value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConnectorsSnapshot {
    pub items: Vec<ConnectorStatus>,
    /// Google OAuth client ID / secret stored in the vault.
    pub google_client_set: bool,
    /// The last operation's result (`text`, `ok`).
    pub message: Option<(String, bool)>,
}

/// Requests from the CONNECTORS sheet to the runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectorRequest {
    /// Re-read states (and publish the snapshot).
    Refresh,
    /// Connect / reconnect a configured server, or enable a catalog entry.
    Connect(String),
    /// Browser sign-in (OAuth) for a connector.
    SignIn(String),
    /// Disconnect: sign out (built-ins, OAuth servers) and turn the server off.
    Disconnect(String),
    /// Remove a configured custom server.
    Remove(String),
    /// Add a custom MCP server: name + command line or URL.
    AddCustom { name: String, target: String },
    /// Store credentials (vault name, value) in the DPAPI vault.
    SaveCredentials(Vec<(String, SecretValue)>),
    /// Turn an auto-built (custom API) connector on or off. Sent only by the
    /// local HUD sheet, so the click is the user's own confirmation.
    SetCustomEnabled { name: String, enabled: bool },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_urls_validate() {
        assert!(valid_name("notion") && valid_name("my-fs_2"));
        assert!(!valid_name("") && !valid_name("Notion") && !valid_name("a__b") && !valid_name("9lives"));
        assert!(valid_http_url("https://mcp.notion.com/mcp"));
        assert!(valid_http_url("http://127.0.0.1:8931/mcp") && valid_http_url("http://localhost/mcp"));
        assert!(!valid_http_url("http://evil.example/mcp") && !valid_http_url("ftp://x") && !valid_http_url("https://"));
    }

    #[test]
    fn custom_input_becomes_stdio_or_http() {
        let c = custom_from_input("fs", r#"npx -y @modelcontextprotocol/server-filesystem "C:\Users\Me\My Docs""#).unwrap();
        assert_eq!(c.kind, "stdio");
        assert_eq!(c.command, "npx");
        assert_eq!(c.args, vec!["-y", "@modelcontextprotocol/server-filesystem", r"C:\Users\Me\My Docs"]);
        let h = custom_from_input("notion", "https://mcp.notion.com/mcp").unwrap();
        assert!(h.is_http());
        assert!(custom_from_input("Bad Name", "npx x").is_err());
        assert!(custom_from_input("x", "  ").is_err());
        assert!(custom_from_input("x", "http://example.com/mcp").is_err());
    }

    #[test]
    fn toml_edits_keep_comments_and_roundtrip() {
        let text = "# my config\n[general]\nassistant_name = \"KRATOS\"\n";
        let c = custom_from_input("notion", "https://mcp.notion.com/mcp").unwrap();
        let t1 = upsert_in_toml(text, &c).unwrap();
        assert!(t1.starts_with("# my config"));
        let cfg: crate::KratosConfig = toml::from_str(&t1).unwrap();
        assert_eq!(cfg.connectors.len(), 1);
        assert_eq!(cfg.connectors[0].url, "https://mcp.notion.com/mcp");
        let t2 = set_enabled_in_toml(&t1, "notion", false).unwrap().unwrap();
        let cfg: crate::KratosConfig = toml::from_str(&t2).unwrap();
        assert!(!cfg.connectors[0].enabled);
        assert!(set_enabled_in_toml(&t2, "nope", true).unwrap().is_none());
        let t3 = upsert_in_toml(&t2, &ConnectorConfig { enabled: true, ..c.clone() }).unwrap();
        let cfg: crate::KratosConfig = toml::from_str(&t3).unwrap();
        assert_eq!(cfg.connectors.len(), 1, "upsert replaces by name");
        let t4 = remove_from_toml(&t3, "notion").unwrap().unwrap();
        let cfg: crate::KratosConfig = toml::from_str(&t4).unwrap();
        assert!(cfg.connectors.is_empty());
    }

    #[test]
    fn list_validation_rejects_duplicates_and_reserved_names() {
        let a = custom_from_input("fs", "npx server").unwrap();
        assert!(validate_all(std::slice::from_ref(&a)).is_ok());
        assert!(validate_all(&[a.clone(), a.clone()]).is_err());
        let g = ConnectorConfig { name: "google".into(), ..a };
        assert!(validate_all(&[g]).is_err());
    }

    #[test]
    fn command_lines_split_with_quotes() {
        assert_eq!(split_command_line(r#"a "b c" d"#), vec!["a", "b c", "d"]);
        assert_eq!(split_command_line(r#"x """#), vec!["x", ""]);
        assert!(split_command_line("   ").is_empty());
    }
}
