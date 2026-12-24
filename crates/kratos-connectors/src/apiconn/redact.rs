//! Redaction of captured traffic. Everything the capture keeps (headers,
//! URLs, request and response bodies) passes through here first, so tokens,
//! cookies and passwords never reach the spec, the capture log, the logs or
//! a model. Free text goes through [`kratos_core::safety::redact_secrets`]
//! plus the shapes web traffic adds (bearer values, JWTs, long opaque path
//! segments).

use serde_json::{Map, Value};

/// What a redacted value is replaced with.
pub const MASK: &str = "[redacted]";

/// Header names that always carry credentials.
const SECRET_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "set-cookie2",
    "x-api-key",
    "api-key",
    "apikey",
    "x-auth-token",
    "x-access-token",
    "x-csrf-token",
    "x-xsrf-token",
    "x-amz-security-token",
];

/// Name fragments of query parameters, JSON fields and headers that hold
/// secrets (`access_token`, `sessionId`, `X-Goog-Api-Key`, `sig`…).
const SECRET_FRAGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "passcode",
    "apikey",
    "api_key",
    "api-key",
    "session",
    "sessid",
    "cookie",
    "csrf",
    "xsrf",
    "signature",
    "credential",
    "private",
    "bearer",
    "jwt",
    "nonce",
    "accesskey",
    "access_key",
    "access-key",
    "authcode",
    "authkey",
];

/// Whole words (of a snake_case or camelCase name) that hold secrets. As
/// fragments they would also hit `author_name` and `footprint`.
const SECRET_WORDS: &[&str] = &["auth", "oauth", "oauth2", "authorization", "authentication", "otp", "totp"];

/// Whole names (after lower-casing) that are secrets on their own.
const SECRET_NAMES: &[&str] = &["key", "sig", "sid", "pwd", "pass", "pin", "code", "ssn", "cvv", "cvc", "card_number", "cardnumber"];

/// Names of lists and objects whose whole content is secret (`api_keys`,
/// `password: {value}`). `session` or `auth` often hold ordinary records.
const SECRET_CONTAINERS: &[&str] = &[
    "password",
    "passwd",
    "passcode",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "api_key",
    "otp",
    "credential",
    "cookie",
    "jwt",
    "cvv",
    "cvc",
    "pin",
];

/// The page markers of list calls (`nextPageToken`, `continuation_token`):
/// no credentials, and the next page needs them.
fn is_page_marker(name: &str) -> bool {
    const WORDS: &[&str] = &["next", "prev", "previous", "page", "paging", "pagination", "continuation", "cursor", "start", "token"];
    let words = super::explore::words(name);
    let joined = words.concat();
    let known =
        matches!(joined.as_str(), "pagetoken" | "nextpagetoken" | "prevpagetoken" | "nexttoken" | "continuationtoken" | "cursortoken");
    known || (words.len() > 1 && words.iter().all(|w| WORDS.contains(&w.as_str())))
}

/// Names that hold a key or code on one site and `USD` or `PROJ-12` on the next.
fn is_weak_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    let strong = SECRET_HEADERS.contains(&n.as_str()) || SECRET_FRAGMENTS.iter().any(|f| n.contains(f));
    !strong && (n == "code" || n.ends_with("key"))
}

/// True when a header, query parameter or JSON field named `name` carries a secret.
pub fn is_secret_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() || is_page_marker(name) {
        return false;
    }
    if SECRET_HEADERS.contains(&n.as_str()) || SECRET_NAMES.contains(&n.as_str()) {
        return true;
    }
    if SECRET_FRAGMENTS.iter().any(|f| n.contains(f)) || super::explore::words(name).iter().any(|w| SECRET_WORDS.contains(&w.as_str())) {
        return true;
    }
    // camelCase / snake_case endings: `uploadKey`, `x_sig`, `client_sid`.
    ["_key", "-key", "_sig", "-sig", "_sid"].iter().any(|s| n.ends_with(s)) || name.trim().ends_with("Key")
}

/// An ordinary record id: `3f2b8c1e-9d4a-4c2b-8e1f-0a1b2c3d4e5f`.
fn is_uuid(v: &str) -> bool {
    v.len() == 36 && v.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

/// True when a bare value looks like an opaque credential: a JWT, a long
/// random-looking token, or anything the core redactor recognises.
pub fn looks_like_token(value: &str) -> bool {
    let v = value.trim();
    if v.len() < 16 || is_uuid(v) {
        return false;
    }
    if v.starts_with("eyJ") && v.matches('.').count() == 2 {
        return true;
    }
    if kratos_core::safety::redact_secrets(v) != v {
        return true;
    }
    let charset_ok = v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'='));
    if !charset_ok || v.len() < 32 {
        return false;
    }
    let digits = v.bytes().filter(u8::is_ascii_digit).count();
    let upper = v.bytes().filter(u8::is_ascii_uppercase).count();
    let lower = v.bytes().filter(u8::is_ascii_lowercase).count();
    // Mixed classes over 32+ characters: an opaque token, not a word or a slug.
    let classes = usize::from(digits > 0) + usize::from(upper > 0) + usize::from(lower > 0);
    classes >= 2 && !v.contains("--") && v.bytes().filter(|b| *b == b'-').count() < 6
}

