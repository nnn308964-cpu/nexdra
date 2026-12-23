//! Extension system (Phase 8): manifests, hot-plug of external tools, hooks, skills, MCP adapter.
pub mod hooks;
pub mod host;
pub mod manager;
pub mod manifest;
pub mod mcp_policy;
pub mod skills;

pub use hooks::{Hook, HookEvent, HookInfo, HookRegistry, HookSource, HookVerdict};
pub use manager::{ExtensionManager, LoadReport};
pub use manifest::{discover, ExtensionManifest};
pub use skills::{SkillRegistry, SkillTool};
