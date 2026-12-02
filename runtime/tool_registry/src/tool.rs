//! Tool contract (spec section 7): every tool declares identity, schemas, permissions,
//! platform compatibility and a timeout policy.

use crate::classify::Classification;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_kernel::platform::Support;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub input_schema: Value,
    pub output_schema: Value,
    /// Every permission category the tool may ask for. Requests outside this list are a contract violation.
    pub permissions: Vec<Category>,
    /// Compatibility per `std::env::consts::OS` value. A missing or Unsupported entry blocks execution.
    pub platforms: Vec<(&'static str, Support)>,
    /// Upper bound for one call. The executor passes the resulting deadline to the tool.
    pub timeout: Duration,
    /// Behaviour dimensions used by the scheduler (spec V1.1).
    pub classification: Classification,
}

/// One authorization the tool needs before it may run. Derived from validated input only.
#[derive(Debug, Clone)]
pub struct Need {
    pub category: Category,
    pub target: Target,
    pub cwd: Option<PathBuf>,
}

pub struct ExecContext {
    /// The principal on whose behalf the call runs (tools that delegate derive children from it).
    pub principal: nexdra_kernel::permissions::Principal,
    pub cancel: Arc<AtomicBool>,
    pub deadline: Instant,
    pub correlation_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolError {
    Failed(String),
    Cancelled,
    Timeout,
    /// Stopped early (cancel or timeout) but with usable partial output, e.g. an artifact reference
    /// to what the command printed so far.
    Interrupted {
        reason: String,
        partial: Value,
    },
}

pub trait Tool: Send + Sync {
    fn spec(&self) -> &ToolSpec;

    /// The tool's own usage skill (guidance text, version-linked to the tool). A tool without one can still be
    /// registered but cannot be discovered as loadable: it is never shown to the model as ready.
    fn skill(&self) -> Option<crate::catalog::ToolSkill> {
        None
    }

    /// What this call needs authorized. Called after input schema validation.
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String>;

    /// Runs the tool. `grants` correspond one to one, in order, to the `needs` returned above.
    /// Tools must act on the grants' resolved paths and commands, not on the raw input.
    /// Only the permission engine can create a `Grant`, so this cannot be reached without authorization
    /// when called through the `Executor`.
    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError>;
}
