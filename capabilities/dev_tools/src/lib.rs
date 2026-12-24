//! Developer tools: Glob, Grep, Edit, NotebookEdit and the task-list tools. Each acts only on paths resolved and confined by the
//! permission engine, and each bounds its work.

pub mod background;
pub mod edit;
pub mod extras;
pub mod glob;
pub mod lsp;
pub mod mcp;
pub mod pty;
#[cfg(not(unix))]
mod platform_other;
#[cfg(unix)]
mod platform_unix;
pub mod regex;
mod rpc;
pub mod search;
pub mod tasks;
pub mod workflow;
pub mod worktree;

use nexdra_tool_runtime::Executor;
use std::path::Path;
use std::sync::Arc;

/// Registers Glob, Grep, Edit, NotebookEdit and the task tools (the task list is stored under `state_dir`).
pub fn register_all(exec: &Executor, state_dir: &Path) -> Result<(), String> {
    exec.register(Arc::new(search::GlobTool::new()))?;
    exec.register(Arc::new(search::GrepTool::new()))?;
    exec.register(Arc::new(edit::EditTool::new()))?;
    exec.register(Arc::new(edit::NotebookEditTool::new()))?;
    tasks::register(exec, state_dir)?;
    background::register(exec)?;
    worktree::register(exec)?;
    extras::register_state_tools(exec, state_dir)?;
    lsp::register(exec, state_dir)?;
    mcp::register(exec, state_dir)?;
    Ok(())
}
