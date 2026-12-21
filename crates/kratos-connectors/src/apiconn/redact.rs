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
    "auth",
    "otp",
    "nonce",
];

/// Whole names (after lower-casing) that are secrets on their own.
const SECRET_NAMES: &[&str] = &["key", "sig", "sid", "pwd", "pass", "pin", "code", "ssn", "cvv", "cvc", "card_number", "cardnumber"];

/// True when a header, query parameter or JSON field named `name` carries a secret.
pub fn is_secret_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    if SECRET_HEADERS.contains(&n.as_str()) || SECRET_NAMES.contains(&n.as_str()) {
        return true;
    }
    if SECRET_FRAGMENTS.iter().any(|f| n.contains(f)) {
        // `author`, `authors` are names of people, not credentials.
        return !matches!(n.as_str(), "author" | "authors" | "author_id" | "authorid" | "authored");
    }
    // camelCase / snake_case endings: `uploadKey`, `x_sig`, `client_sid`.
    ["_key", "-key", "_sig", "-sig", "_sid"].iter().any(|s| n.ends_with(s)) || name.trim().ends_with("Key")
}

/// True when a bare value looks like an opaque credential: a JWT, a long
/// random-looking token, or anything the core redactor recognises.
pub fn looks_like_token(value: &str) -> bool {
    let v = value.trim();
    if v.len() < 16 {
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

/// Free text: the core redactor, then bearer values and JWT-shaped words.
pub fn redact_text(text: &str) -> String {
    let core = kratos_core::safety::redact_secrets(text);
    let mut out = String::with_capacity(core.len());
    let mut mask_next = false;
    for piece in core.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let ws = &piece[word.len()..];
        let bare = word.trim_matches(|c: char| "\"'`,;()[]{}<>".contains(c));
        if (mask_next && !bare.is_empty() && bare != MASK) || (bare.starts_with("eyJ") && bare.matches('.').count() == 2 && bare.len() > 20)
        {
            out.push_str(&word.replace(bare, MASK));
            mask_next = false;
        } else {
            out.push_str(word);
            mask_next = matches!(bare.to_ascii_lowercase().as_str(), "bearer" | "basic" | "digest");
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

/// A JSON body with secret fields masked at any depth and free text cleaned.
pub fn redact_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, val) in map {
                let masked = is_secret_name(k) && !matches!(val, Value::Null | Value::Bool(_) | Value::Object(_) | Value::Array(_));
                out.insert(k.clone(), if masked { Value::String(MASK.into()) } else { redact_json(val) });
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_json).collect()),
        Value::String(s) => {
            if looks_like_token(s) {
                Value::String(MASK.into())
            } else {
                Value::String(redact_text(s))
            }
        }
        other => other.clone(),
    }
}

/// `a=1&password=x` form bodies, masked like query strings.
pub fn redact_form(body: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body.as_bytes()).map(|(k, v)| (k.to_string(), redact_query_value(&k, &v))).collect()
}

fn percent_decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={s}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_else(|| s.to_string())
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
