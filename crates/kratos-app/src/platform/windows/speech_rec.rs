//! Zero-setup voice input through the speech recognizer built into Windows
//! (`Windows.Media.SpeechRecognition`): continuous dictation on its own
//! multithreaded-apartment thread, reporting partial hypotheses and finished
//! utterances to the voice engine's `SystemStt` route (route label
//! `windows_speech`). No key, no server, no download.
//!
//! The dictation grammar needs the system's "Online speech recognition"
//! privacy switch and a speech language; [`status`] checks both up front so
//! the HUD and `kratos doctor` can say exactly how to enable it, and every
//! WinRT failure is translated into the setting to change ([`hint_for`]).
//!
//! The pure helpers compile everywhere (tested on Linux through `#[path]`);
//! the WinRT code is behind `#[cfg(windows)]`.

#![cfg_attr(not(windows), allow(dead_code))]

/// Route label of this recognizer.
pub const ENGINE: &str = "windows_speech";

/// Where the dictation privacy switch lives.
pub const PRIVACY_HINT: &str = "turn on Settings › Privacy & security › Speech › Online speech recognition, then press the mic again";
/// Where speech languages are installed.
pub const LANGUAGE_HINT: &str =
    "add a speech language: Settings › Time & language › Speech › Manage voices / speech language (e.g. English (United States))";
/// Where desktop apps get the microphone.
pub const MICROPHONE_HINT: &str =
    "allow the microphone: Settings › Privacy & security › Microphone › Let desktop apps access your microphone";

/// `SPERR_SPEECH_PRIVACY_POLICY_NOT_ACCEPTED`.
pub const HR_PRIVACY: u32 = 0x8004_5509;
/// `SPERR_NOT_FOUND`: no recognizer for the language is installed.
pub const HR_LANGUAGE: u32 = 0x8004_503A;
/// `SPERR_UNSUPPORTED_LANG`.
pub const HR_LANGUAGE_UNSUPPORTED: u32 = 0x8004_5059;
/// `E_ACCESSDENIED` (microphone blocked).
pub const HR_ACCESS_DENIED: u32 = 0x8007_0005;
/// Seen when no capture device is there (not listed in `sperror.h`).
pub const HR_NO_AUDIO: u32 = 0x8004_5508;
/// `SPERR_AUDIO_NOT_FOUND`.
pub const HR_AUDIO_NOT_FOUND: u32 = 0x8004_5078;

/// An actionable message for a WinRT failure code.
pub fn hint_for(code: u32, message: &str) -> String {
    match code {
        HR_PRIVACY => format!("Windows speech needs online speech recognition — {PRIVACY_HINT}"),
        HR_LANGUAGE | HR_LANGUAGE_UNSUPPORTED => format!("no Windows speech language is installed — {LANGUAGE_HINT}"),
        HR_ACCESS_DENIED => format!("Windows blocked the microphone — {MICROPHONE_HINT}"),
        HR_NO_AUDIO | HR_AUDIO_NOT_FOUND => {
            "no microphone found — plug one in or pick it under Settings › System › Sound › Input".to_string()
        }
        _ => {
            let message = message.trim();
            if message.is_empty() {
                format!("speech recognition failed (0x{code:08X})")
            } else {
                format!("{message} (0x{code:08X})")
            }
        }
    }
}

/// Both tags name the same language, whatever the country (`en` and `en-US`).
pub fn same_language(a: &str, b: &str) -> bool {
    let primary = |tag: &str| tag.trim().split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
    !primary(a).is_empty() && primary(a) == primary(b)
}

/// `SpeechRecognitionResultStatus` of a compilation or a finished session, as text
/// (`None` = success).
pub fn status_problem(status: i32) -> Option<String> {
    Some(match status {
        0 => return None,
        1 => format!("the speech language does not support dictation — {LANGUAGE_HINT}"),
        2 | 3 => "the dictation grammar failed to compile".to_string(),
        4 => "audio quality was too poor to recognize speech".to_string(),
        5 => "the session was cancelled".to_string(),
        6 => "Windows speech stopped for an unknown reason".to_string(),
        7 => "recognition timed out (nothing was heard)".to_string(),
        8 => "the session stopped after a long pause".to_string(),
        9 => "network trouble reached the speech service".to_string(),
        // the privacy switch is no status: it arrives as [`HR_PRIVACY`]
        10 => "the microphone is unavailable".to_string(),
        other => format!("recognition failed (status {other})"),
    })
}

/// Whether starting the recognizer again can help. Privacy switches, languages
/// and a blocked microphone need the user; the rest (network, a device that
/// dropped out, a quiet session that ended) passes.
pub fn is_temporary(problem: &str) -> bool {
    ![PRIVACY_HINT, LANGUAGE_HINT, MICROPHONE_HINT].iter().any(|hint| problem.contains(hint))
}

