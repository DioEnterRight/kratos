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
/// A whole spoken exchange.
const CONVERSE: Duration = Duration::from_secs(45);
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

/// What a spoken check says and shows.
pub struct Spoken {
    /// The sentence, 16 kHz mono.
    pub pcm: Vec<u8>,
    /// A JPEG that goes out with the result of each tool call.
    pub picture: Option<Vec<u8>>,
    /// A turn of KRATOS's own, sent once the first answer is over: what it
    /// says and the JPEG it shows from then on.
    pub then: Option<(String, Vec<u8>)>,
    /// The JPEG it shows once the model has pressed a key in that turn.
    pub after: Option<Vec<u8>>,
    /// The real answer of a tool, where the made-up one would mislead.
    pub answer: fn(&str, &Value) -> Option<Value>,
}

/// Peak of a chunk, to tell speech from the silence some models stream all the time.
fn peak(pcm16le: &[u8]) -> u16 {
    pcm16le.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0)
}

/// Speak one sentence (16 kHz mono), answer every tool call with a made-up
/// result and write down what comes back until the model has finished.
async fn converse(
    cfg: &LiveConfig,
    sink: &mut LiveSink,
    stream: &mut LiveStream,
    spoken: &Spoken,
    say: &mut impl FnMut(String),
) -> Result<(), String> {
    let started = tokio::time::Instant::now();
    let mut chunks = spoken.pcm.chunks(3_200);
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut loud = false;
    let (mut turns, mut calls) = (0, 0);
    let mut picture = spoken.picture.as_deref();
    let mut then = spoken.then.as_ref();
    while started.elapsed() < CONVERSE {
        let at = format!("{:5.1} s", started.elapsed().as_secs_f32());
        tokio::select! {
            _ = tick.tick() => {
                let more = chunks.len() > 0;
                // as push-to-talk does: the key is let go, then nothing more comes
                if let Some(chunk) = chunks.next() {
                    sink.send_audio(chunk, cfg.input_rate).await?;
                }
                if more && chunks.len() == 0 {
                    sink.end_audio_stream().await?;
                    say(format!("{at} the sentence was sent"));
                }
            }
            events = stream.next_events() => for event in events? {
                match event {
                    LiveEvent::Audio { pcm16le, .. } => {
                        let now = peak(&pcm16le) > 64;
                        if now != loud {
                            loud = now;
                            say(format!("{at} got: {}", if loud { "speech" } else { "silence" }));
                        }
                    }
                    LiveEvent::ToolCall { id, name, args } => {
                        say(format!("{at} got: call {name} {args}"));
                        calls += 1;
                        let summary = if picture.is_some() {
                            "Done. The picture that came with this result shows the screen."
                        } else {
                            "CPU 12 percent, memory 41 percent."
                        };
                        if then.is_none() && spoken.after.is_some() && args.to_string().to_lowercase().contains("enter") {
                            picture = spoken.after.as_deref();
                        }
                        let result = (spoken.answer)(&name, &args).unwrap_or_else(|| serde_json::json!({ "ok": true, "summary": summary }));
                        sink.send_tool_responses(&[(id, name, result)], picture).await?;
                    }
                    LiveEvent::Closed => return Err("closed by the service".into()),
                    LiveEvent::TurnComplete => {
                        say(format!("{at} got: the turn is over"));
                        turns += 1;
                        if let Some((text, jpeg)) = then.take() {
                            sink.send_shown(text, jpeg).await?;
                            picture = Some(jpeg);
                            turns = 0;
                            say(format!("{at} sent: \"{text}\" with a picture"));
                        }
                    }
                    other => say(format!("{at} got: {}", event_line(&other))),
                }
            },
        }
        if turns > 0 && chunks.len() == 0 && started.elapsed() > Duration::from_secs(12) {
            break;
        }
    }
    say(format!("turns finished: {turns}, tools called: {calls}"));
    Ok(())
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
/// the key. With `spoken` the model hears that sentence.
pub async fn run(
    settings: &VoiceSettings,
    model: Option<&str>,
    tools: Vec<Value>,
    spoken: Option<&Spoken>,
    mut say: impl FnMut(String),
) -> bool {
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
        cfg.system_prompt = match spoken {
            Some(_) => {
                "You are KRATOS, a PC assistant. Use the tools for anything about this PC, then answer in one short sentence.".into()
            }
            None => "You are KRATOS, a PC assistant. Answer in one word.".into(),
        };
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
        let end = match spoken {
            Some(spoken) => converse(&cfg, &mut sink, &mut stream, spoken, &mut say).await,
            None => talk(&cfg, &mut sink, &mut stream, &mut say).await,
        };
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
        let live_model = "models/gemini-live-duplex-1".to_string();
        let settings =
            VoiceSettings { gemini_key: Some("test-key".into()), live_model, live_endpoint: endpoint, ..VoiceSettings::default() };
        let mut lines = Vec::new();
        assert!(run(&settings, None, Vec::new(), None, |l| lines.push(l)).await, "{lines:#?}");
        let text = lines.join("\n");
        assert!(text.contains("--- models/gemini-live-duplex-1 (Duplex)") && text.contains("HTTP 429"), "{text}");
        assert!(text.contains("ready: models/gemini-4-live answered") && text.contains("Ready."), "{text}");
        assert!(text.contains("closed: by us"), "{text}");
        assert!(!text.contains("test-key"), "{text}");
        lines.clear();
        assert!(!run(&settings, Some("gemini-live-duplex-1"), Vec::new(), None, |l| lines.push(l)).await);
        assert!(lines.last().is_some_and(|l| l.contains("no live model answered")), "{lines:#?}");
    }
}
