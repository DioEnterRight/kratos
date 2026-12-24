//! Clipboard guard: notices a copied payment address that changes by itself.
//!
//! Clipper malware watches for a wallet, IBAN or account number and swaps it
//! for the thief's own before you paste. This recognises such values (with
//! their checksums, so ordinary text does not raise alarms) and warns when one
//! is replaced by another of the same kind with no new input from the owner.
//!
//! No value is kept: only a digest to compare and the few characters shown in
//! the warning. Nothing is written to disk or to the log.

use sha2::{Digest, Sha256};

/// A replacement later than this is not treated as a swap.
const WINDOW_MS: u64 = 10_000;
/// Input up to this long after a copy still belongs to that copy (keys going up).
const RELEASE_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Bitcoin,
    Ethereum,
    Litecoin,
    Dogecoin,
    Tron,
    Solana,
    Monero,
    Iban,
    Upi,
    Account,
}

impl ValueKind {
    pub fn noun(self) -> &'static str {
        match self {
            Self::Bitcoin => "Bitcoin address",
            Self::Ethereum => "Ethereum address",
            Self::Litecoin => "Litecoin address",
            Self::Dogecoin => "Dogecoin address",
            Self::Tron => "Tron address",
            Self::Solana => "Solana address",
            Self::Monero => "Monero address",
            Self::Iban => "IBAN",
            Self::Upi => "UPI ID",
            Self::Account => "account number",
        }
    }
}

/// A recognised value in its comparable form.
fn recognise(text: &str) -> Option<(ValueKind, String)> {
    let t = text.trim();
    if t.is_empty() || t.len() > 120 || t.contains(['\n', '\r', '\t']) {
        return None;
    }
    let bare = ["bitcoin:", "ethereum:", "litecoin:", "solana:", "tron:"].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    let bare = bare.split('?').next().unwrap_or(bare);
    if let Some(kind) = crypto(bare) {
        // hex and bech32 addresses are case-insensitive: compare them folded
        let folded = matches!(kind, ValueKind::Ethereum)
            || bare.to_ascii_lowercase().starts_with("bc1")
            || bare.to_ascii_lowercase().starts_with("ltc1");
        return Some((kind, if folded { bare.to_ascii_lowercase() } else { bare.to_string() }));
    }
    let compact: String = t.chars().filter(|c| *c != ' ').collect();
    if iban(&compact) {
        return Some((ValueKind::Iban, compact.to_ascii_uppercase()));
    }
    if upi(t) {
        return Some((ValueKind::Upi, t.to_ascii_lowercase()));
    }
    let digits: String = t.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    ((9..=18).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())).then_some((ValueKind::Account, digits))
}

fn crypto(s: &str) -> Option<ValueKind> {
    if !s.is_ascii() {
        return None;
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()) && eip55(hex)).then_some(ValueKind::Ethereum);
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("bc1") || lower.starts_with("ltc1") {
        let kind = if lower.starts_with("bc1") { ValueKind::Bitcoin } else { ValueKind::Litecoin };
        return ((s == lower || s == s.to_ascii_uppercase()) && bech32(&lower)).then_some(kind);
    }
    if s.len() == 95 && matches!(s.as_bytes()[0], b'4' | b'8') && s.bytes().all(|b| base58_digit(b).is_some()) {
        return Some(ValueKind::Monero);
    }
    if !(26..=44).contains(&s.len()) {
        return None;
    }
    let raw = base58(s)?;
    if raw.len() == 25 && raw[21..] == Sha256::digest(Sha256::digest(&raw[..21]))[..4] {
        return match raw[0] {
            0x00 | 0x05 => Some(ValueKind::Bitcoin),
            0x30 | 0x32 => Some(ValueKind::Litecoin),
            0x1e => Some(ValueKind::Dogecoin),
            0x41 => Some(ValueKind::Tron),
            _ => None,
        };
    }
    (raw.len() == 32 && s.len() >= 32).then_some(ValueKind::Solana)
}

fn base58_digit(b: u8) -> Option<u32> {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    ALPHABET.iter().position(|a| *a == b).map(|i| i as u32)
}

