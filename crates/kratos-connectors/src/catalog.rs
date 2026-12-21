//! Built-in catalog of well-known MCP servers (no secrets). Only servers
//! whose official endpoint or package is published by the vendor are listed;
//! anything else is a "custom" template the owner fills in.

use kratos_core::connectors::ConnectorConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogKind {
    /// Native KRATOS connector (no server).
    Builtin,
    Http,
    Stdio,
    /// A template: the owner supplies the command or URL.
    Custom,
}

#[derive(Debug, Clone, Copy)]
pub struct CatalogEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: CatalogKind,
    /// http: endpoint URL; stdio: command.
    pub target: &'static str,
    pub args: &'static [&'static str],
    /// What it needs: "OAuth sign-in", "token …", "Node.js (npx)".
    pub needs: &'static str,
    pub notes: &'static str,
    /// Vault name of a bearer token, for token-authenticated HTTP servers.
    pub token_secret: &'static str,
}

pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        id: "google",
        name: "Google (Gmail · Calendar · Drive)",
        kind: CatalogKind::Builtin,
        target: "",
        args: &[],
        needs: "OAuth sign-in · your free Google OAuth client",
        notes: "Native: search/read/draft/send mail, today's and this week's events, create events, free/busy, Drive search and read.",
        token_secret: "",
    },
    CatalogEntry {
        id: "github",
        name: "GitHub",
        kind: CatalogKind::Builtin,
        target: "",
        args: &[],
        needs: "token GITHUB_TOKEN",
        notes: "Native: repos, issues, pull requests, notifications, create issue. Fine-grained personal access token in the vault.",
        token_secret: "",
    },
    CatalogEntry {
        id: "spotify",
        name: "Spotify",
        kind: CatalogKind::Builtin,
        target: "",
        args: &[],
        needs: "OAuth sign-in · Spotify app client ID",
        notes: "Native: now playing, play/pause/next, search and play, playlists. Needs a free Spotify developer app (redirect http://127.0.0.1:43821/callback).",
        token_secret: "",
    },
    CatalogEntry {
        id: "github-mcp",
        name: "GitHub MCP (official remote)",
        kind: CatalogKind::Http,
        target: "https://api.githubcopilot.com/mcp/",
        args: &[],
        needs: "token GITHUB_TOKEN",
        notes: "GitHub's own MCP server: the full GitHub toolset. Uses the same personal access token as a bearer.",
        token_secret: "GITHUB_TOKEN",
    },
    CatalogEntry {
        id: "notion",
        name: "Notion",
        kind: CatalogKind::Http,
        target: "https://mcp.notion.com/mcp",
        args: &[],
        needs: "OAuth sign-in",
        notes: "Notion's hosted MCP server: search, read and edit pages and databases.",
        token_secret: "",
    },
    CatalogEntry {
        id: "linear",
        name: "Linear",
        kind: CatalogKind::Http,
        target: "https://mcp.linear.app/mcp",
        args: &[],
        needs: "OAuth sign-in",
        notes: "Linear's hosted MCP server: issues, projects, comments.",
        token_secret: "",
    },
    CatalogEntry {
        id: "sentry",
        name: "Sentry",
        kind: CatalogKind::Http,
        target: "https://mcp.sentry.dev/mcp",
        args: &[],
        needs: "OAuth sign-in",
        notes: "Sentry's hosted MCP server: issues, errors, releases.",
        token_secret: "",
    },
    CatalogEntry {
        id: "huggingface",
        name: "Hugging Face",
        kind: CatalogKind::Http,
        target: "https://huggingface.co/mcp",
        args: &[],
        needs: "OAuth sign-in (optional)",
        notes: "Hugging Face's MCP server: models, datasets, Spaces, papers.",
        token_secret: "",
    },
    CatalogEntry {
        id: "filesystem",
        name: "Filesystem (reference server)",
        kind: CatalogKind::Stdio,
        target: "npx",
        args: &["-y", "@modelcontextprotocol/server-filesystem", "%USERPROFILE%\\Documents"],
        needs: "Node.js (npx)",
        notes: "The MCP reference filesystem server, limited to the folders in its arguments.",
        token_secret: "",
    },
    CatalogEntry {
        id: "memory",
        name: "Knowledge graph memory (reference server)",
        kind: CatalogKind::Stdio,
        target: "npx",
        args: &["-y", "@modelcontextprotocol/server-memory"],
        needs: "Node.js (npx)",
        notes: "The MCP reference memory server (a local knowledge graph).",
        token_secret: "",
    },
    CatalogEntry {
        id: "playwright",
        name: "Playwright browser",
        kind: CatalogKind::Stdio,
        target: "npx",
        args: &["-y", "@playwright/mcp@latest"],
        needs: "Node.js (npx)",
        notes: "Microsoft's Playwright MCP server: drive a browser by accessibility snapshot.",
        token_secret: "",
    },
    CatalogEntry {
        id: "slack",
        name: "Slack (custom)",
        kind: CatalogKind::Custom,
        target: "",
        args: &[],
        needs: "your workspace's MCP URL or server command",
        notes: "Template: add your Slack MCP server's URL or command with “Add custom MCP server”.",
        token_secret: "",
    },
    CatalogEntry {
        id: "custom",
        name: "Any MCP server",
        kind: CatalogKind::Custom,
        target: "",
        args: &[],
        needs: "a command (stdio) or an https:// URL",
        notes: "Template: paste a command line (e.g. a server .exe) or a Streamable HTTP URL.",
        token_secret: "",
    },
];

pub fn find(id: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|e| e.id == id)
}

/// Expand `%VAR%` in catalog arguments from the environment.
fn expand_env(arg: &str) -> String {
    let mut out = String::new();
    let mut rest = arg;
    while let Some(start) = rest.find('%') {
        let Some(len) = rest[start + 1..].find('%') else { break };
        let name = &rest[start + 1..start + 1 + len];
        out.push_str(&rest[..start]);
        match std::env::var(name) {
            Ok(v) if !name.is_empty() => out.push_str(&v),
            _ => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

/// The `[[connectors]]` entry a one-click "Connect" adds.
pub fn to_config(e: &CatalogEntry) -> Option<ConnectorConfig> {
    let base = ConnectorConfig { name: e.id.to_string(), ..Default::default() };
    match e.kind {
        CatalogKind::Http => {
            Some(ConnectorConfig { kind: "http".into(), url: e.target.to_string(), token_secret: e.token_secret.to_string(), ..base })
        }
        CatalogKind::Stdio => Some(ConnectorConfig {
            kind: "stdio".into(),
            command: e.target.to_string(),
            args: e.args.iter().map(|a| expand_env(a)).collect(),
            ..base
        }),
        CatalogKind::Builtin | CatalogKind::Custom => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_entries_are_valid_and_secret_free() {
        let mut ids = std::collections::BTreeSet::new();
        for e in CATALOG {
            assert!(ids.insert(e.id), "duplicate {}", e.id);
            assert!(!e.needs.is_empty() && !e.notes.is_empty());
            if let Some(cfg) = to_config(e) {
                cfg.validate().unwrap_or_else(|err| panic!("{}: {err}", e.id));
                assert!(!cfg.url.contains('?') && !cfg.url.contains("token="), "no credentials in catalog URLs");
            }
            if e.kind == CatalogKind::Http {
                assert!(e.target.starts_with("https://"));
            }
        }
        assert_eq!(expand_env("a%KRATOS_SURELY_UNSET%b"), "a%KRATOS_SURELY_UNSET%b");
        assert_eq!(expand_env("50%"), "50%");
        assert!(to_config(find("custom").unwrap()).is_none());
    }
}
