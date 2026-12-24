//! The whole link over loopback, with a phone made of [`kratos_phone::client`].

use kratos_phone::client::Client;
use kratos_phone::crypto::Secret;
use kratos_phone::{
    AskReply, CallError, Device, DeviceBook, EventKind, Limits, LinkHost, LinkServer, MemoryStore, PcMessage, PhoneMessage, Shot, State,
    PAIRING_TTL,
};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Pc {
    halted: AtomicBool,
    screen: AtomicBool,
    cancelled: Mutex<bool>,
    wake: Condvar,
    changes: AtomicUsize,
    no_clipboard: AtomicBool,
    gone: Mutex<Vec<String>>,
    still: Mutex<Vec<bool>>,
}

impl LinkHost for Pc {
    fn ask(&self, phone: &Device, text: &str, connected: &dyn Fn() -> bool) -> AskReply {
        if text == "am I there" {
            let mut stopped = self.cancelled.lock().unwrap();
            while !*stopped {
                stopped = self.wake.wait(stopped).unwrap();
            }
            drop(stopped);
            self.still.lock().unwrap().push(connected());
        }
        if text == "long task" {
            let stopped = self.cancelled.lock().unwrap();
            drop(self.wake.wait_timeout_while(stopped, Duration::from_secs(20), |s| !*s).unwrap());
            return AskReply { text: "Stopped.".into(), ok: false };
        }
        if text == "huge" {
            return AskReply { text: "x".repeat(5 * 1024 * 1024), ok: true };
        }
        AskReply { text: format!("{}: {text}", phone.name), ok: true }
    }
    fn cancel(&self, _: &Device) {
        *self.cancelled.lock().unwrap() = true;
        self.wake.notify_all();
    }
    fn hard_stop(&self, _: &Device) {
        self.halted.store(true, Ordering::SeqCst);
    }
    fn state(&self) -> State {
        let halted = self.halted.load(Ordering::SeqCst);
        State { name: "PC".into(), mode: if halted { "halted" } else { "idle" }.into(), halted, ..State::default() }
    }
    fn screen(&self, _: &Device) -> Option<Result<Shot, String>> {
        self.screen.load(Ordering::SeqCst).then(|| Ok(Shot { width: 2, height: 1, jpeg: vec![0xFF, 0xD8, 0xFB] }))
    }
    fn clip_get(&self, _: &Device) -> Option<Result<String, String>> {
        (!self.no_clipboard.load(Ordering::SeqCst)).then(|| Ok("from the pc".into()))
    }
    fn clip_set(&self, _: &Device, text: &str) -> Option<Result<(), String>> {
        (!self.no_clipboard.load(Ordering::SeqCst)).then(|| if text.len() > 1000 { Ok(()) } else { Err("no clipboard".into()) })
    }
    fn urgent(&self, text: &str) -> bool {
        text == "stop"
    }
    fn gone(&self, phone: &Device) {
        self.gone.lock().unwrap().push(phone.id.clone());
    }
    fn phones_changed(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
    }
}

fn start(limits: Limits) -> (Arc<Pc>, Arc<DeviceBook>, LinkServer) {
    let pc = Arc::new(Pc::default());
    let book = Arc::new(DeviceBook::new(Arc::new(MemoryStore::default())));
    let limits = Limits { loopback_hosts: true, ..limits };
    let server = LinkServer::start(([127, 0, 0, 1], 0).into(), "My PC", pc.clone(), book.clone(), limits).unwrap();
    (pc, book, server)
}

fn link(server: &LinkServer) -> String {
    server.begin_pairing(&["127.0.0.1".into()], PAIRING_TTL).unwrap().link
}

fn paired(server: &LinkServer) -> (String, Secret) {
    Client::pair(server.addr(), &link(server), "Pixel 9").unwrap()
}