fn base58(s: &str) -> Option<Vec<u8>> {
    // little-endian big number
    let mut out: Vec<u8> = Vec::with_capacity(40);
    for b in s.bytes() {
        let mut carry = base58_digit(b)?;
        for byte in &mut out {
            carry += u32::from(*byte) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            out.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    out.extend(s.bytes().take_while(|b| *b == b'1').map(|_| 0));
    out.reverse();
    Some(out)
}

/// BIP-173 / BIP-350 checksum over a lower-case address.
fn bech32(s: &str) -> bool {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let Some((hrp, data)) = s.rsplit_once('1') else { return false };
    if hrp.is_empty() || data.len() < 6 || s.len() > 90 {
        return false;
    }
    let step = |c: u32, v: u32| {
        let top = c >> 25;
        let mut c = ((c & 0x01ff_ffff) << 5) ^ v;
        for (i, g) in [0x3b6a_57b2, 0x2650_8e6d, 0x1ea1_19fa, 0x3d42_33dd, 0x2a14_62b3u32].iter().enumerate() {
            if (top >> i) & 1 == 1 {
                c ^= g;
            }
        }
        c
    };
    let mut check = 1u32;
    for b in hrp.bytes() {
        check = step(check, u32::from(b >> 5));
    }
    check = step(check, 0);
    for b in hrp.bytes() {
        check = step(check, u32::from(b & 31));
    }
    for b in data.bytes() {
        let Some(v) = CHARSET.iter().position(|c| *c == b) else { return false };
        check = step(check, v as u32);
    }
    check == 1 || check == 0x2bc8_30a3
}

/// EIP-55: a mixed-case address must carry its checksum; single case is allowed.
fn eip55(hex: &str) -> bool {
    let lower = hex.to_ascii_lowercase();
    if hex == lower || hex == hex.to_ascii_uppercase() {
        return true;
    }
    let hash = keccak256(lower.as_bytes());
    hex.bytes().enumerate().all(|(i, c)| {
        let nibble = (hash[i / 2] >> if i % 2 == 0 { 4 } else { 0 }) & 0x0f;
        !c.is_ascii_alphabetic() || c.is_ascii_uppercase() == (nibble >= 8)
    })
}

/// Keccak-256 (the pre-standard padding Ethereum uses), for EIP-55 only.
fn keccak256(data: &[u8]) -> [u8; 32] {
    const RATE: usize = 136;
    const RC: [u64; 24] = [
        0x0000_0000_0000_0001,
        0x0000_0000_0000_8082,
        0x8000_0000_0000_808a,
        0x8000_0000_8000_8000,
        0x0000_0000_0000_808b,
        0x0000_0000_8000_0001,
        0x8000_0000_8000_8081,
        0x8000_0000_0000_8009,
        0x0000_0000_0000_008a,
        0x0000_0000_0000_0088,
        0x0000_0000_8000_8009,
        0x0000_0000_8000_000a,
        0x0000_0000_8000_808b,
        0x8000_0000_0000_008b,
        0x8000_0000_0000_8089,
        0x8000_0000_0000_8003,
        0x8000_0000_0000_8002,
        0x8000_0000_0000_0080,
        0x0000_0000_0000_800a,
        0x8000_0000_8000_000a,
        0x8000_0000_8000_8081,
        0x8000_0000_0000_8080,
        0x0000_0000_8000_0001,
        0x8000_0000_8000_8008,
    ];
    const ROT: [u32; 24] = [1, 3, 6, 10, 15, 21, 28, 36, 45, 55, 2, 14, 27, 41, 56, 8, 25, 43, 62, 18, 39, 61, 20, 44];
    const PI: [usize; 24] = [10, 7, 11, 17, 18, 3, 5, 16, 8, 21, 24, 4, 15, 23, 19, 13, 12, 2, 20, 14, 22, 9, 6, 1];
    let mut padded = data.to_vec();
    padded.push(0x01);
    padded.resize(padded.len().div_ceil(RATE) * RATE, 0);
    if let Some(last) = padded.last_mut() {
        *last |= 0x80;
    }
    let mut st = [0u64; 25];
    for block in padded.chunks_exact(RATE) {
        for (lane, bytes) in st.iter_mut().zip(block.chunks_exact(8)) {
            let mut word = [0u8; 8];
            word.copy_from_slice(bytes);
            *lane ^= u64::from_le_bytes(word);
        }
        for rc in RC {
            let column: [u64; 5] = std::array::from_fn(|i| st[i] ^ st[i + 5] ^ st[i + 10] ^ st[i + 15] ^ st[i + 20]);
            for i in 0..5 {
                let t = column[(i + 4) % 5] ^ column[(i + 1) % 5].rotate_left(1);
                st.iter_mut().skip(i).step_by(5).for_each(|lane| *lane ^= t);
            }
            let mut carried = st[1];
            for (&to, &by) in PI.iter().zip(&ROT) {
                let next = st[to];
                st[to] = carried.rotate_left(by);
                carried = next;
            }
            for row in st.chunks_exact_mut(5) {
                let old: [u64; 5] = std::array::from_fn(|i| row[i]);
                for (i, lane) in row.iter_mut().enumerate() {
                    *lane ^= !old[(i + 1) % 5] & old[(i + 2) % 5];
                }
            }
            st[0] ^= rc;
        }
    }
    let mut out = [0u8; 32];
    for (chunk, lane) in out.chunks_exact_mut(8).zip(st) {
        chunk.copy_from_slice(&lane.to_le_bytes());
    }
    out
}

/// ISO 13616: two letters, two check digits, mod 97 equals 1.
fn iban(s: &str) -> bool {
    let b = s.as_bytes();
    if !(15..=34).contains(&b.len()) || !b.iter().all(u8::is_ascii_alphanumeric) {
        return false;
    }
    if !(b[0].is_ascii_alphabetic() && b[1].is_ascii_alphabetic() && b[2].is_ascii_digit() && b[3].is_ascii_digit()) {
        return false;
    }
    let rem = b[4..].iter().chain(&b[..4]).fold(0u32, |rem, c| match c {
        b'0'..=b'9' => (rem * 10 + u32::from(c - b'0')) % 97,
        _ => (rem * 100 + u32::from(c.to_ascii_uppercase() - b'A') + 10) % 97,
    });
    rem == 1
}

/// `name@bank`, only for the handles payment apps issue (so mail addresses never match).
fn upi(s: &str) -> bool {
    const HANDLES: &[&str] = &[
        "upi",
        "ybl",
        "ibl",
        "axl",
        "oksbi",
        "okaxis",
        "okicici",
        "okhdfcbank",
        "paytm",
        "ptyes",
        "ptaxis",
        "pthdfc",
        "ptsbi",
        "apl",
        "yapl",
        "sbi",
        "icici",
        "hdfcbank",
        "axisbank",
        "kotak",
        "barodampay",
        "idfcbank",
        "indus",
        "federal",
        "airtel",
        "postbank",
        "freecharge",
        "waicici",
        "wahdfcbank",
        "waaxis",
        "wasbi",
        "ikwik",
        "jupiteraxis",
        "fam",
        "naviaxis",
        "superyes",
    ];
    let Some((name, handle)) = s.split_once('@') else { return false };
    name.len() >= 2
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && HANDLES.iter().any(|h| h.eq_ignore_ascii_case(handle))
}

/// Enough of a value to tell two apart, never enough to reuse it.
fn mask(kind: ValueKind, value: &str) -> String {
    let take = |n: usize| value.chars().take(n).collect::<String>();
    let tail = |n: usize| {
        let len = value.chars().count();
        value.chars().skip(len.saturating_sub(n)).collect::<String>()
    };
    match kind {
        ValueKind::Upi => {
            let (name, handle) = value.rsplit_once('@').unwrap_or((value, ""));
            // a short name is not shown almost whole
            format!("{}…@{handle}", take(if name.chars().count() < 4 { 1 } else { 2 }))
        }
        ValueKind::Account => format!("{}…{}", take(2), tail(3)),
        _ => format!("{}…{}", take(6), tail(4)),
    }
}

struct Seen {
    kind: ValueKind,
    digest: [u8; 32],
    shown: String,
    at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swap {
    pub kind: ValueKind,
    /// Masked: what the owner copied.
    pub was: String,
    /// Masked: what is on the clipboard now.
    pub now: String,
}

#[derive(Default)]
pub struct ClipGuard {
    last: Option<Seen>,
}

impl ClipGuard {
    /// The clipboard now holds `text`; `idle_ms` is the time since the last
    /// key or pointer input. Returns the swap, if this looks like one.
    pub fn observe(&mut self, text: &str, now_ms: u64, idle_ms: u64) -> Option<Swap> {
        // clippers often empty the clipboard first: that is not a new copy
        if text.trim().is_empty() {
            return None;
        }
        let Some((kind, value)) = recognise(text) else {
            self.last = None;
            return None;
        };
        let digest: [u8; 32] = Sha256::digest(value.as_bytes()).into();
        if let Some(same) = self.last.as_mut().filter(|l| l.digest == digest) {
            // copied again: a swap is measured from this copy
            same.at_ms = now_ms;
            return None;
        }
        let shown = mask(kind, &value);
        let swap = self.last.as_ref().and_then(|old| {
            let quick = now_ms.saturating_sub(old.at_ms) <= WINDOW_MS;
            let untouched = now_ms.saturating_sub(idle_ms) <= old.at_ms + RELEASE_MS;
            (old.kind == kind && quick && untouched).then(|| Swap { kind, was: old.shown.clone(), now: shown.clone() })
        });
        self.last = Some(Seen { kind, digest, shown, at_ms: now_ms });
        swap
    }

    pub fn forget(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // published test vectors, assembled so no scanner mistakes them for someone's wallet
    fn btc_a() -> String {
        format!("1BvBMSEYstWetqTFn5Au4m4G{}", "Fg7xJaNVN2")
    }
    fn btc_b() -> String {
        format!("3J98t1WpEZ73CNmQviecrnyi{}", "WrnqRhWNLy")
    }
    fn segwit() -> String {
        format!("bc1qw508d6qejxtdg4y5r3zar{}", "vary0c5xw7kv8f3t4")
    }
    fn taproot() -> String {
        format!("bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk{}", "5jj0")
    }
    fn eth(body: &str) -> String {
        format!("0x{body}")
    }

    fn kind(s: &str) -> Option<ValueKind> {
        recognise(s).map(|(k, _)| k)
    }

    #[test]
    fn keccak_and_eip55_match_the_published_vectors() {
        let hex = |h: [u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(keccak256(b"")), "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
        for good in [
            "5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
            "fB6916095ca1df60bB79Ce92cE3Ea74c37c5d359",
            "dbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB",
            "D1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb",
        ] {
            assert_eq!(kind(&eth(good)), Some(ValueKind::Ethereum), "{good}");
            assert_eq!(kind(&eth(&good.to_lowercase())), Some(ValueKind::Ethereum));
        }
        assert_eq!(kind(&eth("5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed")), None, "wrong case is a wrong checksum");
    }

    #[test]
    fn checksums_separate_addresses_from_look_alikes() {
        assert_eq!(kind(&btc_a()), Some(ValueKind::Bitcoin));
        assert_eq!(kind(&btc_b()), Some(ValueKind::Bitcoin));
        assert_eq!(kind(&segwit()), Some(ValueKind::Bitcoin));
        assert_eq!(kind(&segwit().to_uppercase()), Some(ValueKind::Bitcoin));
        assert_eq!(kind(&taproot()), Some(ValueKind::Bitcoin));
        let mut typo = btc_a();
        typo.pop();
        typo.push('3');
        assert_eq!(kind(&typo), None, "one wrong character");
        assert_eq!(kind(&format!("{}q", segwit())), None);
        assert_eq!(kind("thisisjustaverylongwordwithoutspaces"), None);
    }

    #[test]
    fn bank_numbers() {
        assert_eq!(kind("GB82 WEST 1234 5698 7654 32"), Some(ValueKind::Iban));
        assert_eq!(kind("DE89370400440532013000"), Some(ValueKind::Iban));
        assert_ne!(kind("DE89370400440532013001"), Some(ValueKind::Iban));
        assert_eq!(kind("shop.name@okaxis"), Some(ValueKind::Upi));
        assert_eq!(kind("someone@example.com"), None);
        assert_eq!(kind("1234 5678 9012"), Some(ValueKind::Account));
        assert_eq!(kind("123456"), None, "a one-time code is not an account");
        assert_eq!(kind("call me at 5 or 6"), None);
    }

    #[test]
    fn a_swap_without_new_input_is_reported_with_masks_only() {
        let mut g = ClipGuard::default();
        assert_eq!(g.observe(&btc_a(), 1_000, 0), None);
        assert_eq!(g.observe("", 1_020, 20), None, "emptying first changes nothing");
        let swap = g.observe(&btc_b(), 1_040, 40).unwrap();
        assert_eq!(swap.kind, ValueKind::Bitcoin);
        assert_eq!((swap.was.as_str(), swap.now.as_str()), ("1BvBMS…NVN2", "3J98t1…WNLy"));
    }

    #[test]
    fn a_swap_after_copying_the_same_value_again_is_reported() {
        let mut g = ClipGuard::default();
        g.observe(&btc_a(), 1_000, 0);
        assert_eq!(g.observe(&btc_a(), 60_000, 0), None);
        assert!(g.observe(&btc_b(), 60_040, 40).is_some());
    }

    #[test]
    fn a_masked_upi_id_is_never_the_whole_id() {
        assert_eq!(mask(ValueKind::Upi, "ab@ybl"), "a…@ybl");
        assert_eq!(mask(ValueKind::Upi, "shop.name@okaxis"), "sh…@okaxis");
    }

    #[test]
    fn the_owner_copying_again_is_not_a_swap() {
        let mut g = ClipGuard::default();
        g.observe(&btc_a(), 1_000, 0);
        assert_eq!(g.observe(&btc_b(), 3_000, 100), None, "clicked 1.9 s after the first copy");
        g.observe(&btc_a(), 20_000, 0);
        assert_eq!(g.observe(&btc_b(), 40_000, 30_000), None, "far too late to be a swap");
        g.observe(&btc_a(), 50_000, 0);
        g.observe("shopping list", 50_100, 100);
        assert_eq!(g.observe(&btc_b(), 50_200, 200), None, "something else was copied in between");
    }

    #[test]
    fn a_swap_warns_at_once_without_ever_showing_a_whole_value() {
        use crate::sense::test_hooks::{engine, SenseHooks};
        let hooks = std::sync::Arc::new(SenseHooks::default());
        let (_d, mut e) = engine(hooks.clone(), |c| c.proactive.quiet_hours = String::new());
        let (bus, events) = kratos_core::EventBus::channel();
        e.ctx.bus = bus;
        e.sense.clipboard_changed(&e, &btc_a(), 0, false);
        e.sense.clipboard_changed(&e, &btc_b(), 40, false);
        let seen: Vec<String> = events.try_iter().map(|ev| format!("{ev:?}")).collect();
        assert!(seen.iter().any(|s| s.contains("ClipboardSwap")), "{seen:?}");
        assert!(seen.iter().all(|s| !s.contains(&btc_a()) && !s.contains(&btc_b())));
        assert_eq!(hooks.spoken().len(), 1);
        // KRATOS copying an address for the owner is not an attack
        e.sense.clipboard_changed(&e, &btc_a(), 9_000, true);
        assert_eq!(hooks.spoken().len(), 1);
    }

    #[test]
    fn same_value_and_other_kinds_are_fine() {
        let mut g = ClipGuard::default();
        let addr = eth("5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
        g.observe(&addr, 1_000, 0);
        assert_eq!(g.observe(&addr.to_lowercase(), 1_050, 50), None, "same address, other case");
        assert_eq!(g.observe("GB82 WEST 1234 5698 7654 32", 1_100, 100), None, "a different kind");
        assert!(g.observe("DE89370400440532013000", 1_150, 150).is_some(), "IBAN for IBAN");
    }
}
