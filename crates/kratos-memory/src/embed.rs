//! Local, dependency-free embeddings and the vector math behind Cerebro's
//! semantic recall.
//!
//! * **Embedding** — signed feature hashing over word unigrams, word bigrams
//!   and boundary-marked character trigrams (`<de dep epl …`), with sublinear
//!   term frequency and L2 normalisation. Deterministic across runs and
//!   platforms; no model files, no network.
//! * **SimHash codes** — 256-bit sign codes from a subsampled randomized
//!   Hadamard transform. Hamming distance between codes tracks the angle
//!   between vectors, which makes a cheap candidate prefilter.
//! * **int8 quantisation** — per-vector scaled `i8` copies for the in-memory
//!   index, with an AVX2 dot product when the CPU has it.

use std::collections::BTreeSet;

/// Default embedding width (matches `[memory].vector_dim`).
pub const VECTOR_DIM: usize = 384;
pub const MIN_VECTOR_DIM: usize = 64;
pub const MAX_VECTOR_DIM: usize = 2048;
/// Bumped whenever the feature set changes; stored vectors are rebuilt on open.
pub const EMBED_VERSION: i64 = 5;
/// Width of the SimHash prefilter codes.
pub const CODE_BITS: usize = 256;
pub type Code = [u64; 4];

const MAX_EMBED_TOKENS: usize = 1024;
const MAX_TOKEN_CHARS: usize = 40;

const W_UNIGRAM: f32 = 1.0;
const W_BIGRAM: f32 = 0.55;
// Per-token trigram mass (its L2 norm, spread over the token's grams). Above the
// unigram weight so inflections and typos ("deploying", "deploymnet") keep a
// useful share of similarity with the exact word.
const W_TRIGRAM: f32 = 1.5;

const SEED_WORD: u64 = 0xcbf2_9ce4_8422_2325;
const SEED_BIGRAM: u64 = 0x2545_f491_4f6c_dd1d;
const SEED_TRIGRAM: u64 = 0x9e37_79b9_7f4a_7c15;
const SEED_SIGNS: u64 = 0x5bd1_e995_c6a4_a793;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Clamp a configured width to the supported range, rounded down to a
/// multiple of 8 so SIMD loops have no ragged tails in the common case.
pub fn clamp_dim(dim: usize) -> usize {
    (dim.clamp(MIN_VECTOR_DIM, MAX_VECTOR_DIM) / 8) * 8
}

/// Deterministic, L2-normalised embedding at the default width.
pub fn embed(text: &str) -> [f32; VECTOR_DIM] {
    let mut v = [0.0f32; VECTOR_DIM];
    embed_into(text, &mut v);
    v
}

/// Deterministic, L2-normalised embedding at any supported width.
pub fn embed_with_dim(text: &str, dim: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; clamp_dim(dim)];
    embed_into(text, &mut v);
    v
}

/// Embed `text` into `out` (its length is the width). Texts with no content
/// tokens (only stop words or punctuation) produce the zero vector.
pub fn embed_into(text: &str, out: &mut [f32]) {
    out.iter_mut().for_each(|x| *x = 0.0);
    if out.is_empty() {
        return;
    }
    let toks = tokens(text, MAX_EMBED_TOKENS);
    if toks.is_empty() {
        return;
    }
    let mut feats: Vec<(u64, f32)> = Vec::with_capacity(toks.len() * 10);
    let mut chars: Vec<u64> = Vec::with_capacity(MAX_TOKEN_CHARS + 2);
    let mut prev: Option<u64> = None;
    for tok in &toks {
        let h = hash_bytes(SEED_WORD, tok.as_bytes());
        feats.push((h, W_UNIGRAM));
        if let Some(p) = prev {
            feats.push((mix(p.rotate_left(23) ^ h.wrapping_mul(SEED_TRIGRAM) ^ SEED_BIGRAM), W_BIGRAM));
        }
        prev = Some(h);
        if tok.bytes().all(|b| b.is_ascii_digit()) {
            // Numbers match exactly or not at all; "8080" is not like "8081".
            continue;
        }
        chars.clear();
        chars.push('<' as u64);
        chars.extend(tok.chars().map(|c| c as u64));
        chars.push('>' as u64);
        let grams = chars.len().saturating_sub(2);
        if grams == 0 {
            continue;
        }
        // Normalise per token so long words do not drown short ones.
        let w = W_TRIGRAM / (grams as f32).sqrt();
        for g in chars.windows(3) {
            feats.push((mix((g[0] << 42) ^ (g[1] << 21) ^ g[2] ^ SEED_TRIGRAM), w));
        }
    }
    feats.sort_unstable_by_key(|f| f.0);
    let dim = out.len() as u64;
    let mut i = 0;
    while i < feats.len() {
        let (h, w) = feats[i];
        let mut j = i + 1;
        while j < feats.len() && feats[j].0 == h {
            j += 1;
        }
        // Sublinear term frequency: a word said five times is not five times
        // as important as a word said once.
        let weight = w * (1.0 + ((j - i) as f32).ln());
        let idx = (h % dim) as usize;
        if h >> 63 == 0 {
            out[idx] += weight;
        } else {
            out[idx] -= weight;
        }
        i = j;
    }
    normalize(out);
}

