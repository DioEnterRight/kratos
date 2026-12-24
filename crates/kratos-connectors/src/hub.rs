//! The connector hub: every configured MCP server and the built-in
//! connectors behind one tool registry (`<server>__<tool>`), with status for
//! the HUD and doctor, per-server rate limits and untrusted-result wrapping.

use crate::apiconn::{self, ConnectorSpec, CustomStore};
use crate::cancel;
use crate::catalog::{self, CatalogKind};
use crate::client::{McpClient, RemoteTool};
use crate::host::ConnectorHost;
use crate::http::{Bearer, HttpTransport};
use crate::oauth::{self, StaticBearer, TokenSet, VaultBearer};
use crate::safety;
use crate::stdio::StdioTransport;
use crate::{CResult, ConnError};
use kratos_core::connectors::{token_secret_name, ConnState, ConnectorConfig, ConnectorStatus, ConnectorsSnapshot};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// A tool a built-in connector offers.
#[derive(Debug, Clone)]
pub struct BuiltinTool {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
    pub write: bool,
}

/// The result of one connector call.
#[derive(Debug, Clone, PartialEq)]
pub struct CallOutput {
    /// Short spoken summary ("3 new mails. One from Amazon.").
    pub summary: String,
    /// Wrapped, untrusted data for the model.
    pub data: Value,
}

/// Today's agenda from a native connector (morning briefing): short
/// "09:30 Standup" lines in order, and the unread inbox count when known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DayBrief {
    pub events: Vec<String>,
    pub unread: Option<u32>,
}

/// A native connector (Google, GitHub, Spotify).
pub trait Builtin: Send + Sync {
    fn id(&self) -> &'static str;
    fn tools(&self) -> Vec<BuiltinTool>;
    /// Current state and a short detail, from the vault only (no network).
    fn state(&self, host: &dyn ConnectorHost) -> (ConnState, String);
    /// Interactive sign-in (browser); returns a line for the user.
    fn sign_in(&self, host: &Arc<dyn ConnectorHost>) -> CResult<String>;
    fn sign_out(&self, host: &dyn ConnectorHost) -> CResult<()>;
    /// Runs on a thread that is left behind when the owner says stop: call
    /// [`crate::cancel::begin_write`] right before a request that changes something.
    fn call(&self, host: &Arc<dyn ConnectorHost>, tool: &str, args: &Value) -> CResult<CallOutput>;
    /// Today's agenda for the morning briefing. Only called when [`Builtin::state`]
    /// is connected; connectors without a calendar or inbox keep the default.
    fn day(&self, _host: &Arc<dyn ConnectorHost>) -> Option<DayBrief> {
        None
    }
    /// Timed events starting within `within_secs` from now as `(id, title, unix start)`
    /// (meeting alerts). Only called when connected.
    fn upcoming(&self, _host: &Arc<dyn ConnectorHost>, _within_secs: i64) -> Option<Vec<(String, String, i64)>> {
        None
    }
}

/// One exposed tool.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolEntry {
    /// `<server>__<tool>`.
    pub name: String,
    pub server: String,
    /// The tool's own name on its server.
    pub remote: String,
    pub description: String,
    /// Sanitised parameters schema.
    pub schema: Value,
    pub write: bool,
    pub builtin: bool,
}

struct Server {
    cfg: ConnectorConfig,
    client: Option<Arc<McpClient>>,
    tools: Vec<RemoteTool>,
    state: ConnState,
    detail: String,
    /// `WWW-Authenticate` of the last 401 (OAuth discovery hint).
    www_authenticate: Option<String>,
}

/// `ConnectorStatus::kind` of auto-built API connectors.
pub const CUSTOM_KIND: &str = "custom-api";

/// Calls allowed per server per minute.
const RATE_PER_MINUTE: usize = 30;
/// Long results with pages left to read.
const MAX_PAGED: usize = 8;
/// Most connector tools offered to a model at once.
pub const MAX_EXPOSED_TOOLS: usize = 96;

pub struct Hub {
    host: Arc<dyn ConnectorHost>,
    servers: Mutex<Vec<Server>>,
    builtins: Vec<Arc<dyn Builtin>>,
    builtin_states: RwLock<HashMap<&'static str, (ConnState, String)>>,
    index: RwLock<Vec<ToolEntry>>,
    rate: Mutex<HashMap<String, VecDeque<Instant>>>,
    started: AtomicBool,
    /// Built-in states were read from the vault at least once.
    refreshed: AtomicBool,
    message: Mutex<Option<(String, bool)>>,
    /// Unread rest of long results: `(page id, source, text)`, in RAM only.
    pages: Mutex<VecDeque<(String, String, String)>>,
    page_ids: AtomicU64,
    /// Where custom (auto-built API) connectors live; `None` = none offered.
    custom_store: RwLock<Option<CustomStore>>,
    /// Loaded custom specs; `None` until first needed (lazy, no disk at start).
    custom: RwLock<Option<Vec<Arc<ConnectorSpec>>>>,
}