fn wait(what: &str, ready: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_state(m: &PcMessage) -> bool {
    matches!(m, PcMessage::State(_))
}

#[test]
fn a_phone_pairs_once_then_connects_with_its_own_key() {
    let (pc, book, server) = start(Limits::default());
    let code = link(&server);
    let (id, key) = Client::pair(server.addr(), &code, "Pixel 9").unwrap();
    assert_eq!(book.list().unwrap()[0].name, "Pixel 9");
    assert!(!server.pairing_live());
    assert_eq!(Client::pair(server.addr(), &code, "Thief").unwrap_err(), "expired", "a code works once");
    for _ in 0..2 {
        let mut phone = Client::hello(server.addr(), &id, &key, &["battery"]).unwrap();
        assert!(is_state(&phone.recv().unwrap()));
        assert_eq!(server.online(), [id.as_str()]);
        phone.send(&PhoneMessage::Ask { id: 1, text: "open chrome".into() }).unwrap();
        assert_eq!(phone.recv().unwrap(), PcMessage::Reply { id: 1, text: "Pixel 9: open chrome".into(), ok: true });
        phone.send(&PhoneMessage::Ping).unwrap();
        assert_eq!(phone.recv().unwrap(), PcMessage::Pong);
        drop(phone);
        wait("the phone is still listed online", || server.online().is_empty());
    }
    wait("paired, then online and offline twice", || pc.changes.load(Ordering::SeqCst) >= 5);
}

#[test]
fn wrong_keys_unknown_ids_and_dead_codes_are_refused() {
    let (_, book, server) = start(Limits { failures: 100, ..Limits::default() });
    let (id, key) = paired(&server);
    let refused = |mode: &str, id: &str, key: &Secret| Client::connect(server.addr(), mode, id, key).err().unwrap();
    assert_eq!(refused("device", &id, &Secret([9; 32])), "auth");
    assert_eq!(refused("device", "d-0000000000000000", &key), "unknown");
    assert_eq!(refused("pair", &id, &key), "unknown", "a device id is no pairing id");
    assert_eq!(refused("admin", &id, &key), "auth");
    let dead = server.begin_pairing(&[], Duration::ZERO).unwrap().link;
    assert_eq!(Client::pair(server.addr(), &dead, "x").unwrap_err(), "expired");
    let closed = link(&server);
    server.end_pairing();
    assert_eq!(Client::pair(server.addr(), &closed, "x").unwrap_err(), "unknown", "the sheet closed");
    // a failed guess does not burn the code of the phone on the desk
    let code = link(&server);
    let pairing_id = code.split(['=', '&']).nth(3).unwrap();
    assert_eq!(refused("pair", pairing_id, &Secret([1; 32])), "auth");
    Client::pair(server.addr(), &code, "Second").unwrap();
    assert_eq!(book.list().unwrap().len(), 2);
}

#[test]
fn an_address_that_keeps_failing_is_ignored_for_a_while() {
    let limits = Limits { failures: 3, penalty: Duration::from_millis(1500), ..Limits::default() };
    let (_, _, server) = start(limits);
    let (id, key) = paired(&server);
    for _ in 0..3 {
        assert_eq!(Client::connect(server.addr(), "device", &id, &Secret([9; 32])).err().unwrap(), "auth");
    }
    std::thread::sleep(Duration::from_millis(100)); // the count lands just after the refusal is sent
    assert!(Client::connect(server.addr(), "device", &id, &key).is_err());
    std::thread::sleep(Duration::from_millis(1600));
    assert!(Client::connect(server.addr(), "device", &id, &key).is_ok());
}

#[test]
fn a_tampered_or_silent_link_is_closed() {
    let half = Duration::from_millis(500);
    let (_, _, server) = start(Limits { silence: half, handshake: half, ..Limits::default() });
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.recv_until(is_state).unwrap();
    phone.send_raw(vec![7; 40]).unwrap();
    assert_eq!(phone.recv().unwrap_err(), "closed");
    let mut quiet = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    quiet.recv_until(is_state).unwrap();
    assert_eq!(quiet.recv().unwrap_err(), "closed");
    wait("the silent phone is still online", || server.online().is_empty());
    // a socket that never says hello is dropped at the deadline
    let idle = std::net::TcpStream::connect(server.addr()).unwrap();
    idle.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    match std::io::Read::read(&mut &idle, &mut [0; 8]) {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
    }
}

#[test]
fn a_request_nobody_waits_for_is_called_off_on_the_phone() {
    let (_, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &["tap"]).unwrap();
    phone.recv_until(is_state).unwrap();
    let mut call = |wait: Duration, stopped: bool| {
        let error = server.call(None, "tap", serde_json::json!({}), wait, &|| stopped).unwrap_err();
        let PcMessage::Do { id, .. } = phone.recv_until(|m| matches!(m, PcMessage::Do { .. })).unwrap() else { unreachable!() };
        assert_eq!(phone.recv_until(|m| matches!(m, PcMessage::Drop { .. })).unwrap(), PcMessage::Drop { id });
        // an answer that comes all the same is for nobody
        phone.send(&PhoneMessage::Did { id, ok: true, text: String::new(), data: serde_json::Value::Null }).unwrap();
        error
    };
    assert_eq!(call(Duration::from_secs(5), true), CallError::Cancelled);
    assert_eq!(call(Duration::from_millis(50), false), CallError::Timeout);
    // one that was answered is not
    let answering = std::thread::spawn(move || {
        let PcMessage::Do { id, .. } = phone.recv_until(|m| matches!(m, PcMessage::Do { .. })).unwrap() else { unreachable!() };
        phone.send(&PhoneMessage::Did { id, ok: true, text: "ok".into(), data: serde_json::Value::Null }).unwrap();
        phone.send(&PhoneMessage::Ping).unwrap();
        phone.recv_until(|m| !matches!(m, PcMessage::State(_))).unwrap()
    });
    assert!(server.call(None, "tap", serde_json::json!({}), Duration::from_secs(5), &|| false).unwrap().ok);
    assert_eq!(answering.join().unwrap(), PcMessage::Pong);
}

#[test]
fn a_phone_that_sleeps_is_asked_and_stays_linked_when_it_answers() {
    let limits = Limits { ask_after: Duration::from_millis(150), silence: Duration::from_millis(700), ..Limits::default() };
    let (_, _, server) = start(limits);
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &["battery", "tap", "from_the_future"]).unwrap();
    phone.recv_until(is_state).unwrap();
    assert_eq!((server.can(&id, "tap"), server.can(&id, "screen"), server.can("d-none", "tap")), (Some(true), Some(false), None));
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_millis(1500) {
        phone.recv_until(|m| *m == PcMessage::Ping).unwrap();
        phone.send(&PhoneMessage::Pong).unwrap();
    }
    assert_eq!(server.online(), [id.as_str()]);
    // asked, but nobody answers any more
    let end = phone.recv_until(|m| *m != PcMessage::Ping).unwrap_err();
    assert_eq!(end, "closed");
    wait("the silent phone is still online", || server.online().is_empty());
}

