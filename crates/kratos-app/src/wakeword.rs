//! Wake word, app side: the template file, the enrollment session the HUD
//! sheet drives, the engine settings and the doctor line.
//!
//! `%APPDATA%\Kratos\wakeword.bin` holds the owner's wake phrase templates
//! (MFCC frames, not audio). On Windows it is sealed with DPAPI for the
//! current user like the voiceprint. Enrollment audio stays in memory, is
//! overwritten after training and never touches the disk or the network.

use crate::platform;
use crate::runtime::KratosRuntime;
use kratos_core::voicelock::{EnrollPhase, EnrollStep, VoiceLockView, WAKE_TAKES};
use kratos_core::{EventBus, HealthCheck, KratosConfig, KratosEvent, ToastLevel};
use kratos_voice::wake::{WakeModel, WakeSensitivity};
use kratos_voice::wake_enroll::{WakeEnrollSink, WakeEnrollUpdate, WakeEnrollmentSession};
use kratos_voice::WakeConfig;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

/// File name under the data folder.
pub const FILE_NAME: &str = "wakeword.bin";
const HEADER: &[u8; 4] = b"KWK1";
const SEALED: u8 = b'D';
const PLAIN: u8 = b'P';

pub fn wakeword_path() -> PathBuf {
    kratos_core::config::user_data_dir().join(FILE_NAME)
}

/// A wake word is enrolled and opens on this PC.
pub fn exists() -> bool {
    matches!(load_from(&wakeword_path()), Ok(Some(_)))
}

/// Write `model` to `path` (DPAPI-sealed where available) through a temporary file.
pub fn save_to(path: &Path, model: &WakeModel) -> Result<(), String> {
    let plain = model.to_bytes();
    let (mode, payload) = match platform::protect_local(&plain) {
        Some(Ok(sealed)) => (SEALED, sealed),
        Some(Err(e)) => return Err(format!("cannot seal the wake word: {e}")),
        None => (PLAIN, plain),
    };
    let mut bytes = Vec::with_capacity(payload.len() + 5);
    bytes.extend_from_slice(HEADER);
    bytes.push(mode);
    bytes.extend_from_slice(&payload);
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("bin.saving");
    std::fs::write(&tmp, &bytes).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

/// Read the templates at `path` (`Ok(None)` when none are enrolled).
pub fn load_from(path: &Path) -> Result<Option<WakeModel>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    if bytes.len() < 5 || &bytes[..4] != HEADER {
        return Err(format!("{} is not a KRATOS wake word file; enroll the wake word again", path.display()));
    }
    let plain = match bytes[4] {
        SEALED => platform::unprotect_local(&bytes[5..]).map_err(|e| format!("cannot open the wake word: {e}"))?,
        PLAIN => bytes[5..].to_vec(),
        other => return Err(format!("unknown wake word storage mode {other}")),
    };
    WakeModel::from_bytes(&plain).map(Some)
}

pub fn delete_at(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot delete {}: {e}", path.display())),
    }
}

/// What the voice engine needs when `voice_mode = "wake_word"` and templates load.
pub fn wake_settings(cfg: &KratosConfig) -> Option<WakeConfig> {
    if cfg.voice.voice_mode != "wake_word" {
        return None;
    }
    match load_from(&wakeword_path()) {
        Ok(Some(model)) => {
            if !model.phrase.eq_ignore_ascii_case(cfg.general.wake_word.trim()) {
                tracing::warn!(enrolled = %model.phrase, configured = %cfg.general.wake_word, "the wake word was enrolled with another phrase; it still listens for the enrolled one");
            }
            Some(WakeConfig {
                model: Arc::new(model),
                sensitivity: WakeSensitivity::parse(&cfg.voice.wake_sensitivity).unwrap_or_default(),
            })
        }
        Ok(None) => {
            tracing::warn!("voice_mode = wake_word but no wake word is enrolled; listening falls back to push-to-talk");
            None
        }
        Err(e) => {
            tracing::warn!("voice_mode = wake_word but the wake word cannot be used: {e}");
            None
        }
    }
}

const VOICE_OFF: &str = "voice is off in kratos.toml ([voice] enabled = false), so nothing listens";