pub(crate) fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        let inv = 1.0 / norm;
        v.iter_mut().for_each(|x| *x *= inv);
    }
}

// ---------------------------------------------------------------------------
// Tokens and normalised text
// ---------------------------------------------------------------------------

/// Signs that belong to the word they follow although Unicode does not class
/// them as letters: combining accents, and the virama, nukta and tone marks of
/// Indic and South-East Asian scripts. Cutting there would turn the name
/// "प्रिया" (Priya) into "रिया" (Riya).
pub(crate) fn is_word_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{093C}'
            | '\u{094D}'
            | '\u{0951}'..='\u{0954}'
            | '\u{09BC}'
            | '\u{09CD}'
            | '\u{0A3C}'
            | '\u{0A4D}'
            | '\u{0ABC}'
            | '\u{0ACD}'
            | '\u{0B3C}'
            | '\u{0B4D}'
            | '\u{0BCD}'
            | '\u{0C3C}'
            | '\u{0C4D}'
            | '\u{0CBC}'
            | '\u{0CCD}'
            | '\u{0D3B}'..='\u{0D3C}'
            | '\u{0D4D}'
            | '\u{0DCA}'
            | '\u{0E47}'..='\u{0E4E}'
            | '\u{0EC8}'..='\u{0ECD}'
            | '\u{1037}'
            | '\u{1039}'..='\u{103A}'
            | '\u{17C9}'..='\u{17D3}'
    )
}

/// A character of the Indic scripts (Devanagari to Sinhala).
pub(crate) fn is_indic(c: char) -> bool {
    matches!(c, '\u{0900}'..='\u{0DFF}')
}

/// Zero-width (non-)joiners only choose a glyph shape inside an Indic word.
fn is_silent_joiner(prev: Option<char>, c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}') && prev.is_some_and(is_indic)
}

/// Lower-cased word tokens: Unicode alphanumerics with their combining marks
/// (plus `_`), stop words removed, single Latin letters dropped, long runs
/// truncated to 40 characters.
pub(crate) fn tokens(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_chars = 0usize;
    for ch in text.chars() {
        if is_silent_joiner(cur.chars().next_back(), ch) {
            continue;
        }
        if ch.is_alphanumeric() || ch == '_' || (!cur.is_empty() && is_word_mark(ch)) {
            if cur_chars < MAX_TOKEN_CHARS {
                cur.extend(ch.to_lowercase());
                cur_chars += 1;
            }
        } else if !cur.is_empty() {
            push_token(&mut out, &mut cur);
            cur_chars = 0;
            if out.len() >= max {
                return out;
            }
        }
    }
    if !cur.is_empty() && out.len() < max {
        push_token(&mut out, &mut cur);
    }
    out
}

fn push_token(out: &mut Vec<String>, cur: &mut String) {
    let tok = std::mem::take(cur);
    let mut chars = tok.chars();
    let first = chars.next();
    let multi = chars.next().is_some();
    let keep = match first {
        // One letter says nothing in Latin script but can be a word elsewhere.
        Some(c) => (multi || c.is_ascii_digit() || c > '\u{024F}') && !is_stop_word(&tok),
        None => false,
    };
    if keep {
        out.push(tok);
    }
}

/// Distinct content tokens (stop words removed): what a memory is about, not
/// what it says about it. Compare statements with [`statement_words`].
pub(crate) fn token_set(text: &str) -> BTreeSet<String> {
    tokens(text, 4096).into_iter().collect()
}

