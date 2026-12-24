//! `kratos voice probe` (hidden): a scripted Gemini Live session for protocol
//! diagnosis. No microphone, no speaker, no HUD, no memory database, and tool
//! calls are answered with a canned result instead of being run.

use crate::cli::ProbeArgs;
use crate::platform;
use anyhow::{anyhow, Result};
use kratos_core::{KratosConfig, Secrets};
use kratos_voice::probe::{self, AnswerId, During, Input, ProbePlan};
use kratos_voice::{LiveConfig, VoiceSettings};
use serde_json::{json, Value};
use std::process::ExitCode;
use std::time::Duration;

const DEFAULT_PROMPT: &str =
    "You are KRATOS, a PC assistant. Use the tools for every action, one after the other, then answer in one short sentence.";

fn list_models(key: &str) -> Result<()> {
    let body: Value = reqwest::blocking::Client::new()
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000")
        .header("x-goog-api-key", key)
        .send()
        .map_err(|e| anyhow!("{}", kratos_voice::realtime::redact_key(&e.to_string(), key)))?
        .json()?;
    for m in body["models"].as_array().into_iter().flatten() {
        let methods: Vec<&str> = m["supportedGenerationMethods"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        println!("{}  [{}]", m["name"].as_str().unwrap_or("?"), methods.join(","));
    }
    if let Some(e) = body.get("error") {
        println!("error: {}", kratos_voice::realtime::redact_key(&e.to_string(), key));
    }
    Ok(())
}

pub fn run(cfg: &KratosConfig, secrets: &Secrets, args: ProbeArgs) -> Result<ExitCode> {
    let settings = VoiceSettings::from_config(cfg, secrets);
    let key = settings.gemini_key.clone().filter(|k| !k.trim().is_empty()).ok_or_else(|| anyhow!("no Gemini key is stored"))?;
    if args.models {
        list_models(&key)?;
        return Ok(ExitCode::SUCCESS);
    }
    let input = match args.input.as_str() {
        "realtime" => Input::Realtime,
        "audio" => Input::Audio,
        _ => Input::Content,
    };
    let during = match args.during.as_str() {
        "silence" => During::Silence,
        "end" => During::StreamEnd,
        "content" => During::Content,
        "realtime" => During::Realtime,
        _ => During::Nothing,
    };
    let answer = match args.answer.as_str() {
        "unknown" => AnswerId::Unknown,
        "twice" => AnswerId::Twice,
        _ => AnswerId::Right,
    };
    let patch: Value = serde_json::from_str(&args.patch).map_err(|e| anyhow!("--patch: {e}"))?;
    // the probe speaks BidiGenerateContent; `kratos live-check` tries the others
    let bidi = |m: &String| kratos_voice::models::protocol(m) == kratos_voice::models::Protocol::Bidi;
    let model =
        args.model.clone().unwrap_or_else(|| Some(settings.live_model.clone()).filter(bidi).unwrap_or("models/gemini-4-live".into()));
    let plan = |says: Vec<String>, patch: Value| -> Result<ProbePlan> {
        let mut live = LiveConfig::new(key.clone(), model.clone(), settings.live_voice.clone());
        live.system_prompt = match args.prompt.as_deref() {
            Some(p) => match p.strip_prefix('@') {
                Some(file) => std::fs::read_to_string(file)?,
                None => p.to_string(),
            },
            None => DEFAULT_PROMPT.to_string(),
        };
        live.tools = if args.real_tools {
            crate::runtime::tool_declarations()
        } else {
            vec![json!({
                "name": "fake_lookup",
                "description": "Look up the value of a named setting on this PC.",
                "parameters": { "type": "OBJECT", "properties": { "name": { "type": "STRING" } }, "required": ["name"] }
            })]
        };
        if let Some(behavior) = &args.behavior {
            for tool in &mut live.tools {
                tool["behavior"] = json!(behavior);
            }
        }
        let mut speech = Vec::new();
        if input == Input::Audio {
            for text in &says {
                let (samples, rate) = platform::synthesize_local(text, &cfg.voice).map_err(|e| anyhow!("speech: {e}"))?;
                let samples = kratos_voice::dsp::Downsampler::new(rate, kratos_voice::STREAM_RATE).process(&samples);
                speech.push(samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect());
            }
        }
        Ok(ProbePlan {
            cfg: live,
            says,
            speech,
            input,
            during,
            answer,
            tool_time: Duration::from_millis(args.tool_ms),
            ping: args.ping,
            open_mic: args.open_mic,
            patch,
            limit: Duration::from_secs(args.limit),
        })
    };
    let says = if args.say.is_empty() { vec!["Look up the setting called brightness.".to_string()] } else { args.say.clone() };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let mut first_patch = patch.clone();
    if args.resume {
        first_patch["sessionResumption"] = json!({});
    }
    let (handle, end) = rt.block_on(probe::run(plan(says, first_patch)?, |l| println!("{l}"))).map_err(|e| anyhow!(e))?;
    println!("END: {end}");
    if args.resume {
        let handle = handle.ok_or_else(|| anyhow!("the server issued no resumption handle"))?;
        let mut second = patch;
        second["sessionResumption"] = json!({ "handle": handle });
        println!("--- resumed session");
        let plan =
            plan(vec!["What did I just ask you to do, and what came back? Answer in one sentence. Do not call a tool.".into()], second)?;
        let (_, end) = rt.block_on(probe::run(plan, |l| println!("{l}"))).map_err(|e| anyhow!(e))?;
        println!("END: {end}");
    }
    Ok(ExitCode::SUCCESS)
}

/// `text` in the PC's own voice as 16 kHz mono PCM, with a little silence after it.
fn sentence(text: &str, cfg: &KratosConfig) -> Result<Vec<u8>> {
    let (samples, rate) = crate::platform::synthesize_local(text, &cfg.voice).map_err(|e| anyhow::anyhow!("{e}"))?;
    let step = f64::from(rate.max(1)) / 16_000.0;
    let len = (samples.len() as f64 / step) as usize;
    let at = |i: usize| {
        let place = i as f64 * step;
        let (a, part) = (place as usize, place.fract() as f32);
        let next = samples.get(a + 1).copied().unwrap_or(0.0);
        samples.get(a).copied().unwrap_or(0.0) * (1.0 - part) + next * part
    };
    let quiet = std::iter::repeat_n(0i16, 8_000);
    let pcm = (0..len).map(|i| (at(i).clamp(-1.0, 1.0) * 32_767.0) as i16).chain(quiet);
    Ok(pcm.flat_map(i16::to_le_bytes).collect())
}

/// What the screen watch would call new between two JPEGs.
fn new_words(old: &[u8], new: &[u8]) -> Option<Vec<String>> {
    let open = |jpeg: &[u8]| {
        let mut rgba = image::load_from_memory(jpeg).ok()?.to_rgba8();
        rgba.pixels_mut().for_each(|p| p.0.swap(0, 2));
        let (w, h) = rgba.dimensions();
        Some((rgba.into_raw(), w, h))
    };
    let ((a, aw, ah), (b, bw, bh)) = (open(old)?, open(new)?);
    crate::look::words_between(crate::platform::screen().as_ref(), (&a, aw, ah), (&b, bw, bh))
}

/// `kratos live-check`: does a live session open, with the real tool list, and
/// what does the service answer?
pub fn check(
    cfg: &KratosConfig,
    secrets: &Secrets,
    model: Option<&str>,
    say: Option<&str>,
    picture: Option<&std::path::Path>,
    wake: Option<&std::path::Path>,
    after: Option<&std::path::Path>,
) -> Result<ExitCode> {
    let spoken = match say {
        Some(text) => {
            let then = match wake.map(std::fs::read).transpose()? {
                Some(jpeg) => {
                    let new = picture.map(std::fs::read).transpose()?.and_then(|old| new_words(&old, &jpeg));
                    crate::commands::emit(&format!("new words: {new:?}\n"));
                    Some((crate::look::wake_text(text, "chat", new.as_deref()), jpeg))
                }
                None => None,
            };
            let after = after.map(std::fs::read).transpose()?;
            let answer = |name: &str, args: &Value| (name == crate::look::WATCH).then(|| crate::look::watch_answer(args));
            let picture = picture.map(std::fs::read).transpose()?;
            Some(kratos_voice::check::Spoken { pcm: sentence(text, cfg)?, picture, then, after, answer })
        }
        None => None,
    };
    let settings = VoiceSettings::from_config(cfg, secrets);
    let keys: Vec<String> = settings.gemini_key.iter().chain(&settings.qwen_key).filter(|k| !k.trim().is_empty()).cloned().collect();
    let shown = move |line: &str| {
        let safe = keys.iter().fold(line.to_string(), |text, key| kratos_voice::realtime::redact_key(&text, key));
        crate::commands::emit(&format!("{safe}\n"));
    };
    let steps = shown.clone();
    kratos_voice::link::observe(Box::new(move |line| {
        // sound is summed up by the check itself
        if !line.contains("output.audio.append") {
            steps(&format!("  {line}"));
        }
    }));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let mut tools = crate::runtime::tool_declarations();
    crate::look::on_picture(&mut tools);
    tools.extend(crate::look::declarations());
    let answered = rt.block_on(kratos_voice::check::run(&settings, model, tools, spoken.as_ref(), |line| shown(&line)));
    Ok(if answered { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
