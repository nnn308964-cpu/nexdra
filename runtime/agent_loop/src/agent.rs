use crate::model::{ModelClient, ModelError, ModelReply};
use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Denial, Principal};
use nexdra_state::context::{assemble, extractive_summary, ContextError, ContextItem, Kind};
use nexdra_tool_runtime::catalog::{Catalog, META_TOOL_ID};
use nexdra_tool_runtime::session_memory::{RefMeta, SavedRef, SessionToolMemory};
use nexdra_tool_runtime::{Effect, ExecError, Executor, Outcome as CallOutcome, StreamingToolExecutor, ToolCall};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub system_prompt: String,
    /// The soft step budget: when it is reached while the run is still making progress it is extended (see
    /// `max_steps_hard`) instead of stopping useful work; without progress the run stops here.
    pub max_steps: usize,
    /// The most steps a run may take however much progress it makes (a circuit breaker, not a target).
    pub max_steps_hard: usize,
    /// Tool references saved by earlier requests of this conversation; revalidated against the registry before use.
    pub tool_memory_seed: Vec<SavedRef>,
    pub max_tool_calls_per_step: usize,
    pub context_budget_tokens: usize,
    /// The starting output allocation per model call. It grows (up to `output_ceiling`) after a reply is cut off.
    pub max_output_tokens: i64,
    /// The most output tokens a single call may ask for: the provider's or model's own limit when known, otherwise a
    /// generous default. It is a ceiling, never a target; the provider stays authoritative.
    pub output_ceiling: i64,
    /// How many times a reply cut off by the output limit is continued in a new request before the run reports it.
    pub max_continuations: u32,
    pub max_model_retries: u32,
    pub retry_backoff: Duration,
    pub deadline: Option<Duration>,
    /// Stops the run when input+output tokens reported by the model exceed this.
    pub max_total_tokens: Option<u64>,
    pub tool_result_max_bytes: usize,
    /// NACL: results over the limit are kept whole under an id (`retrieve_output`), and command output is shortened with every error line kept.
    /// Off: the old cut-off, exactly as before.
    pub compression: bool,
    pub model_timeout_secs: i64,
    /// Routing requirements passed to the model layer (JSON object).
    pub requirements: Value,
    /// When set, only these tools are offered to the model and any other call is refused before execution.
    pub allowed_tools: Option<Vec<String>>,
    /// Plan before acting: until the model has submitted a valid plan through the `plan` tool, every tool that can
    /// change anything is refused (read-only inspection stays allowed, because a good plan needs facts).
    pub require_plan: bool,
    /// How the accepted plan is enforced at the tool boundary (see `controller`). Strict refuses a changing call that no
    /// unfinished plan step allows until the plan is amended; Warn only records it.
    pub plan_enforcement: crate::controller::Enforcement,
    /// Called with every accepted plan (first and revisions), so a person can read it before the work starts.
    pub plan_sink: Option<PlanSink>,
    /// Called with the controller's checkpoint after every plan or step-state change (see `Controller::checkpoint`).
    pub checkpoint_sink: Option<CheckpointSink>,
    /// Called with (the exact request text sent, the provider's input token count) after each model reply: ground truth
    /// for token estimators.
    pub token_observer: Option<TokenObserver>,
    /// Called after each model reply with the exact request that was assembled and sent, and what the provider reported.
    /// Purely observational (context telemetry); it must be cheap and must not touch the model.
    pub context_observer: Option<ContextObserver>,
    /// Carry on from this checkpoint: verified steps stay verified and the contract is already in force.
    pub resume: Option<Value>,
    /// Harness-first mode: the model is offered only `discover_capabilities` (and `plan`) plus the tools it has
    /// loaded through it. Any other tool call is refused with the way to load it. None: every allowed tool is offered
    /// (child agents, which are already bounded by `allowed_tools`).
    pub catalog: Option<Arc<Catalog>>,
    /// Tools offered from the first step even in Harness-first mode (their schema is in the request, no discovery call needed). Models that
    /// do not think to call `discover_capabilities` otherwise answer without using any tool at all. Empty: only the meta-tool and `plan`.
    pub core_tools: Vec<String>,
    /// Messages from the person that arrive during the run (see [`Inbox`]). None: nobody can say anything until it ends.
    pub inbox: Option<Inbox>,
}

/// What the person said while this run was working. Drained before each model call, so it reaches the model as ordinary input.
#[derive(Clone)]
pub struct Inbox(pub Arc<dyn Fn() -> Vec<String> + Send + Sync>);

impl std::fmt::Debug for Inbox {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Inbox")
    }
}

/// Callback holder that keeps `AgentConfig` printable and cloneable.
#[derive(Clone)]
pub struct PlanSink(pub Arc<PlanCallback>);

/// Callback holder for checkpoints.
/// What the provider reported for one step, next to the request Nexdra assembled for it.
#[derive(Debug, Clone)]
pub struct ContextStep {
    pub run_id: String,
    pub step: usize,
    pub model: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub reserved_output: u64,
    pub budget_tokens: usize,
    /// The calibration factor in force when this request was trimmed to the budget.
    pub scale: f64,
}
pub type ContextObserverFn = dyn Fn(&Value, &ContextStep) + Send + Sync;
#[derive(Clone)]
pub struct ContextObserver(pub Arc<ContextObserverFn>);
impl std::fmt::Debug for ContextObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ContextObserver")
    }
}

pub type TokenObserverFn = dyn Fn(&str, u64) + Send + Sync;

#[derive(Clone)]
pub struct TokenObserver(pub Arc<TokenObserverFn>);

impl std::fmt::Debug for TokenObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenObserver")
    }
}

#[derive(Clone)]
pub struct CheckpointSink(pub Arc<dyn Fn(&Value) + Send + Sync>);

impl std::fmt::Debug for CheckpointSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CheckpointSink")
    }
}

/// Receives the accepted plan and whether it is a revision.
pub type PlanCallback = dyn Fn(&Value, bool) + Send + Sync;