/// The doctor line.
pub fn doctor_check(cfg: &KratosConfig, path: &Path) -> HealthCheck {
    let on = cfg.voice.voice_mode == "wake_word";
    // the lock needs a voiceprint that opens; without one every speaker is accepted
    let locked =
        cfg.voice.voice_lock && matches!(crate::voicelock::load_from(&path.with_file_name(crate::voicelock::FILE_NAME)), Ok(Some(_)));
    let lock = if locked { " · owner voice required" } else { "" };
    match (on, load_from(path)) {
        (true, Ok(Some(m))) if !cfg.voice.enabled => {
            HealthCheck::warn("wake_word", "Wake word", format!("\"{}\" enrolled, but {VOICE_OFF}", m.phrase))
        }
        (true, Ok(Some(m))) => HealthCheck::ok(
            "wake_word",
            "Wake word",
            format!(
                "on · \"{}\" · {} · {} takes{lock} · on-device, nothing is sent until it is heard",
                m.phrase,
                cfg.voice.wake_sensitivity,
                m.takes()
            ),
        ),
        (true, Ok(None)) => HealthCheck::warn(
            "wake_word",
            "Wake word",
            "voice_mode = wake_word but no wake word is enrolled: push-to-talk only (Settings › Wake & startup › Enroll)",
        ),
        (true, Err(e)) => HealthCheck::warn("wake_word", "Wake word", format!("on, but {e}: push-to-talk only")),
        (false, Ok(Some(m))) => HealthCheck::ok("wake_word", "Wake word", format!("off · \"{}\" enrolled", m.phrase)),
        (false, Ok(None)) => HealthCheck::ok("wake_word", "Wake word", "off (Settings › Wake & startup to enroll)"),
        (false, Err(e)) => HealthCheck::warn("wake_word", "Wake word", format!("off · wake word file unreadable: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Enrollment
// ---------------------------------------------------------------------------

static SESSION: Mutex<Option<WakeEnrollmentSession>> = Mutex::new(None);

/// A wake word enrollment owns the microphone.
pub fn enrolling() -> bool {
    SESSION.lock().map(|s| s.as_ref().is_some_and(|x| !x.is_finished())).unwrap_or(false)
}

fn emit(bus: &EventBus, view: VoiceLockView) {
    bus.emit(KratosEvent::VoiceLock { view });
}

/// Enrollment ended and nothing new was trained: the spotter resumes with the
/// templates it had, and the level meter goes back to zero.
fn let_go(bus: &EventBus, rt: Option<&KratosRuntime>) {
    bus.levels.set_input(0.0);
    if let Some(voice) = rt.and_then(|rt| rt.voice()) {
        voice.send(kratos_voice::VoiceCommand::WakeHold(false));
    }
}

/// A step from the enrollment sheet (wake word kind); `phrase` is what Begin records.
pub fn enroll(rt: &Arc<KratosRuntime>, step: EnrollStep, phrase: &str) {
    let finished = {
        let Ok(mut slot) = SESSION.lock() else { return };
        if let Some(session) = slot.as_ref().filter(|s| !s.is_finished()) {
            session.send(step);
            return;
        }
        slot.take()
    };
    drop(finished);
    let phrase = if kratos_core::wakeprefs::valid_phrase(phrase) {
        phrase.trim().to_string()
    } else {
        rt.live_config().general.wake_word.trim().to_string()
    };
    let phrase = phrase.to_uppercase();
    match step {
        EnrollStep::Begin => {
            let bus = rt.bus.clone();
            let weak = Arc::downgrade(rt);
            let sink_bus = bus.clone();
            let sink: WakeEnrollSink = Arc::new(move |update| on_update(&sink_bus, &weak, update));
            match WakeEnrollmentSession::start(rt.live_config().voice.input_device.clone(), &phrase, sink) {
                Ok(session) => {
                    if let Ok(mut slot) = SESSION.lock() {
                        *slot = Some(session);
                    }
                }
                Err(e) => {
                    let_go(&bus, Some(rt));
                    emit(&bus, VoiceLockView::wake_at(EnrollPhase::Failed, 0, &phrase, e, false));
                }
            }
        }
        EnrollStep::Cancel => emit(&rt.bus, VoiceLockView::wake_at(EnrollPhase::Cancelled, 0, &phrase, "Wake word not set up.", false)),
        EnrollStep::Record | EnrollStep::Stop => {}
    }
}

fn on_update(bus: &EventBus, rt: &Weak<KratosRuntime>, update: WakeEnrollUpdate) {
    match update {
        WakeEnrollUpdate::View(view) => {
            if matches!(view.phase, EnrollPhase::Failed | EnrollPhase::Cancelled) {
                let_go(bus, rt.upgrade().as_deref());
            }
            emit(bus, view)
        }
        WakeEnrollUpdate::Level(level) => bus.levels.set_input(level),
        WakeEnrollUpdate::Trained(model) => {
            bus.levels.set_input(0.0);
            let phrase = model.phrase.clone();
            let outcome = save_to(&wakeword_path(), &model).and_then(|()| match rt.upgrade() {
                Some(rt) => {
                    let r = crate::startup::set_wake_mode(&rt, Some(&phrase));
                    rt.publish_settings(false);
                    r
                }
                None => Ok(()),
            });
            match outcome {
                Ok(()) => {
                    tracing::info!(takes = model.takes(), "wake word enrolled");
                    let listens = rt.upgrade().is_none_or(|rt| rt.live_config().voice.enabled);
                    let (view, toast) = if listens {
                        (format!("Say \"{phrase}\" to wake me ✓"), format!("Wake word on. Say \"{phrase}\". Nothing is sent until then."))
                    } else {
                        (format!("\"{phrase}\" saved ✓"), format!("Wake word saved, but {VOICE_OFF}."))
                    };
                    emit(bus, VoiceLockView::wake_at(EnrollPhase::Done, WAKE_TAKES, &phrase, view, true));
                    bus.toast(if listens { ToastLevel::Info } else { ToastLevel::Warning }, toast);
                }
                Err(e) => {
                    let_go(bus, rt.upgrade().as_deref());
                    emit(bus, VoiceLockView::wake_at(EnrollPhase::Failed, WAKE_TAKES, &phrase, format!("Not saved: {e}"), false));
                }
            }
        }
    }
}

/// Delete the templates and leave wake word mode.
pub fn reset(rt: &Arc<KratosRuntime>) {
    let running = SESSION.lock().ok().and_then(|mut s| s.take());
    drop(running);
    let deleted = delete_at(&wakeword_path());
    let saved = crate::startup::set_wake_mode(rt, None);
    match (deleted, saved) {
        (Ok(existed), Ok(())) => {
            rt.bus.toast(ToastLevel::Info, if existed { "Wake word deleted. Push-to-talk is back." } else { "No wake word was stored." })
        }
        (Err(e), _) | (_, Err(e)) => rt.bus.toast(ToastLevel::Warning, format!("Wake word reset failed: {e}")),
    }
    emit(&rt.bus, VoiceLockView { kind: kratos_core::voicelock::EnrollKind::WakeWord, ..VoiceLockView::default() });
    rt.publish_settings(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> WakeModel {
        // three takes of a gliding two-tone "word" with different speeds
        let take = |rate: f32| -> Vec<f32> {
            let n = (12_000.0 * rate) as usize;
            let mut v = vec![0.0f32; 3_200];
            v.extend((0..n).map(|i| {
                let t = i as f32 / 16_000.0;
                let f = 300.0 + 900.0 * (i as f32 / n as f32);
                0.25 * (std::f32::consts::TAU * f * t).sin() + 0.1 * (std::f32::consts::TAU * f * 2.3 * t).sin()
            }));
            v.extend(std::iter::repeat_n(0.0, 3_200));
            v
        };
        WakeModel::train("KRATOS", &[take(1.0), take(0.9), take(1.1)]).expect("trains")
    }

    #[test]
    fn template_file_round_trips_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(FILE_NAME);
        assert_eq!(load_from(&path).unwrap(), None);
        let m = model();
        save_to(&path, &m).unwrap();
        assert_eq!(load_from(&path).unwrap().as_ref(), Some(&m));
        assert_eq!(&std::fs::read(&path).unwrap()[..4], HEADER);
        assert!(delete_at(&path).unwrap());
        assert!(!delete_at(&path).unwrap());
        std::fs::write(&path, b"garbage").unwrap();
        assert!(load_from(&path).is_err());
    }

    #[test]
    fn doctor_and_settings_follow_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut cfg = KratosConfig::default();
        assert!(doctor_check(&cfg, &path).detail.starts_with("off"));
        assert!(wake_settings(&cfg).is_none(), "push-to-talk never loads templates");
        cfg.voice.voice_mode = "wake_word".into();
        assert!(matches!(doctor_check(&cfg, &path).level, kratos_core::HealthLevel::Warn));
        save_to(&path, &model()).unwrap();
        let on = doctor_check(&cfg, &path);
        assert!(matches!(on.level, kratos_core::HealthLevel::Ok) && on.detail.contains("\"KRATOS\""), "{}", on.detail);
        cfg.voice.voice_lock = true;
        assert!(!doctor_check(&cfg, &path).detail.contains("owner voice required"), "no voiceprint, no lock");
        cfg.voice.enabled = false;
        let silent = doctor_check(&cfg, &path);
        assert!(matches!(silent.level, kratos_core::HealthLevel::Warn) && silent.detail.contains("nothing listens"), "{}", silent.detail);
    }
}
