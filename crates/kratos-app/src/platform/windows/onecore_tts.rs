//! Local speech through the Windows OneCore synthesizer
//! (`Windows.Media.SpeechSynthesis.SpeechSynthesizer`): the modern Windows
//! voices (Aria, Guy, Jenny, Ryan, Prabhat, … and any installed natural /
//! neural voices) instead of the legacy SAPI desktop voices.
//!
//! [`synthesize`] renders one reply to a WAV stream on the shared winmedia COM
//! worker, decodes it to mono `f32` at the stream's own rate (the voice
//! engine's player resamples once, with its soft limiter) and fades the first
//! and last 5 ms so chunk boundaries never click. The best installed voice is
//! picked automatically ([`portable::pick_voice`]): natural/neural voices
//! first, then English (US/UK/India) male voices, then the system default; a
//! configured name hint (`[voice].onecore_voice`) wins over all of that.
//! Rate and pitch come from `[voice].tts_rate` / `[voice].tts_pitch`
//! (defaults 1.05 and 0.9: a slightly quicker, lower J.A.R.V.I.S. register).

/// Pure voice ranking and sample shaping; compiled and tested on every OS.
pub(crate) mod portable {
    /// One installed OneCore voice.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct VoiceMeta {
        pub name: String,
        /// BCP-47 tag, e.g. `en-US`.
        pub language: String,
        pub male: bool,
        pub default: bool,
    }

    /// Male English voices that suit the assistant, in order of preference.
    const PREFERRED_MALE: [&str; 6] = ["guy", "ryan", "prabhat", "george", "mark", "david"];

    /// Higher is better.
    pub fn score(v: &VoiceMeta) -> i32 {
        let name = v.name.to_ascii_lowercase();
        let lang = v.language.to_ascii_lowercase();
        let mut score = 0;
        if name.contains("natural") || name.contains("neural") {
            score += 100;
        }
        score += match lang.as_str() {
            "en-us" => 30,
            "en-gb" => 28,
            "en-in" => 26,
            l if l.starts_with("en") => 20,
            _ => 0,
        };
        if let Some(rank) = PREFERRED_MALE.iter().position(|m| name.contains(m)) {
            score += 20 - rank as i32;
        } else if v.male {
            score += 10;
        }
        if v.default {
            score += 1;
        }
        score
    }

    /// Index of the voice to use: the first whose name contains `hint`
    /// (case-insensitive) when a hint is given and matches, else the best scored.
    pub fn pick_voice(voices: &[VoiceMeta], hint: &str) -> Option<usize> {
        let hint = hint.trim().to_ascii_lowercase();
        if !hint.is_empty() {
            if let Some(i) = voices.iter().position(|v| v.name.to_ascii_lowercase().contains(&hint)) {
                return Some(i);
            }
        }
        voices.iter().enumerate().max_by_key(|(i, v)| (score(v), -(*i as i32))).map(|(i, _)| i)
    }

    /// Most letters are Devanagari: an English voice cannot read this.
    pub fn is_hindi(text: &str) -> bool {
        let letters = text.chars().filter(|c| c.is_alphabetic()).count();
        let hindi = text.chars().filter(|c| c.is_alphabetic() && ('\u{900}'..='\u{97f}').contains(c)).count();
        hindi * 2 > letters
    }

    /// [`pick_voice`] for `text`: without a hint, Hindi goes to the best Hindi voice there is.
    pub fn voice_for(voices: &[VoiceMeta], hint: &str, text: &str) -> Option<usize> {
        let hindi = |v: &VoiceMeta| v.language.to_ascii_lowercase().starts_with("hi");
        let best_hindi =
            || voices.iter().enumerate().filter(|(_, v)| hindi(v)).max_by_key(|(i, v)| (score(v), -(*i as i32))).map(|(i, _)| i);
        if hint.trim().is_empty() && is_hindi(text) {
            if let Some(i) = best_hindi() {
                return Some(i);
            }
        }
        pick_voice(voices, hint)
    }

    /// Voice names best first (what the SETTINGS panel offers).
    pub fn ranked_names(voices: &[VoiceMeta]) -> Vec<String> {
        let mut order: Vec<&VoiceMeta> = voices.iter().collect();
        order.sort_by_key(|v| -score(v));
        order.into_iter().map(|v| v.name.clone()).collect()
    }

    /// Linear fade over the first and last `ms` milliseconds (no clicks at chunk edges).
    pub fn fade_edges(samples: &mut [f32], rate: u32, ms: u32) {
        let n = ((rate as u64 * ms as u64) / 1000) as usize;
        let n = n.min(samples.len() / 2);
        if n == 0 {
            return;
        }
        let len = samples.len();
        for i in 0..n {
            let g = i as f32 / n as f32;
            samples[i] *= g;
            samples[len - 1 - i] *= g;
        }
    }

    /// Clamp the configured prosody into what WinRT accepts.
    pub fn prosody(rate: f32, pitch: f32) -> (f64, f64) {
        let rate = if rate.is_finite() { rate.clamp(0.5, 3.0) } else { 1.0 };
        let pitch = if pitch.is_finite() { pitch.clamp(0.0, 2.0) } else { 1.0 };
        (f64::from(rate), f64::from(pitch))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn v(name: &str, language: &str, male: bool) -> VoiceMeta {
            VoiceMeta { name: name.into(), language: language.into(), male, default: false }
        }

        #[test]
        fn natural_then_english_male_voices_win() {
            let voices = vec![
                v("Microsoft Zira", "en-US", false),
                v("Microsoft David", "en-US", true),
                v("Microsoft Guy Online (Natural)", "en-US", true),
                v("Microsoft Hedda", "de-DE", false),
            ];
            assert_eq!(pick_voice(&voices, ""), Some(2));
            assert_eq!(pick_voice(&voices[..2], ""), Some(1), "male English beats female English");
            assert_eq!(pick_voice(&voices, "zira"), Some(0), "a configured hint wins");
            assert_eq!(pick_voice(&voices, "nobody"), Some(2), "an unmatched hint falls back to the best");
            assert_eq!(pick_voice(&[], ""), None);
            assert_eq!(ranked_names(&voices)[0], "Microsoft Guy Online (Natural)");
            let indian = vec![v("Microsoft Heera", "en-IN", false), v("Microsoft Prabhat", "en-IN", true)];
            assert_eq!(pick_voice(&indian, ""), Some(1));
        }

        #[test]
        fn hindi_text_goes_to_a_hindi_voice() {
            let voices =
                vec![v("Microsoft David", "en-US", true), v("Microsoft Kalpana", "hi-IN", false), v("Microsoft Hemant", "hi-IN", true)];
            assert_eq!(voice_for(&voices, "", "आज मौसम साफ है, 24 degrees"), Some(2));
            assert_eq!(voice_for(&voices, "", "Say नमस्ते to the team tomorrow"), Some(0));
            assert_eq!(voice_for(&voices, "david", "आज मौसम साफ है"), Some(0), "a chosen voice stays");
            assert_eq!(voice_for(&voices[..1], "", "आज मौसम साफ है"), Some(0), "no Hindi voice: the usual one");
            assert_eq!(voice_for(&voices, "", "12:30"), Some(0));
        }

        #[test]
        fn edges_fade_without_touching_the_middle() {
            let mut s = vec![1.0f32; 1000];
            fade_edges(&mut s, 10_000, 5);
            assert_eq!(s[0], 0.0);
            assert_eq!(s[999], 0.0);
            assert!(s[25] > 0.4 && s[25] < 0.6);
            assert_eq!(s[500], 1.0);
            let mut tiny = vec![1.0f32; 3];
            fade_edges(&mut tiny, 48_000, 5);
            assert!(tiny.iter().all(|x| x.is_finite()));
            assert_eq!(prosody(9.0, -1.0), (3.0, 0.0));
            assert_eq!(prosody(f32::NAN, 0.9), (1.0, f64::from(0.9f32)));
        }
    }
}

