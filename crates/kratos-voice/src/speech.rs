//! Cloud speech endpoints: Whisper-compatible transcription, OpenAI-compatible
//! speech synthesis and Gemini speech generation. Every call is blocking and
//! bounded by a timeout; the voice engine runs them on worker threads.

use base64::Engine as _;
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;

/// A network that swallows packets is given up on this fast.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// The one HTTP client (its connections are reused, so a sentence does not pay
/// for a new TLS handshake). Every request sets its own timeout.
fn client() -> Result<reqwest::blocking::Client, String> {
    static HTTP: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(http) = HTTP.get() {
        return Ok(http.clone());
    }
    let http = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!("Kratos/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    Ok(HTTP.get_or_init(|| http).clone())
}

/// How long one chunk of speech may take: the longer the text, the longer the
/// audio takes to make. Past it the next voice in the chain speaks instead.
fn speech_budget(text: &str) -> Duration {
    Duration::from_millis(5_000 + 20 * text.chars().count().min(500) as u64)
}

fn pcm16le_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32_768.0).collect()
}

/// POST a WAV file to a Whisper-compatible `/audio/transcriptions` endpoint.
pub fn whisper_transcribe(wav: Vec<u8>, url: &str, model: &str, api_key: &str) -> Result<String, String> {
    if url.trim().is_empty() {
        return Err("no Whisper endpoint configured ([voice].whisper_url)".into());
    }
    let part =
        reqwest::blocking::multipart::Part::bytes(wav).file_name("utterance.wav").mime_str("audio/wav").map_err(|e| e.to_string())?;
    let form =
        reqwest::blocking::multipart::Form::new().text("model", model.to_string()).text("response_format", "json").part("file", part);
    let mut req = client()?.post(url).timeout(Duration::from_secs(60)).multipart(form);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().map_err(|e| format!("transcription request failed: {e}"))?;
    let status = resp.status();
    let text = resp.text();
    if !status.is_success() {
        let text = text.unwrap_or_default();
        return Err(format!("transcription returned HTTP {}: {}", status.as_u16(), text.chars().take(200).collect::<String>()));
    }
    transcript_of(&text.map_err(|e| format!("the transcription was cut off: {e}"))?)
}

/// The transcript in a Whisper answer (`{"text": "…"}`). Anything else came from
/// a server that did not transcribe, and must not pass for what the user said.
fn transcript_of(body: &str) -> Result<String, String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("text").and_then(Value::as_str).map(|t| t.trim().to_string()))
        .ok_or_else(|| format!("the transcription server sent no transcript: {}", body.chars().take(200).collect::<String>()))
}

/// OpenAI-compatible `/audio/speech` with raw PCM output (24 kHz mono s16le).
pub fn openai_tts(text: &str, url: &str, model: &str, voice: &str, api_key: &str) -> Result<(Vec<f32>, u32), String> {
    if api_key.is_empty() {
        return Err("no API key for the speech endpoint".into());
    }
    let body = json!({ "model": model, "voice": voice, "input": text, "response_format": "pcm", "instructions": "Calm, precise, quietly confident British AI butler." });
    let resp = client()?
        .post(url)
        .timeout(speech_budget(text))
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .map_err(|e| format!("speech request failed: {e}"))?;
    let status = resp.status();
    let bytes = resp.bytes().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "speech endpoint returned HTTP {}: {}",
            status.as_u16(),
            String::from_utf8_lossy(&bytes).chars().take(200).collect::<String>()
        ));
    }
    Ok((pcm16le_to_f32(&bytes), 24_000))
}

/// Gemini speech generation (prebuilt voices such as Charon). Tries the TTS
/// model names in order so a renamed preview model does not break speech.
pub fn gemini_tts(text: &str, api_key: &str, voice: &str) -> Result<(Vec<f32>, u32), String> {
    gemini_tts_at("https://generativelanguage.googleapis.com", text, api_key, voice, speech_budget(text))
}

