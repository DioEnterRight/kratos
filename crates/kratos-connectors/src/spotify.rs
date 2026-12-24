//! Native Spotify connector (Web API, authorization code + PKCE as a public
//! client). Needs a free Spotify developer app: its client ID goes in the
//! vault as `SPOTIFY_CLIENT_ID` and its redirect URI must be
//! `http://127.0.0.1:43821/callback`.

use crate::host::ConnectorHost;
use crate::hub::{Builtin, BuiltinTool, CallOutput};
use crate::oauth::{self, ClientReg, TokenSet, VaultBearer};
use crate::safety::{clip, wrap_untrusted};
use crate::summary::count;
use crate::{CResult, ConnError};
use kratos_core::connectors::{token_secret_name, ConnState, SPOTIFY_CLIENT_ID};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// The fixed loopback port registered in the Spotify app.
pub const REDIRECT_PORT: u16 = 43821;
pub const SCOPES: [&str; 4] =
    ["user-read-playback-state", "user-modify-playback-state", "user-read-currently-playing", "playlist-read-private"];

#[derive(Debug, Clone)]
pub struct Spotify {
    pub api: String,
    pub auth: String,
    pub token: String,
}

impl Default for Spotify {
    fn default() -> Self {
        Self {
            api: "https://api.spotify.com/v1".into(),
            auth: "https://accounts.spotify.com/authorize".into(),
            token: "https://accounts.spotify.com/api/token".into(),
        }
    }
}

/// `currently-playing` → "Song by Artist", or `None` when nothing plays.
pub fn now_playing(v: &Value) -> Option<(String, bool)> {
    let item = v.get("item").filter(|i| !i.is_null())?;
    let name = item.get("name").and_then(Value::as_str).unwrap_or("something");
    let artists: Vec<&str> = item
        .get("artists")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.get("name").and_then(Value::as_str)).collect())
        .or_else(|| item.pointer("/show/name").and_then(Value::as_str).map(|s| vec![s]))
        .unwrap_or_default();
    let playing = v.get("is_playing").and_then(Value::as_bool).unwrap_or(false);
    let by = if artists.is_empty() { String::new() } else { format!(" by {}", artists.join(", ")) };
    Some((format!("{name}{by}"), playing))
}

