//! `kratos live-check`: one short session with the stored key, every protocol
//! step written out. No microphone, no speaker, no HUD, and no tool is run.
//! It is how the parts of a protocol that are not documented get proven.

use crate::engine::VoiceSettings;
use crate::link::{self, LiveSink, LiveStream};
use crate::models;
use crate::realtime::{redact_key, LiveConfig, LiveEvent};
use serde_json::Value;
use std::time::Duration;

const CONNECT: Duration = Duration::from_secs(12);
/// How long the answer to "say ready" may take.
const ANSWER: Duration = Duration::from_secs(20);
/// A model that takes no text is only listened to for this long.
const LISTEN: Duration = Duration::from_secs(4);
const SAY: &str = "Say the one word: ready.";

fn event_line(event: &LiveEvent) -> String {
    match event {
        LiveEvent::Audio { pcm16le, .. } => format!("audio, {} bytes", pcm16le.len()),
        LiveEvent::Resumption { .. } => "a handle to carry this session on".into(),
        other => format!("{other:?}"),
    }
}

/// Read until the session is ready.
async fn setup(stream: &mut LiveStream) -> Result<(), String> {
    loop {
        let events = stream.next_events().await?;
        if events.contains(&LiveEvent::SetupComplete) {
            return Ok(());
        }
        if events.contains(&LiveEvent::Closed) {
            return Err("closed before the session was ready".into());
        }
    }
}

async fn open(cfg: &LiveConfig) -> Result<(LiveSink, LiveStream), String> {
    let opened = async {
        let (sink, mut stream) = link::connect_split(cfg).await?;
        setup(&mut stream).await?;
        Ok::<_, String>((sink, stream))
    };
    let opened = tokio::time::timeout(CONNECT, opened).await.unwrap_or_else(|_| Err("no answer in time".to_string()));
    opened.map_err(|e| redact_key(&e, &cfg.api_key))
}

/// Half a second of silence, a word where text is allowed, and what comes back.
async fn talk(cfg: &LiveConfig, sink: &mut LiveSink, stream: &mut LiveStream, say: &mut impl FnMut(String)) -> Result<(), String> {
    for _ in 0..5 {
        sink.send_audio(&[0; 3_200], cfg.input_rate).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    say("sent: half a second of silence".into());
    let reads = models::takes_text(&cfg.model);
    if reads {
        sink.send_text(SAY).await?;
        say(format!("sent: \"{SAY}\""));
    } else {
        say("no text sent: this model only listens".into());
    }
    let until = tokio::time::Instant::now() + if reads { ANSWER } else { LISTEN };
    let mut audio = 0usize;
    while let Ok(events) = tokio::time::timeout_at(until, stream.next_events()).await {
        for event in events? {
            match &event {
                LiveEvent::Audio { pcm16le, .. } if audio > 0 => audio += pcm16le.len(),
                other => {
                    if let LiveEvent::Audio { pcm16le, .. } = other {
                        audio = pcm16le.len();
                    }
                    say(format!("got: {}", event_line(other)));
                }
            }
            if event == LiveEvent::TurnComplete || event == LiveEvent::Closed {
                say(format!("audio in all: {audio} bytes"));
                return Ok(());
            }
        }
    }
    if reads {
        return Err("no finished answer in time".into());
    }
    Ok(())
}

/// Open a session with `model`, or with the first one of the usual order that
/// answers. True when a session was ready. Every line goes to `say`, without
/// the key.
pub async fn run(settings: &VoiceSettings, model: Option<&str>, tools: Vec<Value>, mut say: impl FnMut(String)) -> bool {
    let order = match model {
        Some(name) => vec![models::full_name(name)],
        None => settings.live_order(),
    };
    for model in order {
        let mut cfg = match settings.live_config(&model) {
            Ok(cfg) => cfg,
            Err(why) => {
                say(format!("{model}: {why}"));
                continue;
            }
        };
        cfg.system_prompt = "You are KRATOS, a PC assistant. Answer in one word.".into();
        cfg.tools = tools.clone();
        say(format!("--- {model} ({:?})", models::protocol(&model)));
        let (mut sink, mut stream) = match open(&cfg).await {
            Ok(session) => session,
            Err(e) => {
                say(format!("refused: {e}"));
                continue;
            }
        };
        say(format!("ready: {model} answered"));
        let end = talk(&cfg, &mut sink, &mut stream, &mut say).await;
        let _ = sink.finish().await;
        let closed = match end {
            Err(e) => redact_key(&e, &cfg.api_key),
            Ok(()) => {
                sink.close().await;
                "by us, after the check".to_string()
            }
        };
        say(format!("closed: {closed}"));
        return true;
    }
    say("no live model answered".into());
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplex::tests::{service, At};
    use serde_json::json;

    #[tokio::test]
    async fn the_check_names_each_step_and_never_the_key() {
        let (endpoint, _seen) = service(|at, v| match at {
            At::Create => vec![json!({ "http": 429, "json": { "error": { "code": 429, "message": "used up for test-key" } } })],
            _ if v.get("setup").is_some() => vec![json!({ "setupComplete": {} })],
            _ if v.get("clientContent").is_some() => vec![
                json!({ "serverContent": { "outputTranscription": { "text": "Ready." } } }),
                json!({ "serverContent": { "turnComplete": true } }),
            ],
            _ => Vec::new(),
        });
        let settings = VoiceSettings { gemini_key: Some("test-key".into()), live_endpoint: endpoint, ..VoiceSettings::default() };
        let mut lines = Vec::new();
        assert!(run(&settings, None, Vec::new(), |l| lines.push(l)).await, "{lines:#?}");
        let text = lines.join("\n");
        assert!(text.contains("--- models/gemini-live-duplex-1 (Duplex)") && text.contains("HTTP 429"), "{text}");
        assert!(text.contains("ready: models/gemini-live-1 answered") && text.contains("Ready."), "{text}");
        assert!(text.contains("closed: by us"), "{text}");
        assert!(!text.contains("test-key"), "{text}");
        lines.clear();
        assert!(!run(&settings, Some("gemini-live-duplex-1"), Vec::new(), |l| lines.push(l)).await);
        assert!(lines.last().is_some_and(|l| l.contains("no live model answered")), "{lines:#?}");
    }
}