/// True when `word`, right after an authentication scheme's name, is its
/// credential and not the next word of a sentence ("Basic Monthly").
fn is_scheme_value(scheme: &str, word: &str) -> bool {
    let digits = word.bytes().any(|b| b.is_ascii_digit());
    match scheme {
        "bearer" => word.len() >= 12 || !word.bytes().all(|b| b.is_ascii_alphabetic()),
        "basic" | "digest" => {
            let base64 = word.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
            let inner_upper = word.bytes().skip(1).any(|b| b.is_ascii_uppercase()) && word.bytes().any(|b| b.is_ascii_lowercase());
            word.len() >= 12 && base64 && (digits || inner_upper || word.ends_with('='))
        }
        _ => false,
    }
}

/// Free text: the core redactor, then bearer values and JWT-shaped words.
pub fn redact_text(text: &str) -> String {
    let core = kratos_core::safety::redact_secrets(text);
    let mut out = String::with_capacity(core.len());
    let mut scheme = String::new();
    for piece in core.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let ws = &piece[word.len()..];
        let bare = word.trim_matches(|c: char| "\"'`,;()[]{}<>".contains(c));
        if (!bare.is_empty() && bare != MASK && is_scheme_value(&scheme, bare))
            || (bare.starts_with("eyJ") && bare.matches('.').count() == 2 && bare.len() > 20)
        {
            out.push_str(&word.replace(bare, MASK));
            scheme.clear();
        } else {
            out.push_str(word);
            scheme = bare.to_ascii_lowercase();
        }
        out.push_str(ws);
    }
    out
}

/// One header value, masked when the header carries a credential.
pub fn redact_header(name: &str, value: &str) -> String {
    if is_secret_name(name) {
        MASK.into()
    } else {
        redact_text(value)
    }
}

/// Header list with credential values masked (names are kept: they tell how
/// the site authenticates).
pub fn redact_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers.iter().map(|(n, v)| (n.clone(), redact_header(n, v))).collect()
}

/// A path segment, masked when it looks like a token (magic links, signed URLs).
pub fn redact_segment(seg: &str) -> String {
    let decoded = percent_decode(seg);
    if looks_like_token(&decoded) {
        MASK.into()
    } else {
        seg.to_string()
    }
}

/// A URL with secret query values, token-shaped path segments, user info
/// and the fragment removed. Unparseable input is redacted as text.
pub fn redact_url(raw: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw) else { return redact_text(raw) };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    if let Some(segs) = url.path_segments() {
        let cleaned: Vec<String> = segs.map(redact_segment).collect();
        if cleaned.iter().any(|s| s == MASK) {
            url.set_path(&format!("/{}", cleaned.join("/")));
        }
    }
    let pairs: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.to_string(), redact_query_value(&k, &v))).collect();
    if pairs.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    url.to_string()
}

/// One query value, masked by name or by shape.
pub fn redact_query_value(name: &str, value: &str) -> String {
    if is_secret_name(name) || looks_like_token(value) {
        MASK.into()
    } else {
        redact_text(value)
    }
}

/// What [`redact_value`] protects against.
#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    /// Traffic that is stored: rather too much than too little.
    Capture,
    /// The answer of a call the user asked for: ids, codes and page markers
    /// must stay readable or the answer is of no use.
    Result,
}

/// A captured JSON body with secret fields masked at any depth and free text cleaned.
pub fn redact_json(v: &Value) -> Value {
    redact_value(v, Purpose::Capture, false)
}

/// The JSON answer of a connector call before a model sees it: secret fields
/// and known credential shapes are masked, opaque ids are not.
pub fn redact_result(v: &Value) -> Value {
    redact_value(v, Purpose::Result, false)
}