impl std::fmt::Debug for PlanSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlanSink")
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        AgentConfig {
            system_prompt: String::new(),
            max_steps: 50,
            max_steps_hard: 200,
            tool_memory_seed: Vec::new(),
            max_tool_calls_per_step: 8,
            context_budget_tokens: 24_000,
            max_output_tokens: 8192,
            output_ceiling: 32_768,
            max_continuations: 4,
            max_model_retries: 2,
            retry_backoff: Duration::from_millis(200),
            deadline: None,
            max_total_tokens: None,
            tool_result_max_bytes: 8 * 1024,
            compression: true,
            model_timeout_secs: 120,
            requirements: Value::obj(),
            allowed_tools: None,
            require_plan: false,
            plan_enforcement: crate::controller::Enforcement::Warn,
            plan_sink: None,
            checkpoint_sink: None,
            token_observer: None,
            context_observer: None,
            resume: None,
            catalog: None,
            core_tools: Vec::new(),
            inbox: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Completed,
    MaxStepsReached,
    Cancelled,
    DeadlineExceeded,
    TokenBudgetExceeded,
    ModelFailed(String),
    ContextTooLarge(String),
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Completed => "completed",
            Outcome::MaxStepsReached => "max_steps",
            Outcome::Cancelled => "cancelled",
            Outcome::DeadlineExceeded => "deadline",
            Outcome::TokenBudgetExceeded => "token_budget",
            Outcome::ModelFailed(_) => "model_failed",
            Outcome::ContextTooLarge(_) => "context_too_large",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepRecord {
    pub step: usize,
    pub model: String,
    pub model_changed: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// (call id, tool, status) in the order results were produced.
    pub tool_calls: Vec<(String, String, String)>,
}

#[derive(Debug, Clone)]
pub struct AgentRun {
    pub run_id: String,
    pub outcome: Outcome,
    pub final_text: String,
    pub steps: Vec<StepRecord>,
    /// Every message of the run (user, assistant, tool). Holds content; persist deliberately.
    pub transcript: Vec<Value>,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    /// True when the final answer was cut off by the model's output limit.
    pub final_truncated: bool,
    /// The plan in force when the run ended (the last accepted version), when plan-before-acting was required.
    pub plan: Option<Value>,
    /// How many times the model revised the plan after first submitting it.
    pub plan_revisions: u32,
    /// Step states, evidence counts and the controller's trace (ids and verdicts only) when a plan was enforced.
    pub plan_state: Option<Value>,
    /// Plan steps the harness could verify but did not see succeed when the run ended (empty when nothing is outstanding).
    pub unverified_steps: Vec<String>,
    /// True when `final_text` was written by the harness (completion guard) because the model produced no usable answer.
    pub final_synthesized: bool,
    /// The session tool-reference memory report (`/tools memory`) as it stood when the run ended. Real counters only.
    pub tool_memory: String,
    /// The references to carry into the next request of the conversation.
    pub tool_memory_state: Vec<SavedRef>,
    /// Provider-reported usage per model, each real response counted once: (model, input, output, responses, responses
    /// that reported no usage). A response without usage adds nothing: no value is invented for it.
    pub usage_by_model: Vec<(String, u64, u64, u64, u64)>,
}

/// Completion guard: every run ends with text the person can read. A run that stopped without an answer (step, time or
/// token limit, cancellation, model failure, or an output cut-off that left no text) gets an ending written by the
/// harness from facts it holds (outcome, step and tool counts, the last tool results). It never claims success and never
/// invents content; `final_synthesized` marks it so interfaces and tests can tell it from a model answer.
pub fn complete_final(run: &mut AgentRun) {
    if !run.final_text.trim().is_empty() {
        return;
    }
    if matches!(run.outcome, Outcome::Completed) {
        // "Completed" with no text can only be an output cut-off (the empty-reply path handles the rest): not a success.
        run.outcome = Outcome::ModelFailed("the model's reply was cut off by its output limit before it wrote any answer text".into());
    }
    let calls: Vec<&(String, String, String)> = run.steps.iter().flat_map(|st| st.tool_calls.iter()).collect();
    let failed = calls.iter().filter(|c| c.2 != "ok").count();
    let why = match &run.outcome {
        Outcome::Completed => unreachable!(),
        Outcome::MaxStepsReached => "it reached the step limit before it could write an answer".to_string(),
        Outcome::Cancelled => "it was cancelled before it wrote an answer".to_string(),
        Outcome::DeadlineExceeded => "it reached the time limit before it wrote an answer".to_string(),
        Outcome::TokenBudgetExceeded => "it reached the token budget before it wrote an answer".to_string(),
        Outcome::ModelFailed(m) | Outcome::ContextTooLarge(m) => format!("it stopped without an answer: {}", m),
    };
    let mut t = format!("[Harness notice: the model gave no final answer; {}. {} step(s) ran", why, run.steps.len());
    if calls.is_empty() {
        t.push_str(", with no tool calls, so nothing was done.]");
    } else {
        t.push_str(&format!(", {} tool call(s) ({} not successful).", calls.len(), failed));
        let last: Vec<String> = calls.iter().rev().take(3).rev().map(|c| format!("{} -> {}", c.1, c.2)).collect();
        t.push_str(&format!(" Last: {}. Treat the work as unfinished; changes already made by those calls were not undone.]", last.join(", ")));
    }
    run.final_text = t;
    run.final_synthesized = true;
}

/// Name of the planning tool. It is handled by the loop itself, never by the executor.
pub const PLAN_TOOL: &str = "plan";

/// Tools that only manage the agent's own working notes: allowed before a plan exists, since writing a task list is
/// part of planning and cannot change the user's files or machine.
const PLAN_EXEMPT: [&str; 1] = ["todo_write"];

const MAX_PLAN_STEPS: usize = 20;

/// How many times a final answer is sent back because plan steps are unverified.
const MAX_GATE_BOUNCES: u32 = 2;

/// A model that returns nothing (no text, no tool call) is told so and asked again this many times before the run
/// stops with an explanation: silently "completing" with an empty answer hides the failure from the person.
const MAX_EMPTY_REPLIES: u32 = 2;

/// What a failed run could offer the person as a workaround, so the interface can ask instead of printing a flag
/// name. The workaround itself is never applied by the runtime: it changes what the agent may do or how it talks to
/// the model, so it is the person's decision, request by request.
///   "no_plan"     the model never used the plan tool: offer to run once without the plan requirement
///   "empty_reply" the model returned nothing: offer to try again
///   "network"     the connection to the model failed after retries: offer to try again, or without streaming
pub fn failure_offer(o: &Outcome) -> Option<&'static str> {
    let Outcome::ModelFailed(m) = o else { return None };
    if m.contains("did not submit a plan") {
        Some("no_plan")
    } else if m.contains("returned an empty reply") {
        Some("empty_reply")
    } else if [": connection ", ": timeout ", ": server ", ": rate_limit "].iter().any(|k| m.contains(k)) || m.contains("model call timed out") {
        Some("network")
    } else {
        None
    }
}

/// Refusals for want of a plan after which the run stops. A model that ignores the plan tool will not start
/// using it on the fifth try; stopping early with the reason costs less than running to the step limit.
pub const MAX_PLAN_REFUSALS: u32 = 4;

/// The same tool call (same tool, same arguments) that has failed this many times is not run again: repeating an
/// identical failing action cannot succeed, and each retry costs a step, time and sometimes a side effect.
pub const MAX_SAME_FAILURES: u32 = 3;

/// What the model should do next, by kind of failure. Appended to every tool error so recovery does not depend on
/// the model guessing what the error class means.
fn recovery_hint(e: &ExecError) -> &'static str {
    match e {
        ExecError::InvalidInput(_) => "Fix the arguments to match the tool's schema, then try again.",
        ExecError::Denied(d) if d.approval_declined => "The person declined this. Do not repeat it; say what you could do instead and ask.",
        ExecError::Denied(_) => "This is refused by policy. Do not retry it under another name; report it and offer an alternative inside your permissions.",
        ExecError::UnknownTool(_) | ExecError::PlatformUnsupported(_) => "Use only the tools in your tool list.",
        ExecError::Timeout | ExecError::Interrupted { .. } => "It ran out of time or was stopped. Narrow the work (smaller input, one step) before trying again.",
        ExecError::Failed(_) => "Read the message, change one thing that addresses it, and try again. If the same call keeps failing, change the approach.",
        _ => "Do not repeat the call unchanged; report what happened.",
    }
}

/// Failures that look alike (same tool, same kind of error, same message once digits and spacing are ignored) are
/// counted together, because a model that changes one character of an input and tries again has not changed its
/// approach. After this many in a row the tool is refused until it succeeds once or the model changes tool.
pub const MAX_SIMILAR_FAILURES: u32 = 5;

/// Tools whose first call to an existing file must follow a read of it (the causal rule). Reason: overwriting a file
/// the agent never looked at replaces content it cannot have taken into account.
const CAUSAL_TOOL: &str = "write";
const CAUSAL_READ_TOOL: &str = "read";

fn path_key(c: &ToolCall) -> Option<String> {
    let p = c.input.get("path").and_then(|p| p.as_str())?;
    Some(std::fs::canonicalize(p).map(|x| x.display().to_string()).unwrap_or_else(|_| p.to_string()))
}

/// The causal rule: an `overwrite` of a file that already exists is refused unless the file was read, or created,
/// earlier in this run. Returns the refusal (with the way forward) or None. It only restricts; it never grants.
fn causal_refusal(c: &ToolCall, known: &std::collections::HashSet<String>) -> Option<String> {
    if c.tool_id != CAUSAL_TOOL || c.input.get("operation").and_then(|o| o.as_str()) != Some("overwrite") {
        return None;
    }
    let p = c.input.get("path").and_then(|p| p.as_str())?;
    if !std::path::Path::new(p).exists() || path_key(c).is_some_and(|k| known.contains(&k)) {
        return None;
    }
    Some(format!("'{}' already exists and you have not read it in this run, so overwriting it would discard content you have not seen. next: call the {} tool on this path first, then decide between overwrite, replace or append.", p, CAUSAL_READ_TOOL))
}

/// A signature of a failure that ignores what a model tends to vary between retries (digits, case, spacing).
fn failure_signature(tool: &str, e: &ExecError) -> String {
    let norm: String = format!("{}", e).chars().filter(|ch| ch.is_alphabetic()).take(80).flat_map(|ch| ch.to_lowercase()).collect();
    format!("{}|{}|{}", tool, error_label(e), norm)
}

/// A short fingerprint of a tool's input schema: a reference is stale when it no longer matches the registry.
fn schema_fingerprint(schema: &Value) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    json::to_string(schema).hash(&mut h);
    format!("{:016x}", h.finish())
}

fn call_key(c: &ToolCall) -> String {
    format!("{}|{}", c.tool_id, json::to_string(&c.input))
}