/// Case-, punctuation- and whitespace-insensitive form of a memory, used for
/// exact-duplicate detection. Stop words are kept: "the cat" ≠ "cat". So are
/// the symbols that carry meaning: "C++" ≠ "C#", "-5" ≠ "5", "3.5" ≠ "3 5",
/// "$5" ≠ "€5". "don't" becomes "dont".
pub(crate) fn normalized_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_word = false;
    let mut prev: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let number_follows = next.is_some_and(|n| n.is_ascii_digit());
        let after_digit = prev.is_some_and(|p| p.is_ascii_digit());
        let keep = if c.is_alphanumeric() {
            true
        } else if in_word {
            if is_silent_joiner(prev, c) || (matches!(c, '\'' | '\u{2019}') && next.is_some_and(char::is_alphabetic)) {
                continue;
            }
            match c {
                '+' | '#' => prev.is_some_and(|p| p.is_alphabetic() || matches!(p, '+' | '#')),
                '.' | ',' => after_digit && number_follows,
                '%' => after_digit,
                _ => is_word_mark(c),
            }
        } else {
            number_follows
                && matches!(c, '-' | '\u{2212}' | '$' | '€' | '£' | '¥' | '₹')
                && prev.is_none_or(|p| p.is_whitespace() || p == '(')
        };
        if keep {
            if !in_word && !out.is_empty() {
                out.push(' ');
            }
            if c == '\u{2212}' {
                out.push('-');
            } else {
                out.extend(c.to_lowercase());
            }
        }
        in_word = keep;
        prev = Some(c);
    }
    out
}

/// Words that turn a statement around, as [`normalized_text`] writes them
/// (English, Hinglish, Hindi).
const NEGATIONS: &[&str] = &[
    "not",
    "no",
    "never",
    "without",
    "nor",
    "neither",
    "none",
    "nobody",
    "nothing",
    "nowhere",
    "cannot",
    "cant",
    "dont",
    "doesnt",
    "didnt",
    "isnt",
    "arent",
    "wasnt",
    "werent",
    "wont",
    "wouldnt",
    "shouldnt",
    "couldnt",
    "hasnt",
    "havent",
    "hadnt",
    "aint",
    "mustnt",
    "neednt",
    "hardly",
    "barely",
    "rarely",
    "except",
    "unless",
    "anymore",
    "nahi",
    "nahin",
    "nahee",
    "nai",
    "mat",
    "bina",
    "नहीं",
    "नही",
    "मत",
    "न",
    "ना",
    "बिना",
];

pub(crate) fn is_negation(word: &str) -> bool {
    NEGATIONS.contains(&word)
}

/// How many negating words `text` has. Two texts with different counts never
/// say the same thing, however alike the rest reads.
pub(crate) fn negations(text: &str) -> usize {
    normalized_text(text).split(' ').filter(|w| is_negation(w)).count()
}

/// Every word of a statement in order, without the few that never change what
/// it says. Unlike [`tokens`] this keeps "not", "from", "to" and single letters.
pub(crate) fn statement_words(text: &str) -> Vec<String> {
    normalized_text(text).split(' ').filter(|w| !matches!(*w, "" | "the" | "an" | "please")).map(str::to_string).collect()
}

/// 63-bit hash of [`normalized_text`], stored in `memories.content_hash`.
pub(crate) fn content_hash(text: &str) -> i64 {
    (mix(hash_bytes(SEED_WORD, normalized_text(text).as_bytes())) >> 1) as i64
}

pub(crate) fn is_stop_word(token: &str) -> bool {
    STOP_WORDS.binary_search(&token).is_ok()
}

/// Sorted for binary search (a unit test keeps it sorted).
pub(crate) const STOP_WORDS: &[&str] = &[
    "a", "about", "all", "an", "and", "are", "as", "at", "be", "but", "by", "can", "could", "did", "do", "does", "for", "from", "has",
    "have", "how", "i", "if", "in", "into", "is", "it", "its", "just", "kratos", "me", "my", "not", "of", "on", "or", "our", "out",
    "please", "should", "so", "than", "that", "the", "their", "them", "then", "there", "they", "this", "to", "up", "was", "we", "were",
    "what", "when", "where", "which", "who", "why", "will", "with", "would", "you", "your",
];

// ---------------------------------------------------------------------------
// Hashing
// ---------------------------------------------------------------------------

pub(crate) fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    mix(h)
}

/// MurmurHash3 finaliser: spreads FNV's weak low bits across the word.
pub(crate) fn mix(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^ (k >> 33)
}

