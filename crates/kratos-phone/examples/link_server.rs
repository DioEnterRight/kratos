//! A loopback KRATOS Link with a fake PC behind it, for the mobile apps'
//! end-to-end tests: prints a pairing link, answers `ask` with an echo, asks
//! the phone for its battery once after hi, and exits after `--seconds`.
//!
//! `cargo run -p kratos-phone --example link_server -- --port 47815 --seconds 120 [--host 10.0.2.2]`
//! Without `--seconds` it lives 30 minutes: CI starts it before the phone
//! app is built.
//! (`--host` is only what the link says; the server always binds 127.0.0.1.)
//! With `--stdin` every line `{"op": "...", "args": {...}, "wait_ms"?: n}` is
//! sent to the phone and its answer printed as `answer {...}`.

use kratos_phone::{AskReply, Device, DeviceBook, Limits, LinkHost, LinkServer, MemoryStore, Shot, State};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct FakePc {
    clip: Mutex<String>,
    halted: Mutex<bool>,
    changed: Mutex<Sender<()>>,
}

impl LinkHost for FakePc {
    fn ask(&self, _: &Device, text: &str, _: &dyn Fn() -> bool) -> AskReply {
        AskReply { text: format!("echo: {text}"), ok: true }
    }
    fn cancel(&self, _: &Device) {
        println!("cancel");
    }
    fn hard_stop(&self, _: &Device) {
        *self.halted.lock().unwrap() = true;
    }
    fn state(&self) -> State {
        let halted = *self.halted.lock().unwrap();
        State {
            name: "KRATOS test PC".into(),
            mode: if halted { "halted" } else { "idle" }.into(),
            brain: "echo".into(),
            cpu: 12,
            ram: 48,
            battery: Some(80),
            halted,
            pending: None,
            screen: true,
            can: vec!["control".into()],
        }
    }
    fn screen(&self, _: &Device) -> Option<Result<Shot, String>> {
        let picture = image::RgbImage::from_fn(320, 180, |x, y| image::Rgb([(x / 2) as u8, y as u8, 160]));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        let written = picture.write_to(&mut jpeg, image::ImageFormat::Jpeg).map_err(|e| e.to_string());
        Some(written.map(|()| Shot { width: 320, height: 180, jpeg: jpeg.into_inner() }))
    }
    fn clip_get(&self, _: &Device) -> Option<Result<String, String>> {
        Some(Ok(self.clip.lock().unwrap().clone()))
    }
    fn clip_set(&self, _: &Device, text: &str) -> Option<Result<(), String>> {
        *self.clip.lock().unwrap() = text.into();
        Some(Ok(()))
    }
    fn phones_changed(&self) {
        let _ = self.changed.lock().unwrap().send(());
    }
}

fn arg(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let port: u16 = arg("--port").map_or(Ok(0), |p| p.parse())?;
    let seconds = Duration::from_secs(arg("--seconds").map_or(Ok(30 * 60), |s| s.parse())?);
    let host = arg("--host").unwrap_or_else(|| "127.0.0.1".into());
    let until = Instant::now() + seconds;
    let (changed, changes) = channel();
    let pc = Arc::new(FakePc { clip: Mutex::default(), halted: Mutex::default(), changed: Mutex::new(changed) });
    let book = Arc::new(DeviceBook::new(Arc::new(MemoryStore::default())));
    let server = Arc::new(LinkServer::start(
        ([127, 0, 0, 1], port).into(),
        "KRATOS test PC",
        pc,
        book,
        Limits { pairing_ttl: seconds, loopback_hosts: true, ..Limits::default() },
    )?);
    if std::env::args().any(|a| a == "--stdin") {
        let server = server.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                let Ok(ask) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
                let op = ask["op"].as_str().unwrap_or_default();
                let args = ask.get("args").cloned().unwrap_or_else(|| serde_json::json!({}));
                let wait = Duration::from_millis(ask["wait_ms"].as_u64().unwrap_or(10_000));
                let answer = match server.call(None, op, args, wait, &|| false) {
                    Ok(did) => serde_json::json!({ "ok": did.ok, "text": did.text, "data": did.data }),
                    Err(e) => serde_json::json!({ "error": e.to_string() }),
                };
                println!("answer {answer}");
            }
        });
    }
    // the code lives as long as the example: a CI emulator may take minutes to start
    println!("{}", server.begin_pairing(&[host], seconds)?.link);
    let mut asked = Vec::new();
    while changes.recv_timeout(until.saturating_duration_since(Instant::now())).is_ok() {
        let online = server.online();
        asked.retain(|id| {
            let stays = online.contains(id);
            if !stays {
                println!("offline {id}");
            }
            stays
        });
        for id in online {
            if asked.contains(&id) {
                continue;
            }
            println!("online {id}");
            match server.call(Some(&id), "battery", serde_json::json!({}), Duration::from_secs(10), &|| false) {
                Ok(did) => println!("did ok={} text={:?} data={}", did.ok, did.text, did.data),
                Err(e) => println!("did error: {e}"),
            }
            asked.push(id);
        }
    }
    println!("bye");
    Ok(())
}