fn redact_value(v: &Value, purpose: Purpose, under_secret: bool) -> Value {
    let mask = || Value::String(MASK.into());
    match v {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, val) in map {
                let weak = purpose == Purpose::Result && is_weak_name(k) && !val.as_str().is_some_and(looks_like_token);
                let secret = under_secret || (is_secret_name(k) && !weak);
                let masked = match val {
                    Value::Object(_) | Value::Array(_) => {
                        let n = k.to_ascii_lowercase();
                        let whole = secret && SECRET_CONTAINERS.iter().any(|c| n.contains(c));
                        redact_value(val, purpose, under_secret || whole)
                    }
                    Value::String(_) | Value::Number(_) if secret => mask(),
                    _ => redact_value(val, purpose, false),
                };
                out.insert(k.clone(), masked);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(|i| redact_value(i, purpose, under_secret)).collect()),
        Value::String(_) | Value::Number(_) if under_secret => mask(),
        Value::String(s) if purpose == Purpose::Capture && looks_like_token(s) => mask(),
        Value::String(s) => Value::String(redact_text(s)),
        other => other.clone(),
    }
}

/// `a=1&password=x` form bodies, masked like query strings.
pub fn redact_form(body: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body.as_bytes()).map(|(k, v)| (k.to_string(), redact_query_value(&k, &v))).collect()
}