/// Timeout of one custom connector call.
const CUSTOM_TIMEOUT: Duration = Duration::from_secs(30);

impl Hub {
    pub fn new(host: Arc<dyn ConnectorHost>, configs: &[ConnectorConfig]) -> Arc<Self> {
        Self::with_builtins(
            host,
            configs,
            vec![
                Arc::new(crate::google::Google::default()),
                Arc::new(crate::github::GitHub::default()),
                Arc::new(crate::spotify::Spotify::default()),
            ],
        )
    }

    pub fn with_builtins(host: Arc<dyn ConnectorHost>, configs: &[ConnectorConfig], builtins: Vec<Arc<dyn Builtin>>) -> Arc<Self> {
        let hub = Arc::new(Self {
            host,
            servers: Mutex::new(Vec::new()),
            builtins,
            builtin_states: RwLock::new(HashMap::new()),
            index: RwLock::new(Vec::new()),
            rate: Mutex::new(HashMap::new()),
            started: AtomicBool::new(false),
            refreshed: AtomicBool::new(false),
            message: Mutex::new(None),
            pages: Mutex::new(VecDeque::new()),
            page_ids: AtomicU64::new(0),
            custom_store: RwLock::new(None),
            custom: RwLock::new(None),
        });
        hub.set_configs(configs);
        hub
    }

    pub fn host(&self) -> &Arc<dyn ConnectorHost> {
        &self.host
    }

    /// Replace the server list (after a config change). Removed or changed
    /// servers are disconnected; new ones start disconnected.
    pub fn set_configs(&self, configs: &[ConnectorConfig]) {
        if let Ok(mut servers) = self.servers.lock() {
            let mut next = Vec::new();
            for cfg in configs {
                match servers.iter().position(|s| s.cfg == *cfg) {
                    Some(i) => next.push(servers.remove(i)),
                    None => next.push(Server {
                        cfg: cfg.clone(),
                        client: None,
                        tools: Vec::new(),
                        state: if cfg.enabled { ConnState::Connecting } else { ConnState::Disabled },
                        detail: String::new(),
                        www_authenticate: None,
                    }),
                }
            }
            for old in servers.drain(..) {
                if let Some(c) = old.client {
                    c.close();
                }
            }
            *servers = next;
        }
        self.rebuild_index();
    }

    /// Read built-in states once, lazily (no vault access at construction).
    fn ensure_refreshed(&self) {
        if !self.refreshed.load(Ordering::SeqCst) {
            self.refresh_builtins();
        }
        let loaded = self.custom.read().map(|c| c.is_some()).unwrap_or(true);
        if !loaded {
            self.reload_custom();
        }
    }

    /// Offer the custom connectors kept in `dir` (read lazily, on first use).
    pub fn set_custom_dir(&self, dir: impl Into<std::path::PathBuf>) {
        if let Ok(mut s) = self.custom_store.write() {
            *s = Some(CustomStore::new(dir));
        }
        if let Ok(mut c) = self.custom.write() {
            *c = None;
        }
    }

    /// The custom connector store, if one is set.
    pub fn custom_store(&self) -> Option<CustomStore> {
        self.custom_store.read().ok().and_then(|s| s.clone())
    }

    /// Re-read every custom connector spec from disk.
    pub fn reload_custom(&self) {
        let specs: Vec<Arc<ConnectorSpec>> = self.custom_store().map(|s| s.list().into_iter().map(Arc::new).collect()).unwrap_or_default();
        if let Ok(mut c) = self.custom.write() {
            *c = Some(specs);
        }
        self.rebuild_index();
    }

    /// Every custom connector (enabled or not).
    pub fn custom_specs(&self) -> Vec<Arc<ConnectorSpec>> {
        self.ensure_refreshed();
        self.custom.read().ok().and_then(|c| c.clone()).unwrap_or_default()
    }

    pub fn custom_spec(&self, name: &str) -> Option<Arc<ConnectorSpec>> {
        self.custom_specs().into_iter().find(|s| s.name == name)
    }

    /// Turn a custom connector on or off (persisted in its spec).
    pub fn set_custom_enabled(&self, name: &str, enabled: bool) -> CResult<ConnectorSpec> {
        let store = self.custom_store().ok_or_else(|| ConnError::NotConfigured("custom connectors are not available here".into()))?;
        let spec = store.set_enabled(name, enabled)?;
        self.reload_custom();
        Ok(spec)
    }

