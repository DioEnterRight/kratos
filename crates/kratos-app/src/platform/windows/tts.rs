//! Speech through SAPI 5, the speech engine built into Windows 11.
//!
//! * [`speak`] hands text to one persistent SAPI voice that lives on its own
//!   COM (MTA) thread for the whole process, so queued utterances always play
//!   to the end and in order — the voice object is never dropped mid-sentence
//!   and COM is never torn down underneath it.
//! * [`stop_speaking`] purges the queue and silences the current utterance.
//! * [`synthesize`] renders speech into memory (24 kHz, 16-bit mono PCM through
//!   an `SpStream` over an HGLOBAL `IStream`) on a second persistent thread with
//!   its own voice, and returns mono `f32` samples for the voice engine's DSP.
//! * [`voices`] lists the installed SAPI desktop voices plus the Windows
//!   OneCore voices.
//!
//! Voices are chosen by a free-form hint ("david", "zira desktop", "british
//! male"): words are matched against the voice description, its name, gender
//! and language. The text cleaning and voice matching rules live in
//! [`portable`] and are unit-tested on every OS; the COM code is Windows-only.

/// Pure helpers shared by the Windows implementation; compiled and tested on
/// every OS.
pub(crate) mod portable {
    use std::time::Duration;

    /// Longest text handed to SAPI in one request. Longer replies are cut at a
    /// sentence (or word) boundary: the HUD still shows the full text.
    pub const MAX_SPEECH_CHARS: usize = 8_000;

