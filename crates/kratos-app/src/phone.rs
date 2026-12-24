//! KRATOS Link inside the running app.
//!
//! The server follows `[phone]` and is started and stopped live. A phone's
//! `ask` takes the same route as a typed directive but as [`Source::Phone`]:
//! it can stop and halt, and it can never approve, resume or change settings.
//! Device keys live in the DPAPI vault. Nothing here polls: state is pushed
//! when the event bus says something changed.

use crate::runtime::{KratosRuntime, SafetyWord};
use kratos_actions::engine::{PhoneAnswer, PhonePort};
use kratos_actions::{PlatformHooks, Source};
use kratos_core::config::PhoneConfig;
use kratos_core::phone::{PairingCode, PhoneCommand, PhoneRow, PhoneView};
use kratos_core::settings::{set_phone_in_toml, SecretValue};
use kratos_core::{AssistantMode, FeedKind, KratosError, KratosEvent, SafetyMode, ToastLevel};
use kratos_phone::{AskReply, Device, DeviceBook, DeviceStore, EventKind, Limits, LinkHost, LinkServer, Shot, State, PAIRING_TTL};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs as _, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

/// What a phone hears when only the person at this PC may decide.
const APPROVE: &str = "Approve this on the PC.";
/// The vault entry holding every paired phone and its key.
const DEVICES_SECRET: &str = "KRATOS_PHONE_DEVICES";
/// How long a phone has to answer a `do`.
const ANSWER: Duration = Duration::from_secs(10);
/// The widest picture of the screen a phone gets.
const SHOT_WIDTH: u32 = 1280;