    /// Delete a custom connector: its spec, its capture log and its vault sign-in.
    pub fn remove_custom(&self, name: &str) -> CResult<()> {
        let store = self.custom_store().ok_or_else(|| ConnError::NotConfigured("custom connectors are not available here".into()))?;
        if !store.exists(name) {
            return Err(ConnError::Denied(format!("there is no custom connector named {name}")));
        }
        self.host.remove_secret(&apiconn::spec::secret_name(name))?;
        store.remove(name)?;
        self.reload_custom();
        Ok(())
    }

    /// True when `name` is used by a built-in, configured or custom connector.
    pub fn name_taken(&self, name: &str) -> bool {
        self.builtins.iter().any(|b| b.id() == name)
            || catalog::find(name).is_some()
            || self.servers.lock().map(|s| s.iter().any(|s| s.cfg.name == name)).unwrap_or(true)
            || self.custom_store().is_some_and(|s| s.exists(name))
    }

    /// Connect every enabled server on a background thread (once).
    pub fn start_background(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let hub = Arc::downgrade(self);
        let spawned = std::thread::Builder::new().name("kratos-connectors".into()).spawn(move || {
            if let Some(hub) = hub.upgrade() {
                hub.refresh_builtins();
                hub.connect_all();
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("could not start the connector thread: {e}");
        }
    }

    pub fn connect_all(&self) {
        let names: Vec<String> =
            self.servers.lock().map(|s| s.iter().filter(|s| s.cfg.enabled).map(|s| s.cfg.name.clone()).collect()).unwrap_or_default();
        for name in names {
            if let Err(e) = self.connect(&name) {
                tracing::info!("connector {name}: {e}");
            }
        }
    }

    /// Re-read built-in states from the vault.
    pub fn refresh_builtins(&self) {
        self.refreshed.store(true, Ordering::SeqCst);
        let states: HashMap<&'static str, (ConnState, String)> =
            self.builtins.iter().map(|b| (b.id(), b.state(self.host.as_ref()))).collect();
        if let Ok(mut s) = self.builtin_states.write() {
            *s = states;
        }
        self.rebuild_index();
    }

    fn builtin(&self, id: &str) -> Option<&Arc<dyn Builtin>> {
        self.builtins.iter().find(|b| b.id() == id)
    }

    fn builtin_state(&self, id: &str) -> (ConnState, String) {
        self.builtin_states.read().ok().and_then(|s| s.get(id).cloned()).unwrap_or((ConnState::NeedsSetup, String::new()))
    }

    fn bearer_for(&self, cfg: &ConnectorConfig) -> CResult<Option<Arc<dyn Bearer>>> {
        if !cfg.token_secret.trim().is_empty() {
            return Ok(Some(Arc::new(StaticBearer { host: self.host.clone(), name: cfg.token_secret.trim().to_string() })));
        }
        let name = token_secret_name(&cfg.name);
        if let Some(t) = TokenSet::load(self.host.as_ref(), &name) {
            if !t.is_for(&cfg.url) {
                tracing::warn!("{}: the stored sign-in belongs to another address; not sending it", cfg.name);
                return Ok(None);
            }
            return Ok(Some(Arc::new(VaultBearer::new(self.host.clone(), name)?)));
        }
        Ok(None)
    }

    fn open_client(&self, cfg: &ConnectorConfig) -> CResult<McpClient> {
        let timeout = Duration::from_secs(cfg.timeout_secs.clamp(1, 600));
        if cfg.is_http() {
            let bearer = self.bearer_for(cfg)?;
            let url = cfg.url.clone();
            McpClient::new(move |sink| Ok(Box::new(HttpTransport::new(&url, bearer, timeout, sink)?)), timeout)
        } else {
            let mut env = Vec::new();
            for name in &cfg.env_secret_names {
                match self.host.secret(name) {
                    Some(v) => env.push((name.clone(), v)),
                    None => return Err(ConnError::NotConfigured(format!("store `{name}` in the vault (kratos secret set {name})"))),
                }
            }
            let (command, args) = (cfg.command.clone(), cfg.args.clone());
            McpClient::new(move |sink| Ok(Box::new(StdioTransport::spawn(&command, &args, &env, sink)?)), timeout)
        }
    }

    fn set_server(&self, name: &str, f: impl FnOnce(&mut Server)) {
        if let Ok(mut servers) = self.servers.lock() {
            if let Some(s) = servers.iter_mut().find(|s| s.cfg.name == name) {
                f(s);
            }
        }
    }

    /// Connect (or reconnect) one configured server: initialize + tools/list.
    pub fn connect(&self, name: &str) -> CResult<usize> {
        let cfg = self
            .servers
            .lock()
            .ok()
            .and_then(|s| s.iter().find(|s| s.cfg.name == name).map(|s| s.cfg.clone()))
            .ok_or_else(|| ConnError::NotConfigured(format!("no connector named `{name}`")))?;
        self.set_server(name, |s| {
            if let Some(c) = s.client.take() {
                c.close();
            }
            s.state = ConnState::Connecting;
        });
        let result = self.open_client(&cfg).and_then(|client| {
            client.initialize()?;
            let tools = client.list_tools()?;
            Ok((client, tools))
        });
        match result {
            Ok((client, tools)) => {
                let n = tools.len();
                let info = client.info();
                self.set_server(name, |s| {
                    s.client = Some(Arc::new(client));
                    s.tools = tools;
                    s.state = ConnState::Connected;
                    s.detail = format!("{n} tools · {} {}", info.name, info.version).trim().to_string();
                    s.www_authenticate = None;
                });
                self.rebuild_index();
                Ok(n)
            }
            Err(e) => {
                let (state, www) = match &e {
                    ConnError::Unauthorized { www_authenticate } => (ConnState::NeedsSignIn, www_authenticate.clone()),
                    ConnError::NotConfigured(_) => (ConnState::NeedsSetup, None),
                    _ => (ConnState::Error, None),
                };
                let detail = safety::clip(&e.to_string(), 120);
                self.set_server(name, |s| {
                    s.state = state;
                    s.detail = detail;
                    s.tools.clear();
                    s.www_authenticate = www;
                });
                self.rebuild_index();
                Err(e)
            }
        }
    }

    /// Disconnect a server (tools disappear until the next connect).
    pub fn disconnect(&self, name: &str) {
        self.set_server(name, |s| {
            if let Some(c) = s.client.take() {
                c.close();
            }
            s.tools.clear();
            s.state = ConnState::Disabled;
            s.detail = "disconnected".into();
        });
        self.rebuild_index();
    }

    /// Browser sign-in for a built-in connector or an OAuth MCP server.
    pub fn sign_in(&self, name: &str) -> CResult<String> {
        if let Some(b) = self.builtin(name).cloned() {
            let line = b.sign_in(&self.host)?;
            self.refresh_builtins();
            return Ok(line);
        }
        let (cfg, www) = self
            .servers
            .lock()
            .ok()
            .and_then(|s| s.iter().find(|s| s.cfg.name == name).map(|s| (s.cfg.clone(), s.www_authenticate.clone())))
            .ok_or_else(|| ConnError::NotConfigured(format!("no connector named `{name}`")))?;
        if !cfg.is_http() {
            return Err(ConnError::Denied(format!("`{name}` is a local (stdio) server; it needs no sign-in")));
        }
        if !cfg.token_secret.is_empty() {
            return Err(ConnError::NotConfigured(format!(
                "`{name}` uses the token `{}`; store it with kratos secret set",
                cfg.token_secret
            )));
        }
        let http = crate::http_client(Duration::from_secs(20))?;
        let found = oauth::discover(&http, &cfg.url, www.as_deref())?;
        // the owner should know whose page it is before saying yes on it
        let line = format!(
            "Signing in to {name} ({}) on {}. Close the page if that is not the service you expect.",
            oauth::host_of(&cfg.url),
            oauth::host_of(&found.meta.authorization_endpoint)
        );
        self.host.notice(&line);
        self.set_message(line, true);
        let mut tokens = oauth::run_flow(
            self.host.as_ref(),
            &crate::http_client_direct(Duration::from_secs(20))?,
            oauth::Flow {
                authorization_endpoint: &found.meta.authorization_endpoint,
                token_endpoint: &found.meta.token_endpoint,
                client: None,
                registration_endpoint: found.meta.registration_endpoint.as_deref(),
                scopes: found.scopes.clone(),
                resource: Some(&found.resource),
                extra: Vec::new(),
                port: 0,
                path: "/callback",
                timeout: Duration::from_secs(300),
            },
        )?;
        tokens.server_url = Some(cfg.url.clone());
        tokens.save(self.host.as_ref(), &token_secret_name(name))?;
        let n = self.connect(name)?;
        Ok(format!("{name} connected: {n} tools."))
    }

    /// Forget the stored tokens of a connector.
    pub fn sign_out(&self, name: &str) -> CResult<()> {
        if let Some(b) = self.builtin(name).cloned() {
            b.sign_out(self.host.as_ref())?;
            self.refresh_builtins();
            return Ok(());
        }
        self.host.remove_secret(&token_secret_name(name))?;
        self.disconnect(name);
        self.set_server(name, |s| s.state = ConnState::NeedsSignIn);
        Ok(())
    }

    fn rebuild_index(&self) {
        let mut entries = Vec::new();
        let states = self.builtin_states.read().map(|s| s.clone()).unwrap_or_default();
        for b in &self.builtins {
            if states.get(b.id()).map(|s| s.0) != Some(ConnState::Connected) {
                continue;
            }
            for t in b.tools() {
                entries.push(ToolEntry {
                    name: safety::tool_name(b.id(), t.name),
                    server: b.id().to_string(),
                    remote: t.name.to_string(),
                    description: t.description.to_string(),
                    schema: crate::schema::sanitize(&t.schema),
                    write: t.write,
                    builtin: true,
                });
            }
        }
        if let Ok(servers) = self.servers.lock() {
            for s in servers.iter().filter(|s| s.state == ConnState::Connected) {
                for t in &s.tools {
                    entries.push(ToolEntry {
                        name: safety::tool_name(&s.cfg.name, &t.name),
                        server: s.cfg.name.clone(),
                        remote: t.name.clone(),
                        description: safety::clip(&safety::strip_invisible(&t.description), 600),
                        schema: crate::schema::sanitize(&t.input_schema),
                        write: safety::is_write_tool(&t.name, &t.description, &t.annotations),
                        builtin: false,
                    });
                }
            }
        }
        let custom = self.custom.read().ok().and_then(|c| c.clone()).unwrap_or_default();
        for spec in custom.iter().filter(|s| s.enabled) {
            for ep in &spec.endpoints {
                let lane = if ep.read { "reads" } else { "changes data; needs local confirmation" };
                entries.push(ToolEntry {
                    name: safety::tool_name(&spec.name, &ep.name),
                    server: spec.name.clone(),
                    remote: ep.name.clone(),
                    description: safety::clip(
                        &format!("[custom connector for {}, {lane}] {} {} — {}", spec.site, ep.method, ep.path, ep.description),
                        600,
                    ),
                    schema: crate::schema::sanitize(&apiconn::runtime::tool_schema(ep)),
                    write: !ep.read,
                    builtin: false,
                });
            }
        }
        let mut seen = std::collections::HashSet::new();
        entries.retain(|e| seen.insert(e.name.clone()));
        if let Ok(mut idx) = self.index.write() {
            *idx = entries;
        }
    }

    /// Every tool currently offered (connected servers and signed-in built-ins).
    pub fn tools(&self) -> Vec<ToolEntry> {
        self.ensure_refreshed();
        self.refresh_changed_lists();
        // the full index stays callable by name ([`Self::find_tool`])
        self.index.read().map(|i| i.iter().take(MAX_EXPOSED_TOOLS).cloned().collect()).unwrap_or_default()
    }

    pub fn find_tool(&self, name: &str) -> Option<ToolEntry> {
        self.ensure_refreshed();
        self.index.read().ok()?.iter().find(|t| t.name == name).cloned()
    }

    /// Re-list tools of servers that sent `notifications/tools/list_changed`.
    fn refresh_changed_lists(&self) {
        let changed: Vec<(String, Arc<McpClient>)> = self
            .servers
            .lock()
            .map(|s| {
                s.iter()
                    .filter_map(|s| s.client.as_ref().filter(|c| c.take_list_changed()).map(|c| (s.cfg.name.clone(), c.clone())))
                    .collect()
            })
            .unwrap_or_default();
        if changed.is_empty() {
            return;
        }
        for (name, client) in changed {
            match client.list_tools() {
                Ok(tools) => {
                    let n = tools.len();
                    self.set_server(&name, |s| {
                        s.tools = tools;
                        s.detail = format!("{n} tools");
                    });
                }
                Err(e) => tracing::info!("connector {name}: re-listing tools failed: {e}"),
            }
        }
        self.rebuild_index();
    }

    fn rate_check(&self, server: &str) -> CResult<()> {
        let mut rate = self.rate.lock().map_err(|_| ConnError::Transport("rate lock poisoned".into()))?;
        let q = rate.entry(server.to_string()).or_default();
        let now = Instant::now();
        while q.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60)) {
            q.pop_front();
        }
        if q.len() >= RATE_PER_MINUTE {
            return Err(ConnError::Denied(format!("{server}: more than {RATE_PER_MINUTE} calls in a minute; wait a moment")));
        }
        q.push_back(now);
        Ok(())
    }

