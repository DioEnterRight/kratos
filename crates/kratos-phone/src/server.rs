//! The link server: one thread that sleeps in the network stack, a handshake
//! nobody without a key gets past, and one task per connected phone.

use crate::crypto::{b64, random, unb64, Ephemeral, FrameKey, Hellos, Secret};
use crate::gate::{Gate, Rules, Wire};
use crate::message::{EventKind, Key, PcHandshake, PcMessage, PhoneHandshake, PhoneMessage, State};
use crate::pairing::{allowed_host, link_hosts, new_id, pairing_link, Offer, Pairing, PAIRING_TTL};
use crate::store::{clean_name, Device, DeviceBook};
use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, Semaphore};
use tokio::time::{sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const VERSION: u32 = 1;
const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Text that still fits a frame after JSON escaping.
const MAX_TEXT: usize = 512 * 1024;
/// Characters in one `ask`.
const MAX_ASK: usize = 4000;
/// Device and pairing ids.
const MAX_ID: usize = 64;
/// Every frame before authentication is at most this long.
const MAX_HELLO: usize = 2048;
/// Said when the PC keeps its clipboard to itself.
const CLIPBOARD_OFF: &str = "Phones may not use this clipboard. Allow it on the PC.";
/// Requests one phone may have running, over all its connections (cancel,
/// hard stop and safety words are not counted).
const MAX_REQUESTS: usize = 4;

/// Deadlines and limits. The defaults are the protocol's.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub handshake: Duration,
    pub silence: Duration,
    /// At most one state push per phone in this time.
    pub state_every: Duration,
    pub phones: usize,
    /// Handshakes in flight, over all addresses and per address. When all are
    /// taken, the oldest one from an address with no paired phone is dropped.
    pub handshakes: usize,
    pub handshakes_per_ip: usize,
    /// Failed handshakes per address within `penalty` before it is ignored for `penalty`.
    pub failures: u32,
    pub penalty: Duration,
    /// The longest a pairing code may live; only a test server raises it.
    pub pairing_ttl: Duration,
    /// Let a pairing link name this computer itself (tests).
    pub loopback_hosts: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(10),
            silence: Duration::from_secs(60),
            state_every: Duration::from_secs(2),
            phones: 8,
            handshakes: 8,
            handshakes_per_ip: 3,
            failures: 8,
            penalty: Duration::from_secs(60),
            pairing_ttl: PAIRING_TTL,
            loopback_hosts: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskReply {
    pub text: String,
    pub ok: bool,
}

/// One look at the PC's screen.
#[derive(Debug, Clone)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// What a paired phone may ask of this PC. Called on worker threads, never on
/// the network thread. There is deliberately no way to confirm an action,
/// release a hard stop or change a setting.
pub trait LinkHost: Send + Sync + 'static {
    /// `connected` turns false once the phone has left, was removed or sent a
    /// stop after this: work that has not started yet must then not start.
    fn ask(&self, phone: &Device, text: &str, connected: &dyn Fn() -> bool) -> AskReply;
    fn cancel(&self, phone: &Device);
    fn hard_stop(&self, phone: &Device);
    fn state(&self) -> State;
    /// `None` when phones may not see the screen.
    fn screen(&self, phone: &Device) -> Option<Result<Shot, String>>;
    /// `None` when phones may not use the clipboard.
    fn clip_get(&self, phone: &Device) -> Option<Result<String, String>>;
    fn clip_set(&self, phone: &Device, text: &str) -> Option<Result<(), String>>;
    /// A phone paired, connected, left or was renamed. Must return quickly.
    fn phones_changed(&self) {}
    /// This `ask` must never wait behind other work (a safety word).
    fn urgent(&self, _text: &str) -> bool {
        false
    }
    /// The PC removed this phone, or it disconnected (not merely reconnected),
    /// or the link is closing: stop what it started.
    fn gone(&self, _phone: &Device) {}
}

/// A phone's answer to a `do`.
#[derive(Debug, Clone, PartialEq)]
pub struct Did {
    pub ok: bool,
    pub text: String,
    pub data: Value,
}

/// Why a phone did nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// No such phone is connected.
    Offline,
    /// The phone does not support this op.
    Unsupported,
    Timeout,
    /// The caller gave up (Stop).
    Cancelled,
    /// The link dropped or is saturated.
    Lost,
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Offline => "no phone is connected right now",
            Self::Unsupported => "this phone cannot do that",
            Self::Timeout => "the phone did not answer in time",
            Self::Cancelled => "stopped",
            Self::Lost => "the link to the phone dropped",
        })
    }
}

impl std::error::Error for CallError {}

/// A paired phone as the HUD and the capability list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
}

enum Out {
    Message(PcMessage),
    State {
        state: State,
        now: bool,
    },
    Do {
        op: String,
        args: Value,
        reply: std_mpsc::Sender<Did>,
    },
    /// The PC removed this phone.
    Unpaired,
    /// The same phone connected again.
    Replaced,
}

struct Live {
    serial: u64,
    tx: mpsc::Sender<Out>,
    /// Supported `do` ops; `None` until the phone said hi.
    can: Option<Vec<String>>,
}