fn plan_tool_def() -> Value {
    let text = |min: i64, max: i64, d: &str| {
        Value::obj().with("type", Value::str("string")).with("minLength", Value::Num(min as f64)).with("maxLength", Value::Num(max as f64)).with("description", Value::str(d))
    };
    let step = Value::obj()
        .with("type", Value::str("object"))
        .with(
            "properties",
            Value::obj()
                .with("id", text(1, 32, "Short unique id, e.g. s1"))
                .with("action", text(3, 300, "What you will do in this step"))
                .with("why", text(3, 300, "Why this step is needed: the reason it exists"))
                .with("tool", text(1, 64, "Tool you expect to use (optional; must be an available tool)"))
                .with(
                    "paths",
                    Value::obj()
                        .with("type", Value::str("array"))
                        .with("maxItems", Value::Num(8.0))
                        .with("items", text(1, 200, "A path pattern this step may change (* and ?)"))
                        .with("description", Value::str("Optional: limit the step to these paths. Under strict enforcement a call on any other path is refused until the plan is amended.")),
                )
                .with("expected_result", text(3, 300, "What you expect to observe when the step worked")),
        )
        .with("required", Value::Arr(vec![Value::str("id"), Value::str("action"), Value::str("why"), Value::str("expected_result")]));
    Value::obj()
        .with("name", Value::str(PLAN_TOOL))
        .with(
            "description",
            Value::str("Submit your plan BEFORE you change anything. Required before any tool that writes, runs commands or otherwise has effects; reading and searching are allowed first so the plan rests on facts. Every step needs a reason (why) and an expected result you can check. Call it again to revise the plan when you learn something that changes it, and say why in revision_reason."),
        )
        .with(
            "parameters",
            Value::obj()
                .with("type", Value::str("object"))
                .with(
                    "properties",
                    Value::obj()
                        .with("objective", text(5, 500, "The outcome that matters, in your own words"))
                        .with("steps", Value::obj().with("type", Value::str("array")).with("minItems", Value::Num(1.0)).with("maxItems", Value::Num(MAX_PLAN_STEPS as f64)).with("items", step))
                        .with("completion_criteria", text(5, 500, "How you will know the work is finished and correct (a check you can run or observe)"))
                        .with("risks", Value::obj().with("type", Value::str("array")).with("items", text(3, 300, "A way this could go wrong and how you will notice")))
                        .with("revision_reason", text(5, 300, "Required when you revise an existing plan: what you learned that changed it")),
                )
                .with("required", Value::Arr(vec![Value::str("objective"), Value::str("steps"), Value::str("completion_criteria")])),
        )
}

/// What the permission preflight found for one tool and category.
pub struct PreflightItem {
    pub tool: String,
    pub category: String,
    pub status: String,
    pub detail: String,
}

/// The path a call names, if it names one (the contract's argument level).
fn target_of(input: &Value) -> Option<String> {
    ["path", "file_path", "notebook_path"].iter().find_map(|k| input.get(k).and_then(|v| v.as_str())).map(String::from)
}

impl Agent {
    fn checkpoint(&self, c: &crate::controller::Controller) {
        if let Some(sink) = &self.config.checkpoint_sink {
            (sink.0)(&c.checkpoint());
        }
    }

    /// For every distinct tool a plan names, ask the permission engine (without running anything) whether each category the
    /// tool needs is ready, was just granted, will ask the person at the call, is missing, or is denied.
    fn preflight(&self, run_id: &str, plan: &Value) -> Vec<PreflightItem> {
        let mut seen = std::collections::BTreeSet::new();
        let mut items = vec![];
        for st in plan.get("steps").and_then(|s| s.as_array()).into_iter().flatten() {
            let Some(tool) = st.get("tool").and_then(|t| t.as_str()) else { continue };
            if PLAN_EXEMPT.contains(&tool) || !seen.insert(tool.to_string()) {
                continue;
            }
            let Some(spec) = self.exec.spec_of(tool) else { continue };
            for cat in spec.permissions.iter().copied() {
                let (status, detail) = self.exec.engine().preflight(&self.principal, tool, cat, Some(run_id));
                items.push(PreflightItem { tool: tool.to_string(), category: cat.name().to_string(), status, detail });
            }
        }
        for i in &items {
            self.emit(run_id, "agent.plan.preflight", Value::obj().with("tool", Value::str(&i.tool)).with("category", Value::str(&i.category)).with("status", Value::str(&i.status)));
        }
        items
    }
}

/// Checks a plan submission. Returns the normalized plan or one message telling the model exactly what to fix.
fn validate_plan(args: &Value, available_tools: &[String], revising: bool) -> Result<Value, String> {
    let bounded = |v: Option<&Value>, name: &str, min: usize, max: usize| -> Result<String, String> {
        let t = v.and_then(|x| x.as_str()).ok_or_else(|| format!("'{}' is required and must be text", name))?.trim().to_string();
        if t.chars().count() < min || t.chars().count() > max {
            return Err(format!("'{}' must be {}-{} characters", name, min, max));
        }
        Ok(t)
    };
    let objective = bounded(args.get("objective"), "objective", 5, 500)?;
    let criteria = bounded(args.get("completion_criteria"), "completion_criteria", 5, 500)?;
    let steps_in = args.get("steps").and_then(|v| v.as_array()).ok_or("'steps' is required and must be a list")?;
    if steps_in.is_empty() || steps_in.len() > MAX_PLAN_STEPS {
        return Err(format!("'steps' must hold 1-{} steps", MAX_PLAN_STEPS));
    }
    let mut ids = std::collections::HashSet::new();
    let mut steps = Vec::new();
    for (i, st) in steps_in.iter().enumerate() {
        let n = i + 1;
        let id = bounded(st.get("id"), &format!("step {} id", n), 1, 32)?;
        if !ids.insert(id.clone()) {
            return Err(format!("step id '{}' is used twice", id));
        }
        let action = bounded(st.get("action"), &format!("step {} action", n), 3, 300)?;
        let why = bounded(st.get("why"), &format!("step {} why (every step needs a reason)", n), 3, 300)?;
        let expected = bounded(st.get("expected_result"), &format!("step {} expected_result", n), 3, 300)?;
        let mut out = Value::obj().with("id", Value::str(&id)).with("action", Value::str(&action)).with("why", Value::str(&why)).with("expected_result", Value::str(&expected));
        if let Some(t) = st.get("tool").and_then(|t| t.as_str()).map(str::trim).filter(|t| !t.is_empty()) {
            if !available_tools.iter().any(|a| a == t) {
                return Err(format!("step '{}' names tool '{}' which is not available; available tools: {}", id, t, available_tools.join(", ")));
            }
            out = out.with("tool", Value::str(t));
        }
        if let Some(ps) = st.get("paths") {
            let list = ps.as_array().ok_or_else(|| format!("step '{}': 'paths' must be a list of path patterns", id))?;
            if list.len() > 8 {
                return Err(format!("step '{}': at most 8 path patterns", id));
            }
            let mut v = Vec::new();
            for x in list {
                v.push(Value::str(&bounded(Some(x), &format!("step '{}' path pattern", id), 1, 200)?));
            }
            if !v.is_empty() {
                out = out.with("paths", Value::Arr(v));
            }
        }
        steps.push(out);
    }
    let mut risks = Vec::new();
    if let Some(r) = args.get("risks") {
        for x in r.as_array().ok_or("'risks' must be a list of text")? {
            risks.push(Value::str(&bounded(Some(x), "a risk", 3, 300)?));
        }
    }
    let mut plan = Value::obj().with("objective", Value::str(&objective)).with("steps", Value::Arr(steps)).with("completion_criteria", Value::str(&criteria)).with("risks", Value::Arr(risks));
    if revising {
        let why = bounded(args.get("revision_reason"), "revision_reason (say what changed your plan)", 5, 300)?;
        plan = plan.with("revision_reason", Value::str(&why));
    }
    Ok(plan)
}

/// Text form of a plan, for the model's context and for people reading a transcript.
pub fn render_plan(plan: &Value) -> String {
    let t = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut out = format!("Objective: {}\n", t(plan, "objective"));
    for (i, st) in plan.get("steps").and_then(|s| s.as_array()).map(|a| a.as_slice()).unwrap_or(&[]).iter().enumerate() {
        out.push_str(&format!("{}. [{}] {} (why: {}; expect: {})", i + 1, t(st, "id"), t(st, "action"), t(st, "why"), t(st, "expected_result")));
        let tool = t(st, "tool");
        if !tool.is_empty() {
            out.push_str(&format!(" [tool: {}]", tool));
        }
        out.push('\n');
    }
    out.push_str(&format!("Done when: {}\n", t(plan, "completion_criteria")));
    out
}