    /// Call an exposed tool. The caller has already applied the write
    /// confirmation; the result comes back wrapped as untrusted data.
    pub fn call(&self, name: &str, args: &Value, cancel: Option<&AtomicBool>) -> CResult<CallOutput> {
        self.call_whole(name, args, cancel).map(|out| self.paged(out))
    }

    /// Keep what did not fit into `out` and say how to read on.
    fn paged(&self, mut out: CallOutput) -> CallOutput {
        let Some(data) = out.data.as_object_mut() else { return out };
        let Some(Value::String(rest)) = data.remove("rest") else { return out };
        let id = format!("p{}", self.page_ids.fetch_add(1, Ordering::SeqCst) + 1);
        data.insert("more".into(), json!(true));
        data.insert("chars_left".into(), json!(rest.chars().count()));
        data.insert("next".into(), json!(format!("connectors {{op: \"more\", page: \"{id}\"}}")));
        let source = data.get("source").and_then(Value::as_str).unwrap_or("connector").to_string();
        if let Ok(mut pages) = self.pages.lock() {
            pages.push_back((id, source, rest));
            while pages.len() > MAX_PAGED {
                pages.pop_front();
            }
        }
        out
    }

    /// The next page of a long result (`data.next` names it).
    pub fn next_page(&self, id: &str) -> CResult<CallOutput> {
        let found = self.pages.lock().ok().and_then(|p| p.iter().find(|(i, _, _)| i == id.trim()).cloned());
        let Some((_, source, text)) = found else {
            return Err(ConnError::Denied(format!("there is no page `{}` any more; make the call again", safety::clip(id, 20))));
        };
        Ok(self.paged(CallOutput { summary: format!("Next part of {source}."), data: safety::wrap_untrusted(&source, &text, None) }))
    }

