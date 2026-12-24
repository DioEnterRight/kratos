//! Voice lock, app side: the voiceprint file, the enrollment session the HUD
//! sheet drives, and the doctor line.
//!
//! The voiceprint (`%APPDATA%\Kratos\voiceprint.bin`) is biometric-ish data:
//! on Windows it is sealed with DPAPI for the current user (only that user on
//! this PC can open it). Other platforms store it unsealed (development
//! builds; the product is Windows-only). Enrollment audio is recorded,
//! trained on and overwritten in memory; it never touches the disk or the
//! network.

use crate::platform;
use crate::runtime::KratosRuntime;
use kratos_core::voicelock::{EnrollPhase, EnrollStep, VoiceLockView, ENROLL_PHRASES};
use kratos_core::{EventBus, HealthCheck, KratosConfig, KratosEvent, ToastLevel};
use kratos_voice::enroll::{EnrollSink, EnrollUpdate, EnrollmentSession};
use kratos_voice::speaker::{Sensitivity, SpeakerModel};
use kratos_voice::VoiceLockConfig;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

/// File name under the data folder.
pub const FILE_NAME: &str = "voiceprint.bin";
const HEADER: &[u8; 4] = b"KVL1";
const SEALED: u8 = b'D';
const PLAIN: u8 = b'P';

/// `%APPDATA%\Kratos\voiceprint.bin`.
pub fn voiceprint_path() -> PathBuf {
    kratos_core::config::user_data_dir().join(FILE_NAME)
}

/// A voiceprint is enrolled and opens on this PC. A file that cannot be read
/// gates nothing, so SETTINGS must not show the lock as on.
pub fn exists() -> bool {
    matches!(load_from(&voiceprint_path()), Ok(Some(_)))
}

/// Write `model` to `path` (sealed with DPAPI where available) through a temporary file.
pub fn save_to(path: &Path, model: &SpeakerModel) -> Result<(), String> {
    let plain = model.to_bytes();
    let (mode, payload) = match platform::protect_local(&plain) {
        Some(Ok(sealed)) => (SEALED, sealed),
        Some(Err(e)) => return Err(format!("cannot seal the voiceprint: {e}")),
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

/// Read the voiceprint at `path` (`Ok(None)` when none is enrolled).
pub fn load_from(path: &Path) -> Result<Option<SpeakerModel>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    if bytes.len() < 5 || &bytes[..4] != HEADER {
        return Err(format!("{} is not a KRATOS voiceprint; reset voice lock and enroll again", path.display()));
    }
    let plain = match bytes[4] {
        SEALED => platform::unprotect_local(&bytes[5..]).map_err(|e| format!("cannot open the voiceprint: {e}"))?,
        PLAIN => bytes[5..].to_vec(),
        other => return Err(format!("unknown voiceprint storage mode {other}")),
    };
    SpeakerModel::from_bytes(&plain).map(Some)
}

/// Delete the voiceprint at `path`. Returns whether one existed.
pub fn delete_at(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot delete {}: {e}", path.display())),
    }
}

/// What the voice engine needs when `[voice].voice_lock` is on and a voiceprint loads.
pub fn lock_settings(cfg: &KratosConfig) -> Option<VoiceLockConfig> {
    if !cfg.voice.voice_lock {
        return None;
    }
    match load_from(&voiceprint_path()) {
        Ok(Some(model)) => Some(VoiceLockConfig {
            model: Arc::new(model),
            sensitivity: Sensitivity::parse(&cfg.voice.voice_lock_sensitivity).unwrap_or_default(),
            push_to_talk: cfg.voice.voice_lock_ptt,
        }),
        Ok(None) => {
            tracing::warn!("voice lock is on but no voiceprint is enrolled; voice is not gated");
            None
        }
        Err(e) => {
            tracing::warn!("voice lock is on but the voiceprint cannot be used: {e}");
            None
        }
    }
}

