//! Layer 5: orchestration. A parent agent delegates bounded tasks through the `task` tool; each task
//! runs as an independent agent with a NARROWER principal, its own context and a result contract.
//! Results are validated before the parent sees them as accepted.

pub mod cards;
pub mod delegate;
pub mod graph;
pub mod suspend;
pub mod task;
pub mod todo;
pub mod validate;

pub use delegate::TaskTool;
pub use task::{TaskLimits, TaskManager, TaskRecord, TaskState};
pub use todo::{TodoStore, TodoWriteTool};
