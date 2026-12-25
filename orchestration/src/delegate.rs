//! The `task` tool: a parent delegates a batch of bounded tasks. Each runs as an independent agent
//! under a principal that is a SUBSET of the caller's, with its own context, a tool allow-list, a
//! budget, and a result contract. Dependencies order the tasks; results are validated before they
//! are reported as completed.

use crate::graph::waves;
use crate::task::{TaskManager, TaskState};
use crate::validate::{contract_text, validate, Contract, Report, Verdict};
use nexdra_agent_loop::{Agent, AgentConfig, ModelClient, Outcome};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, Principal};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::catalog::{Bindings, Catalog, ToolSource, META_TOOL_ID};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const MAX_TASKS_PER_CALL: usize = 8;
const MAX_STEPS_CAP: usize = 20;
const DEFAULT_STEPS: usize = 10;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;

struct Spec {
    id: String,
    agent: Option<String>,
    objective: String,
    instructions: String,
    required_output: String,
    tools: Option<Vec<String>>,
    depends_on: Vec<String>,
    max_steps: usize,
    timeout: Duration,
    contract: Contract,
    /// Resume a waiting child (token) with this reply.
    resume: Option<String>,
    reply: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskOutcome {
    pub id: String,
    pub agent: String,
    pub task_id: String,
    pub state: TaskState,
    pub report: Option<Report>,
    pub reasons: Vec<String>,
    pub steps: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Set when the child is waiting for an answer: the question and the token to resume it with.
    pub question: Option<String>,
    pub resume: Option<String>,
}

pub struct TaskTool {
    spec: ToolSpec,
    exec: Weak<Executor>,
    model: Arc<dyn ModelClient>,
    bus: Arc<EventBus>,
    manager: Arc<TaskManager>,
    base: AgentConfig,
    discovery: Mutex<Option<Discovery>>,
    /// Read-only capability sources (skills, workflows, features, MCP servers, hooks) children may also discover. Never
    /// the agent kind, and none of these activates a tool, so they cannot widen what a child may call.
    child_sources: Mutex<Vec<Arc<dyn nexdra_tool_runtime::catalog::CapabilitySource>>>,
    child_ranking: std::sync::atomic::AtomicBool,
    waiting: Mutex<Arc<crate::suspend::SuspendStore>>,
    /// Tokens being resumed right now: one resume per token at a time (two `task` entries with the same token would
    /// otherwise run the same child twice from the same stored conversation).
    resuming: Mutex<std::collections::HashSet<String>>,
}

struct Resuming<'a>(&'a Mutex<std::collections::HashSet<String>>, String);
impl Drop for Resuming<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

/// Switches delegated children to the same Harness-first rules as their parent: each child gets its own catalogue
/// (tools limited to its allow-list, no agent kind, so no further delegation by card) and starts with nothing loaded.
#[derive(Clone)]
struct Discovery {
    bindings: Arc<Bindings>,
    cards: Option<crate::cards::DirsFn>,
}

fn schema(text: &str) -> Value {
    json::parse(text).expect("built-in schema is valid JSON")
}