    fn call_whole(&self, name: &str, args: &Value, cancel: Option<&AtomicBool>) -> CResult<CallOutput> {
        let entry = self.find_tool(name).ok_or_else(|| ConnError::Denied(format!("no connected tool named `{name}`")))?;
        self.rate_check(&entry.server)?;
        if entry.builtin {
            let b =
                self.builtin(&entry.server).cloned().ok_or_else(|| ConnError::Denied(format!("unknown connector `{}`", entry.server)))?;
            let (host, tool, args) = (self.host.clone(), entry.remote.clone(), args.clone());
            let out = cancel::run(cancel, move |_| b.call(&host, &tool, &args));
            if matches!(out, Err(ConnError::Unauthorized { .. })) {
                self.refresh_builtins();
            }
            return out;
        }
        let custom = self.custom.read().ok().and_then(|c| c.as_ref().and_then(|c| c.iter().find(|s| s.name == entry.server).cloned()));
        if let Some(spec) = custom {
            let (host, tool, args) = (self.host.clone(), entry.remote.clone(), args.clone());
            return cancel::run(cancel, move |_| {
                let ep = spec.endpoint(&tool).ok_or_else(|| ConnError::Denied(format!("no endpoint `{tool}`")))?;
                if !ep.read {
                    cancel::begin_write()?;
                }
                apiconn::runtime::call(&spec, ep, &args, host.as_ref(), CUSTOM_TIMEOUT)
            });
        }
        let (client, timeout) = self
            .servers
            .lock()
            .ok()
            .and_then(|s| s.iter().find(|s| s.cfg.name == entry.server).and_then(|s| s.client.clone().map(|c| (c, s.cfg.timeout_secs))))
            .ok_or_else(|| ConnError::Transport(format!("{} is not connected", entry.server)))?;
        if !client.alive() {
            self.set_server(&entry.server, |s| {
                s.state = ConnState::Error;
                s.detail = "connection lost".into();
            });
            self.rebuild_index();
            return Err(ConnError::Transport(format!("{} disconnected; reconnect it in Settings › Connectors", entry.server)));
        }
        let (tool, args) = (entry.remote.clone(), args.clone());
        let timeout = Duration::from_secs(timeout.clamp(1, 600));
        let result = cancel::run(cancel, move |stop| client.call_tool(&tool, &args, timeout, stop));
        let result = match result {
            Err(ConnError::Unauthorized { www_authenticate }) => {
                self.set_server(&entry.server, |s| {
                    s.state = ConnState::NeedsSignIn;
                    s.www_authenticate = www_authenticate.clone();
                });
                self.rebuild_index();
                return Err(ConnError::Unauthorized { www_authenticate });
            }
            other => other?,
        };
        let text = result.text();
        let source = format!("{} · {}", entry.server, entry.remote);
        let first = safety::clip(&safety::strip_invisible(text.lines().find(|l| !l.trim().is_empty()).unwrap_or("")), 160);
        let summary = if result.is_error {
            format!("{} reported an error: {first}", entry.server)
        } else if first.is_empty() {
            format!("{}: done.", entry.server)
        } else {
            format!("{}: {first}", entry.server)
        };
        let mut data = safety::wrap_untrusted(&source, &text, result.structured.as_ref());
        data["is_error"] = json!(result.is_error);
        Ok(CallOutput { summary, data })
    }

