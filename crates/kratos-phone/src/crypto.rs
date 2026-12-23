//! The KRATOS Link handshake and sealed frames: ephemeral P-256 ECDH bound to
//! a pre-shared key through HKDF, HMAC key confirmation, AES-256-GCM frames
//! with one implicit counter per direction.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, ECDH_P256};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hkdf, hmac};
use std::fmt;

pub const PROTOCOL: &str = "kratos-link-v1";
pub const PUBLIC_KEY_LEN: usize = 65;
pub const NONCE_LEN: usize = 16;

/// Anything that did not verify. Deliberately says nothing about why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CryptoError;

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the link could not be authenticated")
    }
}

impl std::error::Error for CryptoError {}

/// base64url without padding, as every handshake field uses it.
pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode a base64url field of exactly `N` bytes.
pub fn unb64<const N: usize>(text: &str) -> Result<[u8; N], CryptoError> {
    URL_SAFE_NO_PAD.decode(text).ok().and_then(|v| v.try_into().ok()).ok_or(CryptoError)
}

pub fn random<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut out = [0; N];
    SystemRandom::new().fill(&mut out).map_err(|_| CryptoError)?;
    Ok(out)
}

/// A 32-byte secret: the pairing secret or a device key. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub [u8; 32]);

impl Secret {
    pub fn random() -> Result<Self, CryptoError> {
        random().map(Self)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// One side's fresh key pair; agreeing consumes it.
pub struct Ephemeral {
    private: EphemeralPrivateKey,
    pub public: [u8; PUBLIC_KEY_LEN],
}

impl Ephemeral {
    pub fn generate() -> Result<Self, CryptoError> {
        Self::with_rng(&SystemRandom::new())
    }

    pub(crate) fn with_rng(rng: &dyn SecureRandom) -> Result<Self, CryptoError> {
        let private = EphemeralPrivateKey::generate(&ECDH_P256, rng).map_err(|_| CryptoError)?;
        let public = private.compute_public_key().map_err(|_| CryptoError)?;
        let public = public.as_ref().try_into().map_err(|_| CryptoError)?;
        Ok(Self { private, public })
    }

    /// The link keys, from the peer's public key, the pre-shared key and the transcript.
    pub fn agree(self, peer: &[u8; PUBLIC_KEY_LEN], psk: &Secret, transcript: &[u8; 32]) -> Result<LinkKeys, CryptoError> {
        agree_ephemeral(self.private, &UnparsedPublicKey::new(&ECDH_P256, peer), |shared| LinkKeys::derive(psk, shared, transcript))
            .map_err(|_| CryptoError)?
    }
}

/// The two public hellos as both sides saw them.
#[derive(Debug, Clone, Copy)]
pub struct Hellos<'a> {
    pub mode: &'a str,
    pub id: &'a str,
    pub phone_key: &'a [u8; PUBLIC_KEY_LEN],
    pub phone_nonce: &'a [u8; NONCE_LEN],
    pub pc_key: &'a [u8; PUBLIC_KEY_LEN],
    pub pc_nonce: &'a [u8; NONCE_LEN],
}

impl Hellos<'_> {
    /// SHA-256 over the protocol name, mode, id and both hellos.
    pub fn transcript(&self) -> [u8; 32] {
        let mut ctx = digest::Context::new(&digest::SHA256);
        for text in [PROTOCOL, self.mode, self.id] {
            ctx.update(text.as_bytes());
            ctx.update(&[0]);
        }
        ctx.update(self.phone_key);
        ctx.update(self.phone_nonce);
        ctx.update(self.pc_key);
        ctx.update(self.pc_nonce);
        let mut out = [0; 32];
        out.copy_from_slice(ctx.finish().as_ref());
        out
    }
}

struct OkmLen;

impl hkdf::KeyType for OkmLen {
    fn len(&self) -> usize {
        128
    }
}

/// Everything derived from one handshake.
pub struct LinkKeys {
    pub phone_to_pc: [u8; 32],
    pub pc_to_phone: [u8; 32],
    transcript: [u8; 32],
    mac_pc: hmac::Key,
    mac_phone: hmac::Key,
}

