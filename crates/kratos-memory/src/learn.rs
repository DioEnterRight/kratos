//! Self-learn: short lessons KRATOS discovers while working (which controls
//! reach a goal in an app, how to talk to a specific person), kept in Cerebro
//! and offered back on related later tasks.
//!
//! The store is one bounded JSON list in the `kv` table (key [`LEARN_KEY`]) of
//! the store the memory mode picks (disk in long-term, RAM in short-term,
//! nowhere when off; see [`MemoryRouter`](crate::MemoryRouter)). Text is
//! cleaned and capped here; secrets are redacted by the caller (this crate
//! knows nothing about them). Entries are *data*: the prompt layer quotes them
//! and never lets them act as instructions.
//!
//! Relevance is plain word overlap between the task text and an entry's
//! subject and lesson (a subject named in the task counts most), nudged by use
//! count and recency. Nothing leaves the machine from here.

use crate::embed::{is_indic, is_word_mark, negations, normalized_text};
use crate::{unix_secs, Cerebro, MemoryError, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

/// `kv` key of the learning list inside the current store.
pub const LEARN_KEY: &str = "selflearn:v1";
/// Entries kept; the least used, oldest ones go first.
pub const LEARN_MAX: usize = 300;
/// Longest subject (app or person), in characters.
pub const SUBJECT_MAX: usize = 60;
/// Longest lesson, in characters.
pub const LESSON_MAX: usize = 240;
/// Longest source tag, in characters.
pub const SOURCE_MAX: usize = 24;

/// One learned lesson.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Learning {
    pub id: i64,
    /// The app or person it is about.
    pub subject: String,
    /// The lesson, one short plain sentence or two.
    pub lesson: String,
    /// Where it came from: `ui` (a verified UI path), `model` (the model noted it), `user` (edited by the owner).
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Last time it was offered to a task (0 = never).
    pub last_used: i64,
    /// Times it was offered to a task or learned again.
    pub uses: u32,
}

/// Outcome of a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    pub id: i64,
    /// `false` when it matched an existing lesson (which was refreshed instead).
    pub created: bool,
}

/// One line: whitespace collapsed, control characters gone, at most `max` characters.
pub fn clean_line(text: &str, max: usize) -> String {
    let joined: String =
        text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(max).collect::<String>().trim_end().to_string()
}

const STOP: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "this",
    "that",
    "from",
    "into",
    "onto",
    "your",
    "you",
    "have",
    "has",
    "was",
    "are",
    "not",
    "but",
    "can",
    "how",
    "what",
    "when",
    "where",
    "who",
    "why",
    "please",
    "open",
    "send",
    "message",
    "tell",
    "want",
    "need",
    "then",
    "them",
    "him",
    "her",
    "his",
    "its",
    "app",
    "use",
    "using",
    "used",
    "now",
    "just",
    "guy",
    "some",
    "any",
    "all",
    "get",
    "make",
    "do",
    "did",
    "will",
    "would",
    "could",
    "should",
    "about",
    "there",
    "here",
    "out",
    "our",
    "one",
    "two",
    "kratos",
    // Hinglish and Hindi function words
    "hai",
    "hain",
    "hoon",
    "tha",
    "thi",
    "par",
    "mein",
    "aur",
    "bhi",
    "toh",
    "kya",
    "kar",
    "karo",
    "kare",
    "karna",
    "yeh",
    "woh",
    "mera",
    "meri",
    "mere",
    "mujhe",
    "aap",
    "tum",
    "hum",
    "koi",
    "kuch",
    "raha",
    "rahi",
    "rahe",
    "jab",
    "agar",
    "liye",
    "nahi",
    "है",
    "हैं",
    "हूँ",
    "हो",
    "था",
    "थी",
    "थे",
    "पर",
    "में",
    "का",
    "की",
    "के",
    "को",
    "से",
    "ने",
    "और",
    "भी",
    "तो",
    "ही",
    "क्या",
    "कर",
    "करो",
    "करें",
    "करना",
    "यह",
    "ये",
    "वह",
    "वो",
    "इस",
    "उस",
    "एक",
    "मेरा",
    "मेरी",
    "मेरे",
    "मुझे",
    "मैं",
    "आप",
    "तुम",
    "हम",
    "कोई",
    "कुछ",
    "रहा",
    "रही",
    "रहे",
    "जब",
    "अगर",
    "लिए",
    "नहीं",
    "मत",
    "ना",
];