/// First track `(uri, "Song by Artist")` of a search response.
pub fn first_track(v: &Value) -> Option<(String, String)> {
    let t = v.pointer("/tracks/items")?.as_array()?.first()?;
    let uri = t.get("uri").and_then(Value::as_str)?.to_string();
    let label = now_playing(&json!({ "item": t })).map(|(l, _)| l).unwrap_or_default();
    Some((uri, label))
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

impl Spotify {
    fn client(&self, host: &dyn ConnectorHost) -> CResult<ClientReg> {
        host.secret(SPOTIFY_CLIENT_ID)
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .map(|client_id| ClientReg { client_id, client_secret: None })
            .ok_or_else(|| ConnError::NotConfigured("store your Spotify app's client ID as SPOTIFY_CLIENT_ID".into()))
    }

    fn req(
        &self,
        host: &Arc<dyn ConnectorHost>,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> CResult<Value> {
        let token = VaultBearer::new(host.clone(), token_secret_name("spotify"))?.token_for("Spotify")?;
        let http = crate::http_client(Duration::from_secs(15))?;
        let write = method != reqwest::Method::GET;
        let mut req = http.request(method, format!("{}{path}", self.api)).bearer_auth(token).query(query);
        req = match body {
            Some(b) => req.json(&b),
            None => req.header("Content-Length", "0"),
        };
        if write {
            crate::cancel::begin_write()?;
        } else {
            crate::cancel::check()?;
        }
        let resp = req.send().map_err(|e| ConnError::Transport(format!("Spotify unreachable: {e}")))?;
        let status = resp.status().as_u16();
        let text = resp.text().unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed").to_string();
        match status {
            200..=299 => Ok(v),
            401 => Err(ConnError::Unauthorized { www_authenticate: Some(msg) }),
            403 => Err(ConnError::Denied(format!("Spotify refused: {msg} (playback control needs Premium)"))),
            404 => Err(ConnError::Denied("no active Spotify device; start Spotify on a device first".into())),
            _ => Err(ConnError::Transport(format!("Spotify HTTP {status}: {}", clip(&msg, 120)))),
        }
    }
}

impl Builtin for Spotify {
    fn id(&self) -> &'static str {
        "spotify"
    }

    fn tools(&self) -> Vec<BuiltinTool> {
        vec![
            BuiltinTool {
                name: "now_playing",
                description: "What is playing on Spotify right now.",
                schema: obj(json!({}), &[]),
                write: false,
            },
            BuiltinTool { name: "play", description: "Resume Spotify playback.", schema: obj(json!({}), &[]), write: false },
            BuiltinTool { name: "pause", description: "Pause Spotify playback.", schema: obj(json!({}), &[]), write: false },
            BuiltinTool { name: "next", description: "Skip to the next track.", schema: obj(json!({}), &[]), write: false },
            BuiltinTool {
                name: "search_play",
                description: "Search a track and play the best match.",
                schema: obj(json!({ "query": {"type": "string"} }), &["query"]),
                write: false,
            },
            BuiltinTool { name: "playlists", description: "The user's Spotify playlists.", schema: obj(json!({}), &[]), write: false },
        ]
    }

    fn state(&self, host: &dyn ConnectorHost) -> (ConnState, String) {
        if self.client(host).is_err() {
            return (ConnState::NeedsSetup, "add SPOTIFY_CLIENT_ID".into());
        }
        match TokenSet::load(host, &token_secret_name("spotify")) {
            Some(t) if t.refresh_token.is_some() || !t.expired(crate::oauth::now_secs()) => {
                (ConnState::Connected, "playback control".into())
            }
            _ => (ConnState::NeedsSignIn, "sign in with Spotify".into()),
        }
    }

    fn sign_in(&self, host: &Arc<dyn ConnectorHost>) -> CResult<String> {
        let client = self.client(host.as_ref())?;
        let http = crate::http_client_direct(Duration::from_secs(20))?;
        let tokens = oauth::run_flow(
            host.as_ref(),
            &http,
            oauth::Flow {
                authorization_endpoint: &self.auth,
                token_endpoint: &self.token,
                client: Some(client),
                registration_endpoint: None,
                scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
                resource: None,
                extra: Vec::new(),
                port: REDIRECT_PORT,
                path: "/callback",
                timeout: Duration::from_secs(300),
            },
        )?;
        tokens.save(host.as_ref(), &token_secret_name("spotify"))?;
        Ok("Spotify connected.".into())
    }

    fn sign_out(&self, host: &dyn ConnectorHost) -> CResult<()> {
        host.remove_secret(&token_secret_name("spotify"))
    }

    fn call(&self, host: &Arc<dyn ConnectorHost>, tool: &str, args: &Value) -> CResult<CallOutput> {
        use reqwest::Method;
        match tool {
            "now_playing" => {
                let v = self.req(host, Method::GET, "/me/player/currently-playing", &[], None)?;
                let summary = match now_playing(&v) {
                    Some((label, true)) => format!("Playing {label}."),
                    Some((label, false)) => format!("Paused: {label}."),
                    None => "Nothing playing.".into(),
                };
                Ok(CallOutput { summary: summary.clone(), data: wrap_untrusted("spotify", &summary, None) })
            }
            "play" | "pause" | "next" => {
                let (method, path, line) = match tool {
                    "play" => (Method::PUT, "/me/player/play", "Playing."),
                    "pause" => (Method::PUT, "/me/player/pause", "Paused."),
                    _ => (Method::POST, "/me/player/next", "Next track."),
                };
                self.req(host, method, path, &[], None)?;
                Ok(CallOutput { summary: line.into(), data: json!({ "ok": true }) })
            }
            "search_play" => {
                let q = args
                    .get("query")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .ok_or_else(|| ConnError::Denied("`query` is required".into()))?;
                let v =
                    self.req(host, Method::GET, "/search", &[("q", q.to_string()), ("type", "track".into()), ("limit", "1".into())], None)?;
                let (uri, label) = first_track(&v).ok_or_else(|| ConnError::Denied(format!("no track found for “{}”", clip(q, 60))))?;
                self.req(host, Method::PUT, "/me/player/play", &[], Some(json!({ "uris": [uri] })))?;
                Ok(CallOutput { summary: format!("Playing {label}."), data: json!({ "uri": uri }) })
            }
            "playlists" => {
                let v = self.req(host, Method::GET, "/me/playlists", &[("limit", "20".into())], None)?;
                let names: Vec<String> = v
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.get("name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect();
                let summary = if names.is_empty() {
                    "No playlists.".into()
                } else {
                    format!(
                        "{}. {}.",
                        count(names.len(), "playlist", "playlists"),
                        names.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
                    )
                };
                Ok(CallOutput { summary, data: wrap_untrusted("spotify", &names.join("\n"), None) })
            }
            other => Err(ConnError::Denied(format!("spotify has no tool `{other}`"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_responses_parse() {
        let v = json!({ "is_playing": true, "item": { "name": "Kesariya", "uri": "spotify:track:1", "artists": [{"name": "Arijit Singh"}, {"name": "Pritam"}] } });
        assert_eq!(now_playing(&v), Some(("Kesariya by Arijit Singh, Pritam".into(), true)));
        assert_eq!(now_playing(&json!({ "item": null })), None);
        let ep = json!({ "is_playing": false, "item": { "name": "Ep 4", "show": {"name": "Some Podcast"} } });
        assert_eq!(now_playing(&ep), Some(("Ep 4 by Some Podcast".into(), false)));
        let s = json!({ "tracks": { "items": [ { "name": "Song", "uri": "spotify:track:9", "artists": [{"name": "A"}] } ] } });
        assert_eq!(first_track(&s), Some(("spotify:track:9".into(), "Song by A".into())));
        assert_eq!(first_track(&json!({ "tracks": { "items": [] } })), None);
        assert!(Spotify::default().tools().iter().all(|t| !t.write));
    }
}
