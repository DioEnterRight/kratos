//! Native Google connector: Gmail, Google Calendar and Google Drive over
//! Google's REST APIs with the OAuth desktop flow (loopback + PKCE). The
//! owner supplies a free "Desktop app" OAuth client (client ID + secret in
//! the vault); scopes are the minimum for the tools: gmail.readonly,
//! gmail.compose, calendar.events and drive.readonly.

use crate::host::ConnectorHost;
use crate::hub::{Builtin, BuiltinTool, CallOutput, DayBrief};
use crate::oauth::{self, ClientReg, TokenSet, VaultBearer};
use crate::safety::{clip, wrap_untrusted};
use crate::summary::{count, join_names, sender_name};
use crate::{CResult, ConnError};
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as CDuration, FixedOffset, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use kratos_core::connectors::{token_secret_name, ConnState, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub const SCOPES: [&str; 4] = [
    "https://www.googleapis.com/auth/gmail.readonly",
    "https://www.googleapis.com/auth/gmail.compose",
    "https://www.googleapis.com/auth/calendar.events",
    "https://www.googleapis.com/auth/drive.readonly",
];

/// API roots (overridable for tests).
#[derive(Debug, Clone)]
pub struct Google {
    pub gmail: String,
    pub calendar: String,
    pub drive: String,
    pub auth: String,
    pub token: String,
    pub revoke: String,
}

impl Default for Google {
    fn default() -> Self {
        Self {
            gmail: "https://gmail.googleapis.com/gmail/v1/users/me".into(),
            calendar: "https://www.googleapis.com/calendar/v3".into(),
            drive: "https://www.googleapis.com/drive/v3".into(),
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Gmail parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MailMeta {
    pub id: String,
    pub thread_id: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: String,
    pub snippet: String,
    pub unread: bool,
}

fn header(payload: &Value, name: &str) -> String {
    payload
        .get("headers")
        .and_then(Value::as_array)
        .and_then(|hs| hs.iter().find(|h| h.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(name))))
        .and_then(|h| h.get("value").and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

/// `users.messages.get` (metadata or full) → summary fields.
pub fn parse_message_meta(v: &Value) -> MailMeta {
    let payload = v.get("payload").cloned().unwrap_or(Value::Null);
    MailMeta {
        id: v.get("id").and_then(Value::as_str).unwrap_or("").into(),
        thread_id: v.get("threadId").and_then(Value::as_str).unwrap_or("").into(),
        from: header(&payload, "From"),
        to: header(&payload, "To"),
        subject: header(&payload, "Subject"),
        date: header(&payload, "Date"),
        snippet: html_unescape(v.get("snippet").and_then(Value::as_str).unwrap_or("")),
        unread: v.get("labelIds").and_then(Value::as_array).is_some_and(|l| l.iter().any(|x| x == "UNREAD")),
    }
}

fn b64_any(data: &str) -> Option<Vec<u8>> {
    let clean: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(clean.trim_end_matches('='))
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(&clean))
        .ok()
}

fn find_part(part: &Value, mime: &str) -> Option<String> {
    if part.get("mimeType").and_then(Value::as_str) == Some(mime) {
        if let Some(data) = part.pointer("/body/data").and_then(Value::as_str) {
            return b64_any(data).map(|b| String::from_utf8_lossy(&b).into_owned());
        }
    }
    part.get("parts").and_then(Value::as_array)?.iter().find_map(|p| find_part(p, mime))
}

/// Minimal HTML → text for mail bodies without a text/plain part.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut tag = String::new();
    let mut skip = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                if matches!(t.as_str(), "style" | "script") {
                    skip = !tag.starts_with('/');
                }
                if matches!(t.as_str(), "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3") {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ if skip => {}
            _ => out.push(c),
        }
    }
    let text = html_unescape(&out);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines.join("\n")
}

fn html_unescape(s: &str) -> String {
    s.replace("&nbsp;", " ").replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// The readable body of a full message.
pub fn extract_body(message: &Value) -> String {
    let payload = message.get("payload").cloned().unwrap_or(Value::Null);
    if let Some(t) = find_part(&payload, "text/plain").filter(|t| !t.trim().is_empty()) {
        return t.replace("\r\n", "\n").trim().to_string();
    }
    find_part(&payload, "text/html").map(|h| html_to_text(&h)).unwrap_or_default()
}

fn needs_encoding(s: &str) -> bool {
    !s.is_ascii()
}

/// RFC 2047 encoded-word for non-ASCII header text.
fn encode_header(s: &str) -> String {
    if needs_encoding(s) {
        format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(s.as_bytes()))
    } else {
        s.to_string()
    }
}

/// Build a base64url RFC 5322 message for drafts.create / messages.send.
pub fn build_raw(to: &str, cc: &str, subject: &str, body: &str, reply: Option<(&str, &str)>) -> CResult<String> {
    for (field, value) in [("to", to), ("cc", cc), ("subject", subject)] {
        if value.contains(['\r', '\n']) {
            return Err(ConnError::Denied(format!("`{field}` must be one line")));
        }
    }
    if to.trim().is_empty() || !to.contains('@') {
        return Err(ConnError::Denied("`to` needs an email address".into()));
    }
    let mut msg = format!("To: {}\r\n", to.trim());
    if !cc.trim().is_empty() {
        msg.push_str(&format!("Cc: {}\r\n", cc.trim()));
    }
    msg.push_str(&format!("Subject: {}\r\n", encode_header(subject.trim())));
    if let Some((message_id, _)) = reply.filter(|(m, _)| !m.is_empty() && !m.contains(['\r', '\n'])) {
        msg.push_str(&format!("In-Reply-To: {message_id}\r\nReferences: {message_id}\r\n"));
    }
    msg.push_str("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=\"UTF-8\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n");
    msg.push_str(&body.replace("\r\n", "\n").replace('\n', "\r\n"));
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(msg.as_bytes()))
}

/// "3 new mails. From Amazon, Priya and Google." / "No new mail."
pub fn mail_summary(mails: &[MailMeta], unread: bool) -> String {
    let (one, many) = if unread { ("new mail", "new mails") } else { ("mail", "mails") };
    match mails.len() {
        0 if unread => "No new mail.".into(),
        0 => "No mail found.".into(),
        1 => {
            let m = &mails[0];
            let subj = clip(m.subject.trim(), 60);
            if subj.is_empty() {
                format!("{}. From {}.", count(1, one, many), sender_name(&m.from))
            } else {
                format!("{}. From {}: {subj}.", count(1, one, many), sender_name(&m.from))
            }
        }
        n => {
            let names: Vec<String> = mails.iter().map(|m| sender_name(&m.from)).collect();
            format!("{}. From {}.", count(n, one, many), join_names(&names))
        }
    }
}

// ---------------------------------------------------------------------------
// Calendar parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct CalEvent {
    pub id: String,
    pub summary: String,
    pub start: Option<DateTime<FixedOffset>>,
    pub end: Option<DateTime<FixedOffset>>,
    /// All-day: the date.
    pub date: Option<NaiveDate>,
    pub location: String,
    pub link: String,
}

