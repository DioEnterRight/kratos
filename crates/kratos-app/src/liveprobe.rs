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

/// One line on stdout; a closed pipe ends the program quietly.
fn say(line: &str) {
    crate::commands::emit(&format!("{line}\n"));
}

fn list_models(key: &str) -> Result<()> {
    let body: Value = reqwest::blocking::Client::new()
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000")
        .header("x-goog-api-key", key)
        .send()
        .map_err(|e| anyhow!("{}", kratos_voice::realtime::redact_key(&e.to_string(), key)))?
        .json()?;
    if let Some(e) = body.get("error") {
        return Err(anyhow!("{}", kratos_voice::realtime::redact_key(&e.to_string(), key)));
    }
    for m in body["models"].as_array().into_iter().flatten() {
        let methods: Vec<&str> = m["supportedGenerationMethods"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        say(&format!("{}  [{}]", m["name"].as_str().unwrap_or("?"), methods.join(",")));
    }
    Ok(())
}

/// A typing mistake must not run another experiment than the one asked for.
fn unknown(option: &str, value: &str, known: &str) -> anyhow::Error {
    anyhow!("{option}: unknown value `{value}` ({known})")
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
        "content" => Input::Content,
        other => return Err(unknown("--input", other, "content, realtime or audio")),
    };
    let during = match args.during.as_str() {
        "silence" => During::Silence,
        "end" => During::StreamEnd,
        "content" => During::Content,
        "realtime" => During::Realtime,
        "nothing" => During::Nothing,
        other => return Err(unknown("--during", other, "nothing, silence, end, content or realtime")),
    };
    let answer = match args.answer.as_str() {
        "unknown" => AnswerId::Unknown,
        "twice" => AnswerId::Twice,
        "right" => AnswerId::Right,
        other => return Err(unknown("--answer", other, "right, unknown or twice")),
    };
    let patch: Value = serde_json::from_str(&args.patch).map_err(|e| anyhow!("--patch: {e}"))?;
    if !patch.is_object() {
        return Err(anyhow!("--patch must be a JSON object, for example {{\"temperature\": 0.2}}"));
    }
    let model = args.model.clone().unwrap_or_else(|| cfg.voice.gemini_model.clone());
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
    let (handle, end) = rt.block_on(probe::run(plan(says, first_patch)?, |l| say(&l))).map_err(|e| anyhow!(e))?;
    say(&format!("END: {end}"));
    if args.resume {
        let handle = handle.ok_or_else(|| anyhow!("the server issued no resumption handle"))?;
        let mut second = patch;
        second["sessionResumption"] = json!({ "handle": handle });
        say("--- resumed session");
        let plan =
            plan(vec!["What did I just ask you to do, and what came back? Answer in one sentence. Do not call a tool.".into()], second)?;
        let (_, end) = rt.block_on(probe::run(plan, |l| say(&l))).map_err(|e| anyhow!(e))?;
        say(&format!("END: {end}"));
    }
    Ok(ExitCode::SUCCESS)
}
