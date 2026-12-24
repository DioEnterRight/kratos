//! "What's playing" through the Global System Media Transport Controls
//! (GSMTC), the same sessions Windows shows in its media flyout.
//!
//! [`now_playing`] returns
//! `{"title", "artist", "album", "app", "app_id", "status", "playing", "position_secs", "duration_secs"}`.
//! With no media session at all, every string is empty and `status` is
//! `"idle"`. `status` is one of `closed | opened | changing | stopped |
//! playing | paused | unknown | idle`; `app` is a friendly name derived from
//! the session's AppUserModelID (kept verbatim in `app_id`).
//!
//! WinRT work runs on the shared winmedia COM worker (`ocr::ComWorker`) with
//! bounded waits. Windows-only code is behind `#[cfg(windows)]`; the pure
//! helpers compile everywhere so their tests also run on Linux CI.

use serde_json::{json, Value};

/// GSMTC playback status codes.
const STATUS_PLAYING: i32 = 4;
const STATUS_PAUSED: i32 = 5;

/// Label for a `GlobalSystemMediaTransportControlsSessionPlaybackStatus`.
pub(super) fn playback_status(code: i32) -> &'static str {
    match code {
        0 => "closed",
        1 => "opened",
        2 => "changing",
        3 => "stopped",
        STATUS_PLAYING => "playing",
        STATUS_PAUSED => "paused",
        _ => "unknown",
    }
}

/// Which session to report: the current one when it is playing, else any
/// playing session, else the current one, else the first paused session.
pub(super) fn pick_session(current: Option<usize>, statuses: &[i32]) -> Option<usize> {
    let current = current.filter(|&i| i < statuses.len());
    if let Some(i) = current.filter(|&i| statuses[i] == STATUS_PLAYING) {
        return Some(i);
    }
    statuses.iter().position(|&s| s == STATUS_PLAYING).or(current).or_else(|| statuses.iter().position(|&s| s == STATUS_PAUSED))
}

/// Well-known players by (lowercase) executable stem, AUMID or package name.
const KNOWN_APPS: &[(&str, &str)] = &[
    ("spotify", "Spotify"),
    ("spotifyab.spotifymusic", "Spotify"),
    ("chrome", "Google Chrome"),
    ("msedge", "Microsoft Edge"),
    ("microsoftedge", "Microsoft Edge"),
    ("microsoft.microsoftedge", "Microsoft Edge"),
    ("firefox", "Firefox"),
    ("308046b0af4a39cb", "Firefox"),
    ("brave", "Brave"),
    ("opera", "Opera"),
    ("vivaldi", "Vivaldi"),
    ("vlc", "VLC"),
    ("microsoft.zunemusic", "Media Player"),
    ("microsoft.zunevideo", "Movies & TV"),
    ("wmplayer", "Windows Media Player"),
    ("itunes", "iTunes"),
    ("appleinc.applemusicwin", "Apple Music"),
    ("appleinc.itunes", "iTunes"),
    ("foobar2000", "foobar2000"),
    ("musicbee", "MusicBee"),
    ("aimp", "AIMP"),
    ("discord", "Discord"),
    ("tidal", "TIDAL"),
    ("deezer", "Deezer"),
    ("5319275a.whatsappdesktop", "WhatsApp"),
    ("plex", "Plex"),
    ("potplayermini64", "PotPlayer"),
    ("mpc-hc64", "MPC-HC"),
];

/// A readable app name from a GSMTC AppUserModelID such as
/// `Spotify.exe`, `308046B0AF4A39CB` (Firefox) or
/// `Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic`.
pub(super) fn friendly_app_name(app_id: &str) -> String {
    let id = app_id.trim();
    if id.is_empty() {
        return String::new();
    }
    // Packaged apps: "<Name>_<PublisherId>!<AppId>".
    let packaged = id.contains('!');
    let mut core = id.split('!').next().unwrap_or(id);
    if packaged {
        core = core.split_once('_').map_or(core, |(name, _publisher)| name);
    }
    // Desktop apps may report a path or an executable name.
    let file = core.rsplit(['\\', '/']).next().unwrap_or(core);
    let stem = match file.len().checked_sub(4).and_then(|cut| Some((cut, file.get(cut..)?))) {
        // `get` keeps this safe for names that end in multi-byte characters.
        Some((cut, ext)) if cut > 0 && ext.eq_ignore_ascii_case(".exe") => &file[..cut],
        _ => file,
    };
    let key = stem.to_ascii_lowercase();
    let lookup = |k: &str| KNOWN_APPS.iter().find(|(known, _)| *known == k).map(|(_, name)| (*name).to_string());
    if let Some(name) = lookup(&key) {
        return name;
    }
    // Versioned ids such as "Chrome.ABCDEF" fall back to their first segment.
    if let Some(name) = key.split('.').next().filter(|first| *first != key).and_then(lookup) {
        return name;
    }
    if packaged {
        // "Publisher.AppName" → "AppName".
        return stem.rsplit('.').next().unwrap_or(stem).to_string();
    }
    stem.to_string()
}

