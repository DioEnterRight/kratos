//! Who may spend a handshake slot, and the small frame limit a connection
//! lives under until it has proved it holds a key.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

/// Everything a phone sends before it is authenticated fits well inside this.
const PRE_AUTH_BYTES: usize = 8 * 1024;
/// Addresses of paired phones that are never pushed out by a stranger.
const KNOWN: usize = 32;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules {
    pub slots: usize,
    pub per_ip: usize,
    pub failures: u32,
    pub penalty: Duration,
}

struct Waiting {
    serial: u64,
    ip: IpAddr,
    /// Dropped to cancel the handshake.
    _evict: oneshot::Sender<()>,
}

/// The handshake slots. An address that keeps failing is ignored for a while;
/// a full house makes room by dropping the oldest stranger, so a flood cannot
/// lock a paired phone out.
#[derive(Default)]
pub(crate) struct Gate {
    waiting: Vec<Waiting>,
    strikes: HashMap<IpAddr, (u32, Instant)>,
    known: VecDeque<IpAddr>,
    serial: u64,
}

impl Gate {
    /// A slot for a new connection. The receiver resolves if it is pushed out.
    pub fn admit(&mut self, ip: IpAddr, rules: Rules) -> Option<(u64, oneshot::Receiver<()>)> {
        // an address is forgotten `penalty` after its last failure, so the map stays small
        self.strikes.retain(|_, (_, at)| at.elapsed() < rules.penalty);
        if self.strikes.get(&ip).is_some_and(|(count, _)| *count >= rules.failures) {
            return None;
        }
        if self.waiting.iter().filter(|w| w.ip == ip).count() >= rules.per_ip {
            return None;
        }
        if self.waiting.len() >= rules.slots {
            let stranger = self.waiting.iter().position(|w| !self.known.contains(&w.ip))?;
            self.waiting.remove(stranger);
        }
        self.serial += 1;
        let (evict, evicted) = oneshot::channel();
        self.waiting.push(Waiting { serial: self.serial, ip, _evict: evict });
        Some((self.serial, evicted))
    }

    /// The handshake ended. A connection that was pushed out is not a failure.
    pub fn done(&mut self, serial: u64, ok: bool) {
        let Some(at) = self.waiting.iter().position(|w| w.serial == serial) else { return };
        let ip = self.waiting.remove(at).ip;
        if ok {
            self.strikes.remove(&ip);
            if !self.known.contains(&ip) {
                self.known.push_back(ip);
                if self.known.len() > KNOWN {
                    self.known.pop_front();
                }
            }
        } else if self.strikes.len() < 512 || self.strikes.contains_key(&ip) {
            let strike = self.strikes.entry(ip).or_insert((0, Instant::now()));
            *strike = (strike.0 + 1, Instant::now());
        }
    }
}

/// The socket under the WebSocket. Until [`Wire::authenticated`] it keeps what
/// it read, so nothing the phone sent early is lost when the frame limit is
/// raised, and it refuses to read more than a handshake can need.
pub(crate) struct Wire {
    tcp: TcpStream,
    early: Option<Vec<u8>>,
}

impl Wire {
    pub fn new(tcp: TcpStream) -> Self {
        Self { tcp, early: Some(Vec::new()) }
    }

    /// Stop keeping bytes; returns those past the upgrade request and the two
    /// handshake messages.
    pub fn authenticated(&mut self) -> Option<Vec<u8>> {
        let early = self.early.take()?;
        unread(&early, 2).map(<[u8]>::to_vec)
    }
}

/// What follows the HTTP request and `messages` whole WebSocket messages.
fn unread(bytes: &[u8], messages: usize) -> Option<&[u8]> {
    let mut at = bytes.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let mut seen = 0;
    while seen < messages {
        let head = bytes.get(at..at + 2)?;
        let (finished, control, masked) = (head[0] & 0x80 != 0, head[0] & 0x08 != 0, head[1] & 0x80 != 0);
        let (length, extra) = match head[1] & 0x7f {
            126 => (usize::from(u16::from_be_bytes(bytes.get(at + 2..at + 4)?.try_into().ok()?)), 2),
            127 => (usize::try_from(u64::from_be_bytes(bytes.get(at + 2..at + 10)?.try_into().ok()?)).ok()?, 8),
            short => (usize::from(short), 0),
        };
        at = at.checked_add(2 + extra + if masked { 4 } else { 0 })?.checked_add(length)?;
        if finished && !control {
            seen += 1;
        }
    }
    bytes.get(at..)
}