/// Phones must reach the PC over the network; tests stay on loopback.
#[cfg(not(test))]
const BIND: Ipv4Addr = Ipv4Addr::UNSPECIFIED;
#[cfg(test)]
const BIND: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// Something a connected or listed phone should hear about.
enum Poke {
    State,
    Phones,
    Event(EventKind, &'static str, String),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The vault as the link's device store. A vault that cannot be read is an
/// error, never an empty list: pairing must not overwrite the other phones.
struct VaultStore(Arc<dyn PlatformHooks>);

impl DeviceStore for VaultStore {
    fn load(&self) -> Result<Vec<Device>, String> {
        let text = match self.0.system_control("secret_load", &json!({ "name": DEVICES_SECRET })) {
            Ok(v) => v.get("value").and_then(Value::as_str).unwrap_or_default().to_string(),
            Err(KratosError::Other(msg)) if msg.starts_with("no DPAPI secret is stored") => String::new(),
            Err(e) => return Err(format!("the paired phones cannot be read: {e}")),
        };
        if text.is_empty() {
            return Ok(Vec::new());
        }
        // the parser's message could quote the text, which holds keys
        serde_json::from_str(&text).map_err(|_| "the stored list of paired phones is damaged".to_string())
    }

    fn save(&self, devices: &[Device]) -> Result<(), String> {
        let value = serde_json::to_string(devices).map_err(|_| "the paired phones cannot be stored".to_string())?;
        self.0
            .system_control("secret_store", &json!({ "name": DEVICES_SECRET, "value": value }))
            .map(drop)
            .map_err(|e| format!("the paired phones cannot be stored: {e}"))
    }
}

/// The app's one phone link.
pub struct PhoneLink {
    rt: OnceLock<Weak<KratosRuntime>>,
    book: Arc<DeviceBook>,
    /// The running server. Taken out of the lock before it is dropped.
    server: Mutex<Option<Arc<LinkServer>>>,
    /// Wakes the worker; locked only to send or replace.
    poke: Mutex<Option<SyncSender<Poke>>>,
    pairing: Mutex<Option<PairingCode>>,
    error: Mutex<Option<String>>,
    mode: Arc<Mutex<AssistantMode>>,
    /// Phones that were connected at the last look.
    online: Mutex<Vec<String>>,
    /// The session is running (not a one-shot command or `kratos mcp`).
    active: AtomicBool,
}

impl PhoneLink {
    pub fn new(hooks: Arc<dyn PlatformHooks>) -> Arc<Self> {
        Arc::new(Self {
            rt: OnceLock::new(),
            book: Arc::new(DeviceBook::new(Arc::new(VaultStore(hooks)))),
            server: Mutex::default(),
            poke: Mutex::default(),
            pairing: Mutex::default(),
            error: Mutex::default(),
            mode: Arc::default(),
            online: Mutex::default(),
            active: AtomicBool::new(false),
        })
    }

    /// Connect the link to its runtime and offer it to the capability engine.
    pub fn attach(self: &Arc<Self>, rt: &Arc<KratosRuntime>) {
        let _ = self.rt.set(Arc::downgrade(rt));
        rt.engine.set_phone_port(Some(Arc::new(Port(Arc::downgrade(self)))));
    }

    fn rt(&self) -> Option<Arc<KratosRuntime>> {
        self.rt.get().and_then(Weak::upgrade)
    }

    fn server(&self) -> Option<Arc<LinkServer>> {
        lock(&self.server).clone()
    }

    /// The running session starts: listen now if `[phone]` says so.
    pub fn activate(self: &Arc<Self>) {
        self.active.store(true, Ordering::SeqCst);
        if let Some(rt) = self.rt() {
            self.apply(&rt.live_config().phone);
        }
    }

    /// Make the server match `cfg`: started, stopped or moved to another port.
    pub fn apply(self: &Arc<Self>, cfg: &PhoneConfig) {
        if !self.active.load(Ordering::SeqCst) {
            return;
        }
        let running = self.server().map(|s| s.addr().port());
        match (cfg.enabled, running) {
            (true, Some(port)) if port == cfg.port => self.poke(Poke::State),
            (true, _) => {
                self.stop_server();
                self.start_server(cfg.port);
            }
            (false, _) => self.stop_server(),
        }
    }

    fn start_server(self: &Arc<Self>, port: u16) {
        let Some(rt) = self.rt() else { return };
        let host = Arc::new(Host { rt: Arc::downgrade(&rt), link: Arc::downgrade(self) });
        let addr = SocketAddr::new(IpAddr::V4(BIND), port);
        let server = match LinkServer::start(addr, &pc_name(), host, self.book.clone(), Limits::default()) {
            Ok(server) => Arc::new(server),
            Err(e) => {
                tracing::warn!("phone link not started on port {port}: {e}");
                let line = format!("Port {port} could not be opened. Close the program using it, or change the port.");
                rt.bus.feed(FeedKind::Error, "Phone link", line.clone(), Some(false), None);
                *lock(&self.error) = Some(line);
                return;
            }
        };
        *lock(&self.error) = None;
        *lock(&self.server) = Some(server);
        let (tx, rx) = sync_channel(64);
        let link = Arc::downgrade(self);
        if let Err(e) = std::thread::Builder::new().name("kratos-phone-state".into()).spawn(move || follow(link, rx)) {
            tracing::warn!("phone state updates are off: {e}");
        }
        *lock(&self.poke) = Some(tx.clone());
        let mode = self.mode.clone();
        rt.bus.set_tap(
            "phone",
            Some(Arc::new(move |event| {
                let poke = match event {
                    KratosEvent::Mode { mode: now } => {
                        *lock(&mode) = *now;
                        Poke::State
                    }
                    KratosEvent::Confirm { pending: Some(view) } => {
                        Poke::Event(EventKind::Confirm, "KRATOS needs your OK", format!("{}. Approve it on your PC.", view.summary))
                    }
                    KratosEvent::Halted { .. } => {
                        Poke::Event(EventKind::Alert, "KRATOS stopped", "The hard stop is on. Release it on your PC.".into())
                    }
                    KratosEvent::Feed { entry } if entry.kind == FeedKind::Proactive && REMINDERS.contains(&entry.title.as_str()) => {
                        Poke::Event(EventKind::Info, "Reminder from your PC", entry.detail.clone())
                    }
                    KratosEvent::Confirm { pending: None }
                    | KratosEvent::Resumed
                    | KratosEvent::Brain { .. }
                    | KratosEvent::Telemetry { .. } => Poke::State,
                    _ => return,
                };
                // a full queue drops an update; the next event carries the newest state
                let _ = tx.try_send(poke);
            })),
        );
        rt.bus.feed(FeedKind::Info, "Phone link on", format!("Paired phones can connect on port {port}."), Some(true), None);
    }

    fn stop_server(&self) {
        let server = lock(&self.server).take();
        let Some(server) = server else {
            *lock(&self.error) = None;
            return;
        };
        if let Some(rt) = self.rt() {
            rt.bus.set_tap("phone", None);
            rt.bus.feed(FeedKind::Info, "Phone link off", "Phones can no longer connect.", Some(true), None);
        }
        *lock(&self.poke) = None;
        *lock(&self.pairing) = None;
        // nothing keeps it up to date until the link is on again
        *lock(&self.mode) = AssistantMode::Idle;
        lock(&self.online).clear();
        // outside every lock (its network thread calls back into this link), and
        // explicit: a `do` in flight still holds the server
        server.stop();
    }

    /// Stop for good (the app is closing).
    pub fn shutdown(&self) {
        self.active.store(false, Ordering::SeqCst);
        self.stop_server();
    }

    fn poke(&self, poke: Poke) {
        if let Some(tx) = lock(&self.poke).as_ref() {
            let _ = tx.try_send(poke);
        }
    }

    fn rows(&self) -> Result<Vec<PhoneRow>, String> {
        let online = self.server().map(|s| s.online()).unwrap_or_default();
        Ok(self
            .book
            .list()?
            .into_iter()
            .map(|d| PhoneRow { online: online.contains(&d.id), id: d.id, name: d.name, platform: d.platform })
            .collect())
    }

    /// Everything the PHONE sheet shows.
    pub fn view(&self) -> PhoneView {
        let cfg = self.rt().map(|rt| rt.live_config().phone.clone()).unwrap_or_default();
        let server = self.server();
        let (phones, error) = match self.rows() {
            Ok(rows) => (rows, lock(&self.error).clone()),
            Err(e) => (Vec::new(), Some(sentence(&e))),
        };
        // a used code leaves the screen
        let mut pairing = lock(&self.pairing);
        if pairing.is_some() && !server.as_ref().is_some_and(|s| s.pairing_live()) {
            let expired = pairing.as_ref().is_some_and(|c| c.seconds_left(kratos_core::unix_ms()) == 0);
            if !expired {
                *pairing = None;
            }
        }
        PhoneView {
            enabled: cfg.enabled,
            listening: server.is_some(),
            port: cfg.port,
            allow_screen: cfg.allow_screen,
            allow_clipboard: cfg.allow_clipboard,
            phones,
            pairing: pairing.clone(),
            error,
        }
    }

    /// Send the HUD a fresh view (`open` shows the sheet).
    pub fn publish(&self, open: bool) {
        let Some(rt) = self.rt() else { return };
        rt.bus.emit(KratosEvent::Phone { view: Box::new(self.view()), open });
        if open {
            rt.bus.emit(KratosEvent::Summon);
        }
    }

    /// Offer a new pairing code.
    pub fn begin_pairing(&self) -> Result<(), String> {
        let server = self.server().ok_or("Turn the phone link on first.")?;
        let code = server.begin_pairing(&hosts(), PAIRING_TTL)?;
        let left = code.expires.saturating_duration_since(std::time::Instant::now());
        *lock(&self.pairing) = Some(PairingCode {
            link: SecretValue::new(code.link),
            expires_unix_ms: kratos_core::unix_ms() + u64::try_from(left.as_millis()).unwrap_or(0),
        });
        Ok(())
    }

    fn end_pairing(&self) {
        *lock(&self.pairing) = None;
        if let Some(server) = self.server() {
            server.end_pairing();
        }
    }

    fn remove(&self, id: &str) -> Result<bool, String> {
        let removed = match self.server() {
            // the server tells the host, which stops what this phone started
            Some(server) => server.unpair(id)?,
            // the link is off, but a request it began may still run
            None => {
                let removed = self.book.remove(id)?;
                if let Some(rt) = self.rt() {
                    rt.agent.stop_phone(id);
                }
                removed
            }
        };
        self.publish(false);
        Ok(removed)
    }

    /// One action from the PHONE sheet (run off the HUD thread: it writes files).
    pub fn command(self: &Arc<Self>, cmd: PhoneCommand) {
        let Some(rt) = self.rt() else { return };
        let outcome = match cmd {
            PhoneCommand::Open => {
                self.publish(true);
                return;
            }
            PhoneCommand::Enable(on) => rt.save_config_with(|t| set_phone_in_toml(t, Some(on), None, None)),
            PhoneCommand::AllowScreen(on) => rt.save_config_with(|t| set_phone_in_toml(t, None, Some(on), None)),
            PhoneCommand::AllowClipboard(on) => rt.save_config_with(|t| set_phone_in_toml(t, None, None, Some(on))),
            PhoneCommand::Pair => self.begin_pairing(),
            PhoneCommand::EndPairing => {
                self.end_pairing();
                Ok(())
            }
            PhoneCommand::CopyLink => match lock(&self.pairing).clone() {
                Some(code) if code.seconds_left(kratos_core::unix_ms()) > 0 => rt
                    .engine
                    .ctx
                    .hooks
                    .system_control("clipboard", &json!({ "op": "set", "text": code.link.expose() }))
                    .map(|_| rt.bus.toast(ToastLevel::Info, "Link copied. It works once and expires within 5 minutes."))
                    .map_err(|e| e.to_string()),
                _ => Err("Code expired, make a new one.".into()),
            },
            PhoneCommand::Remove(id) => self.remove(&id).map(|removed| {
                if removed {
                    rt.bus.toast(ToastLevel::Info, "Phone removed.");
                }
            }),
        };
        if let Err(e) = outcome {
            rt.bus.toast(ToastLevel::Warning, sentence(&e));
        }
        self.publish(false);
    }
}

/// Proactive feed titles a phone is told about.
const REMINDERS: [&str; 2] = ["Reminder", "Timer complete"];

/// Turn state changes into pushes. Ends when the server is stopped.
fn follow(link: Weak<PhoneLink>, pokes: Receiver<Poke>) {
    while let Ok(first) = pokes.recv() {
        let Some(link) = link.upgrade() else { return };
        let mut state = false;
        let mut phones = false;
        // a burst of events becomes one push
        for poke in std::iter::once(first).chain(pokes.try_iter()) {
            match poke {
                Poke::State => state = true,
                Poke::Phones => phones = true,
                Poke::Event(kind, title, text) => {
                    state = true;
                    if let Some(server) = link.server() {
                        server.event(kind, title, &text);
                    }
                }
            }
        }
        if phones {
            link.phones_moved();
        }
        if state {
            if let (Some(server), Some(rt)) = (link.server(), link.rt()) {
                server.push_state(&state_of(&rt, &link));
            }
        }
    }
}

impl PhoneLink {
    /// A phone paired, connected, left or was renamed.
    fn phones_moved(&self) {
        let Some(rt) = self.rt() else { return };
        let Ok(rows) = self.rows() else { return };
        let now: Vec<String> = rows.iter().filter(|p| p.online).map(|p| p.id.clone()).collect();
        let before = std::mem::replace(&mut *lock(&self.online), now.clone());
        for phone in &rows {
            let line = match (before.contains(&phone.id), now.contains(&phone.id)) {
                (false, true) => format!("{} connected.", phone.name),
                (true, false) => format!("{} disconnected.", phone.name),
                _ => continue,
            };
            rt.bus.feed(FeedKind::Info, "Phone", line, Some(true), None);
        }
        self.publish(false);
    }
}

fn state_of(rt: &KratosRuntime, link: &PhoneLink) -> State {
    let snap = rt.engine.snapshot();
    let halted = rt.gate.mode() == SafetyMode::Stopped;
    let mode = if halted { AssistantMode::Halted } else { *lock(&link.mode) };
    State {
        name: pc_name(),
        mode: serde_json::to_value(mode).ok().and_then(|v| v.as_str().map(str::to_lowercase)).unwrap_or_else(|| "idle".into()),
        brain: rt.live_brain_label(),
        cpu: snap.cpu_percent.clamp(0.0, 100.0).round() as u8,
        ram: (snap.memory_fraction() * 100.0).clamp(0.0, 100.0).round() as u8,
        battery: battery(rt),
        halted,
        pending: rt.gate.pending_view().map(|p| p.summary),
        screen: rt.live_config().phone.allow_screen,
    }
}

/// The PC's own battery, `None` on a desktop.
fn battery(rt: &KratosRuntime) -> Option<u8> {
    let v = rt.engine.ctx.hooks.system_control("battery", &Value::Null).ok()?;
    v.get("percent").and_then(Value::as_u64).filter(|p| *p <= 100).map(|p| p as u8)
}

fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let mut out: String = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    out.extend(chars);
    if !out.is_empty() && !out.ends_with('.') {
        out.push('.');
    }
    out
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "My PC".into())
}

