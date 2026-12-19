//! Tag normalisation and deterministic keyword auto-tagging.
//!
//! Tags are short `[a-z0-9_-]` labels stored space-separated in
//! `memories.tags` (and indexed by FTS5 with a lower weight than content).
//! Users can add explicit tags with `#hashtags` inside a memory.

use crate::embed::token_set;
use std::collections::BTreeSet;

pub const MAX_TAGS: usize = 8;
const MAX_TAG_CHARS: usize = 24;

/// Keyword rules: a memory gets the tag when any keyword is one of its tokens.
const RULES: &[(&str, &[&str])] = &[
    (
        "work",
        &[
            "work",
            "office",
            "meeting",
            "meetings",
            "client",
            "clients",
            "deadline",
            "sprint",
            "standup",
            "manager",
            "colleague",
            "colleagues",
            "jira",
            "okr",
            "boss",
        ],
    ),
    (
        "code",
        &[
            "rust",
            "cargo",
            "code",
            "coding",
            "bug",
            "bugs",
            "compile",
            "compiler",
            "git",
            "github",
            "repo",
            "repository",
            "api",
            "deploy",
            "deployment",
            "build",
            "script",
            "shader",
            "wgpu",
            "python",
            "javascript",
            "typescript",
            "lua",
            "sql",
            "database",
            "server",
            "docker",
            "kubernetes",
            "crate",
            "commit",
            "branch",
            "refactor",
            "frontend",
            "backend",
        ],
    ),
    (
        "personal",
        &[
            "wife",
            "husband",
            "sister",
            "brother",
            "mom",
            "mother",
            "dad",
            "father",
            "family",
            "son",
            "daughter",
            "friend",
            "friends",
            "birthday",
            "anniversary",
            "wedding",
            "girlfriend",
            "boyfriend",
            "kids",
            "parents",
        ],
    ),
    (
        "preference",
        &[
            "prefer",
            "prefers",
            "preferred",
            "favorite",
            "favourite",
            "like",
            "likes",
            "love",
            "loves",
            "hate",
            "hates",
            "dislike",
            "dislikes",
            "always",
            "never",
        ],
    ),
    (
        "schedule",
        &[
            "today",
            "tomorrow",
            "tonight",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
            "morning",
            "evening",
            "appointment",
            "calendar",
            "schedule",
            "reminder",
            "weekly",
            "daily",
        ],
    ),
    (
        "finance",
        &[
            "money", "bank", "payment", "pay", "paid", "salary", "budget", "price", "cost", "invoice", "rupees", "inr", "usd", "dollars",
            "tax", "bill", "rent", "loan", "emi",
        ],
    ),
    ("travel", &["flight", "flights", "hotel", "trip", "airport", "visa", "train", "booking", "travel", "itinerary"]),
    ("media", &["music", "song", "songs", "playlist", "album", "movie", "movies", "film", "youtube", "spotify", "netflix", "podcast"]),
    ("gaming", &["game", "games", "gaming", "steam", "roblox", "xbox", "playstation", "minecraft"]),
    ("system", &["cpu", "gpu", "ram", "windows", "driver", "drivers", "bios", "ssd", "disk", "battery", "wifi", "monitor"]),
    ("shopping", &["buy", "order", "amazon", "flipkart", "cart", "purchase", "delivery"]),
    ("health", &["gym", "workout", "doctor", "medicine", "sleep", "diet", "run", "running"]),
];

/// Two-word phrases that mark a memory as holding a secret.
const SENSITIVE_PHRASES: &[&str] = &["api key", "private key", "access token", "secret key", "pin code"];
const SENSITIVE_WORDS: &[&str] =
    &["password", "passwords", "passcode", "passphrase", "otp", "secret", "secrets", "credential", "credentials"];

/// Normalise one tag: lower-case, `[a-z0-9_-]` only, ≤ 24 chars.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let mut out = String::new();
    for ch in raw.trim().trim_start_matches('#').chars().flat_map(char::to_lowercase) {
        if out.chars().count() >= MAX_TAG_CHARS {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if ch.is_whitespace() && !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    (!out.is_empty()).then_some(out)
}

/// Normalise, de-duplicate and cap a tag list (stable order: first wins).
pub fn normalize_tags<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tag in raw.into_iter().filter_map(normalize_tag) {
        if out.len() >= MAX_TAGS {
            break;
        }
        if seen.insert(tag.clone()) {
            out.push(tag);
        }
    }
    out
}

/// Merge two tag lists, keeping order and the cap.
pub fn merge_tags(base: &[String], extra: &[String]) -> Vec<String> {
    normalize_tags(base.iter().chain(extra.iter()).map(String::as_str))
}