/// Scripts written without spaces, where one character can be a word and a name has no word boundary (Thai, Lao, CJK).
fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{0E00}'..='\u{0EFF}') || c >= '\u{2E80}'
}

/// Lowercase words of 3+ ASCII characters or 2+ others (one is enough in CJK-like scripts), minus filler words.
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            let w = std::mem::take(cur);
            let keep = w.chars().count() >= if w.is_ascii() { 3 } else { 2 } || w.chars().any(is_unspaced);
            if keep && !STOP.contains(&w.as_str()) && !out.contains(&w) {
                out.push(w);
            }
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() || (!cur.is_empty() && is_word_mark(c)) {
            cur.extend(c.to_lowercase());
        } else if matches!(c, '\u{200C}' | '\u{200D}') && cur.chars().next_back().is_some_and(is_indic) {
            // a joiner inside an Indic word only picks the glyph
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Whether `text` names `subject` as a word of its own: "Ram" is not in "program".
fn names(text: &str, subject: &str) -> bool {
    let word = |c: char| (c.is_alphanumeric() || is_word_mark(c)) && !is_unspaced(c);
    let glued = |a: Option<char>, b: Option<char>| a.is_some_and(word) && b.is_some_and(word);
    text.match_indices(subject).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + subject.len()..]);
        !glued(before.chars().next_back(), subject.chars().next()) && !glued(subject.chars().next_back(), after.chars().next())
    })
}

/// Relevance of `entry` to a task text (0 = unrelated).
pub fn relevance(entry: &Learning, query_words: &[String], query_lower: &str) -> f32 {
    if query_words.is_empty() {
        return 0.0;
    }
    let subject = entry.subject.to_lowercase();
    let subject_words = words(&subject);
    let lesson_words = words(&entry.lesson);
    let mut score = 0.0;
    if !subject.is_empty() && subject.chars().count() >= 3 && names(query_lower, &subject) {
        score += 4.0;
    }
    score += subject_words.iter().filter(|w| query_words.contains(w)).count() as f32 * 2.0;
    score += lesson_words.iter().filter(|w| query_words.contains(w)).count() as f32;
    if score < 2.0 {
        // one stray word in a lesson is not enough to offer it
        return 0.0;
    }
    score + (entry.uses.min(10) as f32) * 0.05
}

/// The short words, letters, numbers and key combinations of a lesson, in
/// order: "Ctrl+K" against "Ctrl+F" is the whole lesson.
fn details(lesson: &str) -> Vec<String> {
    const FILLER: &[&str] =
        &["a", "an", "as", "at", "be", "by", "do", "he", "i", "if", "in", "is", "it", "me", "my", "of", "or", "so", "to", "us", "we"];
    normalized_text(lesson)
        .split(' ')
        .filter(|w| !FILLER.contains(w))
        .filter(|w| (w.is_ascii() && w.len() < 3) || w.chars().any(|c| c.is_ascii_digit() || matches!(c, '+' | '#')))
        .map(str::to_string)
        .collect()
}

fn same_entry(a: &Learning, subject: &str, lesson: &str) -> bool {
    let norm = |s: &str| s.to_lowercase();
    if norm(&a.subject) != norm(subject) {
        return false;
    }
    let (x, y) = (norm(&a.lesson), norm(lesson));
    if x == y || normalized_text(&x) == normalized_text(&y) {
        return true;
    }
    if negations(&x) != negations(&y) || details(&x) != details(&y) {
        return false;
    }
    // near duplicate: nearly all words shared
    let (wx, wy) = (words(&x), words(&y));
    if wx.is_empty() || wy.is_empty() {
        return false;
    }
    let shared = wx.iter().filter(|w| wy.contains(w)).count();
    shared * 10 >= wx.len().max(wy.len()) * 9
}