    /// One installed voice, as read from its SAPI object token.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct VoiceEntry {
        /// Token description, e.g. `Microsoft David Desktop - English (United States)`.
        pub description: String,
        /// `Attributes\Name`, e.g. `Microsoft David Desktop`.
        pub name: String,
        /// `Attributes\Gender`: `Male`, `Female` or empty.
        pub gender: String,
        /// `Attributes\Language`: hexadecimal LCIDs separated by `;` (`409`, `809;9`).
        pub language: String,
        /// True for voices from the OneCore catalogue (`Speech_OneCore`).
        pub onecore: bool,
    }

    impl VoiceEntry {
        /// The most readable label for this voice.
        pub fn label(&self) -> &str {
            if self.description.is_empty() {
                &self.name
            } else {
                &self.description
            }
        }
    }

    /// Words that select a language, mapped to the LCID SAPI stores in
    /// `Attributes\Language` (lower-case hexadecimal).
    const LANGUAGE_WORDS: &[(&str, &str)] = &[
        ("us", "409"),
        ("american", "409"),
        ("en-us", "409"),
        ("uk", "809"),
        ("british", "809"),
        ("england", "809"),
        ("en-gb", "809"),
        ("india", "4009"),
        ("indian", "4009"),
        ("en-in", "4009"),
        ("australia", "c09"),
        ("australian", "c09"),
        ("en-au", "c09"),
        ("canada", "1009"),
        ("canadian", "1009"),
        ("en-ca", "1009"),
        ("irish", "1809"),
        ("en-ie", "1809"),
        ("hindi", "439"),
        ("hi-in", "439"),
        ("german", "407"),
        ("de-de", "407"),
        ("french", "40c"),
        ("fr-fr", "40c"),
        ("spanish", "c0a"),
        ("es-es", "c0a"),
        ("italian", "410"),
        ("it-it", "410"),
        ("japanese", "411"),
        ("ja-jp", "411"),
        ("chinese", "804"),
        ("zh-cn", "804"),
    ];

    fn language_code(word: &str) -> Option<&'static str> {
        LANGUAGE_WORDS.iter().find(|(alias, _)| *alias == word).map(|(_, lcid)| *lcid)
    }

    fn gender_word(word: &str) -> Option<&'static str> {
        match word {
            "male" | "man" | "masculine" => Some("male"),
            "female" | "woman" | "feminine" => Some("female"),
            _ => None,
        }
    }

    fn words(text: &str) -> Vec<String> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '-')).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    }

    /// Choose the voice that best matches `hint` (case-insensitive).
    ///
    /// Order of preference: an exact description or name, then a voice whose
    /// description or name contains the whole hint, then the voice for which
    /// every hint word matches a description word, its gender or its language.
    /// Ties prefer SAPI desktop voices over OneCore voices, then catalogue order.
    pub fn pick_voice(voices: &[VoiceEntry], hint: &str) -> Option<usize> {
        let hint = hint.trim().to_lowercase();
        if hint.is_empty() || voices.is_empty() {
            return None;
        }
        let prefer = |candidates: Vec<usize>| -> Option<usize> {
            candidates.iter().copied().find(|&i| !voices[i].onecore).or_else(|| candidates.first().copied())
        };

        let exact: Vec<usize> =
            (0..voices.len()).filter(|&i| voices[i].description.to_lowercase() == hint || voices[i].name.to_lowercase() == hint).collect();
        if let Some(found) = prefer(exact) {
            return Some(found);
        }

        let wanted = words(&hint);
        // "us" is in "Australia" and "man" in "German": known words are matched as words below
        let only_known = wanted.iter().all(|w| gender_word(w).is_some() || language_code(w).is_some());
        let containing: Vec<usize> = (0..voices.len())
            .filter(|_| !only_known)
            .filter(|&i| voices[i].description.to_lowercase().contains(&hint) || voices[i].name.to_lowercase().contains(&hint))
            .collect();
        if let Some(found) = prefer(containing) {
            return Some(found);
        }

        let mut best: Option<(u32, usize)> = None;
        for (index, voice) in voices.iter().enumerate() {
            let text_words = words(&format!("{} {}", voice.description, voice.name));
            let gender = voice.gender.to_lowercase();
            let languages: Vec<String> = voice.language.split(';').map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
            let mut score = 0u32;
            let mut all_matched = true;
            for word in &wanted {
                if text_words.iter().any(|w| w == word) {
                    score += 3;
                } else if let Some(g) = gender_word(word) {
                    if gender == g {
                        score += 2;
                    } else {
                        all_matched = false;
                        break;
                    }
                } else if let Some(lcid) = language_code(word) {
                    if languages.iter().any(|l| l == lcid) {
                        score += 2;
                    } else {
                        all_matched = false;
                        break;
                    }
                } else if text_words.iter().any(|w| w.starts_with(word.as_str())) {
                    score += 1;
                } else {
                    all_matched = false;
                    break;
                }
            }
            if !all_matched || score == 0 {
                continue;
            }
            // Desktop voices win ties: they are native SAPI 5 engines.
            let score = score * 2 + u32::from(!voice.onecore);
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, index));
            }
        }
        best.map(|(_, index)| index)
    }

    /// Host part of a URL without `www.`, used so a voice reads "github.com"
    /// instead of spelling out a whole address.
    fn url_host(url: &str) -> String {
        let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host);
        host.trim_start_matches("www.").to_string()
    }

    fn is_pictograph(c: char) -> bool {
        matches!(c as u32,
            0x1F000..=0x1FAFF   // emoji, symbols & pictographs, transport, supplemental
            | 0x2600..=0x27BF   // misc symbols, dingbats
            | 0x2B00..=0x2BFF   // arrows & stars used as emoji
            | 0xFE00..=0xFE0F   // variation selectors
            | 0x200D            // zero-width joiner
            | 0xE0020..=0xE007F // tag characters (flag sequences)
        )
    }

    /// Rewrite markdown links `[text](url)` as their text.
    fn strip_links(line: &str) -> String {
        let mut out = String::with_capacity(line.len());
        let mut rest = line;
        while let Some(open) = rest.find('[') {
            let after = &rest[open + 1..];
            let Some(close) = after.find("](") else { break };
            let tail = &after[close + 2..];
            let Some(end) = tail.find(')') else { break };
            out.push_str(&rest[..open]);
            out.push_str(&after[..close]);
            rest = &tail[end + 1..];
        }
        out.push_str(rest);
        out
    }

    /// Replace bare URLs with their host name.
    fn shorten_urls(line: &str) -> String {
        line.split(' ')
            .map(|word| {
                let trimmed = word.trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | ',' | '.' | ';' | '"' | '\''));
                if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    let host = url_host(trimmed);
                    if host.is_empty() {
                        String::new()
                    } else {
                        word.replace(trimmed, &host)
                    }
                } else {
                    word.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Operators that carry the meaning of a sentence, as words: `*` and `^`
    /// between numbers, `<` and `>` between spaces. Elsewhere they are markup.
    fn operator_word(chars: &[char], i: usize) -> Option<&'static str> {
        let (before, after) = (chars.get(..i)?, chars.get(i + 1..)?);
        let (space_before, space_after) = (before.last() == Some(&' '), after.first() == Some(&' '));
        let digit = |c: Option<&char>| c.is_some_and(char::is_ascii_digit);
        // "2*3" and "2 * 3", but not the closing star of "*2* 3"
        let digits =
            || space_before == space_after && digit(before.iter().rev().find(|c| **c != ' ')) && digit(after.iter().find(|c| **c != ' '));
        let apart = || space_before && space_after;
        match chars[i] {
            '*' if digits() => Some(" times "),
            '^' if digits() => Some(" to the power of "),
            '<' if apart() => Some(" less than "),
            '>' if apart() => Some(" greater than "),
            _ => None,
        }
    }

    /// Clean one line of markdown-ish assistant text for speech.
    fn clean_line(raw: &str) -> String {
        let mut line = raw.trim();
        // Headings, block quotes and bullets.
        line = line.trim_start_matches('#').trim_start();
        while let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        }
        for bullet in ["- ", "* ", "+ ", "• ", "· ", "– ", "— "] {
            if let Some(rest) = line.strip_prefix(bullet) {
                line = rest.trim_start();
                break;
            }
        }
        // Table rows: `| a | b |` → "a, b"; separator rows vanish.
        let table;
        if line.starts_with('|') || line.ends_with('|') {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            if cells.iter().all(|c| c.chars().all(|ch| matches!(ch, '-' | ':' | ' '))) {
                return String::new();
            }
            table = cells.into_iter().filter(|c| !c.is_empty()).collect::<Vec<_>>().join(", ");
            line = &table;
        }
        let linked = strip_links(line);
        let shortened = shorten_urls(&linked);
        let text = shortened
            .replace("->", " to ")
            .replace("=>", " to ")
            .replace('→', " to ")
            .replace("<-", " ")
            .replace('←', " ")
            .replace("&&", " and ")
            .replace('&', " and ");

        let mut out = String::with_capacity(text.len());
        let chars: Vec<char> = text.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            match c {
                '\0' => {}
                c if c.is_control() => out.push(' '),
                c if is_pictograph(c) => {}
                '\\' => out.push(' '),
                '`' | '*' | '~' | '<' | '>' | '^' => out.push_str(operator_word(&chars, i).unwrap_or_default()),
                '|' => out.push_str(", "),
                '_' => {
                    let prev = i.checked_sub(1).and_then(|p| chars.get(p)).is_some_and(|p| p.is_alphanumeric());
                    let next = chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
                    if prev && next {
                        out.push(' ');
                    }
                }
                c => out.push(c),
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Make assistant text pleasant to hear: markdown markers, code blocks,
    /// links, emoji and control characters are removed, URLs are reduced to
    /// their host, line breaks become pauses, and the result is capped at
    /// [`MAX_SPEECH_CHARS`]. The output never contains NUL characters, so it
    /// is safe to pass as a NUL-terminated wide string with `SPF_IS_NOT_XML`.
    pub fn clean_for_speech(text: &str) -> String {
        let mut sentences: Vec<String> = Vec::new();
        let mut in_code = false;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                if !in_code {
                    sentences.push("The code is on screen.".to_string());
                }
                // "```dir```" opens and closes on one line
                let closed_here = !in_code && trimmed.get(3..).is_some_and(|rest| rest.contains(&trimmed[..3]));
                in_code = !in_code && !closed_here;
                continue;
            }
            if in_code {
                continue;
            }
            let cleaned = clean_line(trimmed);
            if cleaned.is_empty() {
                continue;
            }
            sentences.push(cleaned);
        }
        let mut out = String::new();
        for sentence in sentences {
            if !out.is_empty() {
                if !out.ends_with(['.', '!', '?', ':', ';', ',']) {
                    out.push('.');
                }
                out.push(' ');
            }
            out.push_str(&sentence);
        }
        cap_length(out, MAX_SPEECH_CHARS)
    }

    /// Cut `text` to at most `max` characters, preferring a sentence end, then
    /// a word boundary.
    pub fn cap_length(text: String, max: usize) -> String {
        if text.chars().count() <= max {
            return text;
        }
        let cut: String = text.chars().take(max).collect();
        let floor = max / 2;
        if let Some(pos) = cut.rfind(['.', '!', '?']).filter(|&p| cut[..p].chars().count() >= floor) {
            return cut[..=pos].to_string();
        }
        if let Some(pos) = cut.rfind(' ').filter(|&p| cut[..p].chars().count() >= floor) {
            return format!("{}.", cut[..pos].trim_end_matches([',', ';', ':']));
        }
        cut
    }

    /// Little-endian signed 16-bit PCM to `f32` in `[-1, 1)`. A trailing odd
    /// byte is ignored.
    pub fn pcm16le_to_f32(bytes: &[u8]) -> Vec<f32> {
        bytes.chunks_exact(2).map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0).collect()
    }

    /// How long a caller waits for an in-memory rendering of `chars` characters
    /// (SAPI renders far faster than real time; this only bounds a stuck engine).
    pub fn synth_timeout(chars: usize) -> Duration {
        let millis = 20_000u64.saturating_add((chars as u64).saturating_mul(25));
        Duration::from_millis(millis.min(300_000))
    }
}