// ---------------------------------------------------------------------------
// SimHash codes (subsampled randomized Hadamard transform)
// ---------------------------------------------------------------------------

/// 256-bit sign code of `v`. Each bit is the sign of a pseudo-random ±1
/// projection; the Hamming distance between two codes estimates
/// `256 · angle / π`.
pub fn simhash(v: &[f32]) -> Code {
    let n = v.len().next_power_of_two().max(8);
    let mut buf = vec![0.0f32; n];
    let mut code = [0u64; 4];
    let mut bit = 0usize;
    let mut round = 0u64;
    while bit < CODE_BITS {
        for (i, slot) in buf.iter_mut().enumerate() {
            let x = v.get(i).copied().unwrap_or(0.0);
            *slot = if mix(SEED_SIGNS ^ (round << 40) ^ i as u64) & 1 == 1 { -x } else { x };
        }
        fwht(&mut buf);
        for &y in &buf {
            if bit >= CODE_BITS {
                break;
            }
            if y > 0.0 {
                code[bit / 64] |= 1u64 << (bit % 64);
            }
            bit += 1;
        }
        round += 1;
    }
    code
}

/// In-place fast Walsh–Hadamard transform (length must be a power of two).
fn fwht(a: &mut [f32]) {
    let n = a.len();
    let mut h = 1;
    while h < n {
        let mut i = 0;
        while i < n {
            for j in i..i + h {
                let x = a[j];
                let y = a[j + h];
                a[j] = x + y;
                a[j + h] = x - y;
            }
            i += h * 2;
        }
        h *= 2;
    }
}

#[inline]
pub fn hamming(a: &Code, b: &Code) -> u32 {
    (a[0] ^ b[0]).count_ones() + (a[1] ^ b[1]).count_ones() + (a[2] ^ b[2]).count_ones() + (a[3] ^ b[3]).count_ones()
}

pub(crate) fn code_to_blob(code: &Code) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    for w in code {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

pub(crate) fn blob_to_code(blob: &[u8]) -> Option<Code> {
    if blob.len() != 32 {
        return None;
    }
    let mut code = [0u64; 4];
    for (i, chunk) in blob.chunks_exact(8).enumerate() {
        code[i] = u64::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7]]);
    }
    Some(code)
}

// ---------------------------------------------------------------------------
// Dense vectors: blobs, quantisation, dot products
// ---------------------------------------------------------------------------

pub(crate) fn vector_to_blob(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

pub(crate) fn blob_to_vector(blob: &[u8], dim: usize) -> Option<Vec<f32>> {
    if blob.len() != dim * 4 {
        return None;
    }
    Some(blob.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

/// Quantise to `i8` with a per-vector scale; returns the scale such that
/// `v[i] ≈ scale · out[i]`.
pub(crate) fn quantize_into(v: &[f32], out: &mut [i8]) -> f32 {
    let max = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if max <= 0.0 || !max.is_finite() {
        out.iter_mut().for_each(|x| *x = 0);
        return 0.0;
    }
    let inv = 127.0 / max;
    for (o, x) in out.iter_mut().zip(v) {
        *o = (x * inv).round().clamp(-127.0, 127.0) as i8;
    }
    max / 127.0
}

/// Exact dot product (stored vectors are unit length, so this is cosine).
#[inline]
pub(crate) fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            // SAFETY: AVX2 and FMA were detected at runtime just above.
            return unsafe { dot_f32_avx2(a, b) };
        }
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_f32_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    let n = a.len().min(b.len());
    let mut i = 0;
    // SAFETY: every load reads 8 lanes at `i` with `i + 8 <= n`, inside both
    // slices; the caller guarantees AVX2 + FMA.
    let mut out = unsafe {
        let mut sum = _mm256_setzero_ps();
        while i + 8 <= n {
            let va = _mm256_loadu_ps(a.as_ptr().add(i));
            let vb = _mm256_loadu_ps(b.as_ptr().add(i));
            sum = _mm256_fmadd_ps(va, vb, sum);
            i += 8;
        }
        let mut lanes = [0.0f32; 8];
        _mm256_storeu_ps(lanes.as_mut_ptr(), sum);
        lanes.iter().sum::<f32>()
    };
    while i < n {
        out += a[i] * b[i];
        i += 1;
    }
    out
}

/// Integer dot product of two quantised vectors.
pub(crate) type DotI8 = fn(&[i8], &[i8]) -> i32;

/// The fastest `i8` dot product this CPU supports (detected once per call
/// site, then used in tight loops).
pub(crate) fn dot_i8_fn() -> DotI8 {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            return dot_i8_avx2_checked;
        }
    }
    dot_i8_scalar
}