impl Cerebro {
    fn learn_read(&self, inner: &crate::Inner) -> Result<Vec<Learning>> {
        let raw: Option<String> =
            inner.conn.prepare_cached("SELECT value FROM kv WHERE key = ?1")?.query_row(params![LEARN_KEY], |r| r.get(0)).optional()?;
        Ok(raw.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
    }

    fn learn_write(&self, inner: &crate::Inner, list: &[Learning]) -> Result<()> {
        let text = serde_json::to_string(list).map_err(|e| MemoryError::Other(e.to_string()))?;
        inner
            .conn
            .prepare_cached(
                "INSERT INTO kv(key, value, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )?
            .execute(params![LEARN_KEY, text, unix_secs()])?;
        Ok(())
    }

    /// Save a lesson about `subject` (an app or a person). A lesson that matches
    /// an existing one only refreshes it. Empty subject or lesson is an error.
    pub fn learn_save(&self, subject: &str, lesson: &str, source: &str) -> Result<Saved> {
        let subject = clean_line(subject, SUBJECT_MAX);
        let lesson = clean_line(lesson, LESSON_MAX);
        if subject.is_empty() || lesson.is_empty() {
            return Err(MemoryError::Other("a learning needs a subject and a lesson".into()));
        }
        let source = {
            let s = clean_line(source, SOURCE_MAX);
            if s.is_empty() {
                "model".to_string()
            } else {
                s
            }
        };
        let now = unix_secs();
        let inner = self.lock()?;
        let mut list = self.learn_read(&inner)?;
        if let Some(existing) = list.iter_mut().find(|e| same_entry(e, &subject, &lesson)) {
            existing.updated_at = now;
            existing.uses = existing.uses.saturating_add(1);
            // the owner's own wording is only replaced by the owner
            let may_rewrite = existing.source != "user" || source == "user";
            if may_rewrite && lesson.chars().count() > existing.lesson.chars().count() {
                existing.lesson = lesson;
            }
            let id = existing.id;
            self.learn_write(&inner, &list)?;
            return Ok(Saved { id, created: false });
        }
        let id = list.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        list.push(Learning { id, subject, lesson, source, created_at: now, updated_at: now, last_used: 0, uses: 0 });
        if list.len() > LEARN_MAX {
            // drop the least used, then the oldest; never the one just added
            let keep_id = id;
            let mut order: Vec<usize> = (0..list.len()).filter(|i| list[*i].id != keep_id).collect();
            order.sort_by_key(|i| (list[*i].uses, list[*i].updated_at));
            let drop_n = list.len() - LEARN_MAX;
            let doomed: Vec<i64> = order.into_iter().take(drop_n).map(|i| list[i].id).collect();
            list.retain(|e| !doomed.contains(&e.id));
        }
        self.learn_write(&inner, &list)?;
        Ok(Saved { id, created: true })
    }

    /// Every lesson, newest first.
    pub fn learn_list(&self) -> Result<Vec<Learning>> {
        let inner = self.lock()?;
        let mut list = self.learn_read(&inner)?;
        list.sort_by_key(|e| std::cmp::Reverse((e.updated_at, e.id)));
        Ok(list)
    }

    /// The lessons most relevant to `task` (best first). With `touch`, the
    /// returned ones count as used.
    pub fn learn_relevant(&self, task: &str, limit: usize, touch: bool) -> Result<Vec<Learning>> {
        let query_words = words(task);
        if query_words.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let query_lower = task.to_lowercase();
        let inner = self.lock()?;
        let mut list = self.learn_read(&inner)?;
        let mut scored: Vec<(f32, usize)> =
            list.iter().enumerate().map(|(i, e)| (relevance(e, &query_words, &query_lower), i)).filter(|(s, _)| *s > 0.0).collect();
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(list[b.1].updated_at.cmp(&list[a.1].updated_at))
        });
        scored.truncate(limit);
        let picked: Vec<usize> = scored.iter().map(|(_, i)| *i).collect();
        if touch && !picked.is_empty() {
            let now = unix_secs();
            for i in &picked {
                list[*i].uses = list[*i].uses.saturating_add(1);
                list[*i].last_used = now;
            }
            self.learn_write(&inner, &list)?;
        }
        Ok(picked.into_iter().map(|i| list[i].clone()).collect())
    }

