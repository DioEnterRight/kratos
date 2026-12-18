//! Speech synthesis through SAPI 5 (`SAPI.SpVoice`), the voice engine built
//! into Windows 11. The `windows` crate carries the COM declarations.

use kratos_core::{KratosError, Result};
use windows::core::{IUnknown, PCWSTR};
use windows::Win32::Media::Speech::{ISpVoice, SpVoice, SPF_ASYNC, SPF_IS_NOT_XML};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};

/// Speak `text` with the user's default Windows voice. Returns once the
/// utterance has been queued, so the caller is never blocked while speaking.
pub fn speak(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(KratosError::Denied("nothing to speak".into()));
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);

    // SAFETY: COM is initialised on this thread for the duration of the call;
    // SpVoice is the in-process SAPI 5 voice COM class registered by Windows.
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // `RPC_E_CHANGED_MODE` means COM was already initialised in another
        // mode on this thread; SAPI still works, so only successful calls are
        // balanced with CoUninitialize.
        let must_uninit = init.is_ok();
        let voice: std::result::Result<ISpVoice, _> = CoCreateInstance(&SpVoice, None::<&IUnknown>, CLSCTX_ALL);
        let outcome = match voice {
            Ok(voice) => {
                let flags = (SPF_IS_NOT_XML.0 | SPF_ASYNC.0) as u32;
                match voice.Speak(PCWSTR(wide.as_ptr()), flags, None) {
                    Ok(()) => Ok(format!("speaking {} characters with the Windows voice", text.chars().count())),
                    Err(err) => Err(KratosError::Backend(format!("SAPI Speak failed: {err}"))),
                }
            }
            Err(err) => Err(KratosError::NotConfigured(format!(
                "SAPI voice is not available on this system (install a speech voice in Windows Settings): {err}"
            ))),
        };
        if must_uninit {
            CoUninitialize();
        }
        outcome
    }
}
