//! The phone's side of the link, blocking and minimal: what the loopback
//! tests use to be a phone.

use crate::crypto::{b64, random, unb64, CryptoError, Ephemeral, FrameKey, Hellos, Secret};
use crate::message::{PcHandshake, PcMessage, PhoneHandshake, PhoneMessage};
use futures_util::{SinkExt as _, StreamExt as _};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

pub struct Client {
    rt: tokio::runtime::Runtime,
    ws: WebSocketStream<TcpStream>,
    seal: FrameKey,
    open: FrameKey,
}

/// `Err` carries the PC's error code, or `closed` / `auth` / `timeout` for this side's reasons.
type Outcome<T> = Result<T, String>;

fn bad(_: CryptoError) -> String {
    "auth".into()
}

impl Client {
    /// Pair with the id and secret of a `kratos://pair` link.
    pub fn pair(addr: SocketAddr, link: &str, name: &str) -> Outcome<(String, Secret)> {
        let field = |key: &str| {
            let query = link.split_once('?').map(|(_, q)| q).unwrap_or_default();
            query.split('&').find_map(|p| p.strip_prefix(key)?.strip_prefix('=')).unwrap_or_default().to_string()
        };
        let mut c = Self::connect(addr, "pair", &field("i"), &Secret(unb64(&field("k")).map_err(bad)?))?;
        c.send(&PhoneMessage::Pair { name: name.into(), platform: "android".into(), app: "test".into() })?;
        match c.recv()? {
            PcMessage::Paired { id, key, .. } => Ok((id, Secret(unb64(&key.0).map_err(bad)?))),
            PcMessage::Error { code, .. } => Err(code),
            other => Err(format!("{other:?}")),
        }
    }

    /// Connect in mode `device` and say hi, both in one packet as a real
    /// phone may.
    pub fn hello(addr: SocketAddr, id: &str, key: &Secret, can: &[&str]) -> Outcome<Self> {
        Self::connect_saying(addr, "device", id, key, &[Self::hi(can)])
    }

    /// [`Self::hello`] with `more` in the same flush, not waiting for anything.
    pub fn hello_with(addr: SocketAddr, id: &str, key: &Secret, more: PhoneMessage) -> Outcome<Self> {
        Self::connect_saying(addr, "device", id, key, &[Self::hi(&[]), more])
    }

    fn hi(can: &[&str]) -> PhoneMessage {
        let can = can.iter().map(|s| s.to_string()).collect();
        PhoneMessage::Hi { name: "Pixel 9".into(), platform: "android".into(), app: "test".into(), can }
    }

    pub fn connect(addr: SocketAddr, mode: &str, id: &str, psk: &Secret) -> Outcome<Self> {
        Self::connect_saying(addr, mode, id, psk, &[])
    }

    fn connect_saying(addr: SocketAddr, mode: &str, id: &str, psk: &Secret, first: &[PhoneMessage]) -> Outcome<Self> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        let (ws, seal, open) = rt.block_on(async {
            let tcp = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
            let (mut ws, _) = tokio_tungstenite::client_async(format!("ws://{addr}/link"), tcp).await.map_err(|_| "closed")?;
            let own = Ephemeral::generate().map_err(bad)?;
            let (phone_key, phone_nonce) = (own.public, random().map_err(bad)?);
            let hello = PhoneHandshake::Hello { v: 1, mode: mode.into(), id: id.into(), epk: b64(&phone_key), n: b64(&phone_nonce) };
            send_text(&mut ws, &hello).await?;
            let (epk, n, mac) = match next_text(&mut ws).await? {
                PcHandshake::Hello { epk, n, mac, .. } => (epk, n, mac),
                PcHandshake::Error { code } => return Err(code),
            };
            let (pc_key, pc_nonce) = (unb64(&epk).map_err(bad)?, unb64(&n).map_err(bad)?);
            let hellos = Hellos { mode, id, phone_key: &phone_key, phone_nonce: &phone_nonce, pc_key: &pc_key, pc_nonce: &pc_nonce };
            let keys = own.agree(&pc_key, psk, &hellos.transcript()).map_err(bad)?;
            // a real phone stops here on a bad proof; going on shows how the PC treats a wrong key
            let trusted = keys.verify_pc(&mac);
            let mut seal = FrameKey::new(&keys.phone_to_pc).map_err(bad)?;
            let auth = serde_json::to_string(&PhoneHandshake::Auth { mac: keys.phone_mac() }).map_err(|e| e.to_string())?;
            ws.feed(Message::Text(auth.into())).await.map_err(|_| "closed")?;
            for first in first {
                let plain = serde_json::to_vec(first).map_err(|e| e.to_string())?;
                ws.feed(Message::Binary(seal.seal(&plain).map_err(bad)?.into())).await.map_err(|_| "closed")?;
            }
            ws.flush().await.map_err(|_| "closed")?;
            if trusted.is_err() {
                return match next_text(&mut ws).await? {
                    PcHandshake::Error { code } => Err(code),
                    PcHandshake::Hello { .. } => Err("a second hello".into()),
                };
            }
            Ok::<_, String>((ws, seal, FrameKey::new(&keys.pc_to_phone).map_err(bad)?))
        })?;
        Ok(Self { rt, ws, seal, open })
    }

    pub fn send(&mut self, message: &PhoneMessage) -> Outcome<()> {
        let plain = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        let frame = self.seal.seal(&plain).map_err(bad)?;
        self.send_raw(frame)
    }

    /// Send bytes as they are (tampered frames).
    pub fn send_raw(&mut self, frame: Vec<u8>) -> Outcome<()> {
        self.rt.block_on(self.ws.send(Message::Binary(frame.into()))).map_err(|_| "closed".into())
    }

    /// The next message, or `closed` / `timeout` (5 s).
    pub fn recv(&mut self) -> Outcome<PcMessage> {
        let Self { rt, ws, open, .. } = self;
        rt.block_on(async {
            loop {
                match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
                    Err(_) => return Err("timeout".into()),
                    Ok(Some(Ok(Message::Binary(sealed)))) => {
                        let plain = open.open(&sealed).map_err(bad)?;
                        return serde_json::from_slice(&plain).map_err(|e| e.to_string());
                    }
                    Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                    Ok(_) => return Err("closed".into()),
                }
            }
        })
    }

    /// The next message `want` accepts; others are skipped.
    pub fn recv_until(&mut self, want: impl Fn(&PcMessage) -> bool) -> Outcome<PcMessage> {
        loop {
            let message = self.recv()?;
            if want(&message) {
                return Ok(message);
            }
        }
    }
}

async fn send_text(ws: &mut WebSocketStream<TcpStream>, message: &PhoneHandshake) -> Outcome<()> {
    let text = serde_json::to_string(message).map_err(|e| e.to_string())?;
    ws.send(Message::Text(text.into())).await.map_err(|_| "closed".into())
}

async fn next_text(ws: &mut WebSocketStream<TcpStream>) -> Outcome<PcHandshake> {
    match ws.next().await {
        Some(Ok(Message::Text(text))) => serde_json::from_str(&text).map_err(|e| e.to_string()),
        _ => Err("closed".into()),
    }
}