/// Deterministic tags for `text`: explicit `#hashtags` first, then keyword
/// rules, then pattern tags (`contact`, `link`, `sensitive`).
pub fn auto_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        if let Some(rest) = word.strip_prefix('#') {
            let rest = rest.trim_end_matches(|c: char| !c.is_alphanumeric());
            if !rest.is_empty() && !rest.chars().all(|c| c.is_ascii_digit()) {
                if let Some(tag) = normalize_tag(rest) {
                    tags.push(tag);
                }
            }
        }
    }
    let toks = token_set(text);
    let lower = text.to_lowercase();
    for (tag, words) in RULES {
        // Plurals count too: "Fridays", "meetings".
        if words.iter().any(|w| toks.contains(*w) || toks.contains(&format!("{w}s"))) {
            tags.push((*tag).to_string());
        }
    }
    if toks.iter().any(|t| (t.ends_with("am") || t.ends_with("pm")) && t.len() <= 4 && t.chars().next().is_some_and(|c| c.is_ascii_digit()))
    {
        tags.push("schedule".into());
    }
    if looks_like_email(&lower) || has_phone_number(&lower) {
        tags.push("contact".into());
    }
    if lower.contains("http://") || lower.contains("https://") || lower.contains("www.") {
        tags.push("link".into());
    }
    if lower.contains(" live in ") || lower.starts_with("i live in ") || lower.contains(" based in ") {
        tags.push("location".into());
    }
    if SENSITIVE_WORDS.iter().any(|w| toks.contains(*w)) || SENSITIVE_PHRASES.iter().any(|p| lower.contains(p)) {
        tags.push("sensitive".into());
    }
    normalize_tags(tags.iter().map(String::as_str))
}

fn looks_like_email(lower: &str) -> bool {
    lower.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '.');
        match w.split_once('@') {
            Some((user, domain)) => !user.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.'),
            None => false,
        }
    })
}

fn has_phone_number(lower: &str) -> bool {
    let mut run = 0usize;
    for ch in lower.chars() {
        if ch.is_ascii_digit() {
            run += 1;
            if run >= 10 {
                return true;
            }
        } else if !matches!(ch, ' ' | '-' | '(' | ')' | '+') || run == 0 {
            run = 0;
        }
    }
    false
}

/// Storage form: space-separated.
pub(crate) fn tags_to_column(tags: &[String]) -> String {
    tags.join(" ")
}

pub(crate) fn column_to_tags(column: &str) -> Vec<String> {
    column.split_whitespace().map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_caps_tags() {
        assert_eq!(normalize_tag("  #Work Stuff! "), Some("work-stuff".into()));
        assert_eq!(normalize_tag("###"), None);
        assert_eq!(normalize_tag(&"x".repeat(80)).unwrap().len(), 24);
        let many: Vec<String> = (0..20).map(|i| format!("t{i}")).collect();
        assert_eq!(normalize_tags(many.iter().map(String::as_str)).len(), MAX_TAGS);
        assert_eq!(normalize_tags(["A", "a", "b"]), vec!["a", "b"]);
        assert_eq!(merge_tags(&["a".into()], &["b".into(), "a".into()]), vec!["a", "b"]);
        assert_eq!(column_to_tags(&tags_to_column(&["x".into(), "y".into()])), vec!["x", "y"]);
    }

    #[test]
    fn keyword_pattern_and_hashtag_rules() {
        let t = auto_tags("Standup moved to 9am tomorrow with the client #ProjectX");
        assert_eq!(t[0], "projectx");
        assert!(t.contains(&"work".into()) && t.contains(&"schedule".into()));
        assert!(auto_tags("My sister's birthday is on 12 March").contains(&"personal".into()));
        assert!(auto_tags("I prefer dark themes in VS Code").contains(&"preference".into()));
        assert!(auto_tags("mail me at dex@example.com").contains(&"contact".into()));
        assert!(auto_tags("call +91 98765 43210 after lunch").contains(&"contact".into()));
        assert!(auto_tags("docs at https://example.com/guide").contains(&"link".into()));
        assert!(auto_tags("the wifi password is hunter2").contains(&"sensitive".into()));
        assert!(auto_tags("rotate the API key monthly").contains(&"sensitive".into()));
        assert!(auto_tags("I live in Pune").contains(&"location".into()));
        assert!(auto_tags("fix the cargo build on windows").contains(&"code".into()));
        assert!(auto_tags("#2026 was great").is_empty());
        assert!(!auto_tags("Standup moved to 9am").contains(&"location".into()));
        assert!(auto_tags("just a plain sentence").is_empty());
    }
}