/// Reading of `HKCU\Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy\HasAccepted`:
/// `Some(1)` accepted, `Some(0)` declined, `None` never answered (also off).
pub fn privacy_accepted(value: Option<u32>) -> bool {
    value == Some(1)
}

/// Results with `SpeechRecognitionConfidence::Rejected` (3) are noise, not words.
pub fn accept_result(status: i32, confidence: i32, text: &str) -> bool {
    status == 0 && confidence != 3 && !text.trim().is_empty()
}

#[cfg(windows)]
pub use imp::{start, status};

#[cfg(windows)]
mod imp {
    use super::*;
    use kratos_voice::{SystemSttEvent, SystemSttGuard, SystemSttSink};
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows::core::HSTRING;
    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Globalization::Language;
    use windows::Media::SpeechRecognition::{
        SpeechContinuousRecognitionCompletedEventArgs, SpeechContinuousRecognitionResultGeneratedEventArgs,
        SpeechContinuousRecognitionSession, SpeechRecognitionHypothesisGeneratedEventArgs, SpeechRecognitionScenario,
        SpeechRecognitionTopicConstraint, SpeechRecognizer,
    };

    /// Bound for WinRT start-up calls (compile, start, stop).
    const STEP_TIMEOUT: Duration = Duration::from_secs(10);
    /// How long `status` waits for its probe thread.
    const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

    fn describe(e: &windows::core::Error) -> String {
        hint_for(e.code().0 as u32, &e.message())
    }

    /// COM multithreaded apartment for this thread, released on drop.
    struct Mta(bool);

    impl Mta {
        fn enter() -> Self {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
            // SAFETY: called at the start of a thread this module created; a
            // successful call (S_OK or S_FALSE) is balanced in `Drop`.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            Self(hr.is_ok())
        }
    }