fn parse_when(v: &Value) -> (Option<DateTime<FixedOffset>>, Option<NaiveDate>) {
    if let Some(dt) = v.get("dateTime").and_then(Value::as_str) {
        return (DateTime::parse_from_rfc3339(dt).ok(), None);
    }
    (None, v.get("date").and_then(Value::as_str).and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()))
}

/// `events.list` → events (cancelled ones dropped).
pub fn parse_events(v: &Value) -> Vec<CalEvent> {
    v.get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| e.get("status").and_then(Value::as_str) != Some("cancelled"))
        .map(|e| {
            let (start, date) = parse_when(e.get("start").unwrap_or(&Value::Null));
            let (end, _) = parse_when(e.get("end").unwrap_or(&Value::Null));
            CalEvent {
                id: e.get("id").and_then(Value::as_str).unwrap_or("").into(),
                summary: e.get("summary").and_then(Value::as_str).unwrap_or("(no title)").into(),
                start,
                end,
                date,
                location: e.get("location").and_then(Value::as_str).unwrap_or("").into(),
                link: e.get("htmlLink").and_then(Value::as_str).unwrap_or("").into(),
            }
        })
        .collect()
}

/// `[start, end)` of "today", "tomorrow" or "week" (next 7 days) at `now`.
pub fn range<Tz: TimeZone>(kind: &str, now: DateTime<Tz>) -> (DateTime<Tz>, DateTime<Tz>) {
    let tz = now.timezone();
    let midnight =
        |d: NaiveDate| tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap_or_default()).earliest().unwrap_or_else(|| now.clone());
    let today = now.date_naive();
    match kind {
        "tomorrow" => {
            let d = today + CDuration::days(1);
            (midnight(d), midnight(d + CDuration::days(1)))
        }
        "week" | "this_week" => (now.clone(), midnight(today + CDuration::days(7))),
        _ => (midnight(today), midnight(today + CDuration::days(1))),
    }
}

/// "2 events today. 10:00 Standup. 15:30 Dentist." in `tz`.
pub fn events_summary(events: &[CalEvent], label: &str, tz: FixedOffset) -> String {
    if events.is_empty() {
        return format!("Calendar clear {label}.");
    }
    let mut parts = vec![format!("{} {label}.", count(events.len(), "event", "events"))];
    for e in events.iter().take(6) {
        let title = clip(e.summary.trim(), 50);
        match (e.start, e.date) {
            (Some(s), _) => {
                let local = s.with_timezone(&tz);
                if label == "today" || label == "tomorrow" {
                    parts.push(format!("{:02}:{:02} {title}.", local.hour(), local.minute()));
                } else {
                    parts.push(format!("{} {:02}:{:02} {title}.", local.format("%a"), local.hour(), local.minute()));
                }
            }
            (None, Some(_)) if label == "today" || label == "tomorrow" => parts.push(format!("All day: {title}.")),
            (None, Some(d)) => parts.push(format!("{} all day: {title}.", d.format("%a"))),
            _ => parts.push(format!("{title}.")),
        }
    }
    if events.len() > 6 {
        parts.push(format!("Plus {} more.", events.len() - 6));
    }
    parts.join(" ")
}

/// Short agenda lines for the morning briefing: "09:30 Standup", "All day: Holiday".
pub fn agenda_lines(events: &[CalEvent], tz: FixedOffset) -> Vec<String> {
    events
        .iter()
        .map(|e| {
            let title = clip(e.summary.trim(), 50);
            match e.start {
                Some(s) => {
                    let local = s.with_timezone(&tz);
                    format!("{:02}:{:02} {title}", local.hour(), local.minute())
                }
                None => format!("All day: {title}"),
            }
        })
        .collect()
}

/// Timed events that start in `[now, now + within_secs]` as `(id, title, unix start)`.
pub fn upcoming_from(events: &[CalEvent], now_unix: i64, within_secs: i64) -> Vec<(String, String, i64)> {
    events
        .iter()
        .filter_map(|e| e.start.map(|s| (e.id.clone(), e.summary.trim().to_string(), s.timestamp())))
        .filter(|(_, _, at)| *at >= now_unix && *at <= now_unix + within_secs)
        .collect()
}