impl TaskTool {
    /// `exec` is held weakly: the tool is registered inside that executor.
    pub fn new(exec: &Arc<Executor>, model: Arc<dyn ModelClient>, bus: Arc<EventBus>, manager: Arc<TaskManager>, base: AgentConfig) -> TaskTool {
        TaskTool {
            spec: ToolSpec {
                id: "task".into(),
                name: "Task".into(),
                description: "Delegate bounded tasks to independent sub-agents. Each task has an id, optional agent (an installed Agent Card id found through discover_capabilities; it names a specialist, it grants nothing), objective, instructions, required_output, optional tools (default: read-only tools), depends_on (ids in this call), max_steps and expect_files. Returns one validated result per task. A sub-agent that needs an answer returns state needs_input with a question and a resume token: continue it with a task that has only id, resume and reply.".into(),
                version: "1.0.0".into(),
                input_schema: schema(r#"{"type":"object","required":["tasks"],"additionalProperties":false,"properties":{"tasks":{"type":"array","items":{"type":"object","required":["id"],"additionalProperties":false,"properties":{"id":{"type":"string","minLength":1,"maxLength":32},"resume":{"type":"string","maxLength":64},"reply":{"type":"string","maxLength":4000},"agent":{"type":"string","maxLength":40},"objective":{"type":"string","minLength":1,"maxLength":2000},"instructions":{"type":"string","maxLength":8000},"required_output":{"type":"string","minLength":1,"maxLength":2000},"tools":{"type":"array","items":{"type":"string"}},"depends_on":{"type":"array","items":{"type":"string"}},"max_steps":{"type":"integer","minimum":1,"maximum":20},"timeout_secs":{"type":"integer","minimum":1,"maximum":600},"require_tool_use":{"type":"boolean"},"expect_files":{"type":"array","items":{"type":"string"}}}}}}}"#),
                output_schema: schema(r#"{"type":"object","required":["results"]}"#),
                permissions: vec![],
                platforms: vec![("linux", Support::Supported), ("macos", Support::Supported), ("windows", Support::Supported), ("android", Support::Supported)],
                timeout: Duration::from_secs(1800),
                classification: Classification { aborts_siblings: false, ..Classification::WRITE },
            },
            exec: Arc::downgrade(exec),
            model,
            bus,
            manager,
            base,
            discovery: Mutex::new(None),
            child_sources: Mutex::new(Vec::new()),
            child_ranking: std::sync::atomic::AtomicBool::new(false),
            waiting: Mutex::new(Arc::new(crate::suspend::SuspendStore::in_memory())),
            resuming: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Children then run under the parent's discovery rules, and `agent` cards are looked up in `cards_dir`. Without
    /// this call (the `--all-tools` escape hatch) children are offered their allowed tools directly, as before.
    pub fn enable_discovery(&self, bindings: Arc<Bindings>, cards: Option<crate::cards::DirsFn>) {
        *self.discovery.lock().unwrap_or_else(|e| e.into_inner()) = Some(Discovery { bindings, cards });
    }

    /// Lets children discover more than tools: the given sources are added to every child's catalogue next to its
    /// restricted tool source. Sources of kind `tool` or `agent` are ignored (tools are limited by the task's list; a child
    /// never delegates by card). Loading from these sources returns guidance only; it activates nothing.
    pub fn enable_child_sources(&self, sources: Vec<Arc<dyn nexdra_tool_runtime::catalog::CapabilitySource>>) {
        let ok: Vec<_> = sources.into_iter().filter(|s| s.kind() != "tool" && s.kind() != "agent").collect();
        *self.child_sources.lock().unwrap_or_else(|e| e.into_inner()) = ok;
    }

    /// Keeps children that are waiting for an answer in `dir`, ENCRYPTED and signed (keys in `keys`), so the answer can
    /// arrive in a later session. If OpenSSL 3 is unavailable this returns an error and the store stays in memory for
    /// the session (never plaintext on disk).
    pub fn enable_waiting_store(&self, dir: std::path::PathBuf, keys: std::path::PathBuf) -> Result<(), String> {
        *self.waiting.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(crate::suspend::SuspendStore::in_dir(dir, keys)?);
        Ok(())
    }

    fn store(&self) -> Arc<crate::suspend::SuspendStore> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// One line per waiting child for the delegating agent's system prompt, so a reply that arrives in a new session is
    /// routed back by the model with `task` + `resume`. Only the token and the card id go into the SYSTEM prompt: the
    /// question is the child's own words (it may have been steered by text the child read), so it is never promoted to
    /// system level; the delegating agent has it in its own conversation as the earlier `task` result.
    pub fn waiting_note(&self) -> String {
        let w = self.store().list();
        if w.is_empty() {
            return String::new();
        }
        let mut t = String::from("\n\n# Sub-agents waiting for an answer\nIf the person's message answers a question that a sub-agent asked (you saw it in an earlier `task` result), call the `task` tool with a task whose `resume` is the matching token below and whose `reply` is their answer, in their words. Do not guess an answer for them.\n");
        for x in w.iter().take(8) {
            t.push_str(&format!("- token {} (agent: {})\n", x.token, if x.agent.is_empty() { "none" } else { &x.agent }));
        }
        t
    }

    /// Children's searches use the same model-assisted (reorder-only) ranking as the parent.
    pub fn enable_child_ranking(&self, on: bool) {
        self.child_ranking.store(on, Ordering::SeqCst);
    }

    fn parse(&self, input: &Value, exec: &Executor) -> Result<Vec<Spec>, ToolError> {
        let bad = |m: String| ToolError::Failed(m);
        let tasks = input.get("tasks").and_then(|t| t.as_array()).ok_or_else(|| bad("tasks must be a list".into()))?;
        if tasks.is_empty() || tasks.len() > MAX_TASKS_PER_CALL {
            return Err(bad(format!("between 1 and {} tasks per call", MAX_TASKS_PER_CALL)));
        }
        let known = exec.tool_ids();
        let mut out = Vec::new();
        for t in tasks {
            let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let id = s("id");
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
                return Err(bad(format!("task id '{}' must be lowercase letters, digits, - or _", id)));
            }
            let list = |k: &str| t.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect::<Vec<_>>());
            let tools = list("tools");
            if let Some(ts) = &tools {
                for tool in ts {
                    if !known.contains(tool) {
                        return Err(bad(format!("task '{}' names unknown tool '{}'", id, tool)));
                    }
                }
            }
            let resume = t.get("resume").and_then(|v| v.as_str()).map(String::from);
            let reply = s("reply");
            if resume.is_some() {
                if reply.trim().is_empty() {
                    return Err(bad(format!("task '{}' resumes a waiting sub-agent and needs a non-empty reply", id)));
                }
            } else {
                if !reply.is_empty() {
                    return Err(bad(format!("task '{}' has a reply but no resume token", id)));
                }
                for k in ["objective", "instructions", "required_output"] {
                    if k != "instructions" && s(k).trim().is_empty() {
                        return Err(bad(format!("task '{}' needs a non-empty {}", id, k)));
                    }
                }
            }
            let tools_nonempty = tools.as_ref().is_none_or(|t| !t.is_empty());
            let agent = t.get("agent").and_then(|v| v.as_str()).map(String::from);
            out.push(Spec {
                id,
                agent,
                objective: s("objective"),
                instructions: s("instructions"),
                required_output: s("required_output"),
                tools,
                depends_on: list("depends_on").unwrap_or_default(),
                max_steps: (t.get("max_steps").and_then(|v| v.as_i64()).unwrap_or(DEFAULT_STEPS as i64).max(1) as usize).min(MAX_STEPS_CAP),
                timeout: Duration::from_secs((t.get("timeout_secs").and_then(|v| v.as_i64()).unwrap_or(DEFAULT_TIMEOUT_SECS as i64).max(1) as u64).min(MAX_TIMEOUT_SECS)),
                contract: Contract { require_tool_use: t.get("require_tool_use").and_then(|v| v.as_bool()).unwrap_or(tools_nonempty), expect_files: list("expect_files").unwrap_or_default() },
                resume,
                reply,
            });
        }
        Ok(out)
    }

    /// Default tools: those that cannot change anything.
    fn default_tools(exec: &Executor) -> Vec<String> {
        exec.tool_ids().into_iter().filter(|id| exec.spec_of(id).is_some_and(|s| s.classification.effect == nexdra_tool_runtime::Effect::ReadOnly)).collect()
    }

    fn run_one(&self, exec: &Arc<Executor>, caller: &Principal, spec: &Spec, deadline: std::time::Instant, dep_note: &str, task_ids: &std::sync::Mutex<Vec<String>>) -> (TaskOutcome, String) {
        let mut outcome = TaskOutcome {
            id: spec.id.clone(),
            agent: spec.agent.clone().unwrap_or_default(),
            task_id: String::new(),
            state: TaskState::Failed,
            report: None,
            reasons: vec![],
            steps: 0,
            input_tokens: 0,
            output_tokens: 0,
            question: None,
            resume: None,
        };
        let (task_id, cancel) = match self.manager.create(caller) {
            Ok(x) => x,
            Err(e) => {
                outcome.reasons.push(e);
                return (outcome, String::new());
            }
        };
        outcome.task_id = task_id.clone();
        let disc = self.discovery.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // Resuming: the stored conversation, tool list and contract come back; the caller's CURRENT permissions still bound
        // the child (it is derived again below), and a different caller cannot use the token.
        let store = self.store();
        let mut resumed: Option<crate::suspend::Waiting> = None;
        let mut _guard: Option<Resuming> = None;
        if let Some(tok) = &spec.resume {
            if !self.resuming.lock().unwrap_or_else(|e| e.into_inner()).insert(tok.clone()) {
                let e = format!("'{}' is already being resumed by another task in this call", tok);
                self.manager.finish(&task_id, TaskState::Failed, &e);
                outcome.reasons.push(e);
                return (outcome, task_id);
            }
            _guard = Some(Resuming(&self.resuming, tok.clone()));
            let checked = store.get(tok, caller.id()).and_then(|w| {
                if w.turns >= crate::suspend::MAX_TURNS {
                    Err(format!("this sub-agent has already asked {} questions; it is not resumed again", w.turns))
                } else {
                    Ok(w)
                }
            });
            match checked {
                Ok(w) => resumed = Some(w),
                Err(e) => {
                    self.manager.finish(&task_id, TaskState::Failed, &e);
                    outcome.reasons.push(e);
                    return (outcome, task_id);
                }
            }
        }
        // A resumed child stays who it was: a card named on the resume cannot give it that card's exceptions.
        let agent_name: Option<String> = match &resumed {
            Some(w) => Some(w.agent.clone()).filter(|a| !a.is_empty()),
            None => spec.agent.clone(),
        };
        outcome.agent = agent_name.clone().unwrap_or_default();
        let contract = match &resumed {
            Some(w) => Contract { require_tool_use: w.require_tool_use, expect_files: w.expect_files.clone() },
            None => spec.contract.clone(),
        };
        let max_steps = resumed.as_ref().map(|w| w.max_steps).unwrap_or(spec.max_steps);
        // An Agent Card is looked up with the same validation discovery uses. It adds a name and instructions, never authority.
        let mut card_prompt = String::new();
        let mut card_speaks = false;
        let mut card_needs: Vec<String> = vec![];
        if let Some(agent) = &agent_name {
            let loaded = match disc.as_ref().and_then(|d| d.cards.as_ref()) {
                None => Err("no agent cards are installed".to_string()),
                Some(f) => crate::cards::load_card_in(&f().into_iter().map(|(d, _)| d).collect::<Vec<_>>(), agent),
            };
            match loaded {
                Ok((card, prompt)) => {
                    card_speaks = card.may_speak_to_user;
                    card_needs = card.needs_tools.clone();
                    card_prompt = format!("\n\nYou act as the specialist '{}' ({} v{}). {}\n{}", card.id, card.name, card.version, card.summary, prompt.unwrap_or_default());
                    self.manager.set_agent(&task_id, &card.id);
                }
                Err(e) => {
                    self.manager.finish(&task_id, TaskState::Failed, &e);
                    outcome.reasons.push(e);
                    return (outcome, task_id);
                }
            }
        }
        task_ids.lock().unwrap_or_else(|e| e.into_inner()).push(task_id.clone());
        let tools = match &resumed {
            Some(w) => w.tools.clone(),
            None => spec.tools.clone().unwrap_or_else(|| Self::default_tools(exec)),
        };
        if let Some(gone) = tools.iter().find(|t| exec.spec_of(t).is_none()) {
            let why = format!("cannot resume: tool '{}' is no longer available", gone);
            self.manager.finish(&task_id, TaskState::Failed, &why);
            outcome.reasons.push(why);
            return (outcome, task_id);
        }
        // A card's `needs_tools` are requirements the delegating agent must satisfy by listing them; the card cannot add them.
        let missing: Vec<&String> = card_needs.iter().filter(|n| !tools.contains(n)).collect();
        if !missing.is_empty() {
            let why = format!("agent '{}' needs tools the task does not allow: {}", agent_name.clone().unwrap_or_default(), missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
            self.manager.finish(&task_id, TaskState::Failed, &why);
            outcome.reasons.push(why);
            return (outcome, task_id);
        }
        // The child's categories: what the caller has AND what the allowed tools can need.
        let mut cats: Vec<Category> = Vec::new();
        for t in &tools {
            if let Some(ts) = exec.spec_of(t) {
                for c in ts.permissions {
                    if caller.has(c) && !cats.contains(&c) {
                        cats.push(c);
                    }
                }
            }
        }
        let child = match caller.derive_child(&format!("{}.{}", caller.id(), task_id), &cats, caller.roots(), caller.write_roots()) {
            Ok(c) => c,
            Err(e) => {
                self.manager.finish(&task_id, TaskState::Failed, &e);
                outcome.reasons.push(format!("cannot create sub-agent: {}", e));
                return (outcome, String::new());
            }
        };
        if !self.manager.start(&task_id) {
            self.manager.finish(&task_id, TaskState::Cancelled, "cancelled before start");
            outcome.state = TaskState::Cancelled;
            outcome.reasons.push("cancelled before start".into());
            return (outcome, String::new());
        }
        // ACS: the child starts with the parent's baseline only; whatever it acquires ends when its task ends.
        exec.engine().acs_child_started(&child);
        exec.engine().tag_agent(child.id(), agent_name.as_deref());
        let acs_child_id = child.id().to_string();
        let mut config = self.base.clone();
        config.system_prompt = format!("{}\n\nYou are a sub-agent working on one delegated task. Stay within it.{}\n{}", self.base.system_prompt, card_prompt, contract_text());
        config.max_steps = max_steps;
        config.max_steps_hard = max_steps; // delegated tasks stay inside the bound the caller set
        let mut child_tools = tools.clone();
        let child_id = child.id().to_string();
        if let Some(d) = &disc {
            // Same discovery rules as the parent: the child starts with only the meta-tool and loads what it needs from
            // ITS allow-list. It never sees the parent's loaded set, and delegation (`task`) is not discoverable by it.
            child_tools.retain(|t| t != "task" && t != META_TOOL_ID);
            let cat = Catalog::new();
            cat.add_source(Arc::new(ToolSource::restricted(exec.clone(), "builtin", &child_tools)));
            for src in self.child_sources.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                cat.add_source(src.clone());
            }
            if self.child_ranking.load(Ordering::SeqCst) {
                cat.set_ranker(Some(nexdra_agent_loop::ranker::model_ranker(self.model.clone(), Arc::downgrade(&cat), self.bus.clone(), Default::default())));
            }
            d.bindings.bind(&child_id, cat.clone());
            config.catalog = Some(cat);
            child_tools.push(META_TOOL_ID.to_string());
        }
        config.allowed_tools = Some(child_tools);
        config.deadline = Some(spec.timeout.min(deadline.saturating_duration_since(std::time::Instant::now())));
        let agent = Agent { exec: exec.clone(), principal: Arc::new(child), model: self.model.clone(), bus: self.bus.clone(), config };
        let prompt =
            format!("Objective: {}\n\nInstructions: {}\n\nRequired output: {}\n\nTools you may use: {}.{}", spec.objective, spec.instructions, spec.required_output, tools.join(", "), dep_note);
        let run = match &resumed {
            Some(w) => agent.run_with_history(&w.transcript, &spec.reply, cancel.clone()),
            None => agent.run(&prompt, cancel.clone()),
        };
        if let Some(d) = &disc {
            d.bindings.unbind(&child_id);
        }
        exec.engine().acs_end_principal(&acs_child_id);
        outcome.steps = run.steps.len();
        outcome.input_tokens = run.total_input_tokens;
        outcome.output_tokens = run.total_output_tokens;
        let exists = |rel: &str| {
            let input = Value::obj().with("path", Value::str(rel)).with("operation", Value::str("stat"));
            exec.execute(caller, "read", &input, None).is_ok()
        };
        let asked = if run.outcome == Outcome::Completed && !cancel.load(Ordering::SeqCst) { crate::validate::parse_question(&run.final_text) } else { None };
        let (state, reason) = if run.outcome == Outcome::Cancelled || cancel.load(Ordering::SeqCst) {
            outcome.reasons.push("cancelled".into());
            (TaskState::Cancelled, "cancelled".to_string())
        } else if let Some(q) = asked {
            // The child asks instead of reporting. Keep the conversation under a token; the question goes to the parent in the
            // result (and to the person when the card may speak). A child that asks too often, or cannot be stored, fails.
            let turns = resumed.as_ref().map(|w| w.turns).unwrap_or(0) + 1;
            let token = resumed.as_ref().map(|w| w.token.clone()).unwrap_or_else(|| store.new_token());
            let w = crate::suspend::Waiting {
                token: token.clone(),
                parent: caller.id().to_string(),
                agent: agent_name.clone().unwrap_or_default(),
                tools: tools.clone(),
                transcript: run.transcript.clone(),
                turns,
                question: q.clone(),
                require_tool_use: contract.require_tool_use,
                expect_files: contract.expect_files.clone(),
                max_steps,
                created: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            };
            if turns >= crate::suspend::MAX_TURNS {
                let why = format!("the sub-agent asked its {}th question; the limit is {} (decide for it or do the work yourself)", turns, crate::suspend::MAX_TURNS - 1);
                outcome.reasons.push(why.clone());
                (TaskState::Failed, why)
            } else {
                match store.put(&w) {
                    Ok(()) => {
                        outcome.question = Some(q.clone());
                        outcome.resume = Some(token);
                        (TaskState::NeedsInput, "waiting for an answer".to_string())
                    }
                    Err(e) => {
                        outcome.reasons.push(e.clone());
                        (TaskState::Failed, e)
                    }
                }
            }
        } else {
            match validate(&run, &contract, &exists) {
                Verdict::Accepted(r) => {
                    outcome.report = Some(r);
                    (TaskState::Completed, String::new())
                }
                Verdict::Failed(why) => {
                    outcome.reasons.push(why.clone());
                    (TaskState::Failed, why)
                }
                Verdict::Rejected(rs) => {
                    let why = rs.join("; ");
                    outcome.reasons = rs;
                    (TaskState::Rejected, why)
                }
            }
        };
        self.manager.finish(&task_id, state, &reason);
        outcome.state = state;
        // A resumed child that did not ask again is done with its stored conversation (finished, failed or cancelled).
        if let (Some(w), true) = (&resumed, state != TaskState::NeedsInput) {
            store.remove(&w.token);
        }
        // Only a card that declares may_speak_to_user can put a message in front of the person, and only a validated
        // report. Every other agent speaks to its parent through the task result alone.
        if let (true, Some(agent), Some(q)) = (card_speaks && state == TaskState::NeedsInput, agent_name.as_ref(), outcome.question.as_ref()) {
            let payload = Value::obj().with("speaker", Value::str(agent)).with("task_id", Value::str(&task_id)).with("text", Value::str(&cap(q, 1500))).with("awaiting_reply", Value::Bool(true));
            let _ = self.bus.publish(nexdra_kernel::event::Event::new("agent.message", "task-manager", payload).with_correlation(&task_id));
        }
        if let (true, Some(agent), Some(r)) = (card_speaks && state == TaskState::Completed, agent_name.as_ref(), outcome.report.as_ref()) {
            let payload = Value::obj().with("speaker", Value::str(agent)).with("task_id", Value::str(&task_id)).with("text", Value::str(&cap(&r.summary, 1500)));
            let _ = self.bus.publish(nexdra_kernel::event::Event::new("agent.message", "task-manager", payload).with_correlation(&task_id));
        }
        (outcome, task_id)
    }
}

fn cap(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut e = n;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    format!("{}...", &s[..e])
}

impl Tool for TaskTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/task.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let exec = self.exec.upgrade().ok_or_else(|| ToolError::Failed("executor is gone".into()))?;
        let specs = self.parse(input, &exec)?;
        let order = waves(&specs.iter().map(|s| (s.id.clone(), s.depends_on.clone())).collect::<Vec<_>>()).map_err(ToolError::Failed)?;
        let mut outcomes: Vec<Option<TaskOutcome>> = vec![None; specs.len()];
        let finished = std::sync::atomic::AtomicBool::new(false);
        let task_ids = std::sync::Mutex::new(Vec::<String>::new());

        std::thread::scope(|scope| {
            // Cancelling the caller cancels every task started by this call.
            scope.spawn(|| {
                while !finished.load(Ordering::SeqCst) {
                    if ctx.cancel.load(Ordering::SeqCst) {
                        for id in task_ids.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                            self.manager.cancel(id);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
            for wave in &order {
                let mut handles = Vec::new();
                for &i in wave {
                    let spec = &specs[i];
                    let blocked: Vec<&str> = spec
                        .depends_on
                        .iter()
                        .filter(|d| !specs.iter().position(|s| &s.id == *d).and_then(|j| outcomes[j].as_ref()).is_some_and(|o| o.state == TaskState::Completed))
                        .map(|d| d.as_str())
                        .collect();
                    if !blocked.is_empty() || ctx.cancel.load(Ordering::SeqCst) {
                        let reason = if blocked.is_empty() { "cancelled".to_string() } else { format!("dependency not completed: {}", blocked.join(", ")) };
                        let state = if blocked.is_empty() { TaskState::Cancelled } else { TaskState::Skipped };
                        outcomes[i] = Some(TaskOutcome {
                            id: spec.id.clone(),
                            agent: spec.agent.clone().unwrap_or_default(),
                            task_id: String::new(),
                            state,
                            report: None,
                            reasons: vec![reason],
                            steps: 0,
                            input_tokens: 0,
                            output_tokens: 0,
                            question: None,
                            resume: None,
                        });
                        continue;
                    }
                    let dep_note = if spec.depends_on.is_empty() {
                        String::new()
                    } else {
                        let lines: Vec<String> = spec
                            .depends_on
                            .iter()
                            .filter_map(|d| {
                                specs.iter().position(|s| &s.id == d).and_then(|j| outcomes[j].as_ref()).and_then(|o| o.report.as_ref().map(|r| format!("- {}: {}", o.id, cap(&r.summary, 500))))
                            })
                            .collect();
                        format!("\n\nResults of tasks you depend on:\n{}", lines.join("\n"))
                    };
                    let (exec, task_ids, this) = (&exec, &task_ids, &*self);
                    let caller = &ctx.principal;
                    let deadline = ctx.deadline;
                    handles.push((i, scope.spawn(move || this.run_one(exec, caller, spec, deadline, &dep_note, task_ids).0)));
                }
                for (i, h) in handles {
                    outcomes[i] = h.join().ok();
                }
            }
            finished.store(true, Ordering::SeqCst);
        });

        let results: Vec<Value> = specs
            .iter()
            .zip(outcomes.iter())
            .map(|(s, o)| {
                let o = o.clone().unwrap_or(TaskOutcome {
                    id: s.id.clone(),
                    agent: s.agent.clone().unwrap_or_default(),
                    task_id: String::new(),
                    state: TaskState::Failed,
                    report: None,
                    reasons: vec!["task thread failed".into()],
                    steps: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    question: None,
                    resume: None,
                });
                let mut v = Value::obj()
                    .with("id", Value::str(&o.id))
                    .with("agent", Value::str(&o.agent))
                    .with("task_id", Value::str(&o.task_id))
                    .with("state", Value::str(o.state.label()))
                    .with("steps", Value::Num(o.steps as f64))
                    .with("input_tokens", Value::Num(o.input_tokens as f64))
                    .with("output_tokens", Value::Num(o.output_tokens as f64));
                if let (Some(q), Some(t)) = (&o.question, &o.resume) {
                    v = v.with("question", Value::str(&cap(q, 1000))).with("resume", Value::str(t));
                }
                if let Some(r) = &o.report {
                    v = v.with("summary", Value::str(&cap(&r.summary, 1500))).with("evidence", Value::Arr(r.evidence.iter().take(5).map(|e| Value::str(&cap(e, 200))).collect()));
                }
                if !o.reasons.is_empty() {
                    v = v.with("reasons", Value::Arr(o.reasons.iter().map(|r| Value::str(&cap(r, 300))).collect()));
                }
                v
            })
            .collect();
        let completed = outcomes.iter().flatten().filter(|o| o.state == TaskState::Completed).count();
        Ok(Value::obj().with("results", Value::Arr(results)).with("completed", Value::Num(completed as f64)).with("total", Value::Num(specs.len() as f64)))
    }
}