/// 100-ns WinRT ticks to seconds, rounded to 0.1 s and never negative.
pub(super) fn ticks_to_secs(ticks: i64) -> f64 {
    ((ticks.max(0) as f64 / 1_000_000.0).round()) / 10.0
}

/// What one media session reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Playback {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app_id: String,
    pub status: Option<i32>,
    pub position: Option<i64>,
    pub start: Option<i64>,
    pub end: Option<i64>,
}

/// Seconds between 1601 (Windows' own clock) and 1970.
const WINDOWS_EPOCH_SECS: u64 = 11_644_473_600;

/// Now in Windows ticks (100 ns since 1601).
#[cfg_attr(not(windows), allow(dead_code))]
fn now_ticks() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    i64::try_from((since.as_nanos() + u128::from(WINDOWS_EPOCH_SECS) * 1_000_000_000) / 100).unwrap_or(i64::MAX)
}

/// Where a playing track is now. Players report the position only now and then:
/// `position` was true at `updated`. A time that is missing or ahead of `now` is ignored.
pub(super) fn running_position(position: i64, updated: Option<i64>, now: i64, rate: f64) -> i64 {
    let since = updated.filter(|t| *t > 0 && *t <= now).map_or(0, |t| now - t);
    let rate = if rate.is_finite() && rate > 0.0 { rate } else { 1.0 };
    position.saturating_add((since as f64 * rate) as i64)
}

/// Build the Contract G JSON (`None` = no media session at all).
pub(super) fn shape_now_playing(playback: Option<&Playback>) -> Value {
    let Some(p) = playback else {
        return json!({
            "title": "", "artist": "", "album": "", "app": "", "app_id": "",
            "status": "idle", "playing": false, "position_secs": null, "duration_secs": null,
        });
    };
    let status = p.status.map_or("unknown", playback_status);
    let start = p.start.unwrap_or(0);
    let duration = p.end.filter(|&end| end > start).map(|end| ticks_to_secs(end - start));
    let position = p.position.map(|pos| ticks_to_secs(pos - start)).map(|pos| duration.map_or(pos, |d| pos.min(d)));
    json!({
        "title": p.title.trim(),
        "artist": p.artist.trim(),
        "album": p.album.trim(),
        "app": friendly_app_name(&p.app_id),
        "app_id": p.app_id,
        "status": status,
        "playing": status == "playing",
        "position_secs": position,
        "duration_secs": duration,
    })
}