/// Where a phone may find this PC: its private IPv4 addresses, the one of the
/// default route first, then `<name>.local`.
fn hosts() -> Vec<String> {
    // 100.64.0.0/10 is what a private VPN (Tailscale) hands out
    let private = |ip: &Ipv4Addr| ip.is_private() || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]));
    let mut found: Vec<Ipv4Addr> = Vec::new();
    // connecting a UDP socket only picks a route; nothing is sent
    let routed = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|s| s.connect((Ipv4Addr::new(10, 255, 255, 255), 9)).and_then(|()| s.local_addr()));
    if let Ok(SocketAddr::V4(addr)) = routed {
        found.extend(Some(*addr.ip()).filter(private));
    }
    let name = pc_name();
    if let Ok(all) = (name.as_str(), 0u16).to_socket_addrs() {
        for addr in all {
            if let IpAddr::V4(ip) = addr.ip() {
                if private(&ip) && !found.contains(&ip) {
                    found.push(ip);
                }
            }
        }
    }
    // the link keeps at most 8, and only addresses of this network
    found.truncate(7);
    let mut hosts: Vec<String> = found.iter().map(Ipv4Addr::to_string).collect();
    if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        hosts.push(format!("{}.local", name.to_ascii_lowercase()));
    }
    hosts
}

