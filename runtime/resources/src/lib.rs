//! Resource Abstraction Layer (docs/architecture/UIRE_RAL_AUDIT.md): registry + lifecycle, usage specifications,
//! adapters, the broker (trusted execution boundary), capability tools, discovery sources and the UIRE resource handler.
//! RAL never talks to model providers and shares no state with the model registry.

pub mod adapter;
pub mod broker;
pub mod handler;
pub mod model;
pub mod netguard;
pub mod registry;
pub mod secrets;
pub mod source;
pub mod tool;
pub mod usage;

pub use adapter::{Adapter, AdapterError, AdapterManifest, AdapterRegistry, Operation};
pub use broker::{Broker, OpResult, Outcome};
pub use handler::RalHandler;
pub use model::{Capability, Effect, Resource, Status, UsageSpec};
pub use registry::{NewResource, Registry};
pub use secrets::{redact, FileVault, MemoryVault, Secret, SecretStore};
pub use source::{AdapterSource, ResourceSource};
pub use tool::{rule_target, sync_tools, tool_id};