#[test]
fn requests_answer_with_their_id_and_a_long_ask_can_be_cancelled() {
    let (pc, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.recv_until(is_state).unwrap();
    phone.send(&PhoneMessage::Screen { id: 2 }).unwrap();
    assert!(matches!(phone.recv().unwrap(), PcMessage::Error { id: Some(2), code, .. } if code == "screen_off"));
    pc.screen.store(true, Ordering::SeqCst);
    phone.send(&PhoneMessage::Screen { id: 3 }).unwrap();
    assert_eq!(phone.recv().unwrap(), PcMessage::Screen { id: 3, w: 2, h: 1, jpeg: "/9j7".into() }, "standard base64");
    phone.send(&PhoneMessage::ClipGet { id: 4 }).unwrap();
    assert_eq!(phone.recv().unwrap(), PcMessage::Clip { id: 4, text: "from the pc".into() });
    phone.send(&PhoneMessage::ClipSet { id: 5, text: "x".into() }).unwrap();
    assert!(matches!(phone.recv().unwrap(), PcMessage::Error { id: Some(5), code, .. } if code == "failed"));
    phone.send(&PhoneMessage::Ask { id: 6, text: "x".repeat(9000) }).unwrap();
    assert!(matches!(phone.recv().unwrap(), PcMessage::Error { id: Some(6), code, .. } if code == "too_large"));
    phone.send(&PhoneMessage::Unknown).unwrap();

    for n in 10..14 {
        phone.send(&PhoneMessage::Ask { id: n, text: "long task".into() }).unwrap();
    }
    phone.send(&PhoneMessage::Ask { id: 14, text: "one more".into() }).unwrap();
    assert!(matches!(phone.recv().unwrap(), PcMessage::Error { id: Some(14), code, .. } if code == "busy"));
    phone.send(&PhoneMessage::Ping).unwrap();
    assert_eq!(phone.recv().unwrap(), PcMessage::Pong, "a long ask does not block the link");
    phone.send(&PhoneMessage::Cancel).unwrap();
    let mut stopped = 0;
    let mut state = false;
    while stopped < 4 || !state {
        match phone.recv().unwrap() {
            PcMessage::Reply { text, ok, .. } => {
                assert!(text == "Stopped." && !ok);
                stopped += 1;
            }
            PcMessage::State(_) => state = true,
            other => panic!("{other:?}"),
        }
    }
    phone.send(&PhoneMessage::HardStop).unwrap();
    assert!(matches!(phone.recv().unwrap(), PcMessage::State(s) if s.halted && s.mode == "halted"));
}

#[test]
fn the_pc_asks_the_phone_and_gives_up_in_time() {
    let (_, _, server) = start(Limits::default());
    let never = || false;
    let call = |op: &str, wait: u64, stop: &dyn Fn() -> bool| server.call(None, op, json!({}), Duration::from_millis(wait), stop);
    assert_eq!(call("battery", 50, &never), Err(CallError::Offline));
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &["battery", "ring", "run_shell"]).unwrap();
    phone.recv_until(is_state).unwrap();
    assert_eq!(call("torch", 50, &never), Err(CallError::Unsupported));
    assert_eq!(call("run_shell", 50, &never), Err(CallError::Unsupported), "only the protocol's ops exist");
    assert_eq!(server.call(Some("d-other"), "ring", json!({}), Duration::from_millis(50), &never), Err(CallError::Offline));
    assert_eq!(call("ring", 150, &never), Err(CallError::Timeout));
    assert_eq!(call("ring", 5000, &|| true), Err(CallError::Cancelled));
    let did = std::thread::scope(|s| {
        let answer = s.spawn(|| server.call(None, "battery", json!({}), Duration::from_secs(5), &|| false));
        let id = loop {
            match phone.recv().unwrap() {
                PcMessage::Do { id, op, .. } if op == "battery" => break id,
                PcMessage::Do { id, .. } => {
                    phone.send(&PhoneMessage::Did { id, ok: true, text: "late".into(), data: json!(null) }).unwrap()
                }
                _ => {}
            }
        };
        phone.send(&PhoneMessage::Did { id, ok: true, text: "83%".into(), data: json!({ "level": 83 }) }).unwrap();
        answer.join().unwrap().unwrap()
    });
    assert_eq!((did.ok, did.text.as_str(), &did.data["level"]), (true, "83%", &json!(83)), "a late answer never lands on another call");
}