    /// Edit one lesson (the owner's edit): new text, optional new subject.
    /// `Ok(false)` when it does not exist.
    pub fn learn_edit(&self, id: i64, subject: Option<&str>, lesson: &str) -> Result<bool> {
        let lesson = clean_line(lesson, LESSON_MAX);
        if lesson.is_empty() {
            return Err(MemoryError::Other("a lesson cannot be empty (delete it instead)".into()));
        }
        let subject = subject.map(|s| clean_line(s, SUBJECT_MAX)).filter(|s| !s.is_empty());
        let inner = self.lock()?;
        let mut list = self.learn_read(&inner)?;
        let Some(entry) = list.iter_mut().find(|e| e.id == id) else { return Ok(false) };
        entry.lesson = lesson;
        if let Some(s) = subject {
            entry.subject = s;
        }
        entry.source = "user".into();
        entry.updated_at = unix_secs();
        self.learn_write(&inner, &list)?;
        Ok(true)
    }

    /// Delete one lesson.
    pub fn learn_delete(&self, id: i64) -> Result<bool> {
        let inner = self.lock()?;
        let mut list = self.learn_read(&inner)?;
        let before = list.len();
        list.retain(|e| e.id != id);
        if list.len() == before {
            return Ok(false);
        }
        self.learn_write(&inner, &list)?;
        Ok(true)
    }

