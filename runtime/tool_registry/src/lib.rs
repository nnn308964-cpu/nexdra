//! Layer 2 tool runtime: registry, schema validation and the authorizing executor.

pub mod catalog;
pub mod classify;
pub mod ingest;
pub mod knowledge;
mod executor;
pub mod schema;
pub mod session_memory;
pub mod streaming;
pub mod tool;

pub use classify::{Batch, Classification, Effect, ToolScheduler};
pub use executor::{ExecError, Executor};
pub use streaming::{CallStatus, Outcome, ResultStream, StreamingToolExecutor, ToolCall};
pub use tool::{ExecContext, Need, Tool, ToolError, ToolSpec};
