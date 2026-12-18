//! Native capability backend for Kratos: the 51-capability registry plus the
//! portable building blocks (host hooks, telemetry, files, network) that the
//! platform layer in `kratos-app` plugs into.

pub mod files;
pub mod host;
pub mod network;
pub mod registry;
pub mod telemetry;

pub use host::{truncate, PlatformHooks, PortableHooks, ProcessRow};
pub use registry::{Capability, CapabilityGroup, SetupState, CAPABILITIES};
pub use telemetry::Telemetry;