/// `users/me/labels/INBOX` → unread messages in the inbox.
pub fn parse_unread_count(v: &Value) -> Option<u32> {
    v.get("messagesUnread").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

/// Busy intervals (merged) inside `[from, to)` from timed events.
pub fn busy_intervals(
    events: &[CalEvent],
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
) -> Vec<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
    let mut spans: Vec<(DateTime<FixedOffset>, DateTime<FixedOffset>)> = events
        .iter()
        .filter_map(|e| Some((e.start?, e.end.or(e.start.map(|s| s + CDuration::minutes(30)))?)))
        .map(|(s, e)| (s.max(from), e.min(to)))
        .filter(|(s, e)| s < e)
        .collect();
    spans.sort();
    let mut merged: Vec<(DateTime<FixedOffset>, DateTime<FixedOffset>)> = Vec::new();
    for (s, e) in spans {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// Free gaps of at least `min` inside `[from, to)`.
pub fn free_slots(
    busy: &[(DateTime<FixedOffset>, DateTime<FixedOffset>)],
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
    min: CDuration,
) -> Vec<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
    let mut out = Vec::new();
    let mut cursor = from;
    for (s, e) in busy {
        if *s - cursor >= min {
            out.push((cursor, *s));
        }
        cursor = cursor.max(*e);
    }
    if to - cursor >= min {
        out.push((cursor, to));
    }
    out
}

/// Parse an event time: RFC 3339, `YYYY-MM-DDTHH:MM[:SS]` / `YYYY-MM-DD HH:MM` (local).
pub fn parse_local_time(text: &str) -> Option<DateTime<FixedOffset>> {
    let t = text.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return Some(dt);
    }
    for f in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(t, f) {
            return Local.from_local_datetime(&n).earliest().map(|d| d.fixed_offset());
        }
    }
    None
}

/// The events.insert body (timed or all-day).
pub fn event_body(
    summary: &str,
    start: &str,
    end: Option<&str>,
    minutes: i64,
    description: &str,
    location: &str,
    attendees: &[String],
) -> CResult<Value> {
    if summary.trim().is_empty() {
        return Err(ConnError::Denied("`summary` (the event title) is required".into()));
    }
    let mut body = json!({ "summary": summary.trim() });
    if let Ok(day) = NaiveDate::parse_from_str(start.trim(), "%Y-%m-%d") {
        let last = end.and_then(|e| NaiveDate::parse_from_str(e.trim(), "%Y-%m-%d").ok()).unwrap_or(day);
        body["start"] = json!({ "date": day.format("%Y-%m-%d").to_string() });
        body["end"] = json!({ "date": (last + CDuration::days(1)).format("%Y-%m-%d").to_string() });
    } else {
        let s =
            parse_local_time(start).ok_or_else(|| ConnError::Denied(format!("`start` must look like 2026-12-20T15:00, not `{start}`")))?;
        let e = match end {
            Some(e) => parse_local_time(e).ok_or_else(|| ConnError::Denied(format!("`end` must look like 2026-12-20T16:00, not `{e}`")))?,
            None => s + CDuration::minutes(minutes.clamp(5, 24 * 60)),
        };
        if e <= s {
            return Err(ConnError::Denied("the event must end after it starts".into()));
        }
        body["start"] = json!({ "dateTime": s.to_rfc3339() });
        body["end"] = json!({ "dateTime": e.to_rfc3339() });
    }
    if !description.trim().is_empty() {
        body["description"] = json!(description.trim());
    }
    if !location.trim().is_empty() {
        body["location"] = json!(location.trim());
    }
    let att: Vec<Value> = attendees.iter().filter(|a| a.contains('@')).map(|a| json!({ "email": a.trim() })).collect();
    if !att.is_empty() {
        body["attendees"] = Value::Array(att);
    }
    Ok(body)
}

// ---------------------------------------------------------------------------
// Drive parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub modified: String,
    pub link: String,
}

pub fn parse_files(v: &Value) -> Vec<DriveFile> {
    v.get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|f| {
            let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            DriveFile { id: s("id"), name: s("name"), mime: s("mimeType"), modified: s("modifiedTime"), link: s("webViewLink") }
        })
        .collect()
}

/// Drive `q` for a text search (quotes and backslashes escaped).
pub fn drive_query(text: &str) -> String {
    let esc = text.trim().replace('\\', "\\\\").replace('\'', "\\'");
    format!("(name contains '{esc}' or fullText contains '{esc}') and trashed = false")
}

/// Export format for Google-native files; `None` = download as is.
pub fn export_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "application/vnd.google-apps.document" => Some("text/plain"),
        "application/vnd.google-apps.spreadsheet" => Some("text/csv"),
        "application/vnd.google-apps.presentation" => Some("text/plain"),
        "application/vnd.google-apps.drawing" => Some("image/svg+xml"),
        _ => None,
    }
}

fn readable_mime(mime: &str) -> bool {
    mime.starts_with("text/") || matches!(mime, "application/json" | "application/xml" | "application/x-yaml" | "application/javascript")
}

fn kind_word(mime: &str) -> &'static str {
    match mime {
        "application/vnd.google-apps.document" => "doc",
        "application/vnd.google-apps.spreadsheet" => "sheet",
        "application/vnd.google-apps.presentation" => "slides",
        "application/vnd.google-apps.folder" => "folder",
        "application/pdf" => "PDF",
        m if m.starts_with("image/") => "image",
        _ => "file",
    }
}

pub fn files_summary(files: &[DriveFile], what: &str) -> String {
    if files.is_empty() {
        return format!("No {what} found.");
    }
    let names: Vec<String> = files.iter().take(3).map(|f| format!("{} ({})", clip(&f.name, 40), kind_word(&f.mime))).collect();
    let more = if files.len() > 3 { format!(" Plus {} more.", files.len() - 3) } else { String::new() };
    format!("{}. {}.{more}", count(files.len(), what.trim_end_matches('s'), what), names.join(", "))
}

// ---------------------------------------------------------------------------
// The connector
// ---------------------------------------------------------------------------

/// Largest Drive file read into a reply.
const MAX_READ_BYTES: usize = 64 * 1024;