/// Work that must not queue behind a phone's requests.
type Job = Box<dyn FnOnce() + Send>;

/// Control jobs that may wait; more are dropped.
const CONTROL_QUEUE: usize = 64;

/// One job of each kind per phone may be waiting or running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Control {
    Hi,
    Cancel,
    HardStop,
    Urgent,
}

struct Shared {
    host: Arc<dyn LinkHost>,
    book: Arc<DeviceBook>,
    pc_name: String,
    limits: Limits,
    offer: Mutex<Option<Offer>>,
    live: Mutex<HashMap<String, Live>>,
    gate: Mutex<Gate>,
    /// Request slots by device id: reconnecting does not buy more.
    slots: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Stops each phone has asked for, by device id.
    stops: Mutex<HashMap<String, Arc<AtomicU64>>>,
    /// Stop, hard stop and hello run here, on their own thread.
    control: std_mpsc::SyncSender<Job>,
    pending: Mutex<HashSet<(String, Control)>>,
    serial: AtomicU64,
    stop: watch::Sender<bool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn admit(&self, ip: IpAddr) -> Option<(u64, oneshot::Receiver<()>)> {
        let l = &self.limits;
        let rules = Rules { slots: l.handshakes, per_ip: l.handshakes_per_ip, failures: l.failures, penalty: l.penalty };
        lock(&self.gate).admit(ip, rules)
    }

    fn slots(&self, id: &str) -> Arc<Semaphore> {
        lock(&self.slots).entry(id.to_string()).or_insert_with(|| Arc::new(Semaphore::new(MAX_REQUESTS))).clone()
    }

    fn stops(&self, id: &str) -> Arc<AtomicU64> {
        lock(&self.stops).entry(id.to_string()).or_default().clone()
    }

    /// Queue work that may not be dropped (stopping what a lost phone ran):
    /// it comes from this PC or one per connection, so it cannot pile up.
    fn must_run(&self, job: impl FnOnce() + Send + 'static) {
        if let Err(std_mpsc::TrySendError::Full(job)) = self.control.try_send(Box::new(job)) {
            std::thread::spawn(job);
        }
    }

    /// The key a hello may use, or the protocol's error code.
    fn key_for(&self, mode: &str, id: &str) -> Result<Secret, &'static str> {
        match mode {
            "pair" => match lock(&self.offer).as_ref().filter(|o| o.id == id) {
                Some(offer) if offer.live() => Ok(offer.secret.clone()),
                Some(_) => Err("expired"),
                None => Err("unknown"),
            },
            "device" => {
                // a store that cannot be read is "try later", never "you are not paired"
                let device = self.book.find(id).map_err(|_| "busy")?.ok_or("unknown")?;
                let live = lock(&self.live);
                if live.len() >= self.limits.phones && !live.contains_key(id) {
                    return Err("busy");
                }
                Ok(device.key)
            }
            _ => Err("auth"),
        }
    }

    /// Spend the offer: only the first phone that proved the secret gets it.
    fn spend_offer(&self, id: &str) -> bool {
        match lock(&self.offer).as_mut().filter(|o| o.id == id && o.live()) {
            Some(offer) => {
                offer.used = true;
                true
            }
            None => false,
        }
    }
}