#[test]
fn state_pushes_are_paced_and_only_sent_on_change() {
    let (_, _, server) = start(Limits { state_every: Duration::from_millis(600), ..Limits::default() });
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    let PcMessage::State(first) = phone.recv_until(is_state).unwrap() else { unreachable!() };
    let started = Instant::now();
    server.push_state(&first);
    for mode in ["thinking", "executing"] {
        server.push_state(&State { mode: mode.into(), ..first.clone() });
    }
    assert!(matches!(phone.recv().unwrap(), PcMessage::State(s) if s.mode == "executing"), "only the newest one");
    assert!(started.elapsed() >= Duration::from_millis(200), "held back by the pace");
    server.event(EventKind::Confirm, "Waiting for you", "Run: dir");
    assert_eq!(
        phone.recv().unwrap(),
        PcMessage::Event { kind: EventKind::Confirm, title: "Waiting for you".into(), text: "Run: dir".into() }
    );
}

#[test]
fn a_reconnect_replaces_the_old_link_and_unpairing_ends_it() {
    let (_, book, server) = start(Limits { phones: 1, ..Limits::default() });
    let (id, key) = paired(&server);
    let mut old = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    old.recv_until(is_state).unwrap();
    let mut new = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    new.recv_until(is_state).unwrap();
    assert_eq!(old.recv().unwrap_err(), "closed");
    assert_eq!(server.online(), [id.as_str()], "the old link's end does not take the new one down");
    let (other, other_key) = paired(&server);
    assert_eq!(Client::connect(server.addr(), "device", &other, &other_key).err().unwrap(), "busy");
    assert!(server.unpair(&id).unwrap());
    assert_eq!(new.recv().unwrap(), PcMessage::Unpaired);
    assert_eq!(new.recv().unwrap_err(), "closed");
    assert_eq!(Client::connect(server.addr(), "device", &id, &key).err().unwrap(), "unknown");
    assert_eq!(book.list().unwrap().len(), 1);
}