fn s(args: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match args.get(*k) {
        Some(Value::String(v)) if !v.trim().is_empty() => Some(v.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

fn n(args: &Value, key: &str, default: u64, max: u64) -> u64 {
    args.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(default).clamp(1, max)
}

fn list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(s)) => s.split([',', ';']).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// Map a Google API error response.
fn api_error(status: u16, v: &Value) -> ConnError {
    let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed").to_string();
    match status {
        401 => ConnError::Unauthorized { www_authenticate: Some(msg) },
        403 if msg.to_ascii_lowercase().contains("has not been used") || msg.to_ascii_lowercase().contains("disabled") => {
            ConnError::NotConfigured(format!("enable this API in your Google Cloud project: {}", clip(&msg, 160)))
        }
        403 => ConnError::Denied(format!("Google refused: {}", clip(&msg, 160))),
        _ => ConnError::Transport(format!("Google API HTTP {status}: {}", clip(&msg, 160))),
    }
}

struct Api {
    http: reqwest::blocking::Client,
    token: String,
}

impl Api {
    fn send(&self, req: reqwest::blocking::RequestBuilder) -> CResult<reqwest::blocking::Response> {
        let resp = req.bearer_auth(&self.token).send().map_err(|e| ConnError::Transport(format!("Google unreachable: {e}")))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let v: Value = resp.json().unwrap_or(Value::Null);
            return Err(api_error(status, &v));
        }
        Ok(resp)
    }

    fn get(&self, url: &str, query: &[(&str, String)]) -> CResult<Value> {
        crate::cancel::check()?;
        self.send(self.http.get(url).query(query))?.json().map_err(|e| ConnError::Protocol(e.to_string()))
    }

    fn post(&self, url: &str, body: &Value) -> CResult<Value> {
        crate::cancel::begin_write()?;
        self.send(self.http.post(url).json(body))?.json().map_err(|e| ConnError::Protocol(e.to_string()))
    }

    fn text(&self, url: &str, query: &[(&str, String)]) -> CResult<(String, bool)> {
        crate::cancel::check()?;
        let resp = self.send(self.http.get(url).query(query))?;
        let mut bytes = resp.bytes().map_err(|e| ConnError::Transport(e.to_string()))?.to_vec();
        let truncated = bytes.len() > MAX_READ_BYTES;
        bytes.truncate(MAX_READ_BYTES);
        Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
    }
}

impl Google {
    fn client(&self, host: &dyn ConnectorHost) -> CResult<ClientReg> {
        match (host.secret(GOOGLE_CLIENT_ID), host.secret(GOOGLE_CLIENT_SECRET)) {
            (Some(id), Some(secret)) if !id.trim().is_empty() => Ok(ClientReg { client_id: id.trim().into(), client_secret: Some(secret.trim().into()) }),
            _ => Err(ConnError::NotConfigured(
                "add your Google OAuth client in Settings › Connectors (free: console.cloud.google.com → Credentials → OAuth client → Desktop app)".into(),
            )),
        }
    }

    fn api(&self, host: &Arc<dyn ConnectorHost>) -> CResult<Api> {
        let bearer = VaultBearer::new(host.clone(), token_secret_name("google"))?;
        let token = bearer.token_for("Google")?;
        Ok(Api { http: crate::http_client(Duration::from_secs(30))?, token })
    }

    fn mail_list(&self, api: &Api, query: &str, max: u64) -> CResult<Vec<MailMeta>> {
        let list = api.get(&format!("{}/messages", self.gmail), &[("q", query.to_string()), ("maxResults", max.to_string())])?;
        let ids: Vec<String> = list
            .get("messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        let mut out = Vec::new();
        for id in ids {
            let m = api.get(
                &format!("{}/messages/{id}", self.gmail),
                &[
                    ("format", "metadata".into()),
                    ("metadataHeaders", "From".into()),
                    ("metadataHeaders", "Subject".into()),
                    ("metadataHeaders", "Date".into()),
                ],
            )?;
            out.push(parse_message_meta(&m));
        }
        Ok(out)
    }

    fn mail_data(mails: &[MailMeta]) -> String {
        mails
            .iter()
            .map(|m| format!("id {} · from {} · {} · subject: {} · {}", m.id, m.from, m.date, m.subject, clip(&m.snippet, 160)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn events(&self, api: &Api, from: DateTime<FixedOffset>, to: DateTime<FixedOffset>, max: u64) -> CResult<Vec<CalEvent>> {
        let v = api.get(
            &format!("{}/calendars/primary/events", self.calendar),
            &[
                ("timeMin", from.to_rfc3339()),
                ("timeMax", to.to_rfc3339()),
                ("singleEvents", "true".into()),
                ("orderBy", "startTime".into()),
                ("maxResults", max.to_string()),
            ],
        )?;
        Ok(parse_events(&v))
    }

    fn events_data(events: &[CalEvent]) -> String {
        events
            .iter()
            .map(|e| {
                let when = e.start.map(|s| s.to_rfc3339()).or(e.date.map(|d| format!("{d} (all day)"))).unwrap_or_default();
                format!("{when} · {} · {}", e.summary, e.location)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn drive_list(&self, api: &Api, q: &str, order: Option<&str>, max: u64) -> CResult<Vec<DriveFile>> {
        let mut query = vec![
            ("q", q.to_string()),
            ("pageSize", max.to_string()),
            ("fields", "files(id,name,mimeType,modifiedTime,webViewLink)".to_string()),
            ("supportsAllDrives", "true".into()),
            ("includeItemsFromAllDrives", "true".into()),
        ];
        if let Some(o) = order {
            query.push(("orderBy", o.to_string()));
        }
        Ok(parse_files(&api.get(&format!("{}/files", self.drive), &query)?))
    }
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

impl Builtin for Google {
    fn id(&self) -> &'static str {
        "google"
    }

    fn tools(&self) -> Vec<BuiltinTool> {
        vec![
            BuiltinTool {
                name: "gmail_search",
                description: "Search Gmail. `query` uses Gmail search syntax (e.g. \"is:unread newer_than:1d\", \"from:amazon\"); default: unread in the inbox.",
                schema: obj(json!({ "query": {"type": "string"}, "max": {"type": "integer", "description": "1-20, default 8"} }), &[]),
                write: false,
            },
            BuiltinTool {
                name: "gmail_read",
                description: "Read one email (headers and text body) by message id from gmail_search.",
                schema: obj(json!({ "id": {"type": "string"} }), &["id"]),
                write: false,
            },
            BuiltinTool {
                name: "gmail_draft",
                description: "Create a Gmail draft (not sent).",
                schema: obj(json!({ "to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"}, "cc": {"type": "string"} }), &["to", "subject", "body"]),
                write: true,
            },
            BuiltinTool {
                name: "gmail_send",
                description: "Send an email from the user's Gmail. Always needs the user's local confirmation.",
                schema: obj(json!({ "to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"}, "cc": {"type": "string"} }), &["to", "subject", "body"]),
                write: true,
            },
            BuiltinTool {
                name: "calendar_list_events",
                description: "List Google Calendar events: range today (default), tomorrow or week.",
                schema: obj(json!({ "range": {"type": "string", "enum": ["today", "tomorrow", "week"]} }), &[]),
                write: false,
            },
            BuiltinTool {
                name: "calendar_create_event",
                description: "Create a calendar event. start/end like 2026-12-20T15:00 (local time) or a date for all-day; default length 60 minutes.",
                schema: obj(
                    json!({ "summary": {"type": "string"}, "start": {"type": "string"}, "end": {"type": "string"}, "minutes": {"type": "integer"}, "description": {"type": "string"}, "location": {"type": "string"}, "attendees": {"type": "array", "items": {"type": "string"}} }),
                    &["summary", "start"],
                ),
                write: true,
            },
            BuiltinTool {
                name: "calendar_free_busy",
                description: "When is the user free or busy: range today (default), tomorrow or week; free slots of at least `minutes` (default 30).",
                schema: obj(json!({ "range": {"type": "string", "enum": ["today", "tomorrow", "week"]}, "minutes": {"type": "integer"} }), &[]),
                write: false,
            },
            BuiltinTool {
                name: "drive_search",
                description: "Search Google Drive by file name and content.",
                schema: obj(json!({ "query": {"type": "string"}, "max": {"type": "integer"} }), &["query"]),
                write: false,
            },
            BuiltinTool {
                name: "drive_recent",
                description: "The most recently modified Google Drive files.",
                schema: obj(json!({ "max": {"type": "integer"} }), &[]),
                write: false,
            },
            BuiltinTool {
                name: "drive_read",
                description: "Read a Drive file's text by id (Docs as text, Sheets as CSV, text files as is; first 64 KB). A long text comes in pages; the result says how to get the next one.",
                schema: obj(json!({ "id": {"type": "string"} }), &["id"]),
                write: false,
            },
        ]
    }

    fn day(&self, host: &Arc<dyn ConnectorHost>) -> Option<DayBrief> {
        let api = self.api(host).ok()?;
        let now = Local::now();
        let (from, to) = range("today", now.fixed_offset());
        let events = self.events(&api, from, to, 20).ok();
        let unread = api.get(&format!("{}/labels/INBOX", self.gmail), &[]).ok().and_then(|v| parse_unread_count(&v));
        if events.is_none() && unread.is_none() {
            return None;
        }
        Some(DayBrief { events: agenda_lines(&events.unwrap_or_default(), *now.offset()), unread })
    }

    fn upcoming(&self, host: &Arc<dyn ConnectorHost>, within_secs: i64) -> Option<Vec<(String, String, i64)>> {
        let api = self.api(host).ok()?;
        let now = Local::now();
        let to = now + CDuration::seconds(within_secs.max(60));
        let events = self.events(&api, now.fixed_offset(), to.fixed_offset(), 20).ok()?;
        Some(upcoming_from(&events, now.timestamp(), within_secs))
    }

    fn state(&self, host: &dyn ConnectorHost) -> (ConnState, String) {
        if self.client(host).is_err() {
            return (ConnState::NeedsSetup, "add your OAuth client ID and secret".into());
        }
        match TokenSet::load(host, &token_secret_name("google")) {
            Some(t) if t.refresh_token.is_some() || !t.expired(crate::oauth::now_secs()) => {
                (ConnState::Connected, "Gmail · Calendar · Drive".into())
            }
            Some(_) => (ConnState::NeedsSignIn, "sign-in expired".into()),
            None => (ConnState::NeedsSignIn, "sign in with Google".into()),
        }
    }

    fn sign_in(&self, host: &Arc<dyn ConnectorHost>) -> CResult<String> {
        let client = self.client(host.as_ref())?;
        let http = crate::http_client_direct(Duration::from_secs(20))?;
        let scopes: Vec<String> = SCOPES.iter().map(|s| s.to_string()).collect();
        let tokens = oauth::run_flow(
            host.as_ref(),
            &http,
            oauth::Flow {
                authorization_endpoint: &self.auth,
                token_endpoint: &self.token,
                client: Some(client),
                registration_endpoint: None,
                scopes,
                resource: None,
                extra: vec![("access_type", "offline"), ("prompt", "consent")],
                port: 0,
                path: "/",
                timeout: Duration::from_secs(300),
            },
        )?;
        tokens.save(host.as_ref(), &token_secret_name("google"))?;
        Ok("Google connected: Gmail, Calendar and Drive.".into())
    }

    fn sign_out(&self, host: &dyn ConnectorHost) -> CResult<()> {
        if let Some(t) = TokenSet::load(host, &token_secret_name("google")) {
            let token = t.refresh_token.unwrap_or(t.access_token);
            if let Ok(http) = crate::http_client(Duration::from_secs(10)) {
                if let Err(e) = http.post(&self.revoke).form(&[("token", token.as_str())]).send() {
                    tracing::info!("google token revoke failed: {e}");
                }
            }
        }
        host.remove_secret(&token_secret_name("google"))
    }

    fn call(&self, host: &Arc<dyn ConnectorHost>, tool: &str, args: &Value) -> CResult<CallOutput> {
        let api = self.api(host)?;
        let tz = *Local::now().offset();
        match tool {
            "gmail_search" => {
                let query = s(args, &["query", "q"]).unwrap_or_else(|| "is:unread in:inbox".into());
                let unread = query.contains("is:unread");
                let mails = self.mail_list(&api, &query, n(args, "max", 8, 20))?;
                Ok(CallOutput { summary: mail_summary(&mails, unread), data: wrap_untrusted("gmail", &Self::mail_data(&mails), None) })
            }
            "gmail_read" => {
                let id = s(args, &["id", "message_id"]).ok_or_else(|| ConnError::Denied("`id` is required".into()))?;
                if !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return Err(ConnError::Denied("`id` must be a Gmail message id".into()));
                }
                let m = api.get(&format!("{}/messages/{id}", self.gmail), &[("format", "full".into())])?;
                let meta = parse_message_meta(&m);
                let body = extract_body(&m);
                let text = format!("From: {}\nTo: {}\nDate: {}\nSubject: {}\n\n{}", meta.from, meta.to, meta.date, meta.subject, body);
                Ok(CallOutput {
                    summary: format!("Mail from {}: {}.", sender_name(&meta.from), clip(meta.subject.trim(), 80)),
                    data: wrap_untrusted("gmail", &text, None),
                })
            }
            "gmail_draft" | "gmail_send" => {
                let to = s(args, &["to"]).unwrap_or_default();
                let subject = s(args, &["subject"]).unwrap_or_default();
                let body = args.get("body").and_then(Value::as_str).unwrap_or("").to_string();
                let cc = s(args, &["cc"]).unwrap_or_default();
                let raw = build_raw(&to, &cc, &subject, &body, None)?;
                if tool == "gmail_draft" {
                    let v = api.post(&format!("{}/drafts", self.gmail), &json!({ "message": { "raw": raw } }))?;
                    let id = v.get("id").and_then(Value::as_str).unwrap_or("");
                    Ok(CallOutput {
                        summary: format!("Draft saved for {to}."),
                        data: json!({ "draft_id": id, "to": to, "subject": subject }),
                    })
                } else {
                    let v = api.post(&format!("{}/messages/send", self.gmail), &json!({ "raw": raw }))?;
                    let id = v.get("id").and_then(Value::as_str).unwrap_or("");
                    Ok(CallOutput {
                        summary: format!("Mail sent to {to}."),
                        data: json!({ "message_id": id, "to": to, "subject": subject }),
                    })
                }
            }
            "calendar_list_events" => {
                let kind = s(args, &["range", "when"]).unwrap_or_else(|| "today".into()).to_ascii_lowercase();
                let kind = if kind.contains("week") {
                    "week"
                } else if kind.contains("tomorrow") {
                    "tomorrow"
                } else {
                    "today"
                };
                let (from, to) = range(kind, Local::now().fixed_offset());
                let events = self.events(&api, from, to, 50)?;
                let label = if kind == "week" { "this week" } else { kind };
                Ok(CallOutput {
                    summary: events_summary(&events, label, tz),
                    data: wrap_untrusted("google calendar", &Self::events_data(&events), None),
                })
            }
            "calendar_free_busy" => {
                let kind = s(args, &["range", "when"]).unwrap_or_else(|| "today".into()).to_ascii_lowercase();
                let kind = if kind.contains("week") {
                    "week"
                } else if kind.contains("tomorrow") {
                    "tomorrow"
                } else {
                    "today"
                };
                let now = Local::now().fixed_offset();
                let (from, to) = range(kind, now);
                let from = from.max(now);
                let events = self.events(&api, from, to, 100)?;
                let busy = busy_intervals(&events, from, to);
                let free = free_slots(&busy, from, to, CDuration::minutes(n(args, "minutes", 30, 600) as i64));
                let fmt = |(a, b): &(DateTime<FixedOffset>, DateTime<FixedOffset>)| {
                    let (a, b) = (a.with_timezone(&tz), b.with_timezone(&tz));
                    if a.day() == b.day() || kind != "week" {
                        format!("{} {:02}:{:02}–{:02}:{:02}", a.format("%a"), a.hour(), a.minute(), b.hour(), b.minute())
                    } else {
                        format!(
                            "{} {:02}:{:02} → {} {:02}:{:02}",
                            a.format("%a"),
                            a.hour(),
                            a.minute(),
                            b.format("%a"),
                            b.hour(),
                            b.minute()
                        )
                    }
                };
                let summary = if busy.is_empty() {
                    "Free the whole time.".to_string()
                } else {
                    let list: Vec<String> = busy.iter().take(5).map(fmt).collect();
                    format!("Busy {}. {} free slots.", list.join(", "), free.len())
                };
                let data = json!({
                    "busy": busy.iter().map(|(a, b)| json!([a.to_rfc3339(), b.to_rfc3339()])).collect::<Vec<_>>(),
                    "free": free.iter().map(|(a, b)| json!([a.to_rfc3339(), b.to_rfc3339()])).collect::<Vec<_>>(),
                });
                Ok(CallOutput { summary, data })
            }
            "calendar_create_event" => {
                let summary = s(args, &["summary", "title"]).unwrap_or_default();
                let start = s(args, &["start", "when"]).ok_or_else(|| ConnError::Denied("`start` is required".into()))?;
                let end = s(args, &["end"]);
                let body = event_body(
                    &summary,
                    &start,
                    end.as_deref(),
                    n(args, "minutes", 60, 1440) as i64,
                    &s(args, &["description"]).unwrap_or_default(),
                    &s(args, &["location"]).unwrap_or_default(),
                    &list(args, "attendees"),
                )?;
                let v = api.post(&format!("{}/calendars/primary/events", self.calendar), &body)?;
                let ev = parse_events(&json!({ "items": [v] }));
                let when = ev
                    .first()
                    .and_then(|e| {
                        e.start
                            .map(|s| s.with_timezone(&tz).format("%a %d %b %H:%M").to_string())
                            .or(e.date.map(|d| d.format("%a %d %b").to_string()))
                    })
                    .unwrap_or_default();
                Ok(CallOutput {
                    summary: format!("Event added: {} {when}.", clip(&summary, 60)),
                    data: json!({ "id": ev.first().map(|e| e.id.clone()), "link": ev.first().map(|e| e.link.clone()) }),
                })
            }
            "drive_search" => {
                let q = s(args, &["query", "q", "name"]).ok_or_else(|| ConnError::Denied("`query` is required".into()))?;
                let files = self.drive_list(&api, &drive_query(&q), None, n(args, "max", 10, 25))?;
                let data = files
                    .iter()
                    .map(|f| format!("{} · {} · {} · {}", f.id, f.name, kind_word(&f.mime), f.modified))
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(CallOutput { summary: files_summary(&files, "files"), data: wrap_untrusted("google drive", &data, None) })
            }
            "drive_recent" => {
                let files = self.drive_list(
                    &api,
                    "trashed = false and mimeType != 'application/vnd.google-apps.folder'",
                    Some("modifiedTime desc"),
                    n(args, "max", 8, 25),
                )?;
                let data = files
                    .iter()
                    .map(|f| format!("{} · {} · {} · {}", f.id, f.name, kind_word(&f.mime), f.modified))
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(CallOutput { summary: files_summary(&files, "recent files"), data: wrap_untrusted("google drive", &data, None) })
            }
            "drive_read" => {
                let id = s(args, &["id", "file_id"]).ok_or_else(|| ConnError::Denied("`id` is required".into()))?;
                if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    return Err(ConnError::Denied("`id` must be a Drive file id".into()));
                }
                let meta = api.get(
                    &format!("{}/files/{id}", self.drive),
                    &[("fields", "id,name,mimeType,size".into()), ("supportsAllDrives", "true".into())],
                )?;
                let mime = meta.get("mimeType").and_then(Value::as_str).unwrap_or("").to_string();
                let name = meta.get("name").and_then(Value::as_str).unwrap_or("file").to_string();
                let (text, truncated) = match export_mime(&mime) {
                    Some(export) => api.text(&format!("{}/files/{id}/export", self.drive), &[("mimeType", export.into())])?,
                    None if readable_mime(&mime) => {
                        api.text(&format!("{}/files/{id}", self.drive), &[("alt", "media".into()), ("supportsAllDrives", "true".into())])?
                    }
                    None => {
                        return Err(ConnError::Denied(format!(
                            "{name} is a {} ({mime}); only Docs, Sheets, Slides and text files can be read aloud",
                            kind_word(&mime)
                        )))
                    }
                };
                let words = text.split_whitespace().count();
                let more = if truncated { " (first 64 KB)" } else { "" };
                Ok(CallOutput {
                    summary: format!("{} read: {words} words{more}.", clip(&name, 60)),
                    data: wrap_untrusted("google drive", &text, None),
                })
            }
            other => Err(ConnError::Denied(format!("google has no tool `{other}`"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(s: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s)
    }

    #[test]
    fn gmail_metadata_bodies_and_summaries() {
        let meta = json!({
            "id": "18c0a1", "threadId": "18c0a0", "labelIds": ["INBOX", "UNREAD"], "snippet": "Your order &amp; more",
            "payload": { "headers": [
                {"name": "From", "value": "\"Amazon.in\" <order-update@amazon.in>"},
                {"name": "Subject", "value": "Your order has shipped"},
                {"name": "Date", "value": "Sat, 19 Dec 2026 09:12:00 +0530"}
            ]}
        });
        let m = parse_message_meta(&meta);
        assert!(m.unread);
        assert_eq!(m.snippet, "Your order & more");
        assert_eq!(mail_summary(std::slice::from_ref(&m), true), "1 new mail. From Amazon: Your order has shipped.");
        let p = MailMeta { from: "Priya <p@example.com>".into(), ..Default::default() };
        let g = MailMeta { from: "no-reply@accounts.google.com".into(), ..Default::default() };
        assert_eq!(mail_summary(&[m.clone(), p, g], true), "3 new mails. From Amazon, Priya and Accounts.");
        assert_eq!(mail_summary(&[], true), "No new mail.");

        let full = json!({ "payload": { "mimeType": "multipart/alternative", "parts": [
            {"mimeType": "text/html", "body": {"data": b64("<p>Hello <b>there</b></p><style>x{}</style>")}},
            {"mimeType": "text/plain", "body": {"data": b64("Hello there\r\nSee you")}}
        ]}});
        assert_eq!(extract_body(&full), "Hello there\nSee you");
        let html_only = json!({ "payload": { "mimeType": "text/html", "body": {"data": b64("<div>Hi&nbsp;Dexter</div><script>evil()</script><p>Bye</p>")} } });
        assert_eq!(extract_body(&html_only), "Hi Dexter\nBye");
    }

    #[test]
    fn raw_messages_are_well_formed_and_injection_free() {
        let raw = build_raw("a@example.com", "", "Hëllo", "line1\nline2", None).unwrap();
        let decoded = String::from_utf8(base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(raw).unwrap()).unwrap();
        assert!(decoded.starts_with("To: a@example.com\r\nSubject: =?UTF-8?B?"));
        assert!(decoded.ends_with("\r\n\r\nline1\r\nline2"));
        assert!(build_raw("a@example.com\r\nBcc: evil@x.com", "", "s", "b", None).is_err());
        assert!(build_raw("a@example.com", "", "s\nBcc: x", "b", None).is_err());
        assert!(build_raw("nobody", "", "s", "b", None).is_err());
    }

    #[test]
    fn calendar_events_ranges_and_summaries() {
        let v = json!({ "items": [
            {"id": "1", "summary": "Standup", "start": {"dateTime": "2026-12-19T10:00:00+05:30"}, "end": {"dateTime": "2026-12-19T10:30:00+05:30"}},
            {"id": "2", "summary": "Dentist", "start": {"dateTime": "2026-12-19T15:30:00+05:30"}, "end": {"dateTime": "2026-12-19T16:00:00+05:30"}, "location": "Clinic"},
            {"id": "3", "summary": "Sister's wedding prep", "start": {"date": "2026-12-19"}, "end": {"date": "2026-12-20"}},
            {"id": "4", "status": "cancelled", "summary": "Gone", "start": {"dateTime": "2026-12-19T12:00:00+05:30"}}
        ]});
        let events = parse_events(&v);
        assert_eq!(events.len(), 3);
        let ist = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        assert_eq!(agenda_lines(&events, ist), vec!["10:00 Standup", "15:30 Dentist", "All day: Sister's wedding prep"]);
        assert_eq!(parse_unread_count(&json!({ "messagesUnread": 7 })), Some(7));
        assert_eq!(parse_unread_count(&json!({})), None);
        let t = events[0].start.unwrap().timestamp();
        assert_eq!(upcoming_from(&events, t - 60, 600), vec![("1".to_string(), "Standup".to_string(), t)]);
        assert!(upcoming_from(&events, t + 1, 600).is_empty(), "started events are not upcoming");
        assert!(upcoming_from(&events, t - 7200, 600).is_empty(), "too far ahead");
        assert_eq!(events_summary(&events, "today", ist), "3 events today. 10:00 Standup. 15:30 Dentist. All day: Sister's wedding prep.");
        assert_eq!(events_summary(&[], "today", ist), "Calendar clear today.");
        assert!(events_summary(&events[..1], "this week", ist).starts_with("1 event this week. Sat 10:00 Standup."));

        let now = ist.with_ymd_and_hms(2026, 12, 19, 13, 0, 0).unwrap();
        let (a, b) = range("today", now);
        assert_eq!((a.hour(), b - a), (0, CDuration::days(1)));
        let (a, _) = range("tomorrow", now);
        assert_eq!(a.day(), 20);
        let (a, b) = range("week", now);
        assert_eq!(a, now);
        assert_eq!(b.day(), 26);

        let from = ist.with_ymd_and_hms(2026, 12, 19, 9, 0, 0).unwrap();
        let to = ist.with_ymd_and_hms(2026, 12, 19, 18, 0, 0).unwrap();
        let mut overlapping = events.clone();
        overlapping.push(CalEvent {
            start: Some(ist.with_ymd_and_hms(2026, 12, 19, 10, 15, 0).unwrap()),
            end: Some(ist.with_ymd_and_hms(2026, 12, 19, 11, 0, 0).unwrap()),
            ..events[0].clone()
        });
        let busy = busy_intervals(&overlapping, from, to);
        assert_eq!(busy.len(), 2, "overlaps merge; all-day events do not block");
        assert_eq!((busy[0].0.hour(), busy[0].1.hour()), (10, 11));
        let free = free_slots(&busy, from, to, CDuration::minutes(30));
        assert_eq!(free.len(), 3);
        assert_eq!((free[1].0.hour(), free[1].1.hour(), free[1].1.minute()), (11, 15, 30));
    }

    #[test]
    fn event_bodies_validate() {
        let b = event_body("Call", "2026-12-20T15:00:00+05:30", None, 45, "", "", &["x@example.com".into(), "nope".into()]).unwrap();
        assert_eq!(b["start"]["dateTime"], "2026-12-20T15:00:00+05:30");
        assert_eq!(b["end"]["dateTime"], "2026-12-20T15:45:00+05:30");
        assert_eq!(b["attendees"], json!([{"email": "x@example.com"}]));
        let d = event_body("Trip", "2026-12-24", Some("2026-12-26"), 60, "notes", "Goa", &[]).unwrap();
        assert_eq!(d["start"]["date"], "2026-12-24");
        assert_eq!(d["end"]["date"], "2026-12-27");
        assert_eq!(d["location"], "Goa");
        assert!(event_body("", "2026-12-24", None, 60, "", "", &[]).is_err());
        assert!(event_body("x", "tomorrowish", None, 60, "", "", &[]).is_err());
        assert!(event_body("x", "2026-12-20T15:00:00+05:30", Some("2026-12-20T14:00:00+05:30"), 60, "", "", &[]).is_err());
        assert!(parse_local_time("2026-12-20 09:30").is_some());
    }

    #[test]
    fn drive_files_queries_and_exports() {
        let v = json!({ "files": [
            {"id": "1a", "name": "Budget 2027", "mimeType": "application/vnd.google-apps.spreadsheet", "modifiedTime": "2026-12-18T10:00:00Z", "webViewLink": "https://docs.google.com/x"},
            {"id": "2b", "name": "MOU draft", "mimeType": "application/vnd.google-apps.document"}
        ]});
        let files = parse_files(&v);
        assert_eq!(files[0].link, "https://docs.google.com/x");
        assert_eq!(files_summary(&files, "files"), "2 files. Budget 2027 (sheet), MOU draft (doc).");
        assert_eq!(files_summary(&[], "files"), "No files found.");
        assert_eq!(drive_query("it's"), "(name contains 'it\\'s' or fullText contains 'it\\'s') and trashed = false");
        assert_eq!(export_mime("application/vnd.google-apps.document"), Some("text/plain"));
        assert_eq!(export_mime("application/pdf"), None);
        assert!(readable_mime("text/markdown") && !readable_mime("application/pdf"));
    }

    #[test]
    fn api_errors_map_to_actionable_messages() {
        assert!(matches!(api_error(401, &json!({})), ConnError::Unauthorized { .. }));
        let disabled = json!({"error": {"message": "Gmail API has not been used in project 123 before or it is disabled."}});
        assert!(matches!(api_error(403, &disabled), ConnError::NotConfigured(_)));
        assert!(matches!(api_error(403, &json!({"error": {"message": "Insufficient Permission"}})), ConnError::Denied(_)));
        assert!(matches!(api_error(500, &json!({})), ConnError::Transport(_)));
    }

    #[test]
    fn state_follows_the_vault() {
        let g = Google::default();
        let host = crate::MemoryHost::new();
        assert_eq!(g.state(&host).0, ConnState::NeedsSetup);
        let id = ["123", "apps.googleusercontent.com"].join("-x.");
        let host = host.with_secret(GOOGLE_CLIENT_ID, &id).with_secret(GOOGLE_CLIENT_SECRET, &format!("GOC{}", "SPX-test"));
        assert_eq!(g.state(&host).0, ConnState::NeedsSignIn);
        let t = TokenSet {
            access_token: "a".repeat(10),
            refresh_token: Some("r".repeat(10)),
            token_endpoint: g.token.clone(),
            client_id: id,
            ..Default::default()
        };
        t.save(&host, &token_secret_name("google")).unwrap();
        assert_eq!(g.state(&host).0, ConnState::Connected);
        assert_eq!(
            g.tools().iter().filter(|t| t.write).map(|t| t.name).collect::<Vec<_>>(),
            vec!["gmail_draft", "gmail_send", "calendar_create_event"]
        );
    }
}
