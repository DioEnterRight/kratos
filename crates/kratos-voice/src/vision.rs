//! Live screen frames on the Gemini Live link.
//!
//! The host captures and encodes; this module only says what goes on the
//! wire and hands the newest frame to the session. Frames travel through a
//! `watch` channel: one slot, newest wins, never a queue.

use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// One encoded screen frame.
pub struct VideoFrame {
    pub id: u64,
    pub jpeg: Vec<u8>,
}

/// The setup fields a session with video asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoSetup {
    /// `low`, `medium`, `high`, or empty for the server's default.
    pub media_resolution: String,
    /// Count frames sent while nobody speaks as part of the turn. Gemini 2.5
    /// native audio leaves them out unless asked; later models include them.
    pub all_video_turns: bool,
}

/// The host's end of one session.
pub trait EyesSession: Send + Sync {
    /// Frame `id` went out; `took` is how long the socket needed.
    fn sent(&self, id: u64, took: Duration);
    /// The session ended with this error (already free of the key).
    fn failed(&self, error: &str);
}

/// What one Live session sees. Dropping it ends the host's capture session.
pub struct LiveEyes {
    pub frames: watch::Receiver<Option<Arc<VideoFrame>>>,
    pub setup: VideoSetup,
    pub session: Arc<dyn EyesSession>,
}

impl LiveEyes {
    /// The next frame not taken yet; `None` once the source is gone.
    /// Cancel-safe, so it can sit in `tokio::select!`.
    pub async fn next(&mut self) -> Option<Arc<VideoFrame>> {
        loop {
            self.frames.changed().await.ok()?;
            if let Some(frame) = self.frames.borrow_and_update().clone() {
                return Some(frame);
            }
        }
    }

    /// A frame that is already waiting, without waiting for one.
    pub fn pending(&mut self) -> Option<Arc<VideoFrame>> {
        if self.frames.has_changed().unwrap_or(false) {
            self.frames.borrow_and_update().clone()
        } else {
            None
        }
    }
}

/// `realtimeInput.video`: one JPEG frame. The API takes at most one a second.
pub fn video_frame_message(jpeg: &[u8]) -> Value {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
    json!({ "realtimeInput": { "video": { "data": data, "mimeType": "image/jpeg" } } })
}

/// Add the video fields to a `setup` message.
pub fn apply_video_setup(message: &mut Value, video: &VideoSetup) {
    let setup = &mut message["setup"];
    let resolution = match video.media_resolution.trim().to_ascii_lowercase().as_str() {
        "low" => Some("MEDIA_RESOLUTION_LOW"),
        "medium" => Some("MEDIA_RESOLUTION_MEDIUM"),
        "high" => Some("MEDIA_RESOLUTION_HIGH"),
        _ => None,
    };
    if let Some(resolution) = resolution {
        setup["generationConfig"]["mediaResolution"] = json!(resolution);
    }
    if video.all_video_turns {
        setup["realtimeInputConfig"]["turnCoverage"] = json!("TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO");
    }
}

/// The video setups to try, richest first: a model that refuses a video
/// field must never cost the voice session.
pub fn video_attempts(video: Option<&VideoSetup>) -> Vec<Option<VideoSetup>> {
    let Some(full) = video else { return vec![None] };
    let plain = VideoSetup::default();
    let mut out = vec![Some(full.clone())];
    if *full != plain {
        out.push(Some(plain));
    }
    out
}

/// Whether a refused setup looks like a refused field (worth retrying the
/// same model with fewer) and not a missing model.
pub fn rejects_video_setup(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    if e.contains("not found") || e.contains("is not supported for bidigeneratecontent") {
        return false;
    }
    ["turn_coverage", "turncoverage", "turn coverage", "media_resolution", "mediaresolution", "media resolution", "invalid", "unknown name"]
        .iter()
        .any(|needle| e.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::realtime::{setup_message, LiveConfig};

    fn video() -> VideoSetup {
        VideoSetup { media_resolution: "high".into(), all_video_turns: true }
    }

    #[test]
    fn a_frame_is_one_jpeg_blob_under_video() {
        let msg = video_frame_message(&[0xff, 0xd8, 0xff]);
        assert_eq!(msg["realtimeInput"]["video"]["mimeType"], "image/jpeg");
        assert_eq!(msg["realtimeInput"]["video"]["data"], "/9j/");
        assert!(msg["realtimeInput"].get("mediaChunks").is_none(), "mediaChunks is deprecated");
        assert!(msg["realtimeInput"].get("audio").is_none());
    }

    #[test]
    fn setup_gets_the_video_fields_only_when_there_is_video() {
        let mut cfg = LiveConfig::new("k", "gemini-2.5-flash-native-audio-preview", "Charon");
        let silent = setup_message(&cfg);
        assert!(silent["setup"]["generationConfig"].get("mediaResolution").is_none());
        assert!(silent["setup"]["realtimeInputConfig"].get("turnCoverage").is_none());
        cfg.video = Some(video());
        let seeing = setup_message(&cfg);
        assert_eq!(seeing["setup"]["generationConfig"]["mediaResolution"], "MEDIA_RESOLUTION_HIGH");
        assert_eq!(seeing["setup"]["realtimeInputConfig"]["turnCoverage"], "TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO");
        assert!(seeing["setup"]["contextWindowCompression"]["slidingWindow"].is_object(), "video needs it to pass 2 minutes");
        assert_eq!(seeing["setup"]["generationConfig"]["responseModalities"][0], "AUDIO");
        cfg.video = Some(VideoSetup::default());
        let plain = setup_message(&cfg);
        assert_eq!(plain, silent, "the fallback setup is the audio-only one");
    }

    #[test]
    fn a_refused_field_is_retried_without_it() {
        assert_eq!(video_attempts(None), vec![None]);
        assert_eq!(video_attempts(Some(&video())), vec![Some(video()), Some(VideoSetup::default())]);
        assert_eq!(video_attempts(Some(&VideoSetup::default())), vec![Some(VideoSetup::default())]);
        assert!(rejects_video_setup("Invalid JSON payload received. Unknown name \"turnCoverage\""));
        assert!(rejects_video_setup("Request contains an invalid argument."));
        assert!(!rejects_video_setup("models/x is not found for API version v1beta"));
        assert!(!rejects_video_setup("quota exceeded"));
    }

    #[tokio::test]
    async fn only_the_newest_frame_is_taken() {
        struct Nothing;
        impl EyesSession for Nothing {
            fn sent(&self, _: u64, _: Duration) {}
            fn failed(&self, _: &str) {}
        }
        let (tx, rx) = watch::channel(None);
        let mut eyes = LiveEyes { frames: rx, setup: video(), session: Arc::new(Nothing) };
        assert!(eyes.pending().is_none());
        for id in 1..=3 {
            tx.send_replace(Some(Arc::new(VideoFrame { id, jpeg: Vec::new() })));
        }
        assert_eq!(eyes.next().await.map(|f| f.id), Some(3));
        assert!(eyes.pending().is_none(), "older frames are gone");
        tx.send_replace(Some(Arc::new(VideoFrame { id: 4, jpeg: Vec::new() })));
        assert_eq!(eyes.pending().map(|f| f.id), Some(4));
        drop(tx);
        assert!(eyes.next().await.is_none());
    }
}
