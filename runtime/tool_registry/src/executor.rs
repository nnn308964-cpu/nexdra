//! Tool registry and the authorizing executor.
//!
//! Pipeline for every call: lookup -> platform check -> input schema -> needs ->
//! contract check -> authorize each need -> execute -> output schema.
//! Events never contain tool input or output, only identifiers and outcomes.

use crate::schema;
use crate::tool::{ExecContext, Tool, ToolError, ToolSpec};
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Denial, PermissionEngine, Principal};
use nexdra_kernel::platform::{self, Support};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq)]
pub enum ExecError {
    UnknownTool(String),
    PlatformUnsupported(String),
    InvalidInput(String),
    /// The tool asked for something outside its declared permissions, or returned a broken contract.
    ContractViolation(String),
    Denied(Denial),
    Failed(String),
    Cancelled,
    Timeout,
    InvalidOutput(String),
    /// Cancelled or timed out, with partial output (small, control-plane safe) from the tool.
    Interrupted {
        reason: String,
        partial: Value,
    },
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecError::UnknownTool(t) => write!(f, "unknown tool '{}'", t),
            ExecError::PlatformUnsupported(m) => write!(f, "not supported on this platform: {}", m),
            ExecError::InvalidInput(m) => write!(f, "invalid input: {}", m),
            ExecError::ContractViolation(m) => write!(f, "tool contract violation: {}", m),
            ExecError::Denied(d) => write!(f, "permission denied: {}", d.reason),
            ExecError::Failed(m) => write!(f, "tool failed: {}", m),
            ExecError::Cancelled => write!(f, "cancelled"),
            ExecError::Timeout => write!(f, "timed out"),
            ExecError::InvalidOutput(m) => write!(f, "tool returned invalid output: {}", m),
            ExecError::Interrupted { reason, .. } => write!(f, "interrupted ({}); partial output available", reason),
        }
    }
}

impl ExecError {
    fn class(&self) -> &'static str {
        match self {
            ExecError::UnknownTool(_) => "unknown_tool",
            ExecError::PlatformUnsupported(_) => "platform_unsupported",
            ExecError::InvalidInput(_) => "invalid_input",
            ExecError::ContractViolation(_) => "contract_violation",
            ExecError::Denied(_) => "denied",
            ExecError::Failed(_) => "failed",
            ExecError::Cancelled => "cancelled",
            ExecError::Timeout => "timeout",
            ExecError::InvalidOutput(_) => "invalid_output",
            ExecError::Interrupted { .. } => "interrupted",
        }
    }
}

fn valid_tool_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' || c == '.')
}

fn validate_spec(spec: &ToolSpec) -> Result<(), String> {
    if !valid_tool_id(&spec.id) {
        return Err(format!("invalid tool id '{}'", spec.id));
    }
    if spec.name.is_empty() || spec.version.is_empty() || spec.description.is_empty() {
        return Err("tool name, version and description must not be empty".to_string());
    }
    schema::check_schema(&spec.input_schema).map_err(|e| format!("input schema: {}", e))?;
    schema::check_schema(&spec.output_schema).map_err(|e| format!("output schema: {}", e))?;
    if spec.input_schema.get("type").and_then(|t| t.as_str()) != Some("object") {
        return Err("input schema must have type 'object'".to_string());
    }
    if spec.platforms.is_empty() {
        return Err("tool must declare platform compatibility".to_string());
    }
    if spec.timeout.is_zero() {
        return Err("tool timeout must be greater than zero".to_string());
    }
    Ok(())
}