/// What paired phones may ask of the running app.
struct Host {
    rt: Weak<KratosRuntime>,
    link: Weak<PhoneLink>,
}

impl Host {
    /// The runtime, when phones may use the clipboard.
    fn open_clipboard(&self) -> Option<Arc<KratosRuntime>> {
        self.rt.upgrade().filter(|rt| rt.live_config().phone.allow_clipboard)
    }

    fn stop_task(rt: &KratosRuntime) {
        rt.agent.stop("stop", Source::Phone);
        rt.stop_speaking();
    }
}

impl LinkHost for Host {
    fn ask(&self, phone: &Device, text: &str, connected: &dyn Fn() -> bool) -> AskReply {
        let refuse = |text: &str| AskReply { text: text.into(), ok: false };
        let Some(rt) = self.rt.upgrade() else { return refuse("KRATOS is closing.") };
        match rt.safety_word(text) {
            Some(SafetyWord::Halt) => {
                self.hard_stop(phone);
                return AskReply { text: "Hard stop. Release it on your PC.".into(), ok: true };
            }
            Some(SafetyWord::Stop) => {
                Self::stop_task(&rt);
                return AskReply { text: "Stopped.".into(), ok: true };
            }
            // answered here: nothing urgent may wait for a running turn
            Some(SafetyWord::Resume) => return refuse(APPROVE),
            None => {}
        }
        let Some(link) = self.link.upgrade() else { return refuse("KRATOS is closing.") };
        // checked again once the turn is its own: it may have waited behind another
        let reply = rt.agent.handle_phone(text, &phone.id, &|| connected() && link.book.get(&phone.id).is_some());
        rt.after_turn();
        let mut said = reply.text;
        if reply.pending.is_some() {
            said = format!("{} Approve it on your PC.", said.trim());
        }
        AskReply { text: said, ok: !reply.halted && reply.pending.is_none() && !kratos_actions::intent::is_consent(text) }
    }

