//! Cloud speech endpoints: Whisper-compatible transcription, OpenAI-compatible
//! speech synthesis and Gemini speech generation. Every call is blocking and
//! bounded by a timeout; the voice engine runs them on worker threads.

use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;

fn client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(6))
        .user_agent(concat!("Kratos/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("http client: {e}"))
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
    let mut req = client(Duration::from_secs(60))?.post(url).multipart(form);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().map_err(|e| format!("transcription request failed: {e}"))?;
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!("transcription returned HTTP {}: {}", status.as_u16(), text.chars().take(200).collect::<String>()));
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    Ok(v.get("text").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| v.as_str().unwrap_or("").to_string()).trim().to_string())
}

/// OpenAI-compatible `/audio/speech` with raw PCM output (24 kHz mono s16le).
pub fn openai_tts(text: &str, url: &str, model: &str, voice: &str, api_key: &str) -> Result<(Vec<f32>, u32), String> {
    if api_key.is_empty() {
        return Err("no API key for the speech endpoint".into());
    }
    let body = json!({ "model": model, "voice": voice, "input": text, "response_format": "pcm", "instructions": "Calm, precise, quietly confident British AI butler." });
    let resp = client(Duration::from_secs(45))?
        .post(url)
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
    let models = ["gemini-2.5-flash-preview-tts", "gemini-2.5-flash-tts", "gemini-2.5-pro-preview-tts"];
    let body = json!({
        "contents": [{ "parts": [{ "text": format!("Say in a calm, precise, quietly confident voice: {text}") }] }],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": { "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } } }
        }
    });
    let http = client(Duration::from_secs(45))?;
    let mut last = String::from("no TTS model answered");
    for model in models {
        let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
        let resp = match http.post(&url).header("x-goog-api-key", api_key).json(&body).send() {
            Ok(r) => r,
            Err(e) => {
                last = format!("Gemini TTS unreachable: {e}");
                continue;
            }
        };
        let status = resp.status();
        let v: Value = resp.json().unwrap_or(Value::Null);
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
}