impl AsyncRead for Wire {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let Self { tcp, early } = self.get_mut();
        let Some(early) = early else { return Pin::new(tcp).poll_read(cx, buf) };
        // never take more than the handshake may need: whatever a phone sends
        // right behind it stays in the socket until the key is proven
        let room = PRE_AUTH_BYTES.saturating_sub(early.len()).min(buf.remaining());
        if room == 0 {
            return Poll::Ready(Err(io::Error::other("too much before authentication")));
        }
        let mut piece = ReadBuf::new(buf.initialize_unfilled_to(room));
        ready!(Pin::new(tcp).poll_read(cx, &mut piece))?;
        let read = piece.filled().len();
        early.extend_from_slice(piece.filled());
        buf.advance(read);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Wire {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.tcp).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules { slots: 3, per_ip: 2, failures: 2, penalty: Duration::from_secs(60) };

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 168, 1, last])
    }

    #[test]
    fn one_address_cannot_hold_every_slot_and_strangers_make_room() {
        let mut gate = Gate::default();
        let (first, mut pushed) = gate.admit(ip(9), RULES).unwrap();
        let (_, _held) = gate.admit(ip(9), RULES).unwrap();
        assert!(gate.admit(ip(9), RULES).is_none(), "per address");
        let (_, _other) = gate.admit(ip(8), RULES).unwrap();
        // the house is full: the oldest stranger goes
        assert!(gate.admit(ip(7), RULES).is_some());
        assert_eq!(pushed.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        gate.done(first, false);
        assert!(gate.strikes.is_empty(), "being pushed out is not a failure");
    }

    #[test]
    fn a_paired_phone_is_never_pushed_out_and_always_gets_in() {
        let mut gate = Gate::default();
        let (serial, _) = gate.admit(ip(1), RULES).unwrap();
        gate.done(serial, true);
        let (_, mut phone) = gate.admit(ip(1), RULES).unwrap();
        let kept: Vec<_> = (2..10).map(|n| gate.admit(ip(n), RULES)).collect();
        assert!(kept.iter().all(Option::is_some), "newcomers push each other out");
        assert_eq!(phone.try_recv(), Err(oneshot::error::TryRecvError::Empty), "the known phone stays");
        assert!(gate.admit(ip(1), RULES).is_some());
    }

    #[test]
    fn repeated_failures_close_the_door_for_that_address_only() {
        let mut gate = Gate::default();
        for _ in 0..2 {
            let (serial, _) = gate.admit(ip(5), RULES).unwrap();
            gate.done(serial, false);
        }
        assert!(gate.admit(ip(5), RULES).is_none());
        assert!(gate.admit(ip(6), RULES).is_some());
    }

    #[test]
    fn bytes_sent_early_survive_the_handshake() {
        let mut bytes = b"GET /link HTTP/1.1\r\nHost: x\r\n\r\n".to_vec();
        // two masked text frames (one with a 16-bit length), then what came early
        bytes.extend([0x81, 0x83, 1, 2, 3, 4, b'a', b'b', b'c']);
        bytes.extend([0x81, 0xfe, 0, 130, 1, 2, 3, 4]);
        bytes.extend([0u8; 130]);
        bytes.extend([0x82, 0x81, 9, 9, 9, 9, 7]);
        assert_eq!(unread(&bytes, 2).unwrap(), [0x82, 0x81, 9, 9, 9, 9, 7]);
        assert_eq!(unread(&bytes, 3).unwrap(), [0u8; 0]);
        assert!(unread(&bytes, 4).is_none());
        assert!(unread(b"GET / HTTP/1.1\r\n", 1).is_none());
    }
}
