//! Canonical, versioned data contracts (appendix B). One definition per record; components must not redefine a field.
//! Records carry identifiers and metadata only: user text, model text and tool arguments stay in the protected transcript
//! (D-037/D-055), referenced by `content_ref`. Unknown schema versions are refused, never guessed at.
use nexdra_kernel::json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Low,
    Normal,
    High,
}
impl Priority {
    pub fn name(self) -> &'static str {
        match self {
            Priority::Low => "low",
            Priority::Normal => "normal",
            Priority::High => "high",
        }
    }
    pub fn parse(s: &str) -> Result<Priority, String> {
        match s {
            "low" => Ok(Priority::Low),
            "normal" => Ok(Priority::Normal),
            "high" => Ok(Priority::High),
            _ => Err(format!("unknown priority '{s}'")),
        }
    }
}

fn s(v: &Value, k: &str) -> Result<String, String> {
    match v.get(k) {
        Some(x) => x.as_str().map(str::to_string).ok_or_else(|| format!("field '{k}' must be a string")),
        None => Err(format!("missing required field '{k}'")),
    }
}
fn opt_s(v: &Value, k: &str) -> Result<Option<String>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x.as_str().map(|y| Some(y.to_string())).ok_or_else(|| format!("field '{k}' must be a string or null")),
    }
}
fn n(v: &Value, k: &str) -> Result<i64, String> {
    match v.get(k) {
        Some(x) => x.as_i64().ok_or_else(|| format!("field '{k}' must be an integer")),
        None => Err(format!("missing required field '{k}'")),
    }
}
fn opt_n(v: &Value, k: &str) -> Result<Option<i64>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x.as_i64().map(Some).ok_or_else(|| format!("field '{k}' must be an integer or null")),
    }
}
fn strs(v: &Value, k: &str) -> Result<Vec<String>, String> {
    match v.get(k) {
        None => Ok(vec![]),
        Some(x) => x.as_array().ok_or_else(|| format!("field '{k}' must be an array"))?.iter().map(|e| e.as_str().map(str::to_string).ok_or_else(|| format!("'{k}' must contain strings"))).collect(),
    }
}
fn check_version(v: &Value) -> Result<(), String> {
    match v.get("schema_version").and_then(|x| x.as_i64()) {
        Some(SCHEMA_VERSION) => Ok(()),
        Some(o) => Err(format!("unsupported schema_version {o}")),
        None => Err("field 'schema_version' must be an integer".to_string()),
    }
}
fn id(v: &Value, k: &str, prefix: &str) -> Result<String, String> {
    let x = s(v, k)?;
    let ok = x.len() <= 80 && x.starts_with(prefix) && x.len() > prefix.len() && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(x)
    } else {
        Err(format!("field '{k}' must look like {prefix}<id>"))
    }
}
fn opt_str(x: &Option<String>) -> Value {
    match x {
        Some(y) => Value::str(y),
        None => Value::Null,
    }
}
fn arr(x: &[String]) -> Value {
    Value::Arr(x.iter().map(|y| Value::str(y)).collect())
}
fn one_of(v: &str, k: &str, allowed: &[&str]) -> Result<(), String> {
    if allowed.contains(&v) {
        Ok(())
    } else {
        Err(format!("field '{k}' has unknown value '{v}'"))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserRequest {
    pub user_request_id: String,
    pub conversation_id: String,
    pub session_id: String,
    pub sequence_number: i64,
    pub parent_request_id: Option<String>,
    pub source: String,
    /// Reference into the protected transcript/artifact store; the content itself is never part of this record.
    pub content_ref: String,
    pub priority: Priority,
    pub status: String,
    pub created_at: String,
    pub deadline: Option<String>,
    pub workspace_id: String,
}
impl UserRequest {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("user_request_id", Value::str(&self.user_request_id))
            .with("conversation_id", Value::str(&self.conversation_id))
            .with("session_id", Value::str(&self.session_id))
            .with("sequence_number", Value::Num(self.sequence_number as f64))
            .with("parent_request_id", opt_str(&self.parent_request_id))
            .with("source", Value::str(&self.source))
            .with("content_ref", Value::str(&self.content_ref))
            .with("priority", Value::str(self.priority.name()))
            .with("status", Value::str(&self.status))
            .with("created_at", Value::str(&self.created_at))
            .with("deadline", opt_str(&self.deadline))
            .with("workspace_id", Value::str(&self.workspace_id))
    }
    pub fn from_json(v: &Value) -> Result<UserRequest, String> {
        check_version(v)?;
        let r = UserRequest {
            user_request_id: id(v, "user_request_id", "ureq_")?,
            conversation_id: s(v, "conversation_id")?,
            session_id: s(v, "session_id")?,
            sequence_number: n(v, "sequence_number")?,
            parent_request_id: opt_s(v, "parent_request_id")?,
            source: s(v, "source")?,
            content_ref: s(v, "content_ref")?,
            priority: Priority::parse(&s(v, "priority")?)?,
            status: s(v, "status")?,
            created_at: s(v, "created_at")?,
            deadline: opt_s(v, "deadline")?,
            workspace_id: s(v, "workspace_id")?,
        };
        if r.sequence_number < 1 {
            return Err("sequence_number must be >= 1".into());
        }
        one_of(&r.source, "source", &["cli", "api", "scheduler", "agent"])?;
        if crate::lifecycle::RequestState::from_name(&r.status).is_none() {
            return Err(format!("field 'status' has unknown value '{}'", r.status));
        }
        Ok(r)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InternalTask {
    pub task_id: String,
    pub user_request_id: String,
    pub parent_task_id: Option<String>,
    pub agent_id: String,
    pub depends_on: Vec<String>,
    pub priority: Priority,
    pub status: String,
    pub resource_claims: Vec<String>,
    pub attempt: i64,
}
impl InternalTask {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("task_id", Value::str(&self.task_id))
            .with("user_request_id", Value::str(&self.user_request_id))
            .with("parent_task_id", opt_str(&self.parent_task_id))
            .with("agent_id", Value::str(&self.agent_id))
            .with("depends_on", arr(&self.depends_on))
            .with("priority", Value::str(self.priority.name()))
            .with("status", Value::str(&self.status))
            .with("resource_claims", arr(&self.resource_claims))
            .with("attempt", Value::Num(self.attempt as f64))
    }
    pub fn from_json(v: &Value) -> Result<InternalTask, String> {
        check_version(v)?;
        let t = InternalTask {
            task_id: id(v, "task_id", "task_")?,
            // every task names the user request that caused it
            user_request_id: id(v, "user_request_id", "ureq_")?,
            parent_task_id: opt_s(v, "parent_task_id")?,
            agent_id: s(v, "agent_id")?,
            depends_on: strs(v, "depends_on")?,
            priority: Priority::parse(&s(v, "priority")?)?,
            status: s(v, "status")?,
            resource_claims: strs(v, "resource_claims")?,
            attempt: n(v, "attempt")?,
        };
        one_of(&t.status, "status", &["pending", "ready", "running", "completed", "failed", "rejected", "cancelled", "skipped", "needs_input"])?;
        if t.attempt < 0 {
            return Err("attempt must be >= 0".into());
        }
        if t.depends_on.contains(&t.task_id) {
            return Err("a task cannot depend on itself".into());
        }
        Ok(t)
    }
}

/// Rejects unknown dependencies, cross-request dependencies and cycles (Kahn's algorithm).
pub fn validate_task_graph(tasks: &[InternalTask]) -> Result<(), String> {
    let by: BTreeMap<&str, &InternalTask> = tasks.iter().map(|t| (t.task_id.as_str(), t)).collect();
    if by.len() != tasks.len() {
        return Err("duplicate task_id".into());
    }
    let mut indeg: BTreeMap<&str, usize> = BTreeMap::new();
    for t in tasks {
        indeg.entry(t.task_id.as_str()).or_insert(0);
        let mut seen = BTreeSet::new();
        for d in &t.depends_on {
            let dep = by.get(d.as_str()).ok_or_else(|| format!("task {} depends on unknown task {d}", t.task_id))?;
            if dep.user_request_id != t.user_request_id {
                return Err(format!("task {} depends on a task of another user request", t.task_id));
            }
            if seen.insert(d.as_str()) {
                *indeg.entry(t.task_id.as_str()).or_insert(0) += 1;
            }
        }
        if let Some(p) = &t.parent_task_id {
            if !by.contains_key(p.as_str()) {
                return Err(format!("task {} has unknown parent {p}", t.task_id));
            }
        }
    }
    let mut ready: Vec<&str> = indeg.iter().filter(|(_, &c)| c == 0).map(|(k, _)| *k).collect();
    let mut done = 0;
    while let Some(x) = ready.pop() {
        done += 1;
        for t in tasks.iter().filter(|t| t.depends_on.iter().any(|d| d == x)) {
            let e = indeg.get_mut(t.task_id.as_str()).unwrap();
            *e -= 1;
            if *e == 0 {
                ready.push(t.task_id.as_str());
            }
        }
    }
    if done != tasks.len() {
        return Err("cyclic task dependencies".into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApiRequest {
    pub api_request_id: String,
    pub user_request_id: String,
    pub task_id: String,
    pub agent_run_id: String,
    pub provider_id: String,
    /// What the caller asked for. The model actually used is recorded on the attempt, so substitution is always visible.
    pub requested_model: String,
    pub operation: String,
    pub tool_strategy: String,
    pub priority: Priority,
    pub deadline: Option<i64>,
    pub idempotency_key: String,
    pub status: String,
}
impl ApiRequest {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("api_request_id", Value::str(&self.api_request_id))
            .with("user_request_id", Value::str(&self.user_request_id))
            .with("task_id", Value::str(&self.task_id))
            .with("agent_run_id", Value::str(&self.agent_run_id))
            .with("provider_id", Value::str(&self.provider_id))
            .with("requested_model", Value::str(&self.requested_model))
            .with("operation", Value::str(&self.operation))
            .with("tool_strategy", Value::str(&self.tool_strategy))
            .with("priority", Value::str(self.priority.name()))
            .with("deadline", self.deadline.map(|d| Value::Num(d as f64)).unwrap_or(Value::Null))
            .with("idempotency_key", Value::str(&self.idempotency_key))
            .with("status", Value::str(&self.status))
    }
    pub fn from_json(v: &Value) -> Result<ApiRequest, String> {
        check_version(v)?;
        let r = ApiRequest {
            api_request_id: id(v, "api_request_id", "api_")?,
            user_request_id: id(v, "user_request_id", "ureq_")?,
            task_id: id(v, "task_id", "task_")?,
            agent_run_id: s(v, "agent_run_id")?,
            provider_id: s(v, "provider_id")?,
            requested_model: s(v, "requested_model")?,
            operation: s(v, "operation")?,
            tool_strategy: s(v, "tool_strategy")?,
            priority: Priority::parse(&s(v, "priority")?)?,
            deadline: opt_n(v, "deadline")?,
            idempotency_key: s(v, "idempotency_key")?,
            status: s(v, "status")?,
        };
        one_of(&r.operation, "operation", &["generate", "stream", "list_models", "probe"])?;
        one_of(&r.tool_strategy, "tool_strategy", &["none", "native", "text_protocol", "json_protocol"])?;
        one_of(&r.status, "status", &["queued", "admitted", "dispatched", "retrying", "completed", "failed", "cancelled", "timed_out"])?;
        Ok(r)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApiAttempt {
    pub api_attempt_id: String,
    pub api_request_id: String,
    pub attempt_number: i64,
    pub provider_id: String,
    pub account_id: String,
    pub quota_group_id: Option<String>,
    /// The model actually used (may differ from the request only if substitution was explicitly allowed).
    pub model_id: String,
    pub admission_id: String,
    pub status: String,
    pub started_at: String,
}
impl ApiAttempt {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("api_attempt_id", Value::str(&self.api_attempt_id))
            .with("api_request_id", Value::str(&self.api_request_id))
            .with("attempt_number", Value::Num(self.attempt_number as f64))
            .with("provider_id", Value::str(&self.provider_id))
            .with("account_id", Value::str(&self.account_id))
            .with("quota_group_id", opt_str(&self.quota_group_id))
            .with("model_id", Value::str(&self.model_id))
            .with("admission_id", Value::str(&self.admission_id))
            .with("status", Value::str(&self.status))
            .with("started_at", Value::str(&self.started_at))
    }
    pub fn from_json(v: &Value) -> Result<ApiAttempt, String> {
        check_version(v)?;
        let a = ApiAttempt {
            api_attempt_id: id(v, "api_attempt_id", "attempt_")?,
            api_request_id: id(v, "api_request_id", "api_")?,
            attempt_number: n(v, "attempt_number")?,
            provider_id: s(v, "provider_id")?,
            account_id: s(v, "account_id")?,
            quota_group_id: opt_s(v, "quota_group_id")?,
            model_id: s(v, "model_id")?,
            admission_id: id(v, "admission_id", "admission_")?,
            status: s(v, "status")?,
            started_at: s(v, "started_at")?,
        };
        if a.attempt_number < 1 {
            return Err("attempt_number must be >= 1".into());
        }
        one_of(&a.status, "status", &["admitted", "dispatched", "succeeded", "failed", "cancelled", "timed_out", "uncertain"])?;
        Ok(a)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolInvocation {
    pub tool_invocation_id: String,
    pub user_request_id: String,
    pub task_id: String,
    pub agent_run_id: String,
    pub api_request_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub authorization_status: String,
    pub execution_status: String,
}
impl ToolInvocation {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("schema_version", Value::Num(SCHEMA_VERSION as f64))
            .with("tool_invocation_id", Value::str(&self.tool_invocation_id))
            .with("user_request_id", Value::str(&self.user_request_id))
            .with("task_id", Value::str(&self.task_id))
            .with("agent_run_id", Value::str(&self.agent_run_id))
            .with("api_request_id", Value::str(&self.api_request_id))
            .with("call_id", Value::str(&self.call_id))
            .with("tool_name", Value::str(&self.tool_name))
            .with("authorization_status", Value::str(&self.authorization_status))
            .with("execution_status", Value::str(&self.execution_status))
    }
    pub fn from_json(v: &Value) -> Result<ToolInvocation, String> {
        check_version(v)?;
        let t = ToolInvocation {
            tool_invocation_id: id(v, "tool_invocation_id", "tool_")?,
            user_request_id: id(v, "user_request_id", "ureq_")?,
            task_id: id(v, "task_id", "task_")?,
            agent_run_id: s(v, "agent_run_id")?,
            api_request_id: id(v, "api_request_id", "api_")?,
            call_id: s(v, "call_id")?,
            tool_name: s(v, "tool_name")?,
            authorization_status: s(v, "authorization_status")?,
            execution_status: s(v, "execution_status")?,
        };
        one_of(&t.authorization_status, "authorization_status", &["pending", "allowed", "denied", "approval_required"])?;
        one_of(&t.execution_status, "execution_status", &["pending", "running", "succeeded", "failed", "uncertain", "skipped"])?;
        // a tool that ran must have been allowed: execution cannot outrun authorization
        if t.authorization_status != "allowed" && matches!(t.execution_status.as_str(), "running" | "succeeded") {
            return Err("a tool cannot run or succeed without being allowed".into());
        }
        Ok(t)
    }
}
