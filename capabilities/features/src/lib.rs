//! Data-only feature packages and the discovery sources for the capability kinds that are not tools, agents or hooks.
pub mod manifest;
pub mod registry;
pub mod sources;
pub mod store;
pub mod version;
pub mod workflow;

pub use sources::{FeatureSource, McpSource, SkillSource};
pub use store::FeatureStore;
pub use workflow::WorkflowSource;