    fn gone(&self, phone: &Device) {
        if let Some(rt) = self.rt.upgrade() {
            rt.agent.stop_phone(&phone.id);
        }
    }

    fn cancel(&self, phone: &Device) {
        if let Some(rt) = self.rt.upgrade() {
            rt.bus.feed(FeedKind::Safety, "Stop", format!("From {}", phone.name), Some(true), None);
            Self::stop_task(&rt);
        }
    }

    fn hard_stop(&self, phone: &Device) {
        if let Some(rt) = self.rt.upgrade() {
            rt.hard_stop(&format!("Hard stop from {}", phone.name));
        }
    }

    fn state(&self) -> State {
        match (self.rt.upgrade(), self.link.upgrade()) {
            (Some(rt), Some(link)) => state_of(&rt, &link),
            _ => State::default(),
        }
    }

    fn screen(&self, phone: &Device) -> Option<Result<Shot, String>> {
        let rt = self.rt.upgrade()?;
        if !rt.live_config().phone.allow_screen {
            return None;
        }
        // said before the picture is taken, so it is never silent
        let line = format!("{} is looking at your screen.", phone.name);
        rt.bus.toast(ToastLevel::Info, line.clone());
        rt.bus.feed(FeedKind::Safety, "Screen shared", line, Some(true), None);
        Some(shot(&rt))
    }