#[cfg(windows)]
pub use imp::{synthesize, voices};

#[cfg(windows)]
mod imp {
    use super::super::ocr::{await_winrt, enter_mta, ComWorker};
    use super::portable::{fade_edges, prosody, ranked_names, voice_for, VoiceMeta};
    use kratos_core::{KratosError, Result};
    use std::time::{Duration, Instant};
    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceGender, VoiceInformation};
    use windows::Storage::Streams::DataReader;

    static WORKER: ComWorker = ComWorker::new("onecore-tts", enter_mta);
    const TIMEOUT: Duration = Duration::from_secs(25);

    fn backend(what: &'static str) -> impl Fn(windows::core::Error) -> KratosError {
        move |e| KratosError::Backend(format!("{what}: {e}"))
    }

    fn installed() -> Result<Vec<(VoiceInformation, VoiceMeta)>> {
        let all = SpeechSynthesizer::AllVoices().map_err(backend("listing OneCore voices"))?;
        let default_id = SpeechSynthesizer::DefaultVoice().and_then(|v| v.Id()).map(|id| id.to_string()).unwrap_or_default();
        let n = all.Size().map_err(backend("listing OneCore voices"))?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            let Ok(info) = all.GetAt(i) else { continue };
            let meta = VoiceMeta {
                name: info.DisplayName().map(|s| s.to_string()).unwrap_or_default(),
                language: info.Language().map(|s| s.to_string()).unwrap_or_default(),
                male: info.Gender().map(|g| g == VoiceGender::Male).unwrap_or(false),
                default: info.Id().map(|id| id == default_id.as_str()).unwrap_or(false),
            };
            out.push((info, meta));
        }
        Ok(out)
    }

    /// Installed OneCore voice names, best first.
    pub fn voices() -> Result<Vec<String>> {
        WORKER.run(TIMEOUT, || {
            let list = installed()?;
            let metas: Vec<VoiceMeta> = list.into_iter().map(|(_, m)| m).collect();
            Ok(ranked_names(&metas))
        })
    }

    /// Render `text` with the best (or the hinted) OneCore voice.
    pub fn synthesize(text: &str, hint: &str, rate: f32, pitch: f32) -> Result<(Vec<f32>, u32)> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(KratosError::Denied("nothing to say".into()));
        }
        let hint = hint.to_string();
        WORKER.run(TIMEOUT, move || {
            let deadline = Instant::now() + TIMEOUT - Duration::from_secs(1);
            let synth = SpeechSynthesizer::new().map_err(backend("creating the OneCore synthesizer"))?;
            let list = installed()?;
            let metas: Vec<VoiceMeta> = list.iter().map(|(_, m)| m.clone()).collect();
            let Some(index) = voice_for(&metas, &hint, &text) else {
                return Err(KratosError::NotConfigured(
                    "no Windows voice is installed: Settings › Time & language › Speech › Add voices".into(),
                ));
            };
            synth.SetVoice(&list[index].0).map_err(backend("selecting the voice"))?;
            let (rate, pitch) = prosody(rate, pitch);
            if let Ok(options) = synth.Options() {
                let _ = options.SetSpeakingRate(rate);
                let _ = options.SetAudioPitch(pitch);
            }
            let request = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text.as_str())).map_err(backend("synthesis"))?;
            let stream = await_winrt!(request, deadline, "OneCore synthesis")?;
            let size = stream.Size().map_err(backend("reading the speech stream"))?;
            let size = u32::try_from(size).map_err(|_| KratosError::Backend("speech stream too large".into()))?;
            let input = stream.GetInputStreamAt(0).map_err(backend("reading the speech stream"))?;
            let reader = DataReader::CreateDataReader(&input).map_err(backend("reading the speech stream"))?;
            let load = reader.LoadAsync(size).map_err(backend("reading the speech stream"))?;
            let loaded = await_winrt!(load, deadline, "reading the speech stream")?;
            let mut bytes = vec![0u8; loaded as usize];
            reader.ReadBytes(&mut bytes).map_err(backend("reading the speech stream"))?;
            let (mut samples, sample_rate) = kratos_voice::dsp::decode_wav(&bytes).map_err(KratosError::Backend)?;
            fade_edges(&mut samples, sample_rate, 5);
            Ok((samples, sample_rate))
        })
    }
}
