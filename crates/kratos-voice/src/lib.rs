//! Kratos voice subsystem: speech DSP, native capture and playback through
//! `cpal`, and the streaming Gemini Live session with its routing table.

pub mod audio;
pub mod dsp;
pub mod realtime;

pub use audio::{play_samples, start_capture, CaptureChunk, CaptureHandle, PlaybackHandle};
pub use dsp::{extract_wake_command, VoiceActivityDetector, VoiceEnhancer, VoicePreset, STREAM_RATE};
pub use realtime::{choose_route, run_live_turn, LiveConfig, LiveEvent, LiveSession, VoiceRoute};