    impl Drop for Mta {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: balances the successful `CoInitializeEx` on this thread.
                unsafe { windows::Win32::System::Com::CoUninitialize() };
            }
        }
    }

    /// Poll a WinRT async operation/action until it completes or `deadline` passes.
    macro_rules! wait_async {
        ($op:expr, $deadline:expr) => {{
            let op = $op;
            let mut nap = Duration::from_millis(1);
            loop {
                match op.Status() {
                    // AsyncStatus: 0 Started, 1 Completed, 2 Canceled, 3 Error.
                    Ok(s) if s.0 == 0 => {
                        if Instant::now() >= $deadline {
                            let _ = op.Cancel();
                            break Err("Windows speech did not respond in time".to_string());
                        }
                        std::thread::sleep(nap);
                        nap = (nap * 2).min(Duration::from_millis(16));
                    }
                    Ok(s) if s.0 == 2 => break Err("Windows speech start-up was cancelled".to_string()),
                    Ok(_) => break op.GetResults().map_err(|e| describe(&e)),
                    Err(e) => break Err(describe(&e)),
                }
            }
        }};
    }

    fn read_privacy_flag() -> Option<u32> {
        use crate::platform::logic::wide;
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        let key = wide(r"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy");
        let name = wide("HasAccepted");
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call;
        // `value`/`size` describe a writable 4-byte buffer for a REG_DWORD.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        (status == 0).then_some(value)
    }

    fn probe() -> Result<String, String> {
        let _mta = Mta::enter();
        let language = SpeechRecognizer::SystemSpeechLanguage().map_err(|_| format!("no Windows speech language — {LANGUAGE_HINT}"))?;
        let tag = language.LanguageTag().map(|t| t.to_string()).unwrap_or_default();
        if let Ok(list) = SpeechRecognizer::SupportedTopicLanguages() {
            let supported = list.into_iter().any(|l| l.LanguageTag().map(|t| t.to_string().eq_ignore_ascii_case(&tag)).unwrap_or(false));
            if !supported {
                return Err(format!("the Windows speech language {tag} has no dictation support — {LANGUAGE_HINT}"));
            }
        }
        if !privacy_accepted(read_privacy_flag()) {
            return Err(format!("Windows speech needs online speech recognition — {PRIVACY_HINT}"));
        }
        Ok(tag)
    }

    /// `Ok(language tag)` when dictation can start, `Err(how to enable it)` otherwise.
    pub fn status() -> Result<String, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new().name("kratos-speech-probe".into()).spawn(move || {
            let _ = tx.send(probe());
        });
        if let Err(e) = spawned {
            return Err(format!("cannot start the speech probe thread: {e}"));
        }
        rx.recv_timeout(PROBE_TIMEOUT).unwrap_or_else(|_| Err("Windows speech did not answer".into()))
    }

    fn ended(problem: String) -> SystemSttEvent {
        if is_temporary(&problem) {
            SystemSttEvent::Lost(problem)
        } else {
            SystemSttEvent::Failed(problem)
        }
    }

    /// Stops listening when dropped; what was already said is still reported.
    struct Session {
        _stop: mpsc::Sender<()>,
    }

    /// Start continuous dictation on its own thread; returns at once. Events
    /// (Ready / Partial / Final / Failed) arrive through `events`.
    pub fn start(language: &str, events: SystemSttSink) -> Result<SystemSttGuard, String> {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let language = language.trim().to_string();
        let events: Arc<SystemSttSink> = Arc::new(events);
        std::thread::Builder::new()
            .name("kratos-speech-rec".into())
            .spawn(move || {
                let _mta = Mta::enter();
                if let Err(e) = run(&language, events.clone(), stop_rx) {
                    events(ended(e));
                }
            })
            .map_err(|e| format!("cannot start the speech thread: {e}"))?;
        Ok(Box::new(Session { _stop: stop_tx }))
    }

    fn recognizer(language: &str) -> Result<SpeechRecognizer, String> {
        if language.is_empty() || language.eq_ignore_ascii_case("auto") {
            return SpeechRecognizer::new().map_err(|e| describe(&e));
        }
        if let Ok(r) = Language::CreateLanguage(&HSTRING::from(language)).and_then(|lang| SpeechRecognizer::Create(&lang)) {
            return Ok(r);
        }
        // "en" stands for whichever English is installed, but never for another
        // language: that one would turn what was said into wrong commands
        let system = SpeechRecognizer::SystemSpeechLanguage().ok();
        let installed = SpeechRecognizer::SupportedTopicLanguages().ok().into_iter().flatten();
        let fits = |l: &Language| l.LanguageTag().is_ok_and(|tag| same_language(&tag.to_string(), language));
        for lang in system.into_iter().chain(installed).filter(fits) {
            if let Ok(r) = SpeechRecognizer::Create(&lang) {
                tracing::info!(configured = language, "Windows speech uses the installed variant of the configured language");
                return Ok(r);
            }
        }
        tracing::warn!(configured = language, "no Windows speech language is installed for [general].language");
        Err(hint_for(HR_LANGUAGE, ""))
    }

    fn run(language: &str, events: Arc<SystemSttSink>, stop: mpsc::Receiver<()>) -> Result<(), String> {
        let recognizer = recognizer(language)?;
        let dictation = SpeechRecognitionTopicConstraint::Create(SpeechRecognitionScenario::Dictation, &HSTRING::from("dictation"))
            .map_err(|e| describe(&e))?;
        let constraints = recognizer.Constraints().map_err(|e| describe(&e))?;
        constraints.Append(&dictation).map_err(|e| describe(&e))?;
        let compiled = wait_async!(recognizer.CompileConstraintsAsync().map_err(|e| describe(&e))?, Instant::now() + STEP_TIMEOUT)?;
        if let Some(problem) = compiled.Status().ok().and_then(|s| status_problem(s.0)) {
            return Err(problem);
        }
        if let Ok(timeouts) = recognizer.Timeouts() {
            // a short end-of-speech pause finishes an utterance
            let _ = timeouts.SetEndSilenceTimeout(TimeSpan { Duration: 7_000_000 });
        }
        let session: SpeechContinuousRecognitionSession = recognizer.ContinuousRecognitionSession().map_err(|e| describe(&e))?;
        // continuous listening must not end on its own after a quiet minute
        let _ = session.SetAutoStopSilenceTimeout(TimeSpan { Duration: 36_000_000_000 });

        let partial = events.clone();
        let hyp_token = recognizer
            .HypothesisGenerated(&TypedEventHandler::<SpeechRecognizer, SpeechRecognitionHypothesisGeneratedEventArgs>::new(
                move |_, args| {
                    if let Some(text) = args.as_ref().and_then(|a| a.Hypothesis().ok()).and_then(|h| h.Text().ok()) {
                        let text = text.to_string();
                        if !text.trim().is_empty() {
                            partial(SystemSttEvent::Partial(text));
                        }
                    }
                    Ok(())
                },
            ))
            .map_err(|e| describe(&e))?;
        let finals = events.clone();
        let result_token = session
            .ResultGenerated(
                &TypedEventHandler::<SpeechContinuousRecognitionSession, SpeechContinuousRecognitionResultGeneratedEventArgs>::new(
                    move |_, args| {
                        if let Some(result) = args.as_ref().and_then(|a| a.Result().ok()) {
                            let status = result.Status().map(|s| s.0).unwrap_or(-1);
                            let confidence = result.Confidence().map(|c| c.0).unwrap_or(3);
                            let text = result.Text().map(|t| t.to_string()).unwrap_or_default();
                            if accept_result(status, confidence, &text) {
                                finals(SystemSttEvent::Final(text));
                            }
                        }
                        Ok(())
                    },
                ),
            )
            .map_err(|e| describe(&e))?;
        let done = events.clone();
        let completed_token = session
            .Completed(&TypedEventHandler::<SpeechContinuousRecognitionSession, SpeechContinuousRecognitionCompletedEventArgs>::new(
                move |_, args| {
                    let status = args.as_ref().and_then(|a| a.Status().ok()).map(|s| s.0).unwrap_or(0);
                    // our own stop removes this handler first, so every end seen here is one nobody asked for
                    done(ended(status_problem(status).unwrap_or_else(|| "the session ended by itself".to_string())));
                    Ok(())
                },
            ))
            .map_err(|e| describe(&e))?;

        let started = session.StartAsync().map_err(|e| describe(&e)).and_then(|op| wait_async!(op, Instant::now() + STEP_TIMEOUT));
        if let Err(e) = started {
            let _ = recognizer.RemoveHypothesisGenerated(hyp_token);
            let _ = session.RemoveResultGenerated(result_token);
            let _ = session.RemoveCompleted(completed_token);
            return Err(e);
        }
        events(SystemSttEvent::Ready);
        // Park until the guard is dropped (the sender disconnects).
        let _ = stop.recv();
        let _ = session.RemoveCompleted(completed_token);
        // StopAsync finishes the words already heard: their result still has to arrive
        if let Ok(op) = session.StopAsync() {
            let stopped: Result<(), String> = wait_async!(op, Instant::now() + Duration::from_secs(2));
            if stopped.is_err() {
                if let Ok(op) = session.CancelAsync() {
                    let _: Result<(), String> = wait_async!(op, Instant::now() + Duration::from_secs(1));
                }
            }
        }
        let _ = session.RemoveResultGenerated(result_token);
        let _ = recognizer.RemoveHypothesisGenerated(hyp_token);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_name_the_setting_to_change() {
        assert!(hint_for(HR_PRIVACY, "").contains("Online speech recognition"));
        assert!(hint_for(HR_LANGUAGE, "").contains("Time & language › Speech"));
        assert!(hint_for(HR_ACCESS_DENIED, "").contains("Microphone"));
        assert_eq!(hint_for(0x8000_4005, "Unspecified error"), "Unspecified error (0x80004005)");
        assert!(status_problem(0).is_none());
        // SpeechRecognitionResultStatus in windows.media.speechrecognition.idl
        assert!(status_problem(7).unwrap().contains("timed out"));
        assert!(status_problem(8).unwrap().contains("long pause"));
        assert!(status_problem(9).unwrap().contains("network"));
        assert!(status_problem(10).unwrap().contains("microphone is unavailable"));
        assert_eq!(hint_for(HR_LANGUAGE_UNSUPPORTED, ""), hint_for(HR_LANGUAGE, ""));
        assert_eq!(hint_for(HR_AUDIO_NOT_FOUND, ""), hint_for(HR_NO_AUDIO, ""));
        assert!(status_problem(1).unwrap().contains("speech language"));
        for passing in [4, 5, 6, 7, 8, 9, 10] {
            assert!(is_temporary(&status_problem(passing).unwrap()), "status {passing}");
        }
        for lasting in [hint_for(HR_PRIVACY, ""), hint_for(HR_LANGUAGE, ""), hint_for(HR_ACCESS_DENIED, ""), status_problem(1).unwrap()] {
            assert!(!is_temporary(&lasting), "{lasting}");
        }
    }

    #[test]
    fn a_configured_language_is_never_replaced_by_another_one() {
        assert!(same_language("en", "en-US") && same_language("hi-IN", "hi"));
        assert!(!same_language("hi-IN", "en-IN"));
        assert!(!same_language("", ""));
    }

    #[test]
    fn privacy_flag_and_result_filtering() {
        assert!(privacy_accepted(Some(1)));
        assert!(!privacy_accepted(Some(0)));
        assert!(!privacy_accepted(None));
        assert!(accept_result(0, 0, "open notepad"));
        assert!(!accept_result(0, 3, "mumble"), "rejected confidence is noise");
        assert!(!accept_result(6, 0, "x"));
        assert!(!accept_result(0, 1, "  "));
        assert_eq!(ENGINE, "windows_speech");
    }
}