#[test]
fn stopping_the_server_frees_the_port_at_once() {
    let (_, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.recv_until(is_state).unwrap();
    phone.send(&PhoneMessage::Ask { id: 1, text: "long task".into() }).unwrap();
    let (addr, started) = (server.addr(), Instant::now());
    drop(server);
    assert!(started.elapsed() < Duration::from_secs(5), "a running ask does not hold the exit");
    assert_eq!(phone.recv().unwrap_err(), "closed");
    assert!(std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
}

#[test]
fn phones_that_connect_at_once_never_pass_the_cap() {
    let (_, _, server) = start(Limits { phones: 1, handshakes: 8, handshakes_per_ip: 8, ..Limits::default() });
    let phones: Vec<(String, Secret)> = (0..4).map(|_| paired(&server)).collect();
    let together = std::sync::Barrier::new(phones.len());
    let (addr, together) = (server.addr(), &together);
    std::thread::scope(|s| {
        let links: Vec<_> = phones
            .iter()
            .map(|(id, key)| {
                s.spawn(move || {
                    together.wait();
                    Client::hello(addr, id, key, &[])
                })
            })
            .collect();
        let mut links: Vec<_> = links.into_iter().filter_map(|l| l.join().unwrap().ok()).collect();
        let served = links.iter_mut().filter_map(|l| l.recv().ok()).filter(is_state).count();
        assert_eq!(served, 1, "exactly one gets the one place");
        assert_eq!(server.online().len(), 1);
    });
}

#[test]
fn an_answer_too_big_for_one_frame_is_an_error_not_silence() {
    let (_, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.recv_until(is_state).unwrap();
    phone.send(&PhoneMessage::Ask { id: 1, text: "huge".into() }).unwrap();
    assert!(matches!(phone.recv().unwrap(), PcMessage::Error { id: Some(1), code, .. } if code == "too_large"));
    phone.send(&PhoneMessage::Ping).unwrap();
    assert_eq!(phone.recv().unwrap(), PcMessage::Pong, "the link survives");
}

/// Send one HTTP upgrade by hand; returns the socket and the status line.
fn upgrade(server: &LinkServer, extra: &str) -> (std::net::TcpStream, String) {
    use std::io::{Read as _, Write as _};
    let mut tcp = std::net::TcpStream::connect(server.addr()).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let request = format!(
        "GET /link HTTP/1.1\r\nHost: pc\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{extra}\r\n"
    );
    tcp.write_all(request.as_bytes()).unwrap();
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") && tcp.read(&mut byte).is_ok_and(|n| n == 1) {
        head.push(byte[0]);
    }
    let status = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_string();
    (tcp, status)
}

/// The server hangs up: end of stream or a reset, not a timeout.
fn closed(tcp: &mut std::net::TcpStream) -> bool {
    use std::io::Read as _;
    let mut sink = [0; 512];
    loop {
        match tcp.read(&mut sink) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e) => return !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
        }
    }
}

#[test]
fn a_web_page_and_an_oversized_hello_are_turned_away() {
    use std::io::Write as _;
    let (_, _, server) = start(Limits::default());
    let (_, status) = upgrade(&server, "Origin: http://evil.example\r\n");
    assert!(status.contains("403"), "{status}");
    let (mut tcp, status) = upgrade(&server, "");
    assert!(status.contains("101"), "{status}");
    // a masked text frame of 3000 bytes, past the 2 KiB a stranger may send
    let mut frame = vec![0x81, 0xfe];
    frame.extend(3000u16.to_be_bytes());
    frame.extend([0; 4]);
    frame.extend(std::iter::repeat_n(b' ', 3000));
    let _ = tcp.write_all(&frame);
    assert!(closed(&mut tcp), "the socket stayed open");
}

#[test]
fn silent_strangers_cannot_hold_the_door_shut() {
    let (_, _, server) = start(Limits { handshakes: 2, handshakes_per_ip: 8, ..Limits::default() });
    let code = link(&server);
    let (mut first, _) = upgrade(&server, "");
    let (_second, _) = upgrade(&server, "");
    assert!(Client::pair(server.addr(), &code, "Pixel 9").is_ok());
    assert!(closed(&mut first), "the oldest stranger made room");
}