pub struct Agent {
    pub exec: Arc<Executor>,
    pub principal: Arc<Principal>,
    pub model: Arc<dyn ModelClient>,
    pub bus: Arc<EventBus>,
    pub config: AgentConfig,
}

static RUN_COUNTER: AtomicU64 = AtomicU64::new(1);

struct Unit {
    id: String,
    messages: Vec<Value>,
    kind: Kind,
    /// The messages as text and their token estimate, measured once when the unit is created (a unit never changes),
    /// so a long run does not re-serialize and re-measure its whole history on every step.
    text: String,
    tokens: usize,
}

impl Unit {
    fn new(id: String, messages: Vec<Value>, kind: Kind) -> Unit {
        let text: String = messages.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
        let tokens = nexdra_state::context::estimate_tokens(&text);
        Unit { id, messages, kind, text, tokens }
    }
}

fn message(role: &str, content: &str) -> Value {
    Value::obj().with("role", Value::str(role)).with("content", Value::str(content))
}

/// Splits a saved transcript into units that are valid to send on their own: a user message, an assistant message
/// without tool calls, or an assistant message with tool calls plus exactly the tool results for those calls.
/// Stops at the first incomplete exchange.
fn complete_exchanges(history: &[Value]) -> Vec<(Kind, Vec<Value>)> {
    let role = |m: &Value| m.get("role").and_then(|r| r.as_str()).unwrap_or("").to_string();
    let mut out = Vec::new();
    let mut i = 0;
    while i < history.len() {
        let m = &history[i];
        match role(m).as_str() {
            "user" => out.push((Kind::History, vec![m.clone()])),
            "assistant" => {
                let ids: Vec<String> =
                    m.get("tool_calls").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|c| c.get("id").and_then(|x| x.as_str()).map(String::from)).collect()).unwrap_or_default();
                if ids.is_empty() {
                    out.push((Kind::History, vec![m.clone()]));
                } else {
                    let mut msgs = vec![m.clone()];
                    let mut j = i + 1;
                    while j < history.len() && role(&history[j]) == "tool" {
                        msgs.push(history[j].clone());
                        j += 1;
                    }
                    let got: Vec<String> = msgs[1..].iter().filter_map(|t| t.get("tool_call_id").and_then(|x| x.as_str()).map(String::from)).collect();
                    if ids.iter().any(|id| !got.contains(id)) {
                        break; // dangling tool call: drop it and everything after
                    }
                    out.push((Kind::ToolResult, msgs));
                    i = j;
                    continue;
                }
            }
            _ => {} // an orphan tool message or an unknown role is skipped
        }
        i += 1;
    }
    out
}

fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...[truncated, {} more bytes]", &s[..end], s.len() - end)
}

