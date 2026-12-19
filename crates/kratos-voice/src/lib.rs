//! Kratos voice subsystem: speech DSP, native capture and playback through
//! `cpal`, the streaming Gemini Live session with its routing table, cloud
//! speech endpoints, live FFT spectra for the HUD, and the [`VoiceEngine`]
//! that runs the whole real-time loop (microphone → Live/Whisper → agent →
//! synthesized, J.A.R.V.I.S.-treated speech) on its own threads.

pub mod audio;
pub mod dsp;
pub mod engine;
pub mod realtime;
pub mod spectrum;
pub mod speech;

pub use audio::{
    play_samples, start_capture, start_streaming_player, CaptureChunk, CaptureHandle, PlaybackHandle, PlaybackTap, StreamingPlayer,
};
pub use dsp::{extract_wake_command, JarvisFx, VoiceActivityDetector, VoiceEnhancer, VoicePreset, STREAM_RATE};
pub use engine::{
    describe_route, select_route_probed, whisper_reachable, RouteProbe, SystemSttEvent, SystemSttGuard, SystemSttSink, VoiceCommand,
    VoiceEngine, VoiceHost, VoiceSettings, VoiceStatus,
};
pub use realtime::{choose_route, run_live_turn, LiveConfig, LiveEvent, LiveSession, VoiceRoute};
pub use spectrum::{analyze_once, band_edge_hz, band_of, SpectrumAnalyzer, FFT_SIZE};
