//! Native capability backend for Kratos: the 53-capability registry, the
//! capability engine that implements every one of them, durable long-task
//! plans, the language brains,
//! the offline intent engine, the Prometheus WebAssembly sandbox and the
//! conversational agent loop that ties them together.

pub mod action_args;
pub mod agent;
pub mod apppack;
pub mod apps;
pub mod brain;
pub mod effect;
pub mod engine;
pub mod files;
pub mod guard;
pub mod host;
pub mod intent;
pub mod memory_pipeline;
pub mod netpool;
pub mod network;
pub mod parallel;
pub mod plans;
pub mod prewarm;
pub mod prometheus;
pub mod registry;
pub mod repeat;
pub mod results;
pub mod routines;
pub mod selfknow;
pub mod selflearn;
pub mod sense;
pub mod sentinel;
pub mod signature;
pub mod sysctl;
pub mod taskstore;
pub mod telemetry;
pub mod timeparse;
pub mod uia;
pub mod uiconn;
pub mod verify;
pub mod whole;

pub use agent::{Agent, AgentReply, Source};
pub use brain::{build_brain, Brain, FallbackBrain};
pub use engine::{CapabilityEngine, EngineContext};
pub use host::{truncate, CameraFrame, PlatformHooks, PortableHooks, ProcessRow};
pub use registry::{Capability, CapabilityGroup, SetupState, CAPABILITIES};
pub use telemetry::Telemetry;