fn gemini_tts_at(base: &str, text: &str, api_key: &str, voice: &str, budget: Duration) -> Result<(Vec<f32>, u32), String> {
    let models = ["gemini-2.5-flash-preview-tts", "gemini-2.5-flash-tts", "gemini-2.5-pro-preview-tts"];
    let body = json!({
        "contents": [{ "parts": [{ "text": format!("Say in a calm, precise, quietly confident voice: {text}") }] }],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": { "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } } }
        }
    });
    let http = client()?;
    let mut last = String::from("no TTS model answered");
    for model in models {
        let url = format!("{base}/v1beta/models/{model}:generateContent");
        // no answer is the network's fault, not this model's: another name would only wait again
        let resp = http
            .post(&url)
            .timeout(budget)
            .header("x-goog-api-key", api_key)
            .json(&body)
            .send()
            .map_err(|e| format!("Gemini TTS unreachable: {e}"))?;
        let status = resp.status();
        let v: Value = match resp.json() {
            Ok(v) => v,
            Err(e) if e.is_timeout() => return Err("Gemini TTS stopped answering".into()),
            Err(_) => Value::Null,
        };
        if !status.is_success() {
            last = format!("{model}: HTTP {}", status.as_u16());
            if status.as_u16() == 404 || status.as_u16() == 400 {
                continue;
            }
            return Err(last);
        }
        let part = v.pointer("/candidates/0/content/parts/0/inlineData").cloned().unwrap_or(Value::Null);
        let data = part.get("data").and_then(Value::as_str).unwrap_or("");
        let rate = part
            .get("mimeType")
            .and_then(Value::as_str)
            .and_then(|m| m.split("rate=").nth(1))
            .and_then(|r| r.trim().parse().ok())
            .unwrap_or(24_000);
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| format!("bad audio payload: {e}"))?;
        if bytes.is_empty() {
            last = format!("{model}: empty audio");
            continue;
        }
        return Ok((pcm16le_to_f32(&bytes), rate));
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_bytes_decode() {
        let v = pcm16le_to_f32(&[0x00, 0x40, 0x00, 0xC0]);
        assert!((v[0] - 0.5).abs() < 1e-4);
        assert!((v[1] + 0.5).abs() < 1e-4);
    }

    #[test]
    fn endpoints_without_configuration_fail_fast() {
        assert!(whisper_transcribe(vec![], "", "whisper-1", "").is_err());
        assert!(openai_tts("hi", "https://api.openai.com/v1/audio/speech", "gpt-4o-mini-tts", "onyx", "").is_err());
    }

    #[test]
    fn only_a_real_transcript_counts_as_speech() {
        assert_eq!(transcript_of(r#"{"text":" open the door "}"#).as_deref(), Ok("open the door"));
        assert_eq!(transcript_of(r#"{"text":""}"#).as_deref(), Ok(""), "silence is a valid answer");
        for body in ["", r#"{"error":"model not loaded"}"#, r#"{"text":null}"#, "<html><body>Welcome</body></html>", r#""hello""#] {
            assert!(transcript_of(body).is_err(), "{body}");
        }
    }

    #[test]
    fn a_transcription_that_breaks_off_is_a_failure() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/audio/transcriptions", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0u8; 4096]);
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 400\r\n\r\n{\"te");
        });
        assert!(whisper_transcribe(vec![0; 64], &url, "whisper-1", "").is_err());
        server.join().unwrap();
    }

    #[test]
    fn a_stalled_network_is_tried_once_not_once_per_model() {
        // accepts, never answers
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let started = std::time::Instant::now();
        let err = gemini_tts_at(&base, "hello", "k", "Charon", Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("unreachable"), "{err}");
        assert!(started.elapsed() < Duration::from_millis(850), "one budget, not three: {:?}", started.elapsed());
        listener.set_nonblocking(true).unwrap();
        let held: Vec<_> = std::iter::from_fn(|| listener.accept().ok()).collect();
        assert_eq!(held.len(), 1);
        assert!(speech_budget(&"x".repeat(10_000)) <= Duration::from_secs(15));
    }
}