    /// `resources/list` of a connected server.
    pub fn resources(&self, server: &str) -> CResult<Vec<(String, String, String)>> {
        let client = self
            .servers
            .lock()
            .ok()
            .and_then(|s| s.iter().find(|s| s.cfg.name == server).and_then(|s| s.client.clone()))
            .ok_or_else(|| ConnError::Transport(format!("{server} is not connected")))?;
        client.list_resources()
    }

    pub fn set_message(&self, text: impl Into<String>, ok: bool) {
        if let Ok(mut m) = self.message.lock() {
            *m = Some((text.into(), ok));
        }
    }

    /// Rows for the CONNECTORS sheet: built-ins, configured servers, then
    /// catalog entries not configured yet.
    pub fn snapshot(&self) -> ConnectorsSnapshot {
        self.ensure_refreshed();
        let mut items = Vec::new();
        for e in catalog::CATALOG.iter().filter(|e| e.kind == CatalogKind::Builtin) {
            let (state, detail) = self.builtin_state(e.id);
            let tools = self.builtin(e.id).map(|b| b.tools().len()).filter(|_| state == ConnState::Connected).unwrap_or(0);
            items.push(ConnectorStatus {
                id: e.id.into(),
                name: e.name.into(),
                kind: "builtin".into(),
                state,
                detail,
                needs: e.needs.into(),
                tools,
            });
        }
        let configured: Vec<String> = if let Ok(servers) = self.servers.lock() {
            for s in servers.iter() {
                let name = catalog::find(&s.cfg.name).map(|e| e.name.to_string()).unwrap_or_else(|| s.cfg.name.clone());
                let needs = if s.cfg.is_http() {
                    if s.cfg.token_secret.is_empty() {
                        "OAuth sign-in if asked".to_string()
                    } else {
                        format!("token {}", s.cfg.token_secret)
                    }
                } else {
                    format!("local command `{}`", s.cfg.command)
                };
                items.push(ConnectorStatus {
                    id: s.cfg.name.clone(),
                    name,
                    kind: s.cfg.kind.to_ascii_lowercase(),
                    state: s.state,
                    detail: s.detail.clone(),
                    needs,
                    tools: s.tools.len(),
                });
            }
            servers.iter().map(|s| s.cfg.name.clone()).collect()
        } else {
            Vec::new()
        };
        for spec in self.custom.read().ok().and_then(|c| c.clone()).unwrap_or_default() {
            let n = spec.endpoints.len();
            let reads = spec.reads();
            items.push(ConnectorStatus {
                id: spec.name.clone(),
                name: spec.name.clone(),
                kind: CUSTOM_KIND.into(),
                state: if spec.enabled { ConnState::Connected } else { ConnState::Disabled },
                detail: format!("{n} endpoints ({reads} read, {} change data) · {}", n - reads, spec.site),
                needs: match spec.auth.style {
                    apiconn::spec::AuthStyle::None => "no sign-in".into(),
                    style => format!("{} sign-in in the vault", style.label()),
                },
                tools: if spec.enabled { n } else { 0 },
            });
        }
        for e in catalog::CATALOG.iter().filter(|e| matches!(e.kind, CatalogKind::Http | CatalogKind::Stdio)) {
            if configured.iter().any(|c| c == e.id) {
                continue;
            }
            items.push(ConnectorStatus {
                id: e.id.into(),
                name: e.name.into(),
                kind: "catalog".into(),
                state: ConnState::Available,
                detail: e.notes.into(),
                needs: e.needs.into(),
                tools: 0,
            });
        }
        let google_client_set = self.host.secret(kratos_core::connectors::GOOGLE_CLIENT_ID).is_some()
            && self.host.secret(kratos_core::connectors::GOOGLE_CLIENT_SECRET).is_some();
        ConnectorsSnapshot { items, google_client_set, message: self.message.lock().ok().and_then(|m| m.clone()) }
    }