pub(crate) fn dot_i8_scalar(a: &[i8], b: &[i8]) -> i32 {
    a.iter().zip(b).map(|(x, y)| i32::from(*x) * i32::from(*y)).sum()
}

#[cfg(target_arch = "x86_64")]
fn dot_i8_avx2_checked(a: &[i8], b: &[i8]) -> i32 {
    // SAFETY: this function is only handed out by `dot_i8_fn` after AVX2 was
    // detected at runtime.
    unsafe { dot_i8_avx2(a, b) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_i8_avx2(a: &[i8], b: &[i8]) -> i32 {
    use std::arch::x86_64::*;
    let n = a.len().min(b.len());
    let mut i = 0;
    // SAFETY: each 16-byte load starts at `i` with `i + 16 <= n`, inside both
    // slices; the caller guarantees AVX2.
    let mut sum = unsafe {
        let mut acc = _mm256_setzero_si256();
        while i + 16 <= n {
            let va = _mm256_cvtepi8_epi16(_mm_loadu_si128(a.as_ptr().add(i) as *const __m128i));
            let vb = _mm256_cvtepi8_epi16(_mm_loadu_si128(b.as_ptr().add(i) as *const __m128i));
            acc = _mm256_add_epi32(acc, _mm256_madd_epi16(va, vb));
            i += 16;
        }
        let mut lanes = [0i32; 8];
        _mm256_storeu_si256(lanes.as_mut_ptr() as *mut __m256i, acc);
        lanes.iter().sum::<i32>()
    };
    while i < n {
        sum += i32::from(a[i]) * i32::from(b[i]);
        i += 1;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cos(a: &str, b: &str) -> f32 {
        dot_f32(&embed(a), &embed(b))
    }

    #[test]
    fn stop_words_are_sorted_for_binary_search() {
        let mut sorted = STOP_WORDS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, STOP_WORDS);
        assert!(is_stop_word("the") && is_stop_word("kratos") && !is_stop_word("rust"));
    }

    #[test]
    fn tokens_keep_digits_drop_noise_and_truncate() {
        assert_eq!(tokens("Port 8080 is OPEN, v2!", 10), vec!["port", "8080", "open", "v2"]);
        assert_eq!(tokens("a b 7 x", 10), vec!["7"]);
        let long = "x".repeat(500);
        assert_eq!(tokens(&long, 10)[0].chars().count(), MAX_TOKEN_CHARS);
        assert_eq!(tokens("one two three four", 2).len(), 2);
        assert_eq!(tokens("ÉCOLE Straße", 10), vec!["école", "straße"]);
    }

    #[test]
    fn embeddings_are_normalized_deterministic_and_width_aware() {
        let a = embed("Rust borrow checker ownership");
        let norm: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4);
        assert_eq!(a, embed("Rust borrow checker ownership"));
        let wide = embed_with_dim("Rust borrow checker ownership", 1000);
        assert_eq!(wide.len(), 1000 / 8 * 8);
        assert_eq!(embed_with_dim("x", 10).len(), MIN_VECTOR_DIM);
        assert!(embed("the of and").iter().all(|x| *x == 0.0), "stop words alone carry no meaning");
    }

    #[test]
    fn similar_text_scores_higher_than_unrelated_text() {
        assert!(cos("Rust borrow checker ownership", "ownership rules in the Rust borrow checker") > 0.6);
        assert!(cos("Rust borrow checker ownership", "banana bread recipe with walnuts").abs() < 0.2);
        // Inflections and typos keep a useful amount of similarity via trigrams.
        assert!(cos("deployment pipeline", "deploying the pipelines") > 0.3);
        assert!(cos("deployment pipeline", "deploymnet pipline") > 0.3);
        // Word order matters a little (bigrams), but not much.
        let ab = cos("glass shader hud", "hud glass shader");
        assert!(ab > 0.7 && ab < 0.999);
    }

    #[test]
    fn normalized_hash_ignores_case_punctuation_and_spacing() {
        assert_eq!(content_hash("Dexter ships on Fridays."), content_hash("  dexter   SHIPS on fridays!! "));
        assert_ne!(content_hash("Dexter ships on Fridays"), content_hash("Dexter ships on Mondays"));
        assert_eq!(normalized_text("Hello,   World!"), "hello world");
        assert!(content_hash("anything") >= 0);
    }

    #[test]
    fn normalized_text_keeps_symbols_that_carry_meaning() {
        for (a, b) in [
            ("The backend team uses C++", "The backend team uses C#"),
            ("The backend team uses C++", "The backend team uses C"),
            ("the offset is 5", "the offset is -5"),
            ("the ratio is 3.5", "the ratio is 3 5"),
            ("the fee is $5", "the fee is €5"),
            ("the discount is 5", "the discount is 5%"),
        ] {
            assert_ne!(content_hash(a), content_hash(b), "{a} / {b}");
        }
        assert_eq!(normalized_text("I don't use C++, F# or 'quotes' (-5 to 1,000)."), "i dont use c++ f# or quotes -5 to 1,000");
        assert_eq!(normalized_text("due 2026-12-24 #work - now"), "due 2026 12 24 work now");
    }

    #[test]
    fn hindi_words_stay_whole() {
        assert_eq!(tokens("प्रिया को चाय पसंद है।", 10), vec!["प्रिया", "को", "चाय", "पसंद", "है"]);
        assert_eq!(tokens("पत्नी", 10), vec!["पत्नी"]);
        assert_eq!(tokens("क्\u{200D}ष", 10), tokens("क्ष", 10), "a joiner only changes the glyph");
        assert_ne!(token_set("प्रिया"), token_set("रिया"));
        assert_eq!(normalized_text("प्रिया, पत्नी!"), "प्रिया पत्नी");
        assert_eq!(tokens("cafe\u{301} bar", 10).len(), 2, "a combining accent does not cut a word");
    }

    #[test]
    fn negations_are_counted_in_three_languages() {
        for text in [
            "it is not locked",
            "it isn't locked",
            "it isn’t locked",
            "never lock it",
            "chai nahi chahiye",
            "मुझे चाय नहीं चाहिए",
            "lock mat karo",
        ] {
            assert_eq!(negations(text), 1, "{text}");
        }
        assert_eq!(negations("the note about another knot"), 0);
    }

    #[test]
    fn simhash_tracks_angle() {
        let base = embed("liquid glass shader for the holographic hud");
        let near = embed("holographic hud liquid glass shaders");
        let far = embed("quarterly tax invoice for the accountant");
        let (cb, cn, cf) = (simhash(&base), simhash(&near), simhash(&far));
        assert!(hamming(&cb, &cn) < hamming(&cb, &cf), "{} vs {}", hamming(&cb, &cn), hamming(&cb, &cf));
        assert_eq!(hamming(&cb, &cb), 0);
        assert_eq!(blob_to_code(&code_to_blob(&cb)), Some(cb));
        // Small widths still fill all 256 bits through extra rounds.
        let small = embed_with_dim("liquid glass shader", 64);
        let code = simhash(&small);
        assert!(code.iter().map(|w| w.count_ones()).sum::<u32>() > 40);
    }

    #[test]
    fn quantized_dot_matches_exact_cosine() {
        let a = embed("keyboard hook debounce for the kill switch");
        let b = embed("debounce the keyboard hook");
        let mut qa = vec![0i8; VECTOR_DIM];
        let mut qb = vec![0i8; VECTOR_DIM];
        let sa = quantize_into(&a, &mut qa);
        let sb = quantize_into(&b, &mut qb);
        let exact = dot_f32(&a, &b);
        let fast = sa * sb * dot_i8_fn()(&qa, &qb) as f32;
        let scalar = sa * sb * dot_i8_scalar(&qa, &qb) as f32;
        assert!((exact - fast).abs() < 0.02, "{exact} vs {fast}");
        assert_eq!(fast, scalar);
        let mut zeros = vec![1i8; 8];
        assert_eq!(quantize_into(&[0.0; 8], &mut zeros), 0.0);
        assert!(zeros.iter().all(|z| *z == 0));
    }

    #[test]
    fn blobs_roundtrip_and_reject_wrong_widths() {
        let v = embed_with_dim("roundtrip", 128);
        let blob = vector_to_blob(&v);
        assert_eq!(blob_to_vector(&blob, 128), Some(v));
        assert_eq!(blob_to_vector(&blob, 384), None);
    }
}