/// The doctor line: on/off and whether a voiceprint exists (and opens).
pub fn doctor_check(cfg: &KratosConfig, path: &Path) -> HealthCheck {
    let v = &cfg.voice;
    let scope = if v.voice_lock_ptt {
        "owner verified on this PC before any audio is sent, push-to-talk included"
    } else {
        "hands-free: owner verified on this PC before any audio is sent; push-to-talk is not checked"
    };
    match (v.voice_lock, load_from(path)) {
        (true, Ok(Some(_))) => HealthCheck::ok("voice_lock", "Voice lock", format!("on · {} · {scope}", v.voice_lock_sensitivity)),
        (true, Ok(None)) => HealthCheck::warn(
            "voice_lock",
            "Voice lock",
            "on, but no voiceprint is enrolled: voice is not gated (Settings › Voice › Enroll)",
        ),
        (true, Err(e)) => HealthCheck::warn("voice_lock", "Voice lock", format!("on, but {e}: voice is not gated")),
        (false, Ok(Some(_))) => HealthCheck::ok("voice_lock", "Voice lock", "off · voiceprint enrolled"),
        (false, Ok(None)) => HealthCheck::ok("voice_lock", "Voice lock", "off · no voiceprint (Settings › Voice to enroll)"),
        (false, Err(e)) => HealthCheck::warn("voice_lock", "Voice lock", format!("off · voiceprint unreadable: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Enrollment
// ---------------------------------------------------------------------------

static SESSION: Mutex<Option<EnrollmentSession>> = Mutex::new(None);

/// An enrollment is running (the microphone belongs to it; voice listening waits).
pub fn enrolling() -> bool {
    SESSION.lock().map(|s| s.as_ref().is_some_and(|x| !x.is_finished())).unwrap_or(false)
}

fn emit(bus: &EventBus, view: VoiceLockView) {
    bus.emit(KratosEvent::VoiceLock { view });
}

/// While enrollment owns the microphone the wake word spotter rests: the
/// sentences to read start with KRATOS and must not open a turn.
fn hold_wake(rt: &KratosRuntime, on: bool) {
    if let Some(voice) = rt.voice() {
        voice.send(kratos_voice::VoiceCommand::WakeHold(on));
    }
}

/// Enrollment ended without a new voiceprint: the spotter and the level meter
/// go back to what they were.
fn let_go(bus: &EventBus, rt: Option<&KratosRuntime>) {
    bus.levels.set_input(0.0);
    if let Some(rt) = rt {
        hold_wake(rt, false);
    }
}

/// What to say once the lock is on.
fn enrolled_line(push_to_talk: bool) -> &'static str {
    if push_to_talk {
        "Voice lock on. Only your voice is sent on."
    } else {
        "Voice lock on for hands-free listening. Push-to-talk is not checked."
    }
}

/// A step from the enrollment sheet.
pub fn enroll(rt: &Arc<KratosRuntime>, step: EnrollStep) {
    let finished = {
        let Ok(mut slot) = SESSION.lock() else { return };
        if let Some(session) = slot.as_ref().filter(|s| !s.is_finished()) {
            session.send(step);
            return;
        }
        slot.take()
    };
    // a finished session's thread has ended: joining it is immediate
    drop(finished);
    match step {
        EnrollStep::Begin => {
            let bus = rt.bus.clone();
            let weak = Arc::downgrade(rt);
            let sink_bus = bus.clone();
            let sink: EnrollSink = Arc::new(move |update| on_update(&sink_bus, &weak, update));
            hold_wake(rt, true);
            match EnrollmentSession::start(rt.live_config().voice.input_device.clone(), sink) {
                Ok(session) => {
                    if let Ok(mut slot) = SESSION.lock() {
                        *slot = Some(session);
                    }
                }
                Err(e) => {
                    let_go(&bus, Some(rt));
                    emit(&bus, VoiceLockView::at(EnrollPhase::Failed, 0, e, false));
                }
            }
        }
        EnrollStep::Cancel => {
            let_go(&rt.bus, Some(rt));
            emit(&rt.bus, VoiceLockView::at(EnrollPhase::Cancelled, 0, "Voice lock not set up.", false));
        }
        EnrollStep::Record | EnrollStep::Stop => {}
    }
}

fn on_update(bus: &EventBus, rt: &Weak<KratosRuntime>, update: EnrollUpdate) {
    match update {
        EnrollUpdate::View(view) => {
            if matches!(view.phase, EnrollPhase::Failed | EnrollPhase::Cancelled) {
                let_go(bus, rt.upgrade().as_deref());
            }
            emit(bus, view)
        }
        EnrollUpdate::Level(level) => bus.levels.set_input(level),
        EnrollUpdate::Trained(model) => {
            bus.levels.set_input(0.0);
            let done = ENROLL_PHRASES.len();
            let outcome = save_to(&voiceprint_path(), &model).and_then(|()| match rt.upgrade() {
                Some(rt) => {
                    let r = rt.set_voice_lock(true);
                    rt.publish_settings(false);
                    r
                }
                None => Ok(()),
            });
            match outcome {
                Ok(()) => {
                    tracing::info!(frames = model.trained_frames, "voice lock enrolled");
                    emit(bus, VoiceLockView::at(EnrollPhase::Done, done, "Voice lock on ✓", true));
                    let ptt = rt.upgrade().is_some_and(|rt| rt.live_config().voice.voice_lock_ptt);
                    bus.toast(ToastLevel::Info, enrolled_line(ptt));
                }
                Err(e) => {
                    let_go(bus, rt.upgrade().as_deref());
                    emit(bus, VoiceLockView::at(EnrollPhase::Failed, done, format!("Not saved: {e}"), false));
                }
            }
        }
    }
}

/// Settings › Voice › Reset: stop any enrollment, delete the voiceprint, switch the lock off.
pub fn reset(rt: &Arc<KratosRuntime>) {
    let running = SESSION.lock().ok().and_then(|mut s| s.take());
    drop(running);
    let deleted = delete_at(&voiceprint_path());
    let saved = rt.set_voice_lock(false);
    let_go(&rt.bus, Some(rt));
    match (deleted, saved) {
        (Ok(existed), Ok(())) => rt.bus.toast(
            ToastLevel::Info,
            if existed { "Voice lock reset. Voiceprint deleted." } else { "Voice lock off. No voiceprint was stored." },
        ),
        (Err(e), _) | (_, Err(e)) => rt.bus.toast(ToastLevel::Warning, format!("Voice lock reset failed: {e}")),
    }
    emit(&rt.bus, VoiceLockView::default());
    rt.publish_settings(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_model() -> SpeakerModel {
        // a real (small) enrollment: three phrases of tones with different spectra
        let phrase = |base: f32| -> Vec<f32> {
            (0..32_000)
                .map(|i| {
                    let t = i as f32 / 16_000.0;
                    0.2 * (std::f32::consts::TAU * base * t).sin()
                        + 0.1 * (std::f32::consts::TAU * base * 2.7 * t).sin()
                        + 0.05 * (std::f32::consts::TAU * (base * 5.3 + 40.0 * (t * 3.0).sin()) * t).sin()
                })
                .collect()
        };
        SpeakerModel::train(&[phrase(150.0), phrase(170.0), phrase(190.0), phrase(210.0)]).expect("trains")
    }

    #[test]
    fn voiceprint_file_round_trips_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(FILE_NAME);
        assert_eq!(load_from(&path).unwrap(), None);
        let model = tiny_model();
        save_to(&path, &model).unwrap();
        assert_eq!(load_from(&path).unwrap().as_ref(), Some(&model));
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(&raw[..4], HEADER);
        assert!(delete_at(&path).unwrap());
        assert!(!delete_at(&path).unwrap());
        std::fs::write(&path, b"garbage").unwrap();
        assert!(load_from(&path).is_err());
    }

    #[test]
    fn doctor_reports_lock_state_and_voiceprint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut cfg = KratosConfig::default();
        let off = doctor_check(&cfg, &path);
        assert!(off.detail.contains("off") && off.detail.contains("no voiceprint"));
        cfg.voice.voice_lock = true;
        let missing = doctor_check(&cfg, &path);
        assert!(matches!(missing.level, kratos_core::HealthLevel::Warn));
        assert!(missing.detail.ends_with("Voice › Enroll)"), "the button as it reads without a voiceprint: {}", missing.detail);
        save_to(&path, &tiny_model()).unwrap();
        let on = doctor_check(&cfg, &path);
        assert!(matches!(on.level, kratos_core::HealthLevel::Ok));
        assert!(on.detail.starts_with("on · normal"));
        assert!(!cfg.voice.voice_lock_ptt && on.detail.contains("push-to-talk is not checked"), "{}", on.detail);
        assert!(enrolled_line(false).contains("not checked"));
        cfg.voice.voice_lock_ptt = true;
        assert!(doctor_check(&cfg, &path).detail.contains("push-to-talk included"));
        assert!(!enrolled_line(true).contains("not checked"));
    }
}
