//! Three times is a habit: the same request on three separate occasions earns
//! one offer of a short phrase. Only a fingerprint of the words is kept, and
//! "no" is remembered for good.

use serde::{Deserialize, Serialize};

/// Occasions before the offer.
pub const TIMES: u32 = 3;
/// Repeats closer together than this are one occasion.
pub const OCCASION_GAP_SECS: i64 = 30 * 60;
/// Requests remembered; the longest-unused are forgotten first.
const CAPACITY: usize = 200;
/// Words a request needs to be worth shortening.
pub const MIN_WORDS: usize = 3;

const FILLER: &[&str] =
    &["please", "kratos", "hey", "ok", "okay", "can", "could", "you", "would", "kindly", "now", "just", "for", "me", "zara", "na", "yaar"];

/// The request as compared between occasions: lower case, no punctuation, no
/// politeness. `None` when too little is left to be worth a phrase.
pub fn normalize(text: &str) -> Option<String> {
    let lowered = text.to_lowercase();
    let words: Vec<&str> = lowered
        // Hindi vowel signs are part of a word; the danda (U+0964, U+0965) ends a sentence
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '\'' | '.' | '\u{0900}'..='\u{0963}' | '\u{0966}'..='\u{097F}')))
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty() && !FILLER.contains(w))
        .collect();
    (words.len() >= MIN_WORDS).then(|| words.join(" "))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// A digest of the normalised request (never the words themselves).
    pub key: String,
    pub times: u32,
    pub last_at: i64,
    /// Offered already, or declined: never ask again.
    pub closed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HabitBook {
    pub entries: Vec<Entry>,
}

impl HabitBook {
    /// Count one occasion at `at` (unix seconds). True exactly once: when this
    /// is the third separate time.
    pub fn note(&mut self, key: &str, at: i64) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            if e.closed || at.saturating_sub(e.last_at) < OCCASION_GAP_SECS {
                return false;
            }
            e.times += 1;
            e.last_at = at;
            e.closed = e.times >= TIMES;
            return e.closed;
        }
        if self.entries.len() >= CAPACITY {
            if let Some(i) = (0..self.entries.len()).min_by_key(|&i| (self.entries[i].closed, self.entries[i].last_at)) {
                self.entries.remove(i);
            }
        }
        self.entries.push(Entry { key: key.to_string(), times: 1, last_at: at, closed: false });
        false
    }
}

/// What the owner said after an offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Name(String),
    No,
}

/// "call it morning setup", "isko subah wala bolo", "no thanks". A bare "yes"
/// or anything else is not an answer: the phrase has to be chosen.
pub fn answer(text: &str) -> Option<Answer> {
    // transcripts write "Okay, call it …" and "No, thanks."
    let t = text.to_lowercase().replace(',', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_end_matches(['.', '!', '?', '।']);
    let t = t.trim_start_matches("kratos").trim_start();
    let t = ["yes ", "ok ", "okay ", "sure ", "haan ", "ha "].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    if matches!(
        t,
        "no" | "no thanks"
            | "no thank you"
            | "not now"
            | "don't"
            | "don't ask"
            | "nah"
            | "nahi"
            | "nahin"
            | "nahi chahiye"
            | "rehne do"
            | "mat karo"
    ) {
        return Some(Answer::No);
    }
    // not "call this …" or "call that …": those ask for a phone call
    let name = ["call it ", "name it ", "name that ", "save it as ", "save that as ", "iska naam ", "isko "].iter().find_map(|p| {
        let rest = t.strip_prefix(p)?;
        match *p {
            "iska naam " => ["rakho", "rakh do", "rakhdo"].iter().find_map(|s| rest.strip_suffix(s)),
            "isko " => ["bolo", "bulao", "naam do"].iter().find_map(|s| rest.strip_suffix(s)),
            _ => Some(rest),
        }
    })?;
    let name = name.trim().trim_matches(['"', '\'']).trim();
    let words = name.split_whitespace().count();
    (name.chars().count() >= 2 && name.chars().count() <= 40 && words <= 5).then(|| Answer::Name(name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn politeness_and_punctuation_do_not_change_the_request() {
        let a = normalize("Kratos, can you please open YouTube and play lofi?").unwrap();
        assert_eq!(a, normalize("open youtube and play lofi").unwrap());
        assert_eq!(a, "open youtube and play lofi");
        assert_eq!(normalize("open chrome please"), None, "two words need no shortcut");
        assert!(normalize("यूट्यूब पर गाना चलाओ").is_some());
        assert_eq!(normalize("यूट्यूब पर गाना चलाओ।"), normalize("यूट्यूब पर गाना चलाओ"));
    }

    #[test]
    fn three_separate_occasions_offer_once() {
        let mut book = HabitBook::default();
        assert!(!book.note("k", 0));
        assert!(!book.note("k", 60), "same sitting");
        assert!(!book.note("k", OCCASION_GAP_SECS));
        assert!(book.note("k", 3 * OCCASION_GAP_SECS), "third occasion");
        assert!(!book.note("k", 9 * OCCASION_GAP_SECS), "only once");
        assert_eq!(book.entries[0].times, TIMES);
    }

    #[test]
    fn the_book_forgets_old_open_entries_before_closed_ones() {
        let mut book = HabitBook::default();
        for i in 0..TIMES {
            book.note("declined", i64::from(i) * OCCASION_GAP_SECS);
        }
        for i in 0..CAPACITY + 5 {
            book.note(&format!("k{i}"), 1_000_000 + i as i64);
        }
        assert_eq!(book.entries.len(), CAPACITY);
        assert!(book.entries.iter().any(|e| e.key == "declined"), "a no is remembered");
    }

    #[test]
    fn answers_in_english_and_hinglish() {
        let name = |s: &str| Some(Answer::Name(s.into()));
        assert_eq!(answer("Call it morning setup."), name("morning setup"));
        assert_eq!(answer("yes call it \"study time\""), name("study time"));
        assert_eq!(answer("iska naam subah wala rakho"), name("subah wala"));
        assert_eq!(answer("isko kaam shuru bolo"), name("kaam shuru"));
        assert_eq!(answer("Okay, call it morning setup."), name("morning setup"));
        assert_eq!(answer("Kratos, haan, call it study time"), name("study time"));
        for no in ["no", "No, thanks.", "No thanks.", "nahi", "rehne do"] {
            assert_eq!(answer(no), Some(Answer::No), "{no}");
        }
        for other in
            ["yes", "open chrome", "isko delete karo", "call it", "no open the other one", "call this number", "call that restaurant back"]
        {
            assert_eq!(answer(other), None, "{other}");
        }
    }
}