    fn clip_get(&self, phone: &Device) -> Option<Result<String, String>> {
        let rt = self.open_clipboard()?;
        let read = rt.engine.ctx.hooks.system_control("clipboard", &json!({ "op": "get" })).map_err(|e| e.to_string());
        let (line, ok) = clipboard_line(&phone.name, "read your clipboard", read.is_ok());
        rt.bus.feed(FeedKind::Safety, "Clipboard shared", line, Some(ok), None);
        Some(read.map(|v| v.get("text").and_then(Value::as_str).unwrap_or_default().to_string()))
    }

    fn clip_set(&self, phone: &Device, text: &str) -> Option<Result<(), String>> {
        let rt = self.open_clipboard()?;
        let written = rt.engine.ctx.hooks.system_control("clipboard", &json!({ "op": "set", "text": text }));
        let (line, ok) = clipboard_line(&phone.name, "put text on your clipboard", written.is_ok());
        rt.bus.feed(FeedKind::Safety, "Clipboard shared", line, Some(ok), None);
        Some(written.map(drop).map_err(|e| e.to_string()))
    }

    fn urgent(&self, text: &str) -> bool {
        self.rt.upgrade().is_some_and(|rt| rt.safety_word(text).is_some())
    }

    fn phones_changed(&self) {
        if let Some(link) = self.link.upgrade() {
            link.poke(Poke::Phones);
        }
    }
}

/// What the feed says about a phone at the clipboard, and whether it worked.
fn clipboard_line(phone: &str, did: &str, ok: bool) -> (String, bool) {
    (if ok { format!("{phone} {did}.") } else { format!("{phone} asked for the clipboard, but Windows refused.") }, ok)
}

/// The screen without the HUD, at most [`SHOT_WIDTH`] wide, as JPEG.
fn shot(rt: &KratosRuntime) -> Result<Shot, String> {
    let taken = rt.engine.ctx.hooks.capture_screen().map_err(|e| e.to_string())?;
    let bytes = if taken.png.is_empty() {
        return Err("the screen could not be captured".into());
    } else {
        taken.png
    };
    let picture = image::load_from_memory(&bytes).map_err(|_| "the screen picture could not be read".to_string())?;
    let picture =
        if picture.width() > SHOT_WIDTH { picture.resize(SHOT_WIDTH, u32::MAX, image::imageops::FilterType::Triangle) } else { picture };
    let picture = picture.to_rgb8();
    let (width, height) = picture.dimensions();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 72)
        .encode_image(&picture)
        .map_err(|_| "the screen picture could not be encoded".to_string())?;
    Ok(Shot { width, height, jpeg })
}

/// The link as the `phone_link` capability sees it.
struct Port(Weak<PhoneLink>);

impl Port {
    fn link(&self) -> Result<Arc<PhoneLink>, String> {
        self.0.upgrade().ok_or_else(|| "KRATOS is closing".into())
    }
}

impl PhonePort for Port {
    fn may_see_screen(&self) -> bool {
        self.0.upgrade().and_then(|l| l.rt()).is_some_and(|rt| rt.live_config().phone.allow_screen)
    }

    fn may_use_clipboard(&self) -> bool {
        self.0.upgrade().and_then(|l| l.rt()).is_some_and(|rt| rt.live_config().phone.allow_clipboard)
    }