impl LinkKeys {
    pub(crate) fn derive(psk: &Secret, shared: &[u8], transcript: &[u8; 32]) -> Result<Self, CryptoError> {
        let label = [PROTOCOL.as_bytes(), b" keys".as_slice(), transcript.as_slice()];
        let mut okm = [0u8; 128];
        hkdf::Salt::new(hkdf::HKDF_SHA256, &psk.0)
            .extract(shared)
            .expand(&label, OkmLen)
            .and_then(|okm_src| okm_src.fill(&mut okm))
            .map_err(|_| CryptoError)?;
        let part = |at: usize| {
            let mut key = [0u8; 32];
            key.copy_from_slice(&okm[at..at + 32]);
            key
        };
        Ok(Self {
            phone_to_pc: part(0),
            pc_to_phone: part(32),
            transcript: *transcript,
            mac_pc: hmac::Key::new(hmac::HMAC_SHA256, &okm[64..96]),
            mac_phone: hmac::Key::new(hmac::HMAC_SHA256, &okm[96..]),
        })
    }

    /// The proof the PC sends in its hello.
    pub fn pc_mac(&self) -> String {
        b64(hmac::sign(&self.mac_pc, &self.transcript).as_ref())
    }

    /// The proof the phone sends back.
    pub fn phone_mac(&self) -> String {
        b64(hmac::sign(&self.mac_phone, &self.transcript).as_ref())
    }

    pub fn verify_pc(&self, mac: &str) -> Result<(), CryptoError> {
        Self::verify(&self.mac_pc, &self.transcript, mac)
    }

    pub fn verify_phone(&self, mac: &str) -> Result<(), CryptoError> {
        Self::verify(&self.mac_phone, &self.transcript, mac)
    }

    /// Constant-time (ring compares the tags without early exit).
    fn verify(key: &hmac::Key, transcript: &[u8], mac: &str) -> Result<(), CryptoError> {
        hmac::verify(key, transcript, &unb64::<32>(mac)?).map_err(|_| CryptoError)
    }
}

/// AES-256-GCM with the implicit frame counter of one direction.
pub struct FrameKey {
    key: LessSafeKey,
    counter: u64,
}

impl FrameKey {
    pub fn new(key: &[u8; 32]) -> Result<Self, CryptoError> {
        let key = UnboundKey::new(&AES_256_GCM, key).map_err(|_| CryptoError)?;
        Ok(Self { key: LessSafeKey::new(key), counter: 0 })
    }

    fn next_nonce(&mut self) -> Result<Nonce, CryptoError> {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter = self.counter.checked_add(1).ok_or(CryptoError)?;
        Ok(Nonce::assume_unique_for_key(nonce))
    }

    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = self.next_nonce()?;
        let mut frame = Vec::with_capacity(plain.len() + 16);
        frame.extend_from_slice(plain);
        self.key.seal_in_place_append_tag(nonce, Aad::empty(), &mut frame).map_err(|_| CryptoError)?;
        Ok(frame)
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = self.next_nonce()?;
        let mut plain = frame.to_vec();
        let len = self.key.open_in_place(nonce, Aad::empty(), &mut plain).map_err(|_| CryptoError)?.len();
        plain.truncate(len);
        Ok(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../mobile/protocol/vectors.json")).unwrap()
    }