#[cfg(windows)]
pub use imp::{speak, stop_speaking, synthesize, voices};

#[cfg(windows)]
mod imp {
    use super::portable::{self, VoiceEntry};
    use kratos_core::{KratosError, Result};
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;
    use windows::core::{w, IUnknown, GUID, PCWSTR, PWSTR};
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::Media::Audio::{WAVEFORMATEX, WAVE_FORMAT_PCM};
    use windows::Win32::Media::Speech::{
        ISpDataKey, ISpObjectToken, ISpObjectTokenCategory, ISpStream, ISpVoice, SpObjectTokenCategory, SpStream, SpVoice, SPCAT_VOICES,
        SPF_ASYNC, SPF_DEFAULT, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SPRS_IS_SPEAKING, SPVOICESTATUS,
    };
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, IStream, CLSCTX_ALL, COINIT_MULTITHREADED, STATFLAG_NONAME, STATSTG,
        STREAM_SEEK_SET,
    };

    /// Sample rate of in-memory renderings.
    const SYNTH_RATE: u32 = 24_000;
    /// `SPDFID_WaveFormatEx` from sapi.h: the stream format id for raw PCM
    /// described by a `WAVEFORMATEX`.
    const SPDFID_WAVEFORMATEX: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);
    /// The OneCore voice catalogue (Windows 10/11 "natural" system voices
    /// such as Microsoft George or Heera), readable through SAPI tokens.
    const ONECORE_VOICES: PCWSTR = w!("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech_OneCore\\Voices");
    /// Upper bound on one rendering (about 40 minutes of 24 kHz audio).
    const MAX_RENDER_BYTES: usize = 128 * 1024 * 1024;

    enum Job {
        Speak { text: String, hint: String, reply: Sender<Result<String>> },
        Stop { reply: Sender<Result<()>> },
        Synthesize { text: String, hint: String, reply: Sender<Result<(Vec<f32>, u32)>> },
        Voices { reply: Sender<Result<Vec<String>>> },
    }

    /// The thread that speaks through the default audio output.
    static PLAYER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    /// The thread that renders speech into memory for the voice engine.
    static RENDERER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

    /// Queue `text` on the persistent Windows voice and return as soon as SAPI
    /// has accepted it; playback continues in the background, in order.
    pub fn speak(text: &str, voice_hint: &str) -> Result<String> {
        if text.trim().is_empty() {
            return Err(KratosError::Denied("nothing to speak".into()));
        }
        let (reply, answer) = channel();
        submit(&PLAYER, "voice", Job::Speak { text: text.to_string(), hint: voice_hint.to_string(), reply })?;
        match answer.recv_timeout(Duration::from_secs(10)) {
            Ok(result) => result,
            // The engine was still loading; the request stays queued in order.
            Err(RecvTimeoutError::Timeout) => Ok(format!("queued {} characters for the Windows voice", text.chars().count())),
            Err(RecvTimeoutError::Disconnected) => Err(KratosError::Backend("the SAPI voice thread stopped".into())),
        }
    }

    /// Purge everything queued on the Windows voice and silence it now.
    pub fn stop_speaking() -> Result<()> {
        if PLAYER.get().is_none() {
            // Nothing was ever spoken in this process.
            return Ok(());
        }
        let (reply, answer) = channel();
        submit(&PLAYER, "voice", Job::Stop { reply })?;
        answer
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| KratosError::Backend("the SAPI voice did not acknowledge the stop request".into()))?
    }

    /// Render `text` to mono `f32` PCM (24 kHz) with the voice matching
    /// `voice_hint` (empty: the Windows default voice).
    pub fn synthesize(text: &str, voice_hint: &str) -> Result<(Vec<f32>, u32)> {
        if text.trim().is_empty() {
            return Err(KratosError::Denied("nothing to synthesize".into()));
        }
        let (reply, answer) = channel();
        let timeout = portable::synth_timeout(text.chars().count());
        submit(&RENDERER, "renderer", Job::Synthesize { text: text.to_string(), hint: voice_hint.to_string(), reply })?;
        match answer.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(KratosError::Backend(format!("SAPI synthesis took longer than {} s", timeout.as_secs()))),
            Err(RecvTimeoutError::Disconnected) => Err(KratosError::Backend("the SAPI renderer thread stopped".into())),
        }
    }

    /// Descriptions of the installed voices: SAPI desktop voices first, then
    /// OneCore voices.
    pub fn voices() -> Result<Vec<String>> {
        let (reply, answer) = channel();
        submit(&RENDERER, "renderer", Job::Voices { reply })?;
        answer.recv_timeout(Duration::from_secs(15)).map_err(|_| KratosError::Backend("listing SAPI voices timed out".into()))?
    }

    /// Send a job to a worker, starting it on first use and restarting it if
    /// its thread has gone away.
    fn submit(slot: &'static OnceLock<Mutex<Sender<Job>>>, name: &'static str, job: Job) -> Result<()> {
        let sender = slot.get_or_init(|| Mutex::new(spawn_worker(name)));
        let mut guard = sender.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.send(job) {
            Ok(()) => Ok(()),
            Err(returned) => {
                *guard = spawn_worker(name);
                guard.send(returned.0).map_err(|_| KratosError::Backend(format!("could not start the SAPI {name} thread")))
            }
        }
    }

    fn spawn_worker(name: &'static str) -> Sender<Job> {
        let (tx, rx) = channel();
        let started = std::thread::Builder::new().name(format!("kratos-sapi-{name}")).spawn(move || worker_main(rx));
        if let Err(err) = started {
            tracing::warn!("could not start the SAPI {name} thread: {err}");
        }
        tx
    }

    fn worker_main(jobs: Receiver<Job>) {
        // SAFETY: initialises COM (multithreaded apartment) for this worker
        // thread only. COM stays initialised for the thread's whole life so
        // the voice it owns is never released underneath queued speech.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().map_err(|err| format!("COM initialisation failed: {err}"));
        let mut engine: std::result::Result<Engine, String> = com.and_then(|()| Engine::new());
        for job in jobs {
            // SAPI may have become available (a voice was installed) since the
            // last attempt; COM itself cannot recover on this thread.
            let retry = matches!(&engine, Err(reason) if !reason.starts_with("COM initialisation"));
            if retry {
                engine = Engine::new();
            }
            match job {
                Job::Speak { text, hint, reply } => {
                    let _ = reply.send(with_engine(&mut engine, |e| e.speak(&text, &hint)));
                }
                Job::Stop { reply } => {
                    let _ = reply.send(with_engine(&mut engine, Engine::stop));
                }
                Job::Synthesize { text, hint, reply } => {
                    let _ = reply.send(with_engine(&mut engine, |e| e.synthesize(&text, &hint)));
                }
                Job::Voices { reply } => {
                    let _ = reply.send(with_engine(&mut engine, |_| {
                        let mut names: Vec<String> = Vec::new();
                        for (entry, _) in catalog() {
                            let label = entry.label().to_string();
                            if !names.contains(&label) {
                                names.push(label);
                            }
                        }
                        if names.is_empty() {
                            Err(KratosError::NotConfigured(
                                "no speech voices are installed (Settings › Time & language › Speech › Add voices)".into(),
                            ))
                        } else {
                            Ok(names)
                        }
                    }));
                }
            }
        }
    }

    fn with_engine<T>(engine: &mut std::result::Result<Engine, String>, run: impl FnOnce(&mut Engine) -> Result<T>) -> Result<T> {
        match engine {
            Ok(engine) => run(engine),
            Err(reason) => Err(KratosError::NotConfigured(format!(
                "the Windows SAPI voice is unavailable ({reason}); add a voice in Settings › Time & language › Speech"
            ))),
        }
    }

    /// One SAPI voice plus the selection state of its worker thread.
    struct Engine {
        voice: ISpVoice,
        /// Lower-cased hint the current voice was chosen for (`""`: default).
        selected: Option<String>,
        /// Human label of the selected voice.
        label: String,
        /// Text buffers of asynchronous requests, kept until SAPI is idle.
        keep_alive: Vec<Vec<u16>>,
    }

    impl Engine {
        fn new() -> std::result::Result<Self, String> {
            // SAFETY: COM is initialised on the calling worker thread, which
            // owns the voice for its whole life.
            let voice: ISpVoice =
                unsafe { CoCreateInstance(&SpVoice, None::<&IUnknown>, CLSCTX_ALL) }.map_err(|err| format!("SpVoice: {err}"))?;
            Ok(Self { voice, selected: None, label: String::new(), keep_alive: Vec::new() })
        }

        fn speak(&mut self, text: &str, hint: &str) -> Result<String> {
            let cleaned = portable::clean_for_speech(text);
            if cleaned.is_empty() {
                return Err(KratosError::Denied("nothing speakable in that text".into()));
            }
            let label = self.select(hint);
            self.release_finished();
            let wide = to_wide(&cleaned);
            let flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
            // SAFETY: `wide` is NUL-terminated and stays alive in `keep_alive`
            // until SAPI reports the queue idle.
            unsafe { self.voice.Speak(PCWSTR(wide.as_ptr()), flags, None) }
                .map_err(|err| KratosError::Backend(format!("SAPI Speak failed: {err}")))?;
            self.keep_alive.push(wide);
            Ok(format!("speaking {} characters with {label}", cleaned.chars().count()))
        }

        fn stop(&mut self) -> Result<()> {
            let flags = (SPF_PURGEBEFORESPEAK.0 | SPF_ASYNC.0) as u32;
            // SAFETY: a NULL text with SPF_PURGEBEFORESPEAK is SAPI's documented
            // way to discard queued and current speech.
            unsafe { self.voice.Speak(PCWSTR::null(), flags, None) }
                .map_err(|err| KratosError::Backend(format!("SAPI purge failed: {err}")))
        }

        fn synthesize(&mut self, text: &str, hint: &str) -> Result<(Vec<f32>, u32)> {
            let cleaned = portable::clean_for_speech(text);
            if cleaned.is_empty() {
                return Err(KratosError::Denied("nothing speakable in that text".into()));
            }
            self.select(hint);
            let wide = to_wide(&cleaned);
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: SYNTH_RATE,
                nAvgBytesPerSec: SYNTH_RATE * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let bytes = render(&self.voice, &wide, &format).map_err(|err| KratosError::Backend(format!("SAPI synthesis failed: {err}")))?;
            let (samples, rate) = if bytes.starts_with(b"RIFF") {
                kratos_voice::dsp::decode_wav(&bytes).map_err(KratosError::Backend)?
            } else {
                (portable::pcm16le_to_f32(&bytes), SYNTH_RATE)
            };
            if samples.is_empty() {
                return Err(KratosError::Backend("SAPI produced no audio for that text".into()));
            }
            Ok((samples, rate))
        }

        /// Drop retained text buffers once SAPI has finished speaking them.
        fn release_finished(&mut self) {
            if self.keep_alive.is_empty() {
                return;
            }
            let mut status = SPVOICESTATUS::default();
            let mut bookmark = PWSTR::null();
            // SAFETY: both out-pointers are valid; a returned bookmark string
            // is CoTaskMem-allocated and freed right away.
            let queried = unsafe { self.voice.GetStatus(&mut status, &mut bookmark) };
            if !bookmark.is_null() {
                // SAFETY: SAPI allocated the bookmark with CoTaskMemAlloc.
                unsafe { CoTaskMemFree(Some(bookmark.0 as *const _)) };
            }
            if queried.is_ok() && status.dwRunningState & (SPRS_IS_SPEAKING.0 as u32) == 0 {
                self.keep_alive.clear();
            }
        }

        /// Point the voice at the voice matching `hint`; returns its label.
        /// An unknown or unusable voice falls back to the Windows default.
        fn select(&mut self, hint: &str) -> String {
            let wanted = hint.trim().to_lowercase();
            if self.selected.as_deref() == Some(wanted.as_str()) && !self.label.is_empty() {
                return self.label.clone();
            }
            let label = if wanted.is_empty() {
                self.use_default()
            } else {
                let catalog = catalog();
                let entries: Vec<VoiceEntry> = catalog.iter().map(|(entry, _)| entry.clone()).collect();
                match portable::pick_voice(&entries, &wanted) {
                    Some(index) => {
                        let (entry, token) = &catalog[index];
                        // SAFETY: the token was created on this thread.
                        match unsafe { self.voice.SetVoice(token) } {
                            Ok(()) => entry.label().to_string(),
                            Err(err) => {
                                tracing::warn!("SAPI could not use voice `{}`: {err}", entry.label());
                                format!("{} (\"{}\" is not usable by SAPI)", self.use_default(), entry.label())
                            }
                        }
                    }
                    None => format!("{} (no installed voice matches \"{}\")", self.use_default(), hint.trim()),
                }
            };
            self.selected = Some(wanted);
            self.label = label.clone();
            label
        }

        /// Switch back to the Windows default voice and describe it.
        fn use_default(&self) -> String {
            // SAFETY: a NULL token selects the default voice of the SAPI category.
            let _ = unsafe { self.voice.SetVoice(None::<&ISpObjectToken>) };
            // SAFETY: GetVoice returns the token currently used by this voice.
            let current = unsafe { self.voice.GetVoice() }.ok();
            current
                .map(|token| describe(&token, false))
                .map(|entry| entry.label().to_string())
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| "the default Windows voice".to_string())
        }
    }

    /// Render NUL-terminated `wide` text into a memory stream and return the
    /// raw PCM bytes.
    fn render(voice: &ISpVoice, wide: &[u16], format: &WAVEFORMATEX) -> windows::core::Result<Vec<u8>> {
        // SAFETY: COM objects are created and used on the calling worker
        // thread; `wide`, `format` and the output buffer outlive every call
        // that receives a pointer to them, and reads stay inside `bytes`.
        unsafe {
            let memory: IStream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
            let stream: ISpStream = CoCreateInstance(&SpStream, None::<&IUnknown>, CLSCTX_ALL)?;
            stream.SetBaseStream(&memory, &SPDFID_WAVEFORMATEX, format)?;
            voice.SetOutput(&stream, false)?;
            let spoken = voice.Speak(PCWSTR(wide.as_ptr()), (SPF_DEFAULT.0 | SPF_IS_NOT_XML.0) as u32, None);
            let _ = stream.Close();
            spoken?;
            let mut stat = STATSTG::default();
            memory.Stat(&mut stat, STATFLAG_NONAME)?;
            let len = usize::try_from(stat.cbSize).unwrap_or(usize::MAX).min(MAX_RENDER_BYTES);
            memory.Seek(0, STREAM_SEEK_SET, None)?;
            let mut bytes = vec![0u8; len];
            let mut filled = 0usize;
            while filled < len {
                let mut read = 0u32;
                let chunk = u32::try_from(len - filled).unwrap_or(u32::MAX).min(1 << 20);
                memory.Read(bytes.as_mut_ptr().add(filled).cast(), chunk, Some(&mut read as *mut u32)).ok()?;
                if read == 0 {
                    break;
                }
                filled += read as usize;
            }
            bytes.truncate(filled);
            Ok(bytes)
        }
    }

    /// Every installed voice with its token: desktop voices, then OneCore.
    fn catalog() -> Vec<(VoiceEntry, ISpObjectToken)> {
        let mut found = Vec::new();
        for (category, onecore) in [(SPCAT_VOICES, false), (ONECORE_VOICES, true)] {
            if let Err(err) = collect(category, onecore, &mut found) {
                tracing::debug!("SAPI voice category {} unavailable: {err}", if onecore { "OneCore" } else { "desktop" });
            }
        }
        found
    }

    fn collect(category_id: PCWSTR, onecore: bool, found: &mut Vec<(VoiceEntry, ISpObjectToken)>) -> windows::core::Result<()> {
        // SAFETY: COM objects are created and used on the calling worker
        // thread; `category_id` is a static NUL-terminated string.
        unsafe {
            let category: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None::<&IUnknown>, CLSCTX_ALL)?;
            category.SetId(category_id, false)?;
            let tokens = category.EnumTokens(PCWSTR::null(), PCWSTR::null())?;
            let mut count = 0u32;
            tokens.GetCount(&mut count)?;
            for index in 0..count {
                let Ok(token) = tokens.Item(index) else { continue };
                let entry = describe(&token, onecore);
                if entry.description.is_empty() && entry.name.is_empty() {
                    continue;
                }
                if found.iter().any(|(known, _)| known.description == entry.description && known.onecore == entry.onecore) {
                    continue;
                }
                found.push((entry, token));
            }
            Ok(())
        }
    }

    /// Read description and attributes from a voice token.
    fn describe(token: &ISpObjectToken, onecore: bool) -> VoiceEntry {
        let mut entry = VoiceEntry { onecore, ..VoiceEntry::default() };
        entry.description = read_string(token, PCWSTR::null()).unwrap_or_default();
        // SAFETY: the token is a live COM object owned by the calling thread.
        if let Ok(attributes) = unsafe { token.OpenKey(w!("Attributes")) } {
            entry.name = read_string(&attributes, w!("Name")).unwrap_or_default();
            entry.gender = read_string(&attributes, w!("Gender")).unwrap_or_default();
            entry.language = read_string(&attributes, w!("Language")).unwrap_or_default();
        }
        entry
    }

    /// A string value of a SAPI data key (`PCWSTR::null()`: the default value).
    fn read_string(key: &ISpDataKey, name: PCWSTR) -> Option<String> {
        // SAFETY: `name` is NULL or a static NUL-terminated string;
        // GetStringValue returns a CoTaskMem string that we own and free.
        unsafe {
            let value = key.GetStringValue(name).ok()?;
            if value.is_null() {
                return None;
            }
            let text = value.to_string().ok();
            CoTaskMemFree(Some(value.0 as *const _));
            text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
        }
    }

    fn to_wide(text: &str) -> Vec<u16> {
        text.encode_utf16().filter(|&unit| unit != 0).chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::portable::*;

    fn voice(description: &str, name: &str, gender: &str, language: &str, onecore: bool) -> VoiceEntry {
        VoiceEntry { description: description.into(), name: name.into(), gender: gender.into(), language: language.into(), onecore }
    }

    fn catalogue() -> Vec<VoiceEntry> {
        vec![
            voice("Microsoft David Desktop - English (United States)", "Microsoft David Desktop", "Male", "409", false),
            voice("Microsoft Zira Desktop - English (United States)", "Microsoft Zira Desktop", "Female", "409", false),
            voice("Microsoft David - English (United States)", "Microsoft David", "Male", "409", true),
            voice("Microsoft George - English (United Kingdom)", "Microsoft George", "Male", "809", true),
            voice("Microsoft Hazel - English (United Kingdom)", "Microsoft Hazel", "Female", "809", true),
            voice("Microsoft Heera - English (India)", "Microsoft Heera", "Female", "4009", true),
        ]
    }

    #[test]
    fn voice_hints_pick_the_expected_voice() {
        let voices = catalogue();
        assert_eq!(pick_voice(&voices, ""), None);
        assert_eq!(pick_voice(&voices, "   "), None);
        // Substring of a name: desktop voice preferred over the OneCore twin.
        assert_eq!(pick_voice(&voices, "david"), Some(0));
        assert_eq!(pick_voice(&voices, "ZIRA"), Some(1));
        // Exact name of the OneCore voice wins over substring matches.
        assert_eq!(pick_voice(&voices, "Microsoft David"), Some(2));
        // Words + gender + language.
        assert_eq!(pick_voice(&voices, "british male"), Some(3));
        assert_eq!(pick_voice(&voices, "british female"), Some(4));
        assert_eq!(pick_voice(&voices, "indian female"), Some(5));
        assert_eq!(pick_voice(&voices, "american female"), Some(1));
        // "female" must not match a male voice through the substring "male".
        assert_eq!(pick_voice(&voices, "george female"), None);
        assert_eq!(pick_voice(&voices, "klingon"), None);
        assert_eq!(pick_voice(&[], "david"), None);
    }

    #[test]
    fn short_language_and_gender_hints_are_words_not_letters() {
        let mut voices = vec![
            voice("Microsoft Catherine - English (Australia)", "Microsoft Catherine", "Female", "c09", true),
            voice("Microsoft Hedda Desktop - German", "Microsoft Hedda Desktop", "Female", "407", false),
        ];
        voices.extend(catalogue());
        assert_eq!(pick_voice(&voices, "us"), Some(2));
        assert_eq!(pick_voice(&voices, "man"), Some(2));
        assert_eq!(pick_voice(&voices, "german"), Some(1));
        assert_eq!(pick_voice(&voices, "australia"), Some(0));
    }

    #[test]
    fn calculations_comparisons_and_paths_keep_their_meaning() {
        assert_eq!(clean_for_speech("5*3 = 15"), "5 times 3 = 15");
        assert_eq!(clean_for_speech("2 * 3 is **6**"), "2 times 3 is 6");
        assert_eq!(clean_for_speech("*2* 3 apples"), "2 3 apples");
        assert_eq!(clean_for_speech("2^10"), "2 to the power of 10");
        assert_eq!(clean_for_speech("disk space < 5 GB"), "disk space less than 5 GB");
        assert_eq!(clean_for_speech("7 > 5, says *he*"), "7 greater than 5, says he");
        assert_eq!(clean_for_speech(r"C:\Users\me"), "C: Users me");
    }

    #[test]
    fn a_fence_closed_on_its_own_line_does_not_swallow_the_rest() {
        assert_eq!(clean_for_speech("```ipconfig /all```\nThen restart the router."), "The code is on screen. Then restart the router.");
        assert_eq!(clean_for_speech("```\na\n```\nDone."), "The code is on screen. Done.");
    }

    #[test]
    fn labels_prefer_the_description() {
        let v = voice("Microsoft David Desktop - English (United States)", "Microsoft David Desktop", "Male", "409", false);
        assert_eq!(v.label(), "Microsoft David Desktop - English (United States)");
        let bare = voice("", "Microsoft Mark", "Male", "409", true);
        assert_eq!(bare.label(), "Microsoft Mark");
    }

    #[test]
    fn markdown_is_cleaned_for_speech() {
        let text = "# Status\n- **CPU** at 12%\n- Memory: `4.1 GB` used\n\nSee [the docs](https://example.com/docs) or https://www.github.com/rust-lang/rust.";
        let spoken = clean_for_speech(text);
        assert_eq!(spoken, "Status. CPU at 12%. Memory: 4.1 GB used. See the docs or github.com.");
    }

    #[test]
    fn code_blocks_tables_and_symbols_are_handled() {
        let text = "Here you go:\n```rust\nfn main() {}\n```\n| App | CPU |\n|---|---|\n| code | 3% |\nsnake_case & more -> done 🚀\u{0}";
        let spoken = clean_for_speech(text);
        assert_eq!(spoken, "Here you go: The code is on screen. App, CPU. code, 3%. snake case and more to done");
        assert!(!spoken.contains('\0'));
        assert!(!spoken.contains('<') && !spoken.contains('>'));
    }

    #[test]
    fn plain_sentences_pass_through() {
        assert_eq!(clean_for_speech("Good evening, sir. Systems online."), "Good evening, sir. Systems online.");
        assert_eq!(clean_for_speech("  \n\n  "), "");
        assert_eq!(clean_for_speech("line one\nline two!"), "line one. line two!");
    }

    #[test]
    fn long_text_is_capped_at_a_boundary() {
        let sentence = "This is a sentence that keeps going. ";
        let long = sentence.repeat(400);
        let capped = clean_for_speech(&long);
        assert!(capped.chars().count() <= MAX_SPEECH_CHARS);
        assert!(capped.ends_with('.'));
        let words = "word ".repeat(10);
        assert_eq!(cap_length(words.trim().to_string(), 12), "word word.");
        assert_eq!(cap_length("short".into(), 12), "short");
        assert_eq!(cap_length("abcdefghijklmnop".into(), 5), "abcde");
    }

    #[test]
    fn pcm16_converts_to_unit_floats() {
        let bytes = [0x00, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x00, 0x40, 0x01];
        let samples = pcm16le_to_f32(&bytes);
        assert_eq!(samples.len(), 4);
        assert_eq!(samples[0], 0.0);
        assert!((samples[1] - 32767.0 / 32768.0).abs() < 1e-6);
        assert_eq!(samples[2], -1.0);
        assert_eq!(samples[3], 0.5);
    }

    #[test]
    fn synthesis_timeouts_scale_and_cap() {
        assert_eq!(synth_timeout(0).as_secs(), 20);
        assert_eq!(synth_timeout(400).as_secs(), 30);
        assert_eq!(synth_timeout(10_000_000).as_secs(), 300);
    }
}