    /// One doctor line per built-in and configured connector: (ok, label, detail).
    pub fn doctor_lines(&self, probe: bool) -> Vec<(bool, String, String)> {
        self.refresh_builtins();
        let mut lines = Vec::new();
        for b in &self.builtins {
            let (state, detail) = self.builtin_state(b.id());
            let ok = matches!(state, ConnState::Connected | ConnState::NeedsSetup);
            lines.push((ok, format!("connector {}", b.id()), format!("{} — {detail}", state.chip())));
        }
        let names: Vec<(String, bool)> =
            self.servers.lock().map(|s| s.iter().map(|s| (s.cfg.name.clone(), s.cfg.enabled)).collect()).unwrap_or_default();
        for (name, enabled) in names {
            if !enabled {
                lines.push((true, format!("connector {name}"), "off".into()));
                continue;
            }
            if probe {
                let _ = self.connect(&name);
            }
            let (state, detail, tools) = self
                .servers
                .lock()
                .ok()
                .and_then(|s| s.iter().find(|s| s.cfg.name == name).map(|s| (s.state, s.detail.clone(), s.tools.len())))
                .unwrap_or((ConnState::Error, "missing".into(), 0));
            let ok = state == ConnState::Connected;
            lines.push((ok, format!("connector {name}"), format!("{} · {tools} tools · {detail}", state.chip())));
            if probe {
                self.disconnect(&name);
            }
        }
        for spec in self.custom_specs() {
            let detail = if spec.enabled { format!("on · {} endpoints · {}", spec.endpoints.len(), spec.site) } else { "off".into() };
            lines.push((true, format!("connector {} (custom)", spec.name), detail));
        }
        lines
    }