/// A running link. Dropping it closes every connection and the port.
pub struct LinkServer {
    shared: Arc<Shared>,
    addr: SocketAddr,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl LinkServer {
    /// Bind `addr` and serve paired phones until the server is dropped.
    pub fn start(addr: SocketAddr, pc_name: &str, host: Arc<dyn LinkHost>, book: Arc<DeviceBook>, limits: Limits) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        // read the keys now, not inside the first handshake on the network thread
        if let Err(e) = book.list() {
            tracing::warn!("paired phones cannot be read: {e}");
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .max_blocking_threads(limits.phones * (MAX_REQUESTS + 2))
            .thread_keep_alive(Duration::from_secs(5))
            .thread_name("kratos-phone-work")
            .build()?;
        let (stop, stopped) = watch::channel(false);
        let (control, jobs) = std_mpsc::sync_channel::<Job>(CONTROL_QUEUE);
        // ends when the last connection has let go of the server
        std::thread::Builder::new().name("kratos-phone-control".into()).spawn(move || jobs.into_iter().for_each(|job| job()))?;
        let shared = Arc::new(Shared {
            host,
            book,
            pc_name: pc_name.to_string(),
            limits,
            offer: Mutex::default(),
            live: Mutex::default(),
            gate: Mutex::default(),
            slots: Mutex::default(),
            stops: Mutex::default(),
            control,
            pending: Mutex::default(),
            serial: AtomicU64::new(1),
            stop,
        });
        let served = shared.clone();
        let thread = std::thread::Builder::new().name("kratos-phone".into()).spawn(move || {
            runtime.block_on(accept_loop(listener, served, stopped));
            // a request still running on a worker thread must not hold up the exit
            runtime.shutdown_background();
        })?;
        tracing::info!(%addr, "phone link listening");
        Ok(Self { shared, addr, thread: Mutex::new(Some(thread)) })
    }

    /// Close every connection and the port, even while others still hold this
    /// server (a `do` in flight).
    pub fn stop(&self) {
        let _ = self.shared.stop.send(true);
        let thread = lock(&self.thread).take();
        if let Some(thread) = thread {
            // returns within a moment: the network thread never waits for a request
            let _ = thread.join();
            tracing::info!(addr = %self.addr, "phone link closed");
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Offer a new pairing code (the previous one dies).
    pub fn begin_pairing(&self, hosts: &[String], ttl: Duration) -> Result<Pairing, String> {
        let offer = Offer::new(ttl.min(self.shared.limits.pairing_ttl)).map_err(|e| e.to_string())?;
        let hosts = link_hosts(hosts, self.shared.limits.loopback_hosts);
        let link = pairing_link(&offer.id, &offer.secret, self.addr.port(), &hosts, &self.shared.pc_name);
        let shown = Pairing { id: offer.id.clone(), link, expires: offer.expires };
        *lock(&self.shared.offer) = Some(offer);
        Ok(shown)
    }

    /// Kill the pairing code (the sheet closed).
    pub fn end_pairing(&self) {
        *lock(&self.shared.offer) = None;
    }

    /// The current pairing code can still be scanned.
    pub fn pairing_live(&self) -> bool {
        lock(&self.shared.offer).as_ref().is_some_and(Offer::live)
    }

    /// Connected phones that said hi.
    pub fn online(&self) -> Vec<String> {
        lock(&self.shared.live).iter().filter(|(_, l)| l.can.is_some()).map(|(id, _)| id.clone()).collect()
    }

    pub fn phones(&self) -> Result<Vec<PhoneInfo>, String> {
        let online = self.online();
        let info = |d: Device| PhoneInfo { online: online.contains(&d.id), id: d.id, name: d.name, platform: d.platform };
        Ok(self.shared.book.list()?.into_iter().map(info).collect())
    }

    /// Forget a phone; a connected one is told and dropped, and what it
    /// started is stopped.
    pub fn unpair(&self, id: &str) -> Result<bool, String> {
        let device = self.shared.book.get(id);
        let removed = self.shared.book.remove(id)?;
        if let Some(device) = device.filter(|_| removed) {
            lock(&self.shared.slots).remove(id);
            lock(&self.shared.stops).remove(id);
            let host = self.shared.host.clone();
            self.shared.must_run(move || host.gone(&device));
        }
        if let Some(live) = lock(&self.shared.live).remove(id) {
            // a full queue loses the notice, not the disconnect: `serve` checks its registration
            let _ = live.tx.try_send(Out::Unpaired);
        }
        Ok(removed)
    }

    /// Push the state to every phone (skipped where nothing changed).
    pub fn push_state(&self, state: &State) {
        self.send_all(|| Out::State { state: state.clone(), now: false });
    }

    /// Show a notification on every connected phone.
    pub fn event(&self, kind: EventKind, title: &str, text: &str) {
        self.send_all(|| Out::Message(PcMessage::Event { kind, title: title.into(), text: text.into() }));
    }

    fn send_all(&self, out: impl Fn() -> Out) {
        for live in lock(&self.shared.live).values().filter(|l| l.can.is_some()) {
            let _ = live.tx.try_send(out());
        }
    }

    /// Ask a phone to do something and wait for its answer. `id` picks one
    /// phone, otherwise the one that connected last and supports `op`.
    /// `cancelled` is asked while waiting.
    pub fn call(&self, id: Option<&str>, op: &str, args: Value, wait: Duration, cancelled: &dyn Fn() -> bool) -> Result<Did, CallError> {
        let (reply, answer) = std_mpsc::channel();
        {
            let live = lock(&self.shared.live);
            let mut phones: Vec<&Live> =
                live.iter().filter(|(k, l)| l.can.is_some() && id.is_none_or(|id| id == *k)).map(|(_, l)| l).collect();
            if phones.is_empty() {
                return Err(CallError::Offline);
            }
            phones.retain(|l| l.can.as_ref().is_some_and(|can| can.iter().any(|c| c == op)));
            let phone = phones.into_iter().max_by_key(|l| l.serial).ok_or(CallError::Unsupported)?;
            phone.tx.try_send(Out::Do { op: op.into(), args, reply }).map_err(|_| CallError::Lost)?;
        }
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match answer.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(did) => return Ok(did),
                Err(std_mpsc::RecvTimeoutError::Disconnected) => return Err(CallError::Lost),
                Err(std_mpsc::RecvTimeoutError::Timeout) if cancelled() => return Err(CallError::Cancelled),
                Err(std_mpsc::RecvTimeoutError::Timeout) if left.is_zero() => return Err(CallError::Timeout),
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Drop for LinkServer {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn accept_loop(listener: std::net::TcpListener, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let listener = match TcpListener::from_std(listener) {
        Ok(l) => l,
        Err(e) => return tracing::error!("phone link cannot listen: {e}"),
    };
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    // a stranger from outside this network, or no free slot: dropped here
                    if let Some(slot) = local_peer(peer.ip()).then(|| shared.admit(peer.ip())).flatten() {
                        tokio::spawn(connection(stream, peer.ip(), slot, shared.clone()));
                    }
                }
                Err(e) => {
                    tracing::debug!("phone link accept: {e}");
                    sleep(Duration::from_millis(250)).await;
                }
            },
        }
    }
    // let the connections say goodbye, but not for long
    drop(listener);
    let _ = timeout(Duration::from_millis(300), async {
        while !lock(&shared.live).is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

/// An address of this network (or this computer).
fn local_peer(ip: IpAddr) -> bool {
    allowed_host(&ip.to_canonical().to_string(), true)
}

type Socket = WebSocketStream<Wire>;

/// The connection is over; the reason was sent or does not matter.
struct Gone;

/// An authenticated socket.
struct Session {
    ws: Socket,
    seal: FrameKey,
    open: FrameKey,
}

impl Session {
    async fn send(&mut self, message: &PcMessage) -> Result<(), Gone> {
        let mut plain = serde_json::to_vec(message).map_err(|_| Gone)?;
        if plain.len() + 16 > MAX_FRAME {
            tracing::warn!("a message for a phone was over 4 MiB");
            // the phone is waiting for this id: tell it instead of going quiet
            let id = match message {
                PcMessage::Reply { id, .. } | PcMessage::Screen { id, .. } | PcMessage::Clip { id, .. } => Some(*id),
                _ => None,
            };
            plain = serde_json::to_vec(&PcMessage::error(id, "too_large", "that does not fit one message")).map_err(|_| Gone)?;
        }
        let frame = self.seal.seal(&plain).map_err(|_| Gone)?;
        // a phone that stopped reading must not pin this task
        match timeout(Duration::from_secs(15), self.ws.send(Message::Binary(frame.into()))).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(Gone),
        }
    }

    /// The message in a frame; `None` for WebSocket pings. Unreadable JSON
    /// counts as an unknown message.
    fn read(&mut self, frame: Message) -> Result<Option<PhoneMessage>, Gone> {
        match frame {
            Message::Binary(sealed) => {
                let plain = self.open.open(&sealed).map_err(|_| Gone)?;
                Ok(Some(serde_json::from_slice(&plain).unwrap_or(PhoneMessage::Unknown)))
            }
            Message::Ping(_) | Message::Pong(_) => Ok(None),
            _ => Err(Gone),
        }
    }

    /// Close, then drain, so the last message is not lost to a reset.
    async fn close(mut self) {
        let _ = timeout(Duration::from_secs(2), async {
            let _ = self.ws.close(None).await;
            while let Some(Ok(_)) = self.ws.next().await {}
        })
        .await;
    }
}

async fn connection(stream: TcpStream, ip: IpAddr, (slot, evicted): (u64, oneshot::Receiver<()>), shared: Arc<Shared>) {
    let done = tokio::select! {
        done = timeout(shared.limits.handshake, handshake(stream, &shared)) => done,
        _ = evicted => return,
    };
    let ok = matches!(done, Ok(Ok(_)));
    lock(&shared.gate).done(slot, ok);
    match done {
        Ok(Ok((session, mode, id))) if mode == "pair" => pair(session, &id, &shared).await,
        Ok(Ok((session, _, id))) => serve(session, &id, &shared).await,
        _ => tracing::debug!(%ip, "phone link handshake refused"),
    }
}

/// Phones send no `Origin`; a web page always does, so no page can reach this.
#[allow(clippy::result_large_err)] // the callback type is tungstenite's
fn only_link(request: &Request, response: Response) -> Result<Response, ErrorResponse> {
    let status = if request.headers().contains_key("origin") {
        StatusCode::FORBIDDEN
    } else if request.uri().path() != "/link" {
        StatusCode::NOT_FOUND
    } else {
        return Ok(response);
    };
    let mut refused = ErrorResponse::new(None);
    *refused.status_mut() = status;
    Err(refused)
}

async fn next_text<T: serde::de::DeserializeOwned>(ws: &mut Socket) -> Result<T, Gone> {
    match ws.next().await {
        Some(Ok(Message::Text(text))) if text.len() <= MAX_HELLO => serde_json::from_str(&text).map_err(|_| Gone),
        _ => Err(Gone),
    }
}

async fn send_text(ws: &mut Socket, message: &PcHandshake) -> Result<(), Gone> {
    let text = serde_json::to_string(message).map_err(|_| Gone)?;
    ws.send(Message::Text(text.into())).await.map_err(|_| Gone)
}

/// Tell the phone why and hang up.
async fn refuse<T>(mut ws: Socket, code: &str) -> Result<T, Gone> {
    let _ = send_text(&mut ws, &PcHandshake::Error { code: code.into() }).await;
    let _ = ws.close(None).await;
    Err(Gone)
}

async fn handshake(stream: TcpStream, shared: &Shared) -> Result<(Session, String, String), Gone> {
    let _ = stream.set_nodelay(true);
    let config = |limit| {
        WebSocketConfig::default()
            .read_buffer_size(16 * 1024)
            .write_buffer_size(0)
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit))
    };
    let small = Some(config(MAX_HELLO));
    let mut ws = tokio_tungstenite::accept_hdr_async_with_config(Wire::new(stream), only_link, small).await.map_err(|_| Gone)?;
    let PhoneHandshake::Hello { v, mode, id, epk, n } = next_text(&mut ws).await? else { return Err(Gone) };
    if v != VERSION {
        return refuse(ws, "version").await;
    }
    if id.len() > MAX_ID {
        return refuse(ws, "unknown").await;
    }
    let psk = match shared.key_for(&mode, &id) {
        Ok(key) => key,
        Err(code) => return refuse(ws, code).await,
    };
    let (Ok(phone_key), Ok(phone_nonce)) = (unb64(&epk), unb64(&n)) else { return refuse(ws, "auth").await };
    let own = Ephemeral::generate().map_err(|_| Gone)?;
    let pc_key = own.public;
    let pc_nonce = random().map_err(|_| Gone)?;
    let hellos = Hellos { mode: &mode, id: &id, phone_key: &phone_key, phone_nonce: &phone_nonce, pc_key: &pc_key, pc_nonce: &pc_nonce };
    let Ok(keys) = own.agree(&phone_key, &psk, &hellos.transcript()) else { return refuse(ws, "auth").await };
    send_text(&mut ws, &PcHandshake::Hello { v: VERSION, epk: b64(&pc_key), n: b64(&pc_nonce), mac: keys.pc_mac() }).await?;
    let PhoneHandshake::Auth { mac } = next_text(&mut ws).await? else { return Err(Gone) };
    if keys.verify_phone(&mac).is_err() {
        return refuse(ws, "auth").await;
    }
    let seal = FrameKey::new(&keys.pc_to_phone).map_err(|_| Gone)?;
    let open = FrameKey::new(&keys.phone_to_pc).map_err(|_| Gone)?;
    // the key is proven: full-size frames from here on
    let mut wire = ws.into_inner();
    let early = wire.authenticated().ok_or(Gone)?;
    let ws = WebSocketStream::from_partially_read(wire, early, Role::Server, Some(config(MAX_FRAME))).await;
    Ok((Session { ws, seal, open }, mode, id))
}

/// Mode `pair`: hand out a device key once, then close.
async fn pair(mut session: Session, id: &str, shared: &Arc<Shared>) {
    let Ok(Some(Ok(frame))) = timeout(shared.limits.handshake, session.ws.next()).await else { return };
    let answer = match session.read(frame) {
        Ok(Some(PhoneMessage::Pair { name, platform, .. })) => enroll(id, &name, &platform, shared).await,
        Ok(_) => PcMessage::error(None, "bad_request", "expected the pairing request"),
        Err(Gone) => return,
    };
    let paired = matches!(answer, PcMessage::Paired { .. });
    if session.send(&answer).await.is_ok() {
        session.close().await;
    }
    if paired {
        shared.host.phones_changed();
    }
}

async fn enroll(id: &str, name: &str, platform: &str, shared: &Arc<Shared>) -> PcMessage {
    if !shared.spend_offer(id) {
        return PcMessage::error(None, "expired", "this pairing code was used or expired");
    }
    let made = new_id('d').and_then(|id| Ok((id, Secret::random()?)));
    let Ok((device_id, key)) = made else { return PcMessage::error(None, "storage", "no random numbers available") };
    let device = Device { id: device_id, key, name: clean_name(name), platform: clean_platform(platform) };
    let (book, stored) = (shared.book.clone(), device.clone());
    match tokio::task::spawn_blocking(move || book.add(stored)).await {
        Ok(Ok(())) => {
            tracing::info!(id = %device.id, "phone paired");
            PcMessage::Paired { id: device.id, key: Key(b64(&device.key.0)), name: shared.pc_name.clone() }
        }
        Ok(Err(e)) => PcMessage::error(None, "storage", e),
        Err(_) => PcMessage::error(None, "storage", "the PC could not store the phone"),
    }
}

fn clean_platform(raw: &str) -> String {
    if raw.eq_ignore_ascii_case("ios") { "ios" } else { "android" }.into()
}

/// Mode `device`: serve one phone until it leaves, goes silent or is removed.
async fn serve(mut session: Session, id: &str, shared: &Arc<Shared>) {
    let serial = shared.serial.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel(32);
    let mut stop = shared.stop.subscribe();
    let registered = {
        let mut live = lock(&shared.live);
        // removed while the handshake ran, or the server is closing
        if shared.book.get(id).is_none() || *stop.borrow_and_update() {
            return;
        }
        // handshakes run side by side, so the cap is decided here
        if live.len() >= shared.limits.phones && !live.contains_key(id) {
            None
        } else {
            // the phone came back before its old connection timed out
            if let Some(old) = live.insert(id.to_string(), Live { serial, tx: tx.clone(), can: None }) {
                let _ = old.tx.try_send(Out::Replaced);
            }
            Some(())
        }
    };
    if registered.is_none() {
        let _ = session.send(&PcMessage::error(None, "busy", "too many phones are connected")).await;
        return session.close().await;
    }
    let mut phone = Phone {
        id: id.to_string(),
        serial,
        tx,
        requests: shared.slots(id),
        stops: shared.stops(id),
        calls: BTreeMap::new(),
        next_call: 1,
        sent: None,
        sent_at: None,
        waiting: None,
        greeted: false,
        shared: shared.clone(),
    };
    let silence = shared.limits.silence;
    let quiet = sleep(silence);
    tokio::pin!(quiet);
    loop {
        let push_at = phone.waiting.as_ref().and(phone.sent_at).map(|at| tokio::time::Instant::from_std(at + shared.limits.state_every));
        let done = tokio::select! {
            frame = session.ws.next() => {
                match frame {
                    Some(Ok(frame)) => match session.read(frame) {
                        // only a sealed frame proves the phone is still there
                        Ok(Some(message)) => {
                            quiet.as_mut().reset(tokio::time::Instant::now() + silence);
                            phone.take(message, &mut session).await.is_err()
                        }
                        Ok(None) => false,
                        Err(Gone) => true,
                    },
                    _ => true,
                }
            }
            // never `None`: `phone` holds a sender
            Some(out) = rx.recv() => phone.put(out, &mut session).await.is_err(),
            _ = sleep_until(push_at.unwrap_or_else(tokio::time::Instant::now)), if push_at.is_some() => {
                match phone.waiting.take() {
                    Some(state) => phone.send_state(state, &mut session).await.is_err(),
                    None => false,
                }
            }
            _ = &mut quiet => true,
            _ = stop.changed() => true,
        };
        // the notice of a removal or a replacement is still in the queue: let it out first
        if done || (rx.is_empty() && !phone.registered()) {
            break;
        }
    }
    let was_live = {
        let mut live = lock(&shared.live);
        live.get(id).is_some_and(|l| l.serial == serial) && live.remove(id).is_some()
    };
    drop(phone);
    // reported before the goodbye: a closing server does not wait for that
    if was_live {
        if let Some(device) = shared.book.get(id) {
            let host = shared.host.clone();
            shared.must_run(move || host.gone(&device));
        }
        shared.host.phones_changed();
    }
    session.close().await;
}

struct Phone {
    id: String,
    serial: u64,
    tx: mpsc::Sender<Out>,
    requests: Arc<Semaphore>,
    /// Counted here, on the network thread, in the order the frames came: the
    /// stop itself runs elsewhere and may overtake the `ask` before it.
    stops: Arc<AtomicU64>,
    /// `do` calls waiting for their `did`.
    calls: BTreeMap<u64, std_mpsc::Sender<Did>>,
    next_call: u64,
    sent: Option<State>,
    sent_at: Option<Instant>,
    /// A newer state held back by the push limit.
    waiting: Option<State>,
    /// This connection has said hi.
    greeted: bool,
    shared: Arc<Shared>,
}

impl Phone {
    /// This connection is still the phone's current one (not removed, not replaced).
    fn registered(&self) -> bool {
        lock(&self.shared.live).get(&self.id).is_some_and(|l| l.serial == self.serial)
    }

    /// Run a host call on a worker thread; its answer goes out through the
    /// connection's own queue, so a long one never blocks a ping or a cancel.
    /// Nothing runs for a phone that was removed meanwhile.
    fn work(&self, call: impl FnOnce(&dyn LinkHost, &Device) -> Out + Send + 'static) {
        let (tx, host, book, id) = (self.tx.clone(), self.shared.host.clone(), self.shared.book.clone(), self.id.clone());
        tokio::spawn(async move {
            let run = tokio::task::spawn_blocking(move || book.get(&id).map(|device| call(host.as_ref(), &device)));
            if let Ok(Some(out)) = run.await {
                let _ = tx.send(out).await;
            }
        });
    }

    /// [`Self::work`] on the control thread, which no request can fill up.
    /// `false` if one of this kind is already on its way.
    fn control(&self, kind: Control, call: impl FnOnce(&dyn LinkHost, &Device) -> Out + Send + 'static) -> bool {
        let Some(device) = self.shared.book.get(&self.id) else { return false };
        let key = (self.id.clone(), kind);
        if !lock(&self.shared.pending).insert(key.clone()) {
            return false;
        }
        let (tx, shared, queued) = (self.tx.clone(), self.shared.clone(), key.clone());
        let job: Job = Box::new(move || {
            let out = call(shared.host.as_ref(), &device);
            lock(&shared.pending).remove(&queued);
            // never wait here: a phone that reads nothing must not delay the next stop
            let _ = tx.try_send(out);
        });
        if self.shared.control.try_send(job).is_err() {
            lock(&self.shared.pending).remove(&key);
            return false;
        }
        true
    }

    /// [`Self::work`] for a numbered request, limited per phone.
    async fn request(
        &self,
        id: u64,
        session: &mut Session,
        call: impl FnOnce(&dyn LinkHost, &Device) -> PcMessage + Send + 'static,
    ) -> Result<(), Gone> {
        let Ok(permit) = self.requests.clone().try_acquire_owned() else {
            return session.send(&PcMessage::error(Some(id), "busy", "too many requests at once")).await;
        };
        self.work(move |host, device| {
            let _permit = permit;
            Out::Message(call(host, device))
        });
        Ok(())
    }

    /// Do something, then send the state it left behind.
    fn then_state(&self, kind: Control, call: impl FnOnce(&dyn LinkHost, &Device) + Send + 'static) {
        self.control(kind, |host, device| {
            call(host, device);
            Out::State { state: host.state(), now: true }
        });
    }

    async fn take(&mut self, message: PhoneMessage, session: &mut Session) -> Result<(), Gone> {
        match message {
            PhoneMessage::Ping => session.send(&PcMessage::Pong).await,
            PhoneMessage::Hi { name, platform, can, .. } => {
                // sent again whenever the owner changes what the PC may do there
                if let Some(live) = lock(&self.shared.live).get_mut(&self.id).filter(|l| l.serial == self.serial) {
                    live.can = Some(can.into_iter().filter(|op| crate::PHONE_OPS.contains(&op.as_str())).collect());
                }
                // the rest once per connection: it writes to the vault
                if std::mem::replace(&mut self.greeted, true) {
                    return Ok(());
                }
                let book = self.shared.book.clone();
                self.then_state(Control::Hi, move |host, device| {
                    if let Err(e) = book.rename(&device.id, &clean_name(&name), &clean_platform(&platform)) {
                        tracing::warn!("phone name not stored: {e}");
                    }
                    host.phones_changed();
                });
                Ok(())
            }
            PhoneMessage::Cancel => {
                self.stops.fetch_add(1, Ordering::SeqCst);
                self.then_state(Control::Cancel, |host, device| host.cancel(device));
                Ok(())
            }
            PhoneMessage::HardStop => {
                self.stops.fetch_add(1, Ordering::SeqCst);
                self.then_state(Control::HardStop, |host, device| host.hard_stop(device));
                Ok(())
            }
            PhoneMessage::Ask { id, text } if text.chars().count() > MAX_ASK => {
                session.send(&PcMessage::error(Some(id), "too_large", "that text is too long")).await
            }
            PhoneMessage::Ask { id, text } => {
                let urgent = self.shared.host.urgent(&text);
                if urgent {
                    self.stops.fetch_add(1, Ordering::SeqCst);
                }
                let (shared, phone, stops) = (self.shared.clone(), self.id.clone(), self.stops.clone());
                let asked_at = stops.load(Ordering::SeqCst);
                let answer = move |host: &dyn LinkHost, device: &Device| {
                    let connected = || stops.load(Ordering::SeqCst) == asked_at && lock(&shared.live).contains_key(&phone);
                    let AskReply { text, ok } = host.ask(device, &text, &connected);
                    PcMessage::Reply { id, text, ok }
                };
                if urgent {
                    if !self.control(Control::Urgent, move |host, device| Out::Message(answer(host, device))) {
                        return session.send(&PcMessage::error(Some(id), "busy", "still stopping")).await;
                    }
                    return Ok(());
                }
                self.request(id, session, answer).await
            }
            PhoneMessage::Screen { id } => {
                self.request(id, session, move |host, device| match host.screen(device) {
                    None => PcMessage::error(Some(id), "screen_off", "Phones may not see this screen. Allow it on the PC."),
                    Some(Ok(shot)) => PcMessage::Screen {
                        id,
                        w: shot.width,
                        h: shot.height,
                        jpeg: base64::engine::general_purpose::STANDARD.encode(shot.jpeg),
                    },
                    Some(Err(e)) => PcMessage::error(Some(id), "failed", e),
                })
                .await
            }
            PhoneMessage::ClipSet { id, text } if text.len() > MAX_TEXT => {
                session.send(&PcMessage::error(Some(id), "too_large", "that text is too long")).await
            }
            PhoneMessage::ClipSet { id, text } => {
                self.request(id, session, move |host, device| match host.clip_set(device, &text) {
                    None => PcMessage::error(Some(id), "clipboard_off", CLIPBOARD_OFF),
                    Some(Ok(())) => PcMessage::Ok { id },
                    Some(Err(e)) => PcMessage::error(Some(id), "failed", e),
                })
                .await
            }
            PhoneMessage::ClipGet { id } => {
                self.request(id, session, move |host, device| match host.clip_get(device) {
                    None => PcMessage::error(Some(id), "clipboard_off", CLIPBOARD_OFF),
                    Some(Ok(text)) if text.len() > MAX_TEXT => PcMessage::error(Some(id), "too_large", "the PC clipboard is too large"),
                    Some(Ok(text)) => PcMessage::Clip { id, text },
                    Some(Err(e)) => PcMessage::error(Some(id), "failed", e),
                })
                .await
            }
            PhoneMessage::Did { id, ok, text, data } => {
                if let Some(reply) = self.calls.remove(&id) {
                    let _ = reply.send(Did { ok, text, data });
                }
                Ok(())
            }
            // pairing belongs to mode `pair`; newer message types are ignored
            PhoneMessage::Pair { .. } | PhoneMessage::Unknown => Ok(()),
        }
    }

    async fn put(&mut self, out: Out, session: &mut Session) -> Result<(), Gone> {
        match out {
            Out::Message(message) => session.send(&message).await,
            Out::State { state, now } => {
                self.waiting = None;
                if now {
                    return self.send_state(state, session).await;
                }
                if self.sent.as_ref().is_some_and(|sent| !state.differs(sent)) {
                    return Ok(());
                }
                if self.sent_at.is_some_and(|at| at.elapsed() < self.shared.limits.state_every) {
                    self.waiting = Some(state);
                    return Ok(());
                }
                self.send_state(state, session).await
            }
            Out::Do { op, args, reply } => {
                let id = self.next_call;
                self.next_call += 1;
                if self.calls.len() >= 64 {
                    self.calls.pop_first(); // its caller timed out long ago
                }
                self.calls.insert(id, reply);
                session.send(&PcMessage::Do { id, op, args }).await
            }
            Out::Unpaired => {
                let _ = session.send(&PcMessage::Unpaired).await;
                Err(Gone)
            }
            Out::Replaced => Err(Gone),
        }
    }

    async fn send_state(&mut self, state: State, session: &mut Session) -> Result<(), Gone> {
        self.sent_at = Some(Instant::now());
        self.sent = Some(state.clone());
        session.send(&PcMessage::State(state)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC whose asks begin only after a stop has been carried out.
    #[derive(Default)]
    struct Pc {
        stopped: Mutex<bool>,
        wake: std::sync::Condvar,
        still_wanted: Mutex<Vec<bool>>,
    }

    impl LinkHost for Pc {
        fn ask(&self, _: &Device, text: &str, connected: &dyn Fn() -> bool) -> AskReply {
            let stopped = lock(&self.stopped);
            drop(self.wake.wait_timeout_while(stopped, Duration::from_secs(5), |s| !*s).unwrap());
            lock(&self.still_wanted).push(connected());
            AskReply { text: text.into(), ok: true }
        }
        fn cancel(&self, _: &Device) {
            *lock(&self.stopped) = true;
            self.wake.notify_all();
        }
        fn hard_stop(&self, _: &Device) {}
        fn state(&self) -> State {
            State::default()
        }
        fn screen(&self, _: &Device) -> Option<Result<Shot, String>> {
            None
        }
        fn clip_get(&self, _: &Device) -> Option<Result<String, String>> {
            None
        }
        fn clip_set(&self, _: &Device, _: &str) -> Option<Result<(), String>> {
            None
        }
    }

    fn connected_phone(can: &[&str]) -> (Arc<Pc>, LinkServer, crate::client::Client) {
        let pc = Arc::new(Pc::default());
        let book = Arc::new(DeviceBook::new(Arc::new(crate::store::MemoryStore::default())));
        let limits = Limits { loopback_hosts: true, ..Limits::default() };
        let server = LinkServer::start(([127, 0, 0, 1], 0).into(), "My PC", pc.clone(), book, limits).unwrap();
        let link = server.begin_pairing(&["127.0.0.1".into()], PAIRING_TTL).unwrap().link;
        let (id, key) = crate::client::Client::pair(server.addr(), &link, "Pixel 9").unwrap();
        let mut phone = crate::client::Client::hello(server.addr(), &id, &key, can).unwrap();
        phone.recv_until(|m| matches!(m, PcMessage::State(_))).unwrap();
        (pc, server, phone)
    }

    #[test]
    fn a_stop_that_overtakes_an_ask_still_stops_it() {
        let (pc, _server, mut phone) = connected_phone(&[]);
        let reply = |m: &PcMessage| matches!(m, PcMessage::Reply { .. });
        phone.send(&PhoneMessage::Ask { id: 1, text: "delete the report".into() }).unwrap();
        phone.send(&PhoneMessage::Cancel).unwrap();
        phone.recv_until(reply).unwrap();
        assert_eq!(*lock(&pc.still_wanted), [false], "stopped before it began");
        phone.send(&PhoneMessage::Ask { id: 2, text: "open chrome".into() }).unwrap();
        phone.recv_until(reply).unwrap();
        assert_eq!(*lock(&pc.still_wanted), [false, true], "what comes after a stop runs");
    }

    #[test]
    fn abilities_changed_over_an_open_link_count_at_once() {
        let op = crate::PHONE_OPS[0];
        let (_pc, server, mut phone) = connected_phone(&[]);
        let call = || server.call(None, op, Value::Null, Duration::ZERO, &|| false);
        assert_eq!(call(), Err(CallError::Unsupported));
        let mut hi = |can: Vec<String>| {
            phone.send(&PhoneMessage::Hi { name: "Pixel 9".into(), platform: "android".into(), app: "test".into(), can }).unwrap();
            phone.send(&PhoneMessage::Ping).unwrap();
            phone.recv_until(|m| matches!(m, PcMessage::Pong)).unwrap();
        };
        hi(vec![op.into(), "no_such_op".into()]);
        assert_eq!(call(), Err(CallError::Timeout), "it is asked now");
        hi(Vec::new());
        assert_eq!(call(), Err(CallError::Unsupported), "and switched off again");
    }

    #[test]
    fn only_this_network_may_connect() {
        for ok in
            ["127.0.0.1", "192.168.1.7", "10.1.2.3", "172.20.0.1", "169.254.1.1", "100.100.1.1", "fd00::2", "fe80::2", "::ffff:192.168.1.7"]
        {
            assert!(local_peer(ok.parse().unwrap()), "{ok}");
        }
        for no in ["8.8.8.8", "100.200.0.1", "172.32.0.1", "2001:4860::8888", "::ffff:8.8.8.8"] {
            assert!(!local_peer(no.parse().unwrap()), "{no}");
        }
    }
}