    fn phones(&self) -> Result<Vec<PhoneRow>, String> {
        self.link()?.rows()
    }

    fn send(&self, id: Option<&str>, op: &str, args: Value, cancelled: &dyn Fn() -> bool) -> Result<PhoneAnswer, String> {
        let server = self.link()?.server().ok_or("the phone link is off")?;
        let did = server.call(id, op, args, ANSWER, cancelled).map_err(|e| e.to_string())?;
        Ok(PhoneAnswer { ok: did.ok, text: did.text, data: did.data })
    }

    fn show_pairing(&self) -> String {
        let Ok(link) = self.link() else { return "KRATOS is closing.".into() };
        let said = match link.begin_pairing() {
            Ok(()) => "Pairing is open for five minutes.".into(),
            Err(e) => {
                let broken = lock(&link.error).clone();
                match broken {
                    Some(why) => format!("The phone link does not work, so I cannot pair yet: {}.", why.trim_end_matches('.')),
                    None if link.server().is_none() => "The phone link is off, so I cannot pair yet.".into(),
                    None => format!("I could not make a pairing code: {}.", e.trim_end_matches('.')),
                }
            }
        };
        link.publish(true);
        said
    }

    fn unpair(&self, id: &str) -> Result<bool, String> {
        self.link()?.remove(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::testkit::{config, runtime_with, RecordingHooks};
    use kratos_phone::client::Client;
    use kratos_phone::{PcMessage, PhoneMessage};

    /// A running link on a free loopback port and one paired phone.
    fn linked(dir: &std::path::Path) -> (Arc<KratosRuntime>, Arc<RecordingHooks>, Client, String) {
        let mut cfg = config(dir);
        cfg.phone.enabled = true;
        cfg.phone.port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let port = cfg.phone.port;
        let (rt, hooks, _events) = runtime_with(cfg, dir);
        rt.phone.activate();
        rt.phone.begin_pairing().unwrap();
        let link = rt.phone.view().pairing.expect("a code").link.expose().to_string();
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let (id, key) = Client::pair(addr, &link, "Pixel 9").unwrap();
        let phone = Client::hello(addr, &id, &key, &["battery"]).unwrap();
        (rt, hooks, phone, id)
    }

    fn answer(phone: &mut Client) -> PcMessage {
        phone.recv_until(|m| !matches!(m, PcMessage::State(_) | PcMessage::Event { .. })).unwrap()
    }

    fn ask(phone: &mut Client, id: u64, text: &str) -> (String, bool) {
        phone.send(&PhoneMessage::Ask { id, text: text.into() }).unwrap();
        match answer(phone) {
            PcMessage::Reply { text, ok, .. } => (text, ok),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn off_by_default_nothing_listens() {
        assert_eq!(kratos_phone::PHONE_OPS, kratos_core::phone::OPS);
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _) = runtime_with(config(dir.path()), dir.path());
        rt.phone.activate();
        assert!(!rt.phone.view().listening);
        assert!(rt.phone.begin_pairing().is_err());
    }

    #[test]
    fn over_the_wire_a_phone_can_never_confirm_resume_or_change_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, mut phone, _) = linked(dir.path());
        let toml = || std::fs::read(dir.path().join("kratos.toml")).ok();
        let before = toml();
        rt.gate.set_autopilot(true);
        let (said, ok) = ask(&mut phone, 1, "run command echo hello");
        assert!(!ok && said.contains("Approve it on your PC"), "{said}");
        let card = rt.gate.pending_view().expect("held for the PC even with Autopilot on").id;
        rt.gate.set_autopilot(false);
        let words = ["yes", "confirm", "haan", "do it", "resume", "release hard stop", "turn on autopilot", "turn on full access"];
        for (n, text) in words.iter().enumerate() {
            assert_eq!(ask(&mut phone, 2 + n as u64, text), (APPROVE.to_string(), false), "{text}");
        }
        assert_eq!(rt.gate.pending_view().map(|p| p.id), Some(card));
        assert!(!rt.gate.autopilot());
        assert!(!hooks.calls().iter().any(|c| c.contains("echo hello")), "{:?}", hooks.calls());
        phone.send(&PhoneMessage::HardStop).unwrap();
        phone.recv_until(|m| matches!(m, PcMessage::State(s) if s.halted)).unwrap();
        for (n, text) in ["resume", "release hard stop", "yes"].iter().enumerate() {
            ask(&mut phone, 20 + n as u64, text);
        }
        assert_eq!(rt.gate.mode(), SafetyMode::Stopped);
        assert_eq!(toml(), before, "no setting was written");
        rt.shutdown();
    }

    /// A vault that answers every call with one error.
    struct Vault(fn() -> KratosError);

    impl PlatformHooks for Vault {
        fn system_control(&self, _: &str, _: &Value) -> kratos_core::Result<Value> {
            Err(self.0())
        }
    }

    #[test]
    fn an_empty_vault_means_no_phones_and_a_broken_one_is_an_error() {
        let empty = || KratosError::Other(format!("no DPAPI secret is stored as `{DEVICES_SECRET}`"));
        assert_eq!(VaultStore(Arc::new(Vault(empty))).load(), Ok(Vec::new()));
        let broken = || KratosError::Backend("cannot read the file".into());
        assert!(VaultStore(Arc::new(Vault(broken))).load().is_err());
    }

    #[test]
    fn the_switch_starts_and_stops_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.phone.port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        std::fs::write(dir.path().join("kratos.toml"), toml::to_string(&cfg).unwrap()).unwrap();
        let port = cfg.phone.port;
        let (rt, _, _) = runtime_with(cfg, dir.path());
        rt.phone.activate();
        let reach = || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
        assert!(!reach());
        rt.phone.command(PhoneCommand::Enable(true));
        assert!(rt.phone.view().listening && reach());
        rt.phone.command(PhoneCommand::Enable(false));
        assert!(!rt.phone.view().listening && !reach());
        rt.shutdown();
    }