#[test]
fn full_size_frames_work_after_authentication() {
    let (_, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.send(&PhoneMessage::ClipSet { id: 1, text: "y".repeat(100_000) }).unwrap();
    assert_eq!(phone.recv_until(|m| !is_state(m)).unwrap(), PcMessage::Ok { id: 1 });
}

#[test]
fn a_big_message_sent_with_the_handshake_arrives() {
    let (_, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let big = PhoneMessage::ClipSet { id: 1, text: "y".repeat(100_000) };
    let mut phone = Client::hello_with(server.addr(), &id, &key, big).unwrap();
    assert_eq!(phone.recv_until(|m| !is_state(m)).unwrap(), PcMessage::Ok { id: 1 });
}

#[test]
fn a_closed_clipboard_says_why() {
    let (pc, _, server) = start(Limits::default());
    pc.no_clipboard.store(true, Ordering::SeqCst);
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    for message in [PhoneMessage::ClipGet { id: 1 }, PhoneMessage::ClipSet { id: 1, text: "x".into() }] {
        phone.send(&message).unwrap();
        let PcMessage::Error { code, text, .. } = phone.recv_until(|m| !is_state(m)).unwrap() else { panic!("no refusal") };
        assert_eq!(code, "clipboard_off");
        assert!(text.contains("Allow it on the PC"), "{text}");
    }
}

#[test]
fn stopping_never_waits_for_asks_and_reconnecting_buys_no_more_of_them() {
    let (pc, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    for n in 1..=4 {
        phone.send(&PhoneMessage::Ask { id: n, text: "long task".into() }).unwrap();
    }
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    let answer = |phone: &mut Client| phone.recv_until(|m| !is_state(m)).unwrap();
    phone.send(&PhoneMessage::Ask { id: 5, text: "one more".into() }).unwrap();
    assert!(matches!(answer(&mut phone), PcMessage::Error { code, .. } if code == "busy"));
    phone.send(&PhoneMessage::Ask { id: 6, text: "stop".into() }).unwrap();
    assert!(matches!(answer(&mut phone), PcMessage::Reply { id: 6, .. }));
    phone.send(&PhoneMessage::HardStop).unwrap();
    phone.recv_until(|m| matches!(m, PcMessage::State(s) if s.halted)).unwrap();
    assert!(pc.halted.load(Ordering::SeqCst));
    phone.send(&PhoneMessage::Cancel).unwrap();
    wait("the asks were not stopped", || *pc.cancelled.lock().unwrap());
}

#[test]
fn removing_a_phone_tells_the_pc_to_stop_its_work() {
    let (pc, _, server) = start(Limits::default());
    let (id, _) = paired(&server);
    assert!(server.unpair(&id).unwrap());
    wait("the PC was not told", || *pc.gone.lock().unwrap() == [id.clone()]);
    assert!(!server.unpair(&id).unwrap());
}

#[test]
fn protocol_limits_hold_and_a_code_never_outlives_five_minutes() {
    let (_, _, server) = start(Limits::default());
    let offer = server.begin_pairing(&["127.0.0.1".into()], Duration::from_secs(3600)).unwrap();
    assert!(offer.expires <= Instant::now() + PAIRING_TTL);
    let (id, key) = paired(&server);
    assert_eq!(Client::connect(server.addr(), "device", &"d".repeat(65), &key).err().unwrap(), "unknown");
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.send(&PhoneMessage::Ask { id: 1, text: "a".repeat(4001) }).unwrap();
    assert!(matches!(phone.recv_until(|m| !is_state(m)).unwrap(), PcMessage::Error { code, .. } if code == "too_large"));
}

#[test]
fn leaving_is_reported_but_reconnecting_is_not() {
    let (pc, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut first = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    first.recv_until(is_state).unwrap();
    first.send(&PhoneMessage::Ask { id: 1, text: "am I there".into() }).unwrap();
    let mut second = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    second.recv_until(is_state).unwrap();
    assert!(pc.gone.lock().unwrap().is_empty(), "a reconnect is not leaving");
    drop((first, second));
    wait("leaving was not reported", || *pc.gone.lock().unwrap() == [id.clone()]);
    // the request that was still waiting learns it must not start
    *pc.cancelled.lock().unwrap() = true;
    pc.wake.notify_all();
    wait("the request never woke", || *pc.still.lock().unwrap() == [false]);
}

#[test]
fn closing_the_link_reports_every_phone_and_a_second_hi_is_ignored() {
    let (pc, _, server) = start(Limits::default());
    let (id, key) = paired(&server);
    let mut phone = Client::hello(server.addr(), &id, &key, &[]).unwrap();
    phone.recv_until(is_state).unwrap();
    wait("hi", || pc.changes.load(Ordering::SeqCst) >= 2);
    let before = pc.changes.load(Ordering::SeqCst);
    let again = PhoneMessage::Hi { name: "New name".into(), platform: "android".into(), app: "test".into(), can: Vec::new() };
    phone.send(&again).unwrap();
    phone.send(&PhoneMessage::Ping).unwrap();
    assert_eq!(phone.recv_until(|m| !is_state(m)).unwrap(), PcMessage::Pong);
    assert_eq!(pc.changes.load(Ordering::SeqCst), before);
    server.stop();
    wait("the PC was not told", || *pc.gone.lock().unwrap() == [id.clone()]);
}