#[cfg(windows)]
mod imp {
    use super::super::ocr::{await_winrt, enter_mta, ComWorker};
    use super::*;
    use kratos_core::{KratosError, Result};
    use std::time::{Duration, Instant};
    use windows::core::{IUnknown, Interface};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    };

    /// Upper bound for one request, WinRT activation included.
    pub(super) const MEDIA_TIMEOUT: Duration = Duration::from_secs(8);

    pub(super) static WORKER: ComWorker = ComWorker::new("media", enter_mta);

    fn status_of(session: &Session) -> i32 {
        session.GetPlaybackInfo().and_then(|info| info.PlaybackStatus()).map(|s| s.0).unwrap_or(-1)
    }

    fn app_id_of(session: &Session) -> String {
        session.SourceAppUserModelId().map(|id| id.to_string_lossy()).unwrap_or_default()
    }

    /// COM identity of a session (the same object answers both lists).
    fn identity(session: &Session) -> Option<*mut core::ffi::c_void> {
        session.cast::<IUnknown>().ok().map(|unknown| unknown.as_raw())
    }

    pub(super) fn now_playing() -> Result<Value> {
        let deadline = Instant::now() + MEDIA_TIMEOUT.saturating_sub(Duration::from_millis(600));
        let request = Manager::RequestAsync().map_err(|e| KratosError::Backend(format!("opening the media session manager: {e}")))?;
        let manager = await_winrt!(request, deadline, "the media session manager")?;

        let mut sessions: Vec<Session> = manager.GetSessions().map(|list| list.into_iter().collect()).unwrap_or_default();
        // A null current session arrives as an error: nothing is focused.
        let current = manager.GetCurrentSession().ok().map(|session| {
            let id = identity(&session);
            let aumid = app_id_of(&session);
            let found = sessions
                .iter()
                .position(|s| id.is_some() && identity(s) == id)
                .or_else(|| sessions.iter().position(|s| app_id_of(s) == aumid));
            found.unwrap_or_else(|| {
                sessions.push(session);
                sessions.len() - 1
            })
        });
        let statuses: Vec<i32> = sessions.iter().map(status_of).collect();
        let Some(index) = pick_session(current, &statuses) else {
            return Ok(shape_now_playing(None));
        };
        let session = &sessions[index];
        let mut playback =
            Playback { app_id: app_id_of(session), status: Some(statuses[index]).filter(|s| *s >= 0), ..Playback::default() };
        let properties = session
            .TryGetMediaPropertiesAsync()
            .map_err(|e| KratosError::Backend(format!("asking for the media properties: {e}")))
            .and_then(|request| await_winrt!(request, deadline, "the media properties"));
        match properties {
            Ok(properties) => {
                playback.title = properties.Title().map(|t| t.to_string_lossy()).unwrap_or_default();
                playback.artist = properties.Artist().map(|t| t.to_string_lossy()).unwrap_or_default();
                if playback.artist.trim().is_empty() {
                    playback.artist = properties.AlbumArtist().map(|t| t.to_string_lossy()).unwrap_or_default();
                }
                playback.album = properties.AlbumTitle().map(|t| t.to_string_lossy()).unwrap_or_default();
            }
            Err(e) => tracing::warn!("{} plays without a readable title: {e}", playback.app_id),
        }
        if let Ok(timeline) = session.GetTimelineProperties() {
            playback.position = timeline.Position().ok().map(|t| t.Duration);
            if playback.status == Some(STATUS_PLAYING) {
                let updated = timeline.LastUpdatedTime().ok().map(|t| t.UniversalTime);
                let rate = session.GetPlaybackInfo().and_then(|i| i.PlaybackRate()).and_then(|r| r.Value()).unwrap_or(1.0);
                playback.position = playback.position.map(|p| running_position(p, updated, now_ticks(), rate));
            }
            playback.start = timeline.StartTime().ok().map(|t| t.Duration);
            playback.end = timeline.EndTime().ok().map(|t| t.Duration);
        }
        Ok(shape_now_playing(Some(&playback)))
    }
}