    #[test]
    fn switching_the_link_off_frees_the_port_while_a_call_still_holds_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, _phone, _) = linked(dir.path());
        let held = rt.phone.server().expect("running");
        let addr = SocketAddr::from(([127, 0, 0, 1], held.addr().port()));
        rt.phone.shutdown();
        assert!(std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
        drop(held);
    }

    #[test]
    fn the_feed_tells_a_refused_clipboard_from_a_shared_one() {
        assert_eq!(clipboard_line("Pixel", "read your clipboard", true), ("Pixel read your clipboard.".into(), true));
        let (line, ok) = clipboard_line("Pixel", "read your clipboard", false);
        assert!(!ok && !line.contains("read your clipboard"), "{line}");
    }

    #[test]
    fn screen_and_clipboard_are_closed_until_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, hooks, mut phone, _) = linked(dir.path());
        for (message, code) in [(PhoneMessage::Screen { id: 1 }, "screen_off"), (PhoneMessage::ClipGet { id: 2 }, "clipboard_off")] {
            phone.send(&message).unwrap();
            assert!(matches!(answer(&mut phone), PcMessage::Error { code: c, .. } if c == code), "{code}");
        }
        assert!(!hooks.calls().iter().any(|c| c == "sys:capture_screen" || c == "sys:clipboard"), "{:?}", hooks.calls());
        rt.shutdown();
    }

    #[test]
    fn the_capability_reaches_the_phone_and_removing_it_ends_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let (rt, _, mut phone, id) = linked(dir.path());
        let answering = std::thread::spawn(move || {
            let PcMessage::Do { id, op, .. } = answer(&mut phone) else { panic!("no do") };
            assert_eq!(op, "battery");
            let did = PhoneMessage::Did { id, ok: true, text: "73%".into(), data: json!({ "level": 73 }) };
            phone.send(&did).unwrap();
            assert_eq!(answer(&mut phone), PcMessage::Unpaired);
        });
        // the hi may still be on its way
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !rt.phone.view().phones.iter().any(|p| p.online) {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = rt.engine.invoke("phone_link", &json!({ "op": "battery" }));
        assert!(out.ok && out.summary.contains("73"), "{}", out.summary);
        assert!(rt.phone.remove(&id).unwrap());
        answering.join().unwrap();
        assert!(rt.phone.view().phones.is_empty());
        rt.shutdown();
    }
}
