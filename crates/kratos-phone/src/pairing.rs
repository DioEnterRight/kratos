//! The one-time pairing offer behind the QR code.

use crate::crypto::{b64, random, CryptoError, Secret};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// A pairing code dies after this long.
pub const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);

/// A pairing code to show.
#[derive(Debug, Clone)]
pub struct Pairing {
    pub id: String,
    pub link: String,
    pub expires: Instant,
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
    fn an_offer_dies_with_its_time_or_its_use() {
        let mut offer = Offer::new(PAIRING_TTL).unwrap();
        assert!(offer.live());
        offer.used = true;
        assert!(!offer.live());
        assert!(!Offer::new(Duration::ZERO).unwrap().live());
        assert!(offer.id.starts_with("p-") && offer.id.len() == 18);
    }
}