    /// Today's agenda from the built-in connector `id`, for the morning
    /// briefing. `None` unless it is signed in (decided from the vault, no
    /// network) or when the service cannot be reached.
    pub fn day_brief(&self, id: &str) -> Option<DayBrief> {
        let b = self.builtins.iter().find(|b| b.id() == id)?;
        if b.state(self.host.as_ref()).0 != ConnState::Connected {
            return None;
        }
        b.day(&self.host)
    }

    /// Upcoming timed events of the built-in connector `id` (meeting alerts);
    /// `None` unless it is signed in (vault only) or unreachable.
    pub fn upcoming(&self, id: &str, within_secs: i64) -> Option<Vec<(String, String, i64)>> {
        let b = self.builtins.iter().find(|b| b.id() == id)?;
        if b.state(self.host.as_ref()).0 != ConnState::Connected {
            return None;
        }
        b.upcoming(&self.host, within_secs)
    }

    /// Stored-token state of an OAuth MCP server (for status lines).
    pub fn has_token(&self, name: &str) -> bool {
        TokenSet::load(self.host.as_ref(), &token_secret_name(name)).is_some()
    }

    /// Close every server (KRATOS shutting down).
    pub fn shutdown(&self) {
        if let Ok(mut servers) = self.servers.lock() {
            for s in servers.iter_mut() {
                if let Some(c) = s.client.take() {
                    c.close();
                }
            }
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::Google;
    use crate::oauth::tests::{signed_in, slow_server, token_server};
    use std::sync::atomic::AtomicUsize;

    const TOKEN: (&str, &str) = ("200 OK", "{\"access_token\":\"new\",\"expires_in\":3600}");

    /// Google with an expired token, `token_url` to refresh it and a mailbox that counts.
    fn mail_hub(token_url: &str) -> (Arc<Hub>, Arc<dyn ConnectorHost>, Arc<AtomicUsize>) {
        let host = signed_in(&token_secret_name("google"), token_url);
        host.store_secret(kratos_core::connectors::GOOGLE_CLIENT_ID, "id").unwrap();
        host.store_secret(kratos_core::connectors::GOOGLE_CLIENT_SECRET, "not-a-secret").unwrap();
        let (gmail, sent) = token_server(vec![("200 OK", "{\"id\":\"m1\"}")]);
        let hub = Hub::with_builtins(host.clone(), &[], vec![Arc::new(Google { gmail, ..Google::default() })]);
        hub.refresh_builtins();
        (hub, host, sent)
    }

    fn send_and_stop_after(hub: &Hub, ms: u64) -> (CResult<CallOutput>, Duration) {
        let cancel = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(ms));
                cancel.store(true, Ordering::SeqCst);
            });
            let begun = Instant::now();
            let mail = json!({ "to": "a@example.com", "subject": "Plan", "body": "Hi" });
            (hub.call("google__gmail_send", &mail, Some(&cancel)), begun.elapsed())
        })
    }

    #[test]
    fn no_mail_leaves_after_a_stop_during_the_token_refresh() {
        // stopped while the first refresh is on its way: it still ends and is kept
        let (url, _) = slow_server(Duration::from_millis(1500), vec![TOKEN]);
        let (hub, host, sent) = mail_hub(&url);
        let (out, took) = send_and_stop_after(&hub, 200);
        assert!(matches!(out, Err(ConnError::Cancelled)), "{out:?}");
        assert!(took < Duration::from_millis(1200), "stop answers within a second: {took:?}");
        let name = token_secret_name("google");
        let begun = Instant::now();
        while TokenSet::load(host.as_ref(), &name).unwrap().access_token != "new" {
            assert!(begun.elapsed() < Duration::from_secs(20), "the rotated token is stored");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(sent.load(Ordering::SeqCst), 0, "nothing was sent");

        // stopped between two attempts: there is no second one
        let (url, asked) = token_server(vec![("503 Service Unavailable", ""), TOKEN]);
        let (hub, _host, sent) = mail_hub(&url);
        let (out, _) = send_and_stop_after(&hub, 200);
        assert!(matches!(out, Err(ConnError::Cancelled)), "{out:?}");
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!((asked.load(Ordering::SeqCst), sent.load(Ordering::SeqCst)), (1, 0));
    }

    #[test]
    fn a_send_nobody_stops_goes_out_once() {
        let (url, _) = token_server(vec![TOKEN]);
        let (hub, _host, sent) = mail_hub(&url);
        let (out, _) = send_and_stop_after(&hub, 5000);
        assert!(out.unwrap().summary.contains("Mail sent"));
        assert_eq!(sent.load(Ordering::SeqCst), 1);
    }
}