/// The media session Windows would show in its flyout, with title, artist,
/// album, app and playback status (empty strings and `"idle"` without one).
#[cfg(windows)]
pub fn now_playing() -> kratos_core::Result<Value> {
    imp::WORKER.run(imp::MEDIA_TIMEOUT, imp::now_playing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_every_status() {
        let labels: Vec<_> = (0..=6).map(playback_status).collect();
        assert_eq!(labels, ["closed", "opened", "changing", "stopped", "playing", "paused", "unknown"]);
        assert_eq!(playback_status(-1), "unknown");
    }

    #[test]
    fn prefers_what_is_actually_playing() {
        // Current session is playing.
        assert_eq!(pick_session(Some(1), &[STATUS_PLAYING, STATUS_PLAYING]), Some(1));
        // Current is paused but another app plays.
        assert_eq!(pick_session(Some(0), &[STATUS_PAUSED, STATUS_PLAYING]), Some(1));
        // Nothing plays: keep the current session.
        assert_eq!(pick_session(Some(1), &[STATUS_PAUSED, 3]), Some(1));
        // No current session: first paused one.
        assert_eq!(pick_session(None, &[3, STATUS_PAUSED]), Some(1));
        assert_eq!(pick_session(None, &[0, 3]), None);
        assert_eq!(pick_session(None, &[]), None);
        // A stale index is ignored.
        assert_eq!(pick_session(Some(9), &[STATUS_PAUSED]), Some(0));
    }

    #[test]
    fn friendly_names_for_common_players() {
        assert_eq!(friendly_app_name("Spotify.exe"), "Spotify");
        assert_eq!(friendly_app_name("C:\\Program Files\\VideoLAN\\VLC\\vlc.exe"), "VLC");
        assert_eq!(friendly_app_name("308046B0AF4A39CB"), "Firefox");
        assert_eq!(friendly_app_name("MSEdge"), "Microsoft Edge");
        assert_eq!(friendly_app_name("Chrome"), "Google Chrome");
        assert_eq!(friendly_app_name("Chrome.HLJ4QSVBKZ7OB3KJ"), "Google Chrome");
        assert_eq!(friendly_app_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "Media Player");
        assert_eq!(friendly_app_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), "Spotify");
        assert_eq!(friendly_app_name("Contoso.SuperPlayer_abc123!App"), "SuperPlayer");
        assert_eq!(friendly_app_name("my_player.exe"), "my_player");
        assert_eq!(friendly_app_name("  "), "");
        assert_eq!(friendly_app_name("播放器.EXE"), "播放器");
        assert_eq!(friendly_app_name("x中国"), "x中国");
        assert_eq!(friendly_app_name(".exe"), ".exe");
    }

    #[test]
    fn converts_ticks() {
        assert_eq!(ticks_to_secs(0), 0.0);
        assert_eq!(ticks_to_secs(-5), 0.0);
        assert_eq!(ticks_to_secs(1_234_567_890), 123.5);
        assert_eq!(ticks_to_secs(2_100_000_000), 210.0);
    }

    #[test]
    fn idle_json_has_empty_strings() {
        let v = shape_now_playing(None);
        for key in ["title", "artist", "album", "app", "app_id"] {
            assert_eq!(v[key], "", "{key}");
        }
        assert_eq!(v["status"], "idle");
        assert_eq!(v["playing"], false);
        assert!(v["duration_secs"].is_null());
    }

    #[test]
    fn shapes_a_playing_track() {
        let playback = Playback {
            title: " Blinding Lights ".into(),
            artist: "The Weeknd".into(),
            album: "After Hours".into(),
            app_id: "Spotify.exe".into(),
            status: Some(STATUS_PLAYING),
            position: Some(650_000_000),
            start: Some(0),
            end: Some(2_000_000_000),
        };
        let v = shape_now_playing(Some(&playback));
        assert_eq!(v["title"], "Blinding Lights");
        assert_eq!(v["artist"], "The Weeknd");
        assert_eq!(v["album"], "After Hours");
        assert_eq!(v["app"], "Spotify");
        assert_eq!(v["app_id"], "Spotify.exe");
        assert_eq!(v["status"], "playing");
        assert_eq!(v["playing"], true);
        assert_eq!(v["position_secs"], 65.0);
        assert_eq!(v["duration_secs"], 200.0);
    }

    #[test]
    fn a_playing_track_moves_on_from_its_last_report() {
        let (minute, now) = (600_000_000, now_ticks());
        assert_eq!(running_position(minute, Some(now - 10 * minute), now, 1.0), 11 * minute);
        assert_eq!(running_position(minute, Some(now - 10 * minute), now, 2.0), 21 * minute);
        assert_eq!(running_position(minute, Some(now - minute), now, f64::NAN), 2 * minute);
        for useless in [None, Some(0), Some(now + minute)] {
            assert_eq!(running_position(minute, useless, now, 1.0), minute);
        }
    }

    #[test]
    fn position_is_clamped_and_missing_timelines_are_null() {
        let past_end =
            Playback { status: Some(STATUS_PAUSED), position: Some(5_000_000_000), end: Some(1_000_000_000), ..Playback::default() };
        let v = shape_now_playing(Some(&past_end));
        assert_eq!(v["status"], "paused");
        assert_eq!(v["playing"], false);
        assert_eq!(v["position_secs"], 100.0);
        let bare = shape_now_playing(Some(&Playback::default()));
        assert_eq!(bare["status"], "unknown");
        assert!(bare["position_secs"].is_null());
        assert!(bare["duration_secs"].is_null());
    }
}
