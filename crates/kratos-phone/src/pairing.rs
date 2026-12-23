//! The one-time pairing offer behind the QR code.

use crate::crypto::{b64, random, CryptoError, Secret};
use std::fmt::Write as _;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// A pairing code dies after this long.
pub const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);

/// A pairing code to show.
#[derive(Clone)]
pub struct Pairing {
    pub id: String,
    pub link: String,
    pub expires: Instant,
}

/// The link carries the secret, so it is never printed by accident.
impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing").field("id", &self.id).field("expires", &self.expires).finish_non_exhaustive()
    }
}

/// A link carries at most this many hosts.
const MAX_HOSTS: usize = 8;

/// Where a phone may be sent: this network only, never a public address.
/// `loopback` is for tests.
pub fn allowed_host(host: &str, loopback: bool) -> bool {
    if let Some(name) = host.strip_suffix(".local") {
        return !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            let [a, b, ..] = ip.octets();
            ip.is_private() || ip.is_link_local() || (a == 100 && (64..128).contains(&b)) || (loopback && ip.is_loopback())
        }
        Ok(IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80 || (loopback && ip.is_loopback())
        }
        Err(_) => false,
    }
}

/// The hosts that go into a link, best route first.
pub(crate) fn link_hosts(hosts: &[String], loopback: bool) -> Vec<String> {
    hosts.iter().filter(|h| allowed_host(h, loopback)).take(MAX_HOSTS).cloned().collect()
}

/// The offer the server checks against.
pub(crate) struct Offer {
    pub id: String,
    pub secret: Secret,
    pub expires: Instant,
    /// Spent by a phone that proved it knows the secret.
    pub used: bool,
}

impl Offer {
    pub fn new(ttl: Duration) -> Result<Self, CryptoError> {
        Ok(Self { id: new_id('p')?, secret: Secret::random()?, expires: Instant::now() + ttl, used: false })
    }

    pub fn live(&self) -> bool {
        !self.used && Instant::now() < self.expires
    }
}

pub(crate) fn new_id(kind: char) -> Result<String, CryptoError> {
    let mut id = format!("{kind}-");
    for byte in random::<8>()? {
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
}

/// `kratos://pair?…`, as the QR code and COPY LINK carry it.
pub fn pairing_link(id: &str, secret: &Secret, port: u16, hosts: &[String], name: &str) -> String {
    let mut n = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            n.push(b as char);
        } else {
            let _ = write!(n, "%{b:02X}");
        }
    }
    format!("kratos://pair?v=1&i={id}&k={}&p={port}&h={}&n={n}", b64(&secret.0), hosts.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_matches_the_shared_vector() {
        let all: serde_json::Value = serde_json::from_str(include_str!("../../../mobile/protocol/vectors.json")).unwrap();
        let v = &all["pairing_link"];
        let hosts: Vec<String> = v["hosts"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect();
        let key = Secret(crate::crypto::unb64(v["key"].as_str().unwrap()).unwrap());
        let port = v["port"].as_u64().unwrap() as u16;
        assert_eq!(pairing_link(v["id"].as_str().unwrap(), &key, port, &hosts, v["name"].as_str().unwrap()), v["link"].as_str().unwrap());
    }

    #[test]
    fn a_link_only_ever_points_into_this_network() {
        for ok in
            ["192.168.1.4", "10.0.0.2", "172.16.9.9", "169.254.3.3", "100.64.0.1", "100.127.255.254", "fd12::1", "fe80::1", "my-pc.local"]
        {
            assert!(allowed_host(ok, false), "{ok}");
        }
        for no in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "127.0.0.1", "::1", "2001:4860::1", "example.com", "a&k=b.local", ".local", ""] {
            assert!(!allowed_host(no, false), "{no}");
        }
        assert!(allowed_host("127.0.0.1", true));
        let many: Vec<String> = (1..20).map(|n| format!("10.0.0.{n}")).collect();
        assert_eq!(link_hosts(&many, false), many[..8]);
        let shown = format!("{:?}", Pairing { id: "p-1".into(), link: "kratos://pair?k=SEKRIT".into(), expires: Instant::now() });
        assert!(!shown.contains("SEKRIT"), "{shown}");
    }

    #[test]
    fn an_offer_dies_with_its_time_or_its_use() {
        let mut offer = Offer::new(PAIRING_TTL).unwrap();
        assert!(offer.live());
        offer.used = true;
        assert!(!offer.live());
        assert!(!Offer::new(Duration::ZERO).unwrap().live());
        assert!(offer.id.starts_with("p-") && offer.id.len() == 18);
    }
}