    /// Delete every lesson; returns how many there were.
    pub fn learn_clear(&self) -> Result<usize> {
        let inner = self.lock()?;
        let n = self.learn_read(&inner)?.len();
        inner.conn.prepare_cached("DELETE FROM kv WHERE key = ?1")?.execute(params![LEARN_KEY])?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Cerebro {
        Cerebro::open_in_memory().expect("in-memory cerebro")
    }

    #[test]
    fn save_dedupes_and_caps() {
        let c = store();
        let a = c.learn_save("WhatsApp", "To message someone: click Search, type the name, press Enter.", "ui").unwrap();
        assert!(a.created);
        let b = c.learn_save("whatsapp", "to message someone: click search, type the name, press enter", "model").unwrap();
        assert!(!b.created && b.id == a.id, "the same lesson refreshes the old one");
        assert_eq!(c.learn_list().unwrap().len(), 1);
        assert_eq!(c.learn_list().unwrap()[0].uses, 1);
        assert!(c.learn_save("", "x", "ui").is_err() && c.learn_save("x", "  ", "ui").is_err());
        let long = "word ".repeat(200);
        c.learn_save("Chrome", &long, "").unwrap();
        let chrome = c.learn_list().unwrap().into_iter().find(|e| e.subject == "Chrome").unwrap();
        assert!(chrome.lesson.chars().count() <= LESSON_MAX);
        assert_eq!(chrome.source, "model");
        for i in 0..LEARN_MAX + 20 {
            c.learn_save(&format!("App{i}"), &format!("lesson number {i} about something unique{i}"), "ui").unwrap();
        }
        let all = c.learn_list().unwrap();
        assert_eq!(all.len(), LEARN_MAX);
        assert!(all.iter().any(|e| e.subject == format!("App{}", LEARN_MAX + 19)), "the newest survives");
    }

    #[test]
    fn retrieval_is_relevant_and_counts_use() {
        let c = store();
        c.learn_save("WhatsApp", "To open a chat: click the search box, type the contact name, press Enter.", "ui").unwrap();
        c.learn_save("Rahul", "Writes in Hinglish, casual, short lines; prefers voice notes over long texts.", "model").unwrap();
        c.learn_save("Excel", "Pivot tables live under Insert, then PivotTable.", "model").unwrap();
        let hits = c.learn_relevant("message Rahul on WhatsApp that I am late", 3, true).unwrap();
        let subjects: Vec<&str> = hits.iter().map(|e| e.subject.as_str()).collect();
        assert_eq!(subjects.len(), 2, "{subjects:?}");
        assert!(subjects.contains(&"WhatsApp") && subjects.contains(&"Rahul") && !subjects.contains(&"Excel"));
        let used = c.learn_list().unwrap();
        assert!(used.iter().filter(|e| e.uses == 1 && e.last_used > 0).count() == 2);
        assert!(c.learn_relevant("what is the weather", 3, false).unwrap().is_empty());
        assert!(c.learn_relevant("", 3, false).unwrap().is_empty());
        // the stray word "name" alone does not pull a lesson in
        assert!(c.learn_relevant("what is the name of the file", 3, false).unwrap().is_empty());
        // touch=false leaves counters alone
        let before = c.learn_list().unwrap();
        c.learn_relevant("create a pivot table in Excel", 3, false).unwrap();
        assert_eq!(before, c.learn_list().unwrap());
    }

    #[test]
    fn a_correction_is_a_new_lesson() {
        let c = store();
        for (old, new) in [
            ("Press Ctrl+K to search", "Press Ctrl+F to search"),
            ("Do not send with Enter", "Send with Enter"),
            ("Press F5 to refresh", "Press F6 to refresh"),
            ("एंटर से भेजो", "एंटर से मत भेजो"),
        ] {
            assert!(c.learn_save("Slack", old, "model").unwrap().created, "{old}");
            assert!(c.learn_save("Slack", new, "model").unwrap().created, "{new}");
            assert!(!c.learn_save("Slack", new, "model").unwrap().created, "{new} again");
        }
    }

    #[test]
    fn the_owners_edit_is_not_undone() {
        let c = store();
        let original = "Click the gear icon, choose Devices, pick Headset, press Connect twice, wait until the green lamp blinks slowly.";
        let id = c.learn_save("Mixer", original, "model").unwrap().id;
        let edited = original.replace(" twice", "");
        assert!(c.learn_edit(id, None, &edited).unwrap());
        assert_eq!(c.learn_save("Mixer", original, "model").unwrap(), Saved { id, created: false });
        let e = c.learn_list().unwrap().remove(0);
        assert_eq!((e.lesson.as_str(), e.source.as_str()), (edited.as_str(), "user"));
        c.learn_save("Mixer", original, "user").unwrap();
        assert_eq!(c.learn_list().unwrap()[0].lesson, original, "the owner may change it again");
    }

    #[test]
    fn a_name_inside_another_word_is_not_a_match() {
        let c = store();
        c.learn_save("Ram", "Prefers voice notes.", "model").unwrap();
        c.learn_save("राम", "छोटे संदेश पसंद करता है पर देर रात नहीं", "model").unwrap();
        assert!(c.learn_relevant("open the program settings", 3, false).unwrap().is_empty());
        for task in ["message Ram", "ram, are you there", "what is Ram's number"] {
            assert_eq!(c.learn_relevant(task, 3, false).unwrap().len(), 1, "{task}");
        }
        assert!(c.learn_relevant("मौसम कैसा है पर बाहर", 3, false).unwrap().is_empty(), "function words are not a topic");
        assert_eq!(c.learn_relevant("राम को बताओ", 3, false).unwrap().len(), 1);
        assert!(names("微信里打开聊天", "微信"), "no word boundaries without spaces");
        assert_eq!(words("प्रिया क ख"), vec!["प्रिया"]);
    }

    #[test]
    fn edit_delete_clear() {
        let c = store();
        let id = c.learn_save("Slack", "Jump to a channel with Ctrl+K.", "ui").unwrap().id;
        let other = c.learn_save("Teams", "Calendar is the left rail.", "ui").unwrap().id;
        assert!(c.learn_edit(id, Some("Slack app"), "Use Ctrl+K to jump to any channel or person.").unwrap());
        let e = c.learn_list().unwrap().into_iter().find(|e| e.id == id).unwrap();
        assert_eq!((e.subject.as_str(), e.source.as_str()), ("Slack app", "user"));
        assert!(e.lesson.starts_with("Use Ctrl+K"));
        assert!(!c.learn_edit(999, None, "x").unwrap());
        assert!(c.learn_edit(id, None, "  ").is_err());
        assert!(c.learn_delete(other).unwrap() && !c.learn_delete(other).unwrap());
        assert_eq!(c.learn_clear().unwrap(), 1);
        assert!(c.learn_list().unwrap().is_empty());
        assert_eq!(c.learn_clear().unwrap(), 0);
    }

    #[test]
    fn clean_line_is_one_safe_line() {
        assert_eq!(clean_line("a\r\nb\t\u{7}c   d", 50), "a b c d");
        assert_eq!(clean_line("abcdef", 3), "abc");
    }
}