pub struct Executor {
    bus: Arc<EventBus>,
    engine: Arc<PermissionEngine>,
    tools: Mutex<BTreeMap<String, Arc<dyn Tool>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Executor {
    pub fn new(bus: Arc<EventBus>, engine: Arc<PermissionEngine>) -> Executor {
        Executor { bus, engine, tools: Mutex::new(BTreeMap::new()) }
    }

    /// The permission engine every call is authorized by (the only one: there is no second path).
    pub fn engine(&self) -> &Arc<PermissionEngine> {
        &self.engine
    }

    pub fn register(&self, tool: Arc<dyn Tool>) -> Result<(), String> {
        let spec = tool.spec().clone();
        validate_spec(&spec)?;
        {
            let mut tools = lock(&self.tools);
            if tools.contains_key(&spec.id) {
                return Err(format!("tool '{}' is already registered", spec.id));
            }
            tools.insert(spec.id.clone(), tool);
        }
        let payload = Value::obj().with("tool_id", Value::str(&spec.id)).with("version", Value::str(&spec.version));
        let _ = self.bus.publish(Event::new("tool.registered", "tool-registry", payload));
        Ok(())
    }

    /// Removes a tool (hot-unplug). Calls already running keep their own reference and finish.
    pub fn unregister(&self, id: &str) -> bool {
        let removed = lock(&self.tools).remove(id).is_some();
        if removed {
            let _ = self.bus.publish(Event::new("tool.unregistered", "tool-registry", Value::obj().with("tool_id", Value::str(id))));
        }
        removed
    }

    /// Atomically swaps the implementation of an already registered tool (same id), e.g. to wrap it.
    pub fn replace(&self, tool: Arc<dyn Tool>) -> Result<(), String> {
        let spec = tool.spec().clone();
        validate_spec(&spec)?;
        let mut tools = lock(&self.tools);
        if !tools.contains_key(&spec.id) {
            return Err(format!("tool '{}' is not registered", spec.id));
        }
        tools.insert(spec.id.clone(), tool);
        Ok(())
    }

    /// The registered tool object (used to wrap it, e.g. with hooks).
    pub fn get_tool(&self, id: &str) -> Option<Arc<dyn Tool>> {
        lock(&self.tools).get(id).cloned()
    }

    pub fn tool_ids(&self) -> Vec<String> {
        lock(&self.tools).keys().cloned().collect()
    }

    pub fn spec_of(&self, id: &str) -> Option<ToolSpec> {
        lock(&self.tools).get(id).map(|t| t.spec().clone())
    }

    fn emit(&self, t: &str, call: &str, extra: Vec<(&str, Value)>) {
        let mut p = Value::obj();
        for (k, v) in extra {
            p = p.with(k, v);
        }
        let _ = self.bus.publish(Event::new(t, "tool-executor", p).with_correlation(call));
    }

    pub fn execute(&self, principal: &Principal, tool_id: &str, input: &Value, cancel: Option<Arc<AtomicBool>>) -> Result<Value, ExecError> {
        let call = format!("call_{:06}", NEXT_CALL.fetch_add(1, Ordering::Relaxed));
        self.emit("tool.requested", &call, vec![("tool_id", Value::str(tool_id)), ("principal", Value::str(principal.id()))]);
        let started = Instant::now();
        let result = self.run(principal, tool_id, input, cancel, &call);
        match &result {
            Ok(_) => self.emit("tool.execution.completed", &call, vec![("tool_id", Value::str(tool_id)), ("duration_ms", Value::Num(started.elapsed().as_millis() as f64))]),
            Err(e) => self.emit(
                "tool.execution.failed",
                &call,
                vec![("tool_id", Value::str(tool_id)), ("error_class", Value::str(e.class())), ("duration_ms", Value::Num(started.elapsed().as_millis() as f64))],
            ),
        }
        result
    }

    fn run(&self, principal: &Principal, tool_id: &str, input: &Value, cancel: Option<Arc<AtomicBool>>, call: &str) -> Result<Value, ExecError> {
        let tool = lock(&self.tools).get(tool_id).cloned().ok_or_else(|| ExecError::UnknownTool(tool_id.to_string()))?;
        let spec = tool.spec();

        let os = platform::detect().os;
        match spec.platforms.iter().find(|(p, _)| *p == os) {
            None => return Err(ExecError::PlatformUnsupported(format!("'{}' does not declare support for {}", spec.id, os))),
            Some((_, Support::Unsupported(why))) => return Err(ExecError::PlatformUnsupported(format!("'{}' on {}: {}", spec.id, os, why))),
            Some(_) => {}
        }

        schema::validate(&spec.input_schema, input).map_err(ExecError::InvalidInput)?;
        let needs = tool.needs(input).map_err(ExecError::InvalidInput)?;

        for n in &needs {
            if !spec.permissions.contains(&n.category) {
                return Err(ExecError::ContractViolation(format!("tool '{}' requested {} but does not declare it", spec.id, n.category.name())));
            }
        }

        let mut grants = Vec::with_capacity(needs.len());
        for n in &needs {
            match self.engine.authorize_tool(principal, Some(tool_id), n.category, &n.target, n.cwd.as_deref(), Some(call)) {
                Ok(g) => grants.push(g),
                Err(d) => {
                    self.emit("tool.permission.checked", call, vec![("tool_id", Value::str(tool_id)), ("outcome", Value::str("denied"))]);
                    return Err(ExecError::Denied(d));
                }
            }
        }
        self.emit("tool.permission.checked", call, vec![("tool_id", Value::str(tool_id)), ("outcome", Value::str("allowed")), ("needs", Value::Num(needs.len() as f64))]);

        let ctx =
            ExecContext { principal: principal.clone(), cancel: cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false))), deadline: Instant::now() + spec.timeout, correlation_id: call.to_string() };
        if ctx.cancel.load(Ordering::SeqCst) {
            return Err(ExecError::Cancelled);
        }
        self.emit("tool.execution.started", call, vec![("tool_id", Value::str(tool_id))]);

        let out = tool.execute(&ctx, &grants, input).map_err(|e| match e {
            ToolError::Failed(m) => ExecError::Failed(m),
            ToolError::Cancelled => ExecError::Cancelled,
            ToolError::Timeout => ExecError::Timeout,
            ToolError::Interrupted { reason, partial } => ExecError::Interrupted { reason, partial },
        })?;
        schema::validate(&spec.output_schema, &out).map_err(ExecError::InvalidOutput)?;
        Ok(out)
    }
}
