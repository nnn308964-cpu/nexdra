//! Layer 4 built-in tools: Read, Write and Shell. Every tool acts only on the resolved,
//! confined paths and commands carried by the permission engine's `Grant`s.

pub mod access;
pub mod acs;
pub mod artifact;
pub mod attachment;
pub mod behavior;
pub mod behavior_tool;
pub mod diff;
pub mod help;
pub mod journal;
pub mod output;
pub mod pending;
mod platform_other;
mod platform_unix;
pub mod read;
pub mod request_access;
pub mod retrieve_output;
pub mod sandbox;
pub mod secrets_bridge;
pub mod shell;
pub mod verify_service;
pub mod write;

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::Executor;
use std::sync::Arc;

#[cfg(not(unix))]
use platform_other as platform_adapter;
#[cfg(unix)]
use platform_unix as platform_adapter;

/// Parses a schema literal that is part of this crate's source. A failure is a programming error.
pub(crate) fn schema(text: &str) -> Value {
    json::parse(text).expect("built-in schema literal must be valid JSON")
}

/// Registers `request_capability` (ACS). It needs the engine, so it is separate from `register_all`.
pub fn register_acs(exec: &Executor, engine: Arc<nexdra_kernel::permissions::PermissionEngine>) -> Result<(), String> {
    exec.register(Arc::new(acs::RequestCapabilityTool::new(engine)))
}

/// Registers `nexdra_help` (read-only pages that explain Nexdra's features on demand). Set the folder with `help::set_dir`.
pub fn register_help(exec: &Executor) -> Result<(), String> {
    exec.register(Arc::new(help::HelpTool::new()))
}

/// Registers `read_attachment` (long pasted texts, read in pieces). Set the folder and names with `attachment::set_store`.
pub fn register_attachments(exec: &Executor) -> Result<(), String> {
    exec.register(Arc::new(attachment::ReadAttachmentTool::new()))
}

/// Registers `verify_service` (loopback-only check that a started service is running and answering).
pub fn register_verify_service(exec: &Executor) -> Result<(), String> {
    exec.register(Arc::new(verify_service::VerifyServiceTool::new()))
}

/// Registers `manage_behavior` (the agent changes the person's behavioral rules, each change with the person's yes).
pub fn register_behavior(exec: &Executor, engine: Arc<nexdra_kernel::permissions::PermissionEngine>, dir: std::path::PathBuf, project_id: String) -> Result<(), String> {
    exec.register(Arc::new(behavior_tool::ManageBehaviorTool::new(engine, dir, project_id)))
}

/// Registers `retrieve_output` (the full text of a long tool result that was shortened or cut; see nexdra_kernel::nacl).
pub fn register_retrieve_output(exec: &Executor) -> Result<(), String> {
    exec.register(Arc::new(retrieve_output::RetrieveOutputTool::new()))
}

/// Registers `request_access`: how the agent asks the person to let isolated shell commands see a folder outside the workspace.
/// `protected` are the runtime's own folders (state, configuration), which can never be granted.
pub fn register_access(exec: &Executor, engine: Arc<nexdra_kernel::permissions::PermissionEngine>, protected: Vec<std::path::PathBuf>) -> Result<(), String> {
    exec.register(Arc::new(request_access::RequestAccessTool::new(engine, protected)))
}

/// Registers Read, Write and Shell with the executor.
pub fn register_all(exec: &Executor) -> Result<(), String> {
    exec.register(Arc::new(read::ReadTool::new()))?;
    exec.register(Arc::new(write::WriteTool::new()))?;
    exec.register(Arc::new(shell::ShellTool::new()))?;
    exec.register(Arc::new(shell::ShellTool::powershell()))?;
    Ok(())
}

/// Like `register_all`, but Shell spills large output to artifacts of `session` (data plane, spec V1.1).
pub fn register_all_with_artifacts(exec: &Executor, target: output::ArtifactTarget) -> Result<(), String> {
    exec.register(Arc::new(read::ReadTool::new()))?;
    exec.register(Arc::new(write::WriteTool::new()))?;
    exec.register(Arc::new(artifact::ArtifactTool::new(target.manager.clone(), &target.session)))?;
    exec.register(Arc::new(shell::ShellTool::with_artifacts(target.clone())))?;
    exec.register(Arc::new(shell::ShellTool::powershell_with_artifacts(target)))?;
    Ok(())
}

/// Platform entries shared by file tools. Only Linux is exercised by automated tests so far.
pub(crate) fn file_tool_platforms() -> Vec<(&'static str, Support)> {
    vec![
        ("linux", Support::Supported),
        ("android", Support::SupportedWithLimitations("not yet tested on Termux")),
        ("macos", Support::SupportedWithLimitations("not tested")),
        ("windows", Support::SupportedWithLimitations("not yet tested on Windows")),
    ]
}
