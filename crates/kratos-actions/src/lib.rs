//! Native capability backend for Kratos: the 51-capability registry, the
//! capability engine that implements every one of them, the language brains,
//! the offline intent engine, the Prometheus WebAssembly sandbox and the
//! conversational agent loop that ties them together.

pub mod agent;
pub mod apps;
pub mod brain;
pub mod engine;
pub mod files;
pub mod host;
pub mod intent;
pub mod network;
pub mod prometheus;
pub mod registry;
pub mod telemetry;
pub mod timeparse;

pub use agent::{Agent, AgentReply, Source};
pub use brain::{build_brain, Brain, FallbackBrain};
pub use engine::{CapabilityEngine, EngineContext};
pub use host::{truncate, CameraFrame, PlatformHooks, PortableHooks, ProcessRow};
pub use registry::{Capability, CapabilityGroup, SetupState, CAPABILITIES};
pub use telemetry::Telemetry;
