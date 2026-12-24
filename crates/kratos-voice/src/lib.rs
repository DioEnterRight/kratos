//! Kratos voice subsystem: speech DSP, native capture and playback through
//! `cpal`, the streaming Gemini Live session with its routing table, cloud
//! speech endpoints, live FFT spectra for the HUD, and the [`VoiceEngine`]
//! that runs the whole real-time loop (microphone → Live/Whisper → agent →
//! synthesized, J.A.R.V.I.S.-treated speech) on its own threads.

pub mod audio;
pub mod check;
pub mod dsp;
pub mod duplex;
pub mod engine;
pub mod enroll;
pub mod lanes;
pub mod link;
pub mod models;
pub mod omni;
pub mod probe;
pub mod realtime;
pub mod ring;
pub mod speaker;
pub mod spectrum;
pub mod speech;
pub mod uplink_lock;
pub mod wake;
pub mod wake_enroll;
mod wire;

pub use audio::{
    play_samples, start_capture, start_streaming_player, CaptureChunk, CaptureHandle, PlaybackHandle, PlaybackTap, StreamingPlayer,
};
pub use dsp::{extract_wake_command, JarvisFx, VoiceActivityDetector, VoiceEnhancer, VoicePreset, STREAM_RATE};
pub use engine::{
    describe_route, select_route_probed, whisper_reachable, RouteProbe, SystemSttEvent, SystemSttGuard, SystemSttSink, VoiceCommand,
    VoiceEngine, VoiceHost, VoiceSettings, VoiceStatus, WakeConfig,
};
pub use enroll::{EnrollUpdate, EnrollmentSession};
pub use realtime::{choose_route, run_live_turn, LiveConfig, LiveEvent, LiveSession, VoiceRoute};
pub use speaker::{Sensitivity, SpeakerGate, SpeakerModel, Verdict, VoiceLockGate};
pub use spectrum::{analyze_once, band_edge_hz, band_of, SpectrumAnalyzer, FFT_SIZE};
pub use uplink_lock::VoiceLockConfig;
pub use wake::{WakeHit, WakeModel, WakeSensitivity, WakeSpotter};