fn error_label(e: &ExecError) -> &'static str {
    match e {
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

impl Agent {
    fn emit(&self, run_id: &str, t: &str, payload: Value) {
        let _ = self.bus.publish(Event::new(t, "agent-loop", payload).with_correlation(run_id));
    }

    /// In Harness-first mode only the meta-tool and loaded tools are visible.
    fn tool_visible(&self, id: &str) -> bool {
        self.config.catalog.as_ref().is_none_or(|c| id == META_TOOL_ID || c.is_loaded(id) || self.config.core_tools.iter().any(|t| t == id))
    }

    fn tool_allowed(&self, id: &str) -> bool {
        self.config.allowed_tools.as_ref().is_none_or(|a| a.iter().any(|t| t == id))
    }

    fn tool_defs(&self) -> Value {
        if let Some(c) = &self.config.catalog {
            c.prune();
        }
        let mut defs = Vec::new();
        for id in self.exec.tool_ids() {
            if !self.tool_allowed(&id) || !self.tool_visible(&id) {
                continue;
            }
            if let Some(s) = self.exec.spec_of(&id) {
                defs.push(Value::obj().with("name", Value::str(&id)).with("description", Value::str(&s.description)).with("parameters", s.input_schema.clone()));
            }
        }
        if self.config.require_plan {
            defs.push(plan_tool_def());
        }
        Value::Arr(defs)
    }

    /// True when a call would be refused until a plan exists: the tool can change something and is not just the
    /// agent's own note-taking. Unknown tools are left to the executor, which reports them.
    /// When the model asks to load a tool the catalog already has loaded, say so instead of loading it again.
    fn already_loaded_note(&self, c: &ToolCall) -> Option<String> {
        if c.tool_id != META_TOOL_ID || c.input.get("action").and_then(|a| a.as_str()) != Some("load") {
            return None;
        }
        let id = c.input.get("id").and_then(|i| i.as_str())?;
        let cat = self.config.catalog.as_ref()?;
        if cat.is_loaded(id) {
            Some(format!("Status already_loaded: '{}' is available. Call it directly now; do not call discover_capabilities for it again.", id))
        } else {
            None
        }
    }

    /// Session tool-reference memory: resolve the tool from the memory first, then from the authoritative registry (no
    /// discovery), keep a reference, and count this dispatch once (by call id). The registry still decides permissions.
    fn note_dispatch(&self, mem: &mut SessionToolMemory, c: &ToolCall) {
        if mem.lookup(&c.tool_id).is_none() {
            if let Some(spec) = self.exec.spec_of(&c.tool_id) {
                let signature = spec.input_schema.get("properties").and_then(|p| p.as_object()).map(|m| m.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default();
                mem.register(RefMeta {
                    tool_id: spec.id.clone(),
                    name: spec.name.clone(),
                    purpose: spec.description.lines().next().unwrap_or("").chars().take(80).collect(),
                    signature,
                    schema_fingerprint: schema_fingerprint(&spec.input_schema),
                });
            }
        }
        mem.record_dispatch(&c.tool_id, &c.id);
    }

    fn needs_plan(&self, tool: &str) -> bool {
        !PLAN_EXEMPT.contains(&tool) && self.exec.spec_of(tool).is_some_and(|s| s.classification.effect == Effect::Mutating)
    }

    fn sleep_unless_cancelled(&self, d: Duration, cancel: &AtomicBool) {
        let end = Instant::now() + d;
        while Instant::now() < end && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20).min(d));
        }
    }

    fn call_model(&self, request: &Value, cancel: &Arc<AtomicBool>, run_id: &str, step: usize) -> Result<ModelReply, ModelError> {
        let mut attempt = 0u32;
        // What this request needs, so the router can drop models whose context cannot hold it (a heuristic estimate; the
        // router treats it as one and never rejects a model whose window is unknown).
        let reqs = self
            .config
            .requirements
            .clone()
            .with("est_input_tokens", Value::Num(nexdra_state::context::estimate_tokens(&nexdra_kernel::json::to_string(request)) as f64))
            .with("est_output_tokens", Value::Num(self.config.max_output_tokens as f64));
        loop {
            match self.model.generate(&reqs, request, cancel) {
                Ok(r) => return Ok(r),
                Err(e) => {
                    self.emit(
                        run_id,
                        "agent.model.failed",
                        Value::obj().with("step", Value::Num(step as f64)).with("attempt", Value::Num(attempt as f64 + 1.0)).with("retryable", Value::Bool(e.retryable)),
                    );
                    if !e.retryable || attempt >= self.config.max_model_retries || cancel.load(Ordering::SeqCst) {
                        return Err(e);
                    }
                    attempt += 1;
                    self.sleep_unless_cancelled(self.config.retry_backoff * 2u32.pow(attempt - 1), cancel);
                }
            }
        }
    }

    fn render_result(&self, r: &CallOutcome, tool_id: &str) -> (String, String) {
        let log_like = matches!(tool_id, "shell" | "powershell");
        let text = match r {
            CallOutcome::Finished(Ok(v)) => return (nexdra_kernel::nacl::shape_json_result(v, self.config.tool_result_max_bytes, log_like, self.config.compression, truncate_bytes), "ok".into()),
            CallOutcome::Finished(Err(ExecError::Interrupted { reason, partial })) => format!("interrupted ({}); partial output: {}", reason, json::to_string(partial)),
            CallOutcome::Finished(Err(e)) => format!("error ({}): {}\nnext: {}", error_label(e), e, recovery_hint(e)),
            CallOutcome::Skipped(why) => return (format!("not executed: {}", why), "skipped".into()),
        };
        let status = match r {
            CallOutcome::Finished(Err(e)) => error_label(e).to_string(),
            _ => "error".into(),
        };
        (nexdra_kernel::nacl::shape(&text, self.config.tool_result_max_bytes, false, self.config.compression, truncate_bytes), status)
    }

    fn build_request(&self, units: &[Unit], run_id: &str, step: usize, plan: Option<&Value>, scale: f64, max_out: i64) -> Result<Value, Outcome> {
        let system = match (self.config.require_plan, plan) {
            (true, Some(p)) => format!("{}\n\n# Your current plan (you submitted it; follow it, and revise it with the plan tool when it stops fitting)\n{}", self.config.system_prompt, render_plan(p)),
            (true, None) => format!("{}\n\n# No plan yet\nYou have not submitted a plan. Tools that change anything are refused until you call the plan tool, because acting without a plan makes mistakes expensive. You may read and search first.", self.config.system_prompt),
            _ => self.config.system_prompt.clone(),
        };
        let mut items = vec![ContextItem::new("system", Kind::Instruction, "system", &system, 0)];
        let last = units.len().saturating_sub(1);
        for (i, u) in units.iter().enumerate() {
            let critical = i == 0 || i == last; // the task and the newest exchange must reach the model
            items.push(ContextItem::measured(&u.id, u.kind, "conversation", &u.text, i as u64 + 1, u.tokens).critical(critical));
        }
        // `scale` >= 1 is how much more the provider counted than we estimated for the previous request (tool definitions and
        // the provider's own tokenizer are in it); the budget shrinks by that factor so the next request is estimated to fit.
        let budget = ((self.config.context_budget_tokens as f64) / scale.max(1.0)) as usize;
        let a = assemble(&items, budget, &extractive_summary).map_err(|e| match e {
            ContextError::CriticalExceedsBudget { .. } => Outcome::ContextTooLarge(e.to_string()),
        })?;
        if !a.dropped.is_empty() || !a.summarized.is_empty() {
            self.emit(
                run_id,
                "agent.context.trimmed",
                Value::obj().with("step", Value::Num(step as f64)).with("dropped", Value::Num(a.dropped.len() as f64)).with("summarized", Value::Num(a.summarized.len() as f64)),
            );
        }
        let by_id: std::collections::HashMap<&str, &Unit> = units.iter().map(|u| (u.id.as_str(), u)).collect();
        let mut messages: Vec<Value> = Vec::new();
        for item in &a.items {
            if item.id == "system" {
                continue;
            }
            if item.id == "summary" {
                messages.push(message("user", &format!("Summary of earlier steps (older content was removed to fit the context):\n{}", item.text)));
            } else if let Some(u) = by_id.get(item.id.as_str()) {
                messages.extend(u.messages.iter().cloned());
            }
        }
        Ok(Value::obj()
            .with("system", Value::str(&system))
            .with("messages", Value::Arr(messages))
            .with("tools", self.tool_defs())
            .with("max_tokens", Value::Num(max_out as f64))
            .with("timeout", Value::Num(self.config.model_timeout_secs as f64)))
    }

    pub fn run(&self, user_request: &str, cancel: Arc<AtomicBool>) -> AgentRun {
        self.run_with_history(&[], user_request, cancel)
    }

    /// Continues a conversation: `history` is the transcript of earlier runs (user, assistant, tool messages). Anything
    /// that is not a complete exchange (a tool call without all its results, orphan tool messages) is dropped from the
    /// end, so a cancelled earlier run cannot produce a request the provider would reject. The returned transcript
    /// holds the whole conversation, so it can be saved and continued again.
    pub fn run_with_history(&self, history: &[Value], user_request: &str, cancel: Arc<AtomicBool>) -> AgentRun {
        let run_id = format!("run_{}_{}", std::process::id(), RUN_COUNTER.fetch_add(1, Ordering::Relaxed));
        let started = Instant::now();
        let mut run = AgentRun {
            run_id: run_id.clone(),
            outcome: Outcome::Completed,
            final_text: String::new(),
            steps: Vec::new(),
            transcript: Vec::new(),
            total_input_tokens: 0,
            total_output_tokens: 0,
            final_truncated: false,
            plan: None,
            plan_revisions: 0,
            plan_state: None,
            unverified_steps: Vec::new(),
            tool_memory: String::new(),
            tool_memory_state: Vec::new(),
            usage_by_model: Vec::new(),
            final_synthesized: false,
        };
        let mut gate_bounces = 0u32;
        let mut ctl: Option<crate::controller::Controller> = None;
        if let Some(image) = &self.config.resume {
            if let Ok(c) = crate::controller::Controller::restore(self.config.plan_enforcement, image) {
                ctl = Some(c);
                run.plan = Some(image.clone());
            }
        }
        let mut call_steps: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        self.emit(&run_id, "agent.run.started", Value::obj().with("max_steps", Value::Num(self.config.max_steps as f64)));
        let first = message("user", user_request);
        let mut units: Vec<Unit> = Vec::new();
        // How many times each exact call (tool + arguments) has failed in this run.
        let mut failures: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        // Per tool: the signature of its latest failure and how many in a row looked alike.
        let mut similar: std::collections::HashMap<String, (String, u32)> = std::collections::HashMap::new();
        // Paths the agent has read or written in this run (the causal rule's evidence).
        let mut known_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
        let (mut empty_replies, mut plan_refusals) = (0u32, 0u32);
        let mut guard = crate::loop_guard::LoopGuard::new();
        let mut tool_mem = SessionToolMemory::new();
        if !self.config.tool_memory_seed.is_empty() {
            // References from earlier requests are trusted only after the current registry confirms the tool and its schema.
            let dropped = tool_mem.restore(self.config.tool_memory_seed.clone(), |m| self.exec.spec_of(&m.tool_id).is_some_and(|s| schema_fingerprint(&s.input_schema) == m.schema_fingerprint));
            self.emit(&run_id, "agent.tool_memory.restored", Value::obj().with("kept", Value::Num(tool_mem.occupied() as f64)).with("dropped", Value::Num(dropped as f64)));
        }
        for (kind, msgs) in complete_exchanges(history) {
            run.transcript.extend(msgs.iter().cloned());
            units.push(Unit::new(format!("u{}", units.len()), msgs, kind));
        }
        run.transcript.push(first.clone());
        units.push(Unit::new(format!("u{}", units.len()), vec![first], if units.is_empty() { Kind::Task } else { Kind::History }));
        run.outcome = Outcome::MaxStepsReached;
        let mut scale = 1.0f64;
        // Adaptive output: the allocation starts at the configured value and doubles (up to the ceiling) each time a
        // reply is cut off. `partial` holds the text already received from cut-off replies of this answer.
        let ceiling = self.config.output_ceiling.max(self.config.max_output_tokens);
        let mut out_alloc = self.config.max_output_tokens.min(ceiling);
        let (mut continuations, mut partial) = (0u32, String::new());

        // Soft step budget: reaching it while the last step still made progress extends it by half a budget, up to the
        // hard circuit breaker. A run that is not progressing stops at the soft budget.
        let (mut step, mut limit, mut last_progress) = (0usize, self.config.max_steps, false);
        let hard = self.config.max_steps_hard.max(self.config.max_steps);
        'steps: loop {
            step += 1;
            if step > limit {
                if last_progress && limit < hard {
                    limit = (limit + (self.config.max_steps / 2).max(5)).min(hard);
                    self.emit(&run_id, "agent.budget.extended", Value::obj().with("step", Value::Num(step as f64)).with("limit", Value::Num(limit as f64)));
                } else {
                    break;
                }
            }
            if cancel.load(Ordering::SeqCst) {
                run.outcome = Outcome::Cancelled;
                break;
            }
            if self.config.deadline.is_some_and(|d| started.elapsed() >= d) {
                run.outcome = Outcome::DeadlineExceeded;
                break;
            }
            for said in self.config.inbox.as_ref().map(|i| (i.0)()).unwrap_or_default() {
                let m = message("user", &said);
                run.transcript.push(m.clone());
                units.push(Unit::new(format!("u{}", units.len()), vec![m], Kind::History));
            }
            let (side_in, side_out) = self.model.take_side_usage();
            run.total_input_tokens += side_in;
            run.total_output_tokens += side_out;
            if self.config.max_total_tokens.is_some_and(|m| run.total_input_tokens + run.total_output_tokens >= m) {
                run.outcome = Outcome::TokenBudgetExceeded;
                break;
            }
            self.emit(&run_id, "agent.step.started", Value::obj().with("step", Value::Num(step as f64)));
            let request = match self.build_request(&units, &run_id, step, run.plan.as_ref(), scale, out_alloc) {
                Ok(r) => r,
                Err(o) => {
                    run.outcome = o;
                    break;
                }
            };
            let reply = match self.call_model(&request, &cancel, &run_id, step) {
                Ok(r) => r,
                Err(e) => {
                    run.outcome = if cancel.load(Ordering::SeqCst) { Outcome::Cancelled } else { Outcome::ModelFailed(e.message) };
                    break;
                }
            };
            if let Some(o) = &self.config.context_observer {
                (o.0)(
                    &request,
                    &ContextStep {
                        run_id: run_id.clone(),
                        step,
                        model: reply.model.clone(),
                        input_tokens: reply.input_tokens,
                        output_tokens: reply.output_tokens,
                        cached_tokens: reply.cached_tokens,
                        reserved_output: out_alloc as u64,
                        budget_tokens: self.config.context_budget_tokens,
                        scale,
                    },
                );
            }
            // Calibrate: compare the provider's own count for the request we just sent with our estimate of the whole request.
            if let Some(n) = reply.input_tokens.filter(|n| *n > 0) {
                let request_text = json::to_string(&request);
                if let Some(o) = &self.config.token_observer {
                    (o.0)(&request_text, n);
                }
                let est = nexdra_state::context::estimate_tokens(&request_text).max(1);
                let ratio = (n as f64 / est as f64).clamp(1.0, 4.0);
                if (ratio - scale).abs() > 0.05 {
                    self.emit(&run_id, "agent.context.calibrated", Value::obj().with("step", Value::Num(step as f64)).with("scale", Value::Num((ratio * 100.0).round() / 100.0)));
                }
                scale = ratio;
            }
            let (tin, tout) = (reply.input_tokens.unwrap_or(0), reply.output_tokens.unwrap_or(0));
            run.total_input_tokens += tin;
            run.total_output_tokens += tout;
            let unreported = u64::from(reply.input_tokens.is_none() && reply.output_tokens.is_none());
            match run.usage_by_model.iter_mut().find(|u| u.0 == reply.model) {
                Some(u) => {
                    u.1 += tin;
                    u.2 += tout;
                    u.3 += 1;
                    u.4 += unreported;
                }
                None => run.usage_by_model.push((reply.model.clone(), tin, tout, 1, unreported)),
            }
            self.emit(
                &run_id,
                "agent.model.responded",
                Value::obj()
                    .with("step", Value::Num(step as f64))
                    .with("model", Value::str(&reply.model))
                    .with("model_changed", Value::Bool(reply.model_changed))
                    .with("input_tokens", Value::Num(tin as f64))
                    .with("output_tokens", Value::Num(tout as f64))
                    .with("tool_calls", Value::Num(reply.tool_calls.len() as f64))
                    .with("tool_names", Value::Arr(reply.tool_calls.iter().map(|c| Value::str(&c.name)).collect()))
                    .with("cached_tokens", reply.cached_tokens.map(|n| Value::Num(n as f64)).unwrap_or(Value::Null))
                    .with("usage_reported", Value::Bool(reply.input_tokens.is_some() || reply.output_tokens.is_some()))
                    .with("reasoning_summary", reply.reasoning_summary.as_ref().map(|t| Value::str(t)).unwrap_or(Value::Null))
                    .with("finish_reason", Value::str(&reply.finish_reason)),
            );
            let mut rec = StepRecord { step, model: reply.model.clone(), model_changed: reply.model_changed, input_tokens: tin, output_tokens: tout, tool_calls: Vec::new() };

            // Output cut-off (finish_reason = length). Valid partial text is kept and the answer is continued in a new
            // request with a larger allocation. A tool call cut off mid-arguments is never run (its JSON cannot be
            // trusted, and nothing completed is repeated): the model is asked to redo it smaller. When the allowed number
            // of continuations is used up the run ends and reports the truncation instead of claiming success.
            if reply.finish_reason == "length" && continuations < self.config.max_continuations {
                let cut_call = !reply.tool_calls.is_empty();
                if cut_call || !reply.text.trim().is_empty() || reply.text.is_empty() {
                    continuations += 1;
                    let bigger = (out_alloc.saturating_mul(2)).min(ceiling);
                    self.emit(
                        &run_id,
                        "agent.output.continued",
                        Value::obj()
                            .with("step", Value::Num(step as f64))
                            .with("attempt", Value::Num(continuations as f64))
                            .with("tool_call_cut", Value::Bool(cut_call))
                            .with("allocation_before", Value::Num(out_alloc as f64))
                            .with("allocation_after", Value::Num(bigger as f64)),
                    );
                    out_alloc = bigger;
                    let nudge_text = if cut_call {
                        "Your last reply was cut off by the output limit in the middle of a tool call, so that call was NOT run. Make the call again with less content in it (for a large file, write it in several smaller parts)."
                    } else {
                        "Your last reply was cut off by the output limit. Continue exactly where you stopped; do not repeat what you already wrote."
                    };
                    if !cut_call {
                        partial.push_str(&reply.text);
                    }
                    let draft = message("assistant", if reply.text.trim().is_empty() { "(cut off)" } else { &reply.text });
                    let nudge = message("user", nudge_text);
                    run.transcript.push(draft.clone());
                    run.transcript.push(nudge.clone());
                    units.push(Unit::new(format!("u{}", units.len()), vec![draft, nudge], Kind::History));
                    run.steps.push(rec);
                    continue 'steps;
                }
            }
            if reply.tool_calls.is_empty() && reply.text.trim().is_empty() && reply.finish_reason != "length" {
                empty_replies += 1;
                self.emit(&run_id, "agent.model.empty_reply", Value::obj().with("step", Value::Num(step as f64)).with("count", Value::Num(empty_replies as f64)));
                run.steps.push(rec);
                if empty_replies > MAX_EMPTY_REPLIES {
                    run.outcome = Outcome::ModelFailed(format!(
                        "the model returned an empty reply {} times in a row; it may not support this request (tools, or the size of the context). Try another model.",
                        empty_replies
                    ));
                    break 'steps;
                }
                let nudge = message("user", "Your last reply was empty. Continue the task with a tool call, or give your final answer in text.");
                run.transcript.push(nudge.clone());
                units.push(Unit::new(format!("u{}", units.len()), vec![nudge], Kind::History));
                continue 'steps;
            }
            empty_replies = 0;
            if reply.tool_calls.is_empty() {
                // Final-answer gate: a plan is a contract, so the model may not close the run claiming it is done while steps
                // the harness can verify are still unverified. It is sent back to finish, amend the plan, or say plainly what
                // was not done; if it still ends, the harness appends the facts itself so the answer cannot overstate.
                let mut text = format!("{}{}", partial, reply.text);
                if let Some(c) = ctl.as_ref().filter(|c| c.mode != crate::controller::Enforcement::Off) {
                    let open = c.unfinished_changing(&|t| self.needs_plan(t));
                    if !open.is_empty() && reply.finish_reason != "length" {
                        if gate_bounces < MAX_GATE_BOUNCES {
                            gate_bounces += 1;
                            self.emit(
                                &run_id,
                                "agent.final.gated",
                                Value::obj().with("step", Value::Num(step as f64)).with("unverified", Value::Num(open.len() as f64)).with("attempt", Value::Num(gate_bounces as f64)),
                            );
                            let draft = message("assistant", &reply.text);
                            let nudge = message("user", &format!("Not yet: the plan still has steps that were not verified by a successful tool call: {}. Do one of these: do the step; amend the plan with the plan tool and a revision_reason if it is no longer needed; or give a final answer that states plainly which of these were NOT done.", open.join(", ")));
                            run.transcript.push(draft.clone());
                            run.transcript.push(nudge.clone());
                            units.push(Unit::new(format!("u{}", units.len()), vec![draft, nudge], Kind::History));
                            run.steps.push(rec);
                            continue 'steps;
                        }
                        text = format!("{}\n\n[Harness notice: this run ended with plan steps NOT verified: {}. Treat them as not done.]", text.trim_end(), open.join(", "));
                        self.emit(&run_id, "agent.final.unverified", Value::obj().with("unverified", Value::Num(open.len() as f64)));
                        run.unverified_steps = open;
                    }
                }
                if reply.finish_reason == "length" && !text.trim().is_empty() {
                    text = format!(
                        "{}

[Harness notice: this answer was cut off by the model's output limit after {} continuation(s) and is incomplete.]",
                        text.trim_end(),
                        continuations
                    );
                    self.emit(&run_id, "agent.output.truncated_final", Value::obj().with("continuations", Value::Num(continuations as f64)));
                }
                // Something the person said while this answer was being written is not dropped: the model gets another turn.
                // At the circuit breaker they stay queued, and the host tells the person they were not acted on.
                let late = self.config.inbox.as_ref().filter(|_| step < hard).map(|i| (i.0)()).unwrap_or_default();
                if !late.is_empty() {
                    let draft = message("assistant", &text);
                    run.transcript.push(draft.clone());
                    let mut msgs = vec![draft];
                    for said in late {
                        let m = message("user", &said);
                        run.transcript.push(m.clone());
                        msgs.push(m);
                    }
                    units.push(Unit::new(format!("u{}", units.len()), msgs, Kind::History));
                    limit = limit.max(step + 1);
                    partial.clear();
                    run.steps.push(rec);
                    continue 'steps;
                }
                run.transcript.push(message("assistant", &text));
                run.final_text = text;
                run.final_truncated = reply.finish_reason == "length";
                run.outcome = Outcome::Completed;
                run.steps.push(rec);
                break 'steps;
            }

            // Normalize call ids (models sometimes omit or repeat them) and cap the number of calls.
            let mut calls: Vec<ToolCall> = Vec::new();
            let mut overflow: Vec<(String, String)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut provider_meta: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
            for (i, c) in reply.tool_calls.iter().enumerate() {
                let mut id = if c.id.is_empty() { format!("call_{}_{}", step, i) } else { c.id.clone() };
                if !seen.insert(id.clone()) {
                    id = format!("{}_{}_{}", id, step, i);
                    seen.insert(id.clone());
                }
                if let Some(m) = &c.provider_meta {
                    provider_meta.insert(id.clone(), m.clone());
                }
                if calls.len() >= self.config.max_tool_calls_per_step {
                    overflow.push((id, c.name.clone()));
                } else {
                    calls.push(ToolCall { id, tool_id: c.name.clone(), input: c.arguments.clone() });
                }
            }
            let assistant = Value::obj().with("role", Value::str("assistant")).with("content", Value::str(&reply.text)).with(
                "tool_calls",
                Value::Arr(
                    calls
                        .iter()
                        .map(|c| {
                            let v = Value::obj().with("id", Value::str(&c.id)).with("name", Value::str(&c.tool_id)).with("arguments", c.input.clone());
                            // Provider continuation data (e.g. a Gemini thought signature) goes back exactly as received.
                            match provider_meta.get(&c.id) {
                                Some(m) => v.with("provider_meta", m.clone()),
                                None => v,
                            }
                        })
                        .chain(overflow.iter().map(|(id, n)| {
                            let v = Value::obj().with("id", Value::str(id)).with("name", Value::str(n)).with("arguments", Value::obj());
                            match provider_meta.get(id) {
                                Some(m) => v.with("provider_meta", m.clone()),
                                None => v,
                            }
                        }))
                        .collect(),
                ),
            );
            let mut unit_msgs = vec![assistant];

            // Calls are examined in the order the model made them, so a plan submitted first in a step unlocks the
            // tools that follow it in the same step. Each call is either the plan itself, refused (no plan yet, or a
            // tool this agent may not use), or run.
            enum Fate {
                Plan(CallOutcome),
                Refused(CallOutcome),
                Run,
            }
            let tool_names: Vec<String> = self.exec.tool_ids().into_iter().filter(|t| self.tool_allowed(t)).collect();
            let mut fates: Vec<Fate> = Vec::new();
            for c in &calls {
                let fate = if self.config.require_plan && c.tool_id == PLAN_TOOL {
                    let revising = run.plan.is_some();
                    match validate_plan(&c.input, &tool_names, revising) {
                        Ok(p) => {
                            // Permission preflight: before the plan is accepted, find out what its tools will be allowed to do.
                            let pre = self.preflight(&run_id, &p);
                            let blocked: Vec<String> = pre.iter().filter(|i| i.status == "denied").map(|i| format!("{} ({}): {}", i.tool, i.category, i.detail)).collect();
                            if !blocked.is_empty() {
                                self.emit(&run_id, "agent.plan.rejected", Value::obj().with("step", Value::Num(step as f64)).with("preflight", Value::Bool(true)));
                                fates.push(Fate::Plan(CallOutcome::Finished(Err(ExecError::InvalidInput(format!(
                                    "plan rejected by the permission preflight: {}. Nothing was run. next: revise the plan so it does not depend on what is denied, or tell the person what is blocking it.",
                                    blocked.join("; ")
                                ))))));
                                continue;
                            }
                            let steps = p.get("steps").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
                            if revising {
                                run.plan_revisions += 1;
                            }
                            self.emit(
                                &run_id,
                                if revising { "agent.plan.revised" } else { "agent.plan.created" },
                                Value::obj().with("step", Value::Num(step as f64)).with("plan_steps", Value::Num(steps as f64)).with("revisions", Value::Num(run.plan_revisions as f64)),
                            );
                            let ack = Value::obj()
                                .with("status", Value::str("plan accepted"))
                                .with(
                                    "permissions",
                                    Value::Arr(
                                        pre.iter().map(|i| Value::obj().with("tool", Value::str(&i.tool)).with("category", Value::str(&i.category)).with("status", Value::str(&i.status))).collect(),
                                    ),
                                )
                                .with("plan_steps", Value::Num(steps as f64))
                                .with("next", Value::str("Carry out the plan one step at a time and check each expected result."));
                            if let Some(sink) = &self.config.plan_sink {
                                (sink.0)(&p, revising);
                            }
                            match ctl.as_mut() {
                                Some(c) => {
                                    let _ = c.amend(&p);
                                }
                                None => ctl = Some(crate::controller::Controller::new(self.config.plan_enforcement, &p)),
                            }
                            run.plan = Some(p);
                            Fate::Plan(CallOutcome::Finished(Ok(ack)))
                        }
                        Err(why) => {
                            self.emit(&run_id, "agent.plan.rejected", Value::obj().with("step", Value::Num(step as f64)));
                            Fate::Plan(CallOutcome::Finished(Err(ExecError::InvalidInput(format!("plan rejected: {}", why)))))
                        }
                    }
                } else if !self.tool_allowed(&c.tool_id) {
                    Fate::Refused(CallOutcome::Finished(Err(ExecError::Denied(Denial {
                        reason: format!("tool '{}' is not available to this agent", c.tool_id),
                        approval_declined: false,
                        kind: nexdra_kernel::permissions::DenialKind::Unavailable,
                    }))))
                } else if !self.tool_visible(&c.tool_id) {
                    self.emit(&run_id, "agent.tool.not_loaded", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)));
                    Fate::Refused(CallOutcome::Skipped(format!("'{}' is not loaded, so it cannot be called yet. next: call discover_capabilities with action=load and id=\"{}\" (action=search first if you are unsure it exists); loading gives you its schema and usage skill together.", c.tool_id, c.tool_id)))
                } else if let Some(note) = self.already_loaded_note(c) {
                    // A tool that is already loaded is available: it is used, not discovered again.
                    self.emit(&run_id, "agent.discovery.avoided", Value::obj().with("step", Value::Num(step as f64)));
                    Fate::Refused(CallOutcome::Skipped(note))
                } else if failures.get(&call_key(c)).copied().unwrap_or(0) >= MAX_SAME_FAILURES {
                    self.emit(&run_id, "agent.tool.repeat_blocked", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)));
                    Fate::Refused(CallOutcome::Skipped(format!("this exact call has already failed {} times; repeating it cannot succeed. Change the approach (different arguments or a different tool), or tell the person what is blocking you.", MAX_SAME_FAILURES)))
                } else if similar.get(&c.tool_id).is_some_and(|(_, n)| *n >= MAX_SIMILAR_FAILURES) {
                    self.emit(&run_id, "agent.tool.repeat_blocked", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)).with("kind", Value::str("similar")));
                    Fate::Refused(CallOutcome::Skipped(format!("'{}' has failed {} times in a row for the same reason, even with changed arguments. Changing a character will not help. next: address the cause named in the errors, use a different tool, or tell the person what is blocking you.", c.tool_id, MAX_SIMILAR_FAILURES)))
                } else if let Some(why) = guard.check(&c.tool_id, &call_key(c)) {
                    // Identical call, identical result, nothing changed since: failures are handled by the limits above.
                    self.emit(&run_id, "agent.loop.no_progress", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)));
                    Fate::Refused(CallOutcome::Skipped(why))
                } else if let Some(why) = causal_refusal(c, &known_paths) {
                    self.emit(&run_id, "agent.causality.refused", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)));
                    // A refusal counts as a failure, so repeating the refused call is caught by the same limits.
                    *failures.entry(call_key(c)).or_insert(0) += 1;
                    Fate::Refused(CallOutcome::Skipped(why))
                } else if self.config.require_plan && run.plan.is_none() && self.needs_plan(&c.tool_id) {
                    plan_refusals += 1;
                    self.emit(&run_id, "agent.plan.required", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)));
                    Fate::Refused(CallOutcome::Skipped("a plan is required before this tool, because it can change things and an unplanned change is expensive to undo. Call the plan tool first (objective, steps with a reason each, completion criteria); reading and searching are allowed before it.".into()))
                } else {
                    let mut refuse = None;
                    if let (Some(p), Some(ctl)) = (run.plan.as_ref().filter(|_| self.needs_plan(&c.tool_id)), ctl.as_mut()) {
                        if ctl.mode != crate::controller::Enforcement::Off {
                            match ctl.check_call(&c.tool_id, target_of(&c.input).as_deref(), c.input.get("command").and_then(|v| v.as_str())) {
                                crate::controller::Verdict::Allowed(step_id) => {
                                    call_steps.insert(c.id.clone(), step_id);
                                }
                                crate::controller::Verdict::Uncertain(why) => {
                                    self.emit(&run_id, "agent.plan.resume_check", Value::obj().with("step", Value::Num(step as f64)).with("tool", Value::str(&c.tool_id)));
                                    refuse = Some(why);
                                }
                                crate::controller::Verdict::Drift(why) => {
                                    let _ = p;
                                    self.emit(
                                        &run_id,
                                        "agent.plan.deviation",
                                        Value::obj()
                                            .with("step", Value::Num(step as f64))
                                            .with("tool", Value::str(&c.tool_id))
                                            .with("enforced", Value::Bool(ctl.mode == crate::controller::Enforcement::Strict)),
                                    );
                                    if ctl.mode == crate::controller::Enforcement::Strict {
                                        refuse = Some(format!("{}. The plan is a contract: this call is outside it. next: if the work really needs this, call the plan tool with the amended plan and a revision_reason; otherwise do the plan's next step.", why));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(msg) = refuse {
                        Fate::Refused(CallOutcome::Skipped(msg))
                    } else {
                        Fate::Run
                    }
                };
                fates.push(fate);
            }
            if let Some(c) = ctl.as_ref() {
                run.plan_state = Some(c.summary());
                self.checkpoint(c);
            }
            for (c, f) in calls.iter().zip(&fates) {
                if matches!(f, Fate::Run) {
                    self.note_dispatch(&mut tool_mem, c);
                }
            }
            run.tool_memory = tool_mem.report();
            run.tool_memory_state = tool_mem.snapshot();
            let runnable: Vec<ToolCall> = calls.iter().zip(&fates).filter(|(_, f)| matches!(f, Fate::Run)).map(|(c, _)| c.clone()).collect();
            let stream = StreamingToolExecutor::new(self.exec.clone(), self.principal.clone()).start(runnable);
            // A cancel request must reach running tools, not just stop the loop between steps.
            let watcher_done = Arc::new(AtomicBool::new(false));
            let results = std::thread::scope(|s| {
                let (c2, d2, st) = (cancel.clone(), watcher_done.clone(), stream.canceller());
                s.spawn(move || {
                    while !d2.load(Ordering::SeqCst) {
                        if c2.load(Ordering::SeqCst) {
                            st.store(true, Ordering::SeqCst);
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                });
                let mut done = stream.collect_all().into_iter();
                watcher_done.store(true, Ordering::SeqCst);
                // Merge back in call order.
                calls
                    .iter()
                    .zip(fates)
                    .map(|(c, f)| match f {
                        Fate::Plan(o) | Fate::Refused(o) => (c.id.clone(), o),
                        Fate::Run => done.next().unwrap_or_else(|| (c.id.clone(), CallOutcome::Skipped("lost result".into()))),
                    })
                    .collect::<Vec<_>>()
            });
            for (id, outcome) in &results {
                let tool = calls.iter().find(|c| &c.id == id).map(|c| c.tool_id.clone()).unwrap_or_default();
                if let (Some(c), CallOutcome::Finished(Err(e))) = (calls.iter().find(|c| &c.id == id), outcome) {
                    if !matches!(e, ExecError::Cancelled) {
                        *failures.entry(call_key(c)).or_insert(0) += 1;
                        let sig = failure_signature(&c.tool_id, e);
                        let entry = similar.entry(c.tool_id.clone()).or_insert((sig.clone(), 0));
                        if entry.0 == sig {
                            entry.1 += 1
                        } else {
                            *entry = (sig, 1)
                        }
                    }
                } else if let (Some(c), CallOutcome::Finished(Ok(_))) = (calls.iter().find(|c| &c.id == id), outcome) {
                    similar.remove(&c.tool_id);
                    if c.tool_id == CAUSAL_TOOL || c.tool_id == CAUSAL_READ_TOOL {
                        if let Some(k) = path_key(c) {
                            known_paths.insert(k);
                        }
                    }
                }
                if let (Some(ctl), Some(step_id)) = (ctl.as_mut(), call_steps.get(id)) {
                    match outcome {
                        CallOutcome::Finished(Ok(_)) => ctl.record(step_id, &tool, true),
                        CallOutcome::Finished(Err(_)) => {
                            ctl.record(step_id, &tool, false);
                            ctl.retry_allowed();
                        }
                        _ => {}
                    }
                    self.emit(&run_id, "agent.plan.state", Value::obj().with("unverified", Value::Num(ctl.unverified().len() as f64)));
                    run.plan_state = Some(ctl.summary());
                    self.checkpoint(ctl);
                }
                let (text, status) = self.render_result(outcome, calls.iter().find(|c| &c.id == id).map(|c| c.tool_id.as_str()).unwrap_or(""));
                if let Some(c) = calls.iter().find(|c| &c.id == id) {
                    if matches!(outcome, CallOutcome::Finished(_)) {
                        guard.record(&call_key(c), &text, self.needs_plan(&c.tool_id));
                    }
                }
                self.emit(
                    &run_id,
                    "agent.tool.result",
                    Value::obj().with("step", Value::Num(step as f64)).with("call_id", Value::str(id)).with("tool", Value::str(&tool)).with("status", Value::str(&status)),
                );
                rec.tool_calls.push((id.clone(), tool, status));
                unit_msgs.push(Value::obj().with("role", Value::str("tool")).with("content", Value::str(&text)).with("tool_call_id", Value::str(id)));
            }
            for (id, name) in overflow {
                unit_msgs.push(Value::obj().with("role", Value::str("tool")).with("content", Value::str("not executed: too many tool calls in one step")).with("tool_call_id", Value::str(&id)));
                rec.tool_calls.push((id, name, "skipped".into()));
            }
            run.transcript.extend(unit_msgs.iter().cloned());
            units.push(Unit::new(format!("u{}", units.len()), unit_msgs, Kind::ToolResult));
            last_progress = rec.tool_calls.iter().any(|c| c.2 == "ok");
            run.steps.push(rec);
            if self.config.require_plan && run.plan.is_none() && plan_refusals >= MAX_PLAN_REFUSALS {
                run.outcome = Outcome::ModelFailed(format!("the model did not submit a plan after {} refusals, so nothing was changed. This model may not use the plan tool; choose another model, or run with --no-plan if you accept unplanned changes.", plan_refusals));
                break 'steps;
            }
        }
        let (side_in, side_out) = self.model.take_side_usage();
        run.total_input_tokens += side_in;
        run.total_output_tokens += side_out;
        run.tool_memory = tool_mem.report();
        run.tool_memory_state = tool_mem.snapshot();
        complete_final(&mut run);
        if run.final_synthesized {
            self.emit(&run_id, "agent.final.synthesized", Value::obj().with("outcome", Value::str(run.outcome.label())));
        }
        self.emit(
            &run_id,
            "agent.run.finished",
            Value::obj()
                .with("outcome", Value::str(run.outcome.label()))
                .with("steps", Value::Num(run.steps.len() as f64))
                .with("tool_calls", Value::Num(run.steps.iter().map(|s| s.tool_calls.len()).sum::<usize>() as f64))
                .with("input_tokens", Value::Num(run.total_input_tokens as f64))
                .with("output_tokens", Value::Num(run.total_output_tokens as f64)),
        );
        run
    }
}