/// `%20` and friends back to characters; `+` stays a plus.
pub(crate) fn percent_decode(s: &str) -> String {
    let query = format!("x={}", s.replace('+', "%2B").replace('&', "%26"));
    url::form_urlencoded::parse(query.as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_else(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Token-shaped values are built at run time, never written as literals.
    fn fake(prefix: &str, n: usize) -> String {
        let alphabet = b"aZ3kQ9xR2mT7vB5nW8pL4cY6";
        let body: String = (0..n).map(|i| char::from(alphabet[(i * 7 + 3) % alphabet.len()])).collect();
        format!("{prefix}{body}")
    }

    fn jwt() -> String {
        format!("{}.{}.{}", fake("eyJ", 20), fake("eyJ", 30), fake("", 24))
    }

    #[test]
    fn secret_names_cover_headers_params_and_fields() {
        for n in [
            "Authorization",
            "Cookie",
            "set-cookie",
            "X-Api-Key",
            "x-csrf-token",
            "access_token",
            "refresh_token",
            "sessionId",
            "PHPSESSID",
            "sig",
            "X-Amz-Signature",
            "key",
            "uploadKey",
            "client_secret",
            "password",
            "otp_code",
            "code",
        ] {
            assert!(is_secret_name(n), "{n}");
        }
        for n in ["q", "page", "limit", "author", "title", "sort", "monkeys", "id"] {
            assert!(!is_secret_name(n), "{n}");
        }
        for n in ["author_name", "authorName", "footprint", "nextPageToken", "page_token", "pagetoken", "continuation_token"] {
            assert!(!is_secret_name(n), "{n}");
        }
        for n in ["auth", "userAuth", "oauth_verifier", "x-otp", "smsOtp", "pageAccessToken", "nextAuthToken"] {
            assert!(is_secret_name(n), "{n}");
        }
    }

    #[test]
    fn results_keep_ids_codes_and_page_markers_and_lose_secrets() {
        let id = "3f2b8c1e-9d4a-4c2b-8e1f-0a1b2c3d4e5f";
        let marker = fake("", 60);
        let r = redact_result(&json!({
            "items": [{"id": id, "code": "USD", "key": "PROJ-12", "sortKey": "name", "author_name": "Asha", "doc": fake("", 44)}],
            "nextPageToken": marker,
            "plan": "Basic Monthly",
            "api_keys": [fake("", 12)],
            "otp": ["482913", 482913],
            "password": {"value": fake("", 7), "hint": null},
            "sessions": [{"title": "Keynote", "session_id": fake("", 12)}],
            "key": fake("", 40),
            "access_key": fake("", 20),
            "note": format!("Bearer {}", fake("", 36)),
            "jwt_text": jwt(),
        }));
        let item = &r["items"][0];
        assert_eq!((item["id"].as_str(), item["code"].as_str(), item["key"].as_str()), (Some(id), Some("USD"), Some("PROJ-12")));
        assert_eq!((item["sortKey"].as_str(), item["author_name"].as_str()), (Some("name"), Some("Asha")));
        assert_eq!(item["doc"], json!(fake("", 44)), "an opaque document id is needed for the next call");
        assert_eq!(r["nextPageToken"], json!(marker));
        assert_eq!(r["plan"], "Basic Monthly");
        assert_eq!(r["api_keys"], json!([MASK]));
        assert_eq!(r["otp"], json!([MASK, MASK]));
        assert_eq!(r["password"], json!({"value": MASK, "hint": null}));
        assert_eq!(r["sessions"], json!([{"title": "Keynote", "session_id": MASK}]));
        assert_eq!((&r["key"], &r["access_key"], &r["jwt_text"]), (&json!(MASK), &json!(MASK), &json!(MASK)));
        assert!(!r["note"].as_str().unwrap().contains(&fake("", 36)));
        // What is stored from a capture stays strict.
        assert_eq!(redact_json(&json!({"code": "USD", "doc": fake("", 44)})), json!({"code": MASK, "doc": MASK}));
    }

    #[test]
    fn everyday_words_after_a_scheme_name_stay() {
        for t in ["Basic Monthly", "Weekly digest email", "the bearer of news", "Basic Subscription", "basic information"] {
            assert_eq!(redact_text(t), t);
        }
        let login = ["dXNlcjpw", "YXNz"].concat();
        assert_eq!(redact_text(&format!("Basic {login} ok")), format!("Basic {MASK} ok"));
        assert_eq!(percent_decode("a%20b+c&d%2Fe"), "a b+c&d/e");
    }

    #[test]
    fn headers_lose_credential_values_but_keep_names() {
        let bearer = format!("Bearer {}", fake("", 40));
        let cookie = format!("sid={}; theme=dark", fake("", 30));
        let h = vec![
            ("Authorization".to_string(), bearer.clone()),
            ("Cookie".to_string(), cookie.clone()),
            ("Accept".to_string(), "application/json".to_string()),
            ("X-Trace".to_string(), format!("trace {}", jwt())),
        ];
        let r = redact_headers(&h);
        assert_eq!(r[0], ("Authorization".to_string(), MASK.to_string()));
        assert_eq!(r[1].1, MASK);
        assert_eq!(r[2].1, "application/json");
        assert!(!r[3].1.contains("eyJ"), "{}", r[3].1);
        let all = format!("{r:?}");
        assert!(!all.contains(&bearer[7..]) && !all.contains(&cookie[4..20]));
    }

    #[test]
    fn urls_lose_secret_params_tokens_in_paths_and_userinfo() {
        let tok = fake("", 40);
        let raw =
            format!("https://user:pw@api.example.com/v1/reset/{tok}/confirm?q=shoes&access_token={}&page=2&sig=abc#frag", fake("", 20));
        let r = redact_url(&raw);
        assert!(!r.contains(&tok) && !r.contains("user:pw") && !r.contains("frag"), "{r}");
        assert!(r.contains("q=shoes") && r.contains("page=2"), "{r}");
        assert!(r.contains("access_token=%5Bredacted%5D") && r.contains("sig=%5Bredacted%5D"), "{r}");
        assert!(r.contains("/v1/reset/%5Bredacted%5D/confirm") || r.contains("/v1/reset/[redacted]/confirm"), "{r}");
        // A plain slug stays: it is a resource name, not a token.
        assert_eq!(redact_url("https://example.com/blog/how-to-tie-a-tie"), "https://example.com/blog/how-to-tie-a-tie");
        assert_eq!(redact_url("https://example.com/users/12345"), "https://example.com/users/12345");
    }

    #[test]
    fn json_bodies_mask_secret_fields_at_any_depth() {
        let body = json!({
            "user": {"email": "a@example.com", "password": fake("", 12), "profile": {"apiKey": fake("", 24)}},
            "items": [{"id": 1, "token": fake("", 30)}, {"id": 2, "note": jwt()}],
            "refresh_token": fake("", 50),
            "remember": true,
            "count": 3,
            "free": format!("my key is {}", fake("sk-", 30)),
        });
        let r = redact_json(&body);
        assert_eq!(r["user"]["password"], MASK);
        assert_eq!(r["user"]["profile"]["apiKey"], MASK);
        assert_eq!(r["items"][0]["token"], MASK);
        assert_eq!(r["items"][1]["note"], MASK);
        assert_eq!(r["refresh_token"], MASK);
        assert_eq!(r["remember"], true, "booleans keep their value (no secret in a flag)");
        assert_eq!(r["count"], 3);
        assert_eq!(r["user"]["email"], "a@example.com");
        assert!(!r["free"].as_str().unwrap().contains("sk-"), "{}", r["free"]);
    }

    #[test]
    fn free_text_and_forms_are_cleaned() {
        let t = redact_text(&format!("auth: Bearer {} then {}", fake("", 36), jwt()));
        assert!(!t.contains("aZ3k") && !t.contains("eyJ"), "{t}");
        let form = redact_form(&format!("user=alice&password={}&csrf_token={}&q=hi", fake("", 10), fake("", 20)));
        assert_eq!(form[0], ("user".into(), "alice".into()));
        assert_eq!(form[1].1, MASK);
        assert_eq!(form[2].1, MASK);
        assert_eq!(form[3].1, "hi");
        assert!(!looks_like_token("hello-world-this-is-a-slug-of-words"));
        assert!(looks_like_token(&fake("", 40)));
        assert!(looks_like_token(&jwt()));
    }
}