    fn text<'a>(v: &'a Value, key: &str) -> &'a str {
        v[key].as_str().unwrap_or_else(|| panic!("{key} missing"))
    }

    fn bytes<const N: usize>(v: &Value, key: &str) -> [u8; N] {
        unb64(text(v, key)).unwrap()
    }

    #[allow(deprecated)] // the only way to hand ring a fixed scalar
    fn fixed(private: [u8; 32]) -> Ephemeral {
        Ephemeral::with_rng(&ring::test::rand::FixedSliceRandom { bytes: &private }).unwrap()
    }

    #[test]
    fn every_shared_vector_is_reproduced() {
        let all = vectors();
        let handshakes = all["handshakes"].as_array().unwrap();
        assert_eq!(handshakes.len(), 2);
        for v in handshakes {
            let (phone_key, pc_key) = (bytes(v, "phone_epk"), bytes(v, "pc_epk"));
            let transcript = Hellos {
                mode: text(v, "mode"),
                id: text(v, "id"),
                phone_key: &phone_key,
                phone_nonce: &bytes(v, "phone_nonce"),
                pc_key: &pc_key,
                pc_nonce: &bytes(v, "pc_nonce"),
            }
            .transcript();
            assert_eq!(b64(&transcript), text(v, "transcript_hash"));
            let psk = Secret(bytes(v, "psk"));
            let phone = fixed(bytes(v, "phone_private"));
            let pc = fixed(bytes(v, "pc_private"));
            assert_eq!((phone.public, pc.public), (phone_key, pc_key));
            for keys in [
                LinkKeys::derive(&psk, &bytes::<32>(v, "shared_secret"), &transcript).unwrap(),
                phone.agree(&pc_key, &psk, &transcript).unwrap(),
                pc.agree(&phone_key, &psk, &transcript).unwrap(),
            ] {
                assert_eq!(b64(&keys.phone_to_pc), text(v, "key_phone_to_pc"));
                assert_eq!(b64(&keys.pc_to_phone), text(v, "key_pc_to_phone"));
                assert_eq!(keys.pc_mac(), text(v, "pc_mac"));
                assert_eq!(keys.phone_mac(), text(v, "phone_mac"));
                keys.verify_pc(text(v, "pc_mac")).unwrap();
                keys.verify_phone(text(v, "phone_mac")).unwrap();
                assert!(keys.verify_phone(text(v, "pc_mac")).is_err(), "the two proofs are not interchangeable");
            }
            for (key, frames) in [("key_phone_to_pc", "phone_to_pc"), ("key_pc_to_phone", "pc_to_phone")] {
                let mut seal = FrameKey::new(&bytes(v, key)).unwrap();
                let mut open = FrameKey::new(&bytes(v, key)).unwrap();
                for (n, frame) in v[frames].as_array().unwrap().iter().enumerate() {
                    assert_eq!(frame["counter"], n);
                    let sealed = seal.seal(text(frame, "plain").as_bytes()).unwrap();
                    assert_eq!(b64(&sealed), text(frame, "frame"));
                    assert_eq!(open.open(&sealed).unwrap(), text(frame, "plain").as_bytes());
                }
            }
        }
    }

    #[test]
    fn a_changed_repeated_or_short_frame_never_opens() {
        let key = [7; 32];
        let frame = FrameKey::new(&key).unwrap().seal(b"hello").unwrap();
        for at in 0..frame.len() {
            let mut bad = frame.clone();
            bad[at] ^= 1;
            assert!(FrameKey::new(&key).unwrap().open(&bad).is_err());
        }
        let mut open = FrameKey::new(&key).unwrap();
        assert!(open.open(&frame).is_ok());
        assert!(open.open(&frame).is_err(), "a replayed frame meets the next counter");
        assert!(FrameKey::new(&key).unwrap().open(&frame[..10]).is_err());
    }

    #[test]
    fn an_invalid_public_key_or_another_secret_fails() {
        let transcript = [1; 32];
        let psk = Secret([2; 32]);
        assert!(Ephemeral::generate().unwrap().agree(&[4; 65], &psk, &transcript).is_err(), "not a point on the curve");
        let (a, b) = (Ephemeral::generate().unwrap(), Ephemeral::generate().unwrap());
        let (a_pub, b_pub) = (a.public, b.public);
        let good = a.agree(&b_pub, &psk, &transcript).unwrap();
        let bad = b.agree(&a_pub, &Secret([3; 32]), &transcript).unwrap();
        assert!(good.verify_phone(&bad.phone_mac()).is_err());
        assert_eq!(format!("{psk:?}"), "Secret(…)");
    }
}
