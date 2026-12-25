//! `prepare_action` and `execute_action`: run a registered operation by its id, in two steps that cannot be merged.
//!
//!   1. `prepare_action` names an operation and its exact parameters. The PERSON is asked in chat (the same approver, the same yes/no
//!      reading as every other approval). Only a yes records a prepared action, bound to this operation, these parameters and the asking
//!      principal; the model gets its id. A no, a timeout or nobody to ask records nothing.
//!   2. `execute_action` names the same operation, the same parameters and the prepared id. `Dispatcher::execute` checks, in order: the
//!      registry, Emergency Lockdown, that a real handler is documented and registered, and `Store::redeem` (single use). Refusals before the
//!      redeem leave the approval usable.
//!
//! The handlers registered here do not mutate anything themselves: each calls the tool that already owns the operation (the workspace
//! tool) through the Executor as the calling principal, so the permission engine, the autonomy mode and the audit still decide. There is
//! one path to each change, not two. A consequence: in "ask" mode the person may also be asked by the tool's own permission check.

use nexdra_builtin_tools::{file_tool_platforms, schema};
use nexdra_kernel::dispatch::{Dispatched, Dispatcher};
use nexdra_kernel::json::Value;
use nexdra_kernel::operations::{self, AuthMode};
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine, Risk};
use nexdra_tool_runtime::{Classification, Effect, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// operation id -> (tool, that tool's action). Only operations whose real handler lives in a tool of this session appear here.
/// `workspace.delete` is deliberately absent: it has its own approved-plan flow (plan_approve, prepared_id, plan_execute).
const MAP: [(&str, &str, &str, &[&str]); 7] = [
    ("workspace.create_project", "workspace", "create_project", &["created", "already_created"]),
    ("workspace.create_object", "workspace", "create_object", &["created", "already_created"]),
    ("workspace.update_object", "workspace", "update", &["updated"]),
    ("workspace.link", "workspace", "link", &["linked"]),
    ("workspace.define_type", "workspace", "define_type", &["defined"]),
    ("workspace.trash", "workspace", "trash_file", &["trashed"]),
    ("workspace.import_file", "workspace", "import_file", &["imported"]),
];

/// Registers a handler for every mapped operation whose tool exists in this session. Returns the ids registered.
/// A handler reports success only when the tool's own `outcome` is one of the expected ones: the workspace tool answers "not_created"
/// (and asks a question) as an ordinary result, and that must be recorded as a failure, never as a finished operation.
pub fn register_handlers(d: &Dispatcher, exec: &Arc<Executor>) -> Result<Vec<&'static str>, String> {
    let mut done = vec![];
    for (op, tool, action, expected) in MAP {
        if exec.get_tool(tool).is_none() {
            continue;
        }
        let ex = exec.clone();
        d.register(
            op,
            Box::new(move |principal, params| {
                let input = params.clone().with("action", Value::str(action));
                let out = ex.execute(principal, tool, &input, None).map_err(|e| format!("{:?}", e))?;
                let outcome = out.get("outcome").and_then(|v| v.as_str()).unwrap_or("");
                if expected.contains(&outcome) {
                    Ok(out)
                } else {
                    let note = out.get("note").and_then(|v| v.as_str()).unwrap_or("");
                    Err(format!("the {} tool did not do it (outcome '{}'): {}", tool, if outcome.is_empty() { "none" } else { outcome }, note))
                }
            }),
        )?;
        done.push(op);
    }
    Ok(done)
}

const SKILL: &str = include_str!("../skills/actions.md");

fn spec(id: &str, description: &str, props: &str, effect: Effect) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: id.into(),
        description: description.into(),
        version: "1.0.0".into(),
        input_schema: schema(&format!(r#"{{"type":"object","required":["operation"],"additionalProperties":false,"properties":{}}}"#, props)),
        output_schema: schema(r#"{"type":"object","required":["status"]}"#),
        permissions: vec![],
        platforms: file_tool_platforms(),
        timeout: Duration::from_secs(360),
        classification: Classification { effect, parallel_safe: false, destructive: false, idempotent: false, aborts_siblings: false },
    }
}

fn skill() -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
    Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: SKILL.to_string() })
}

fn reply(status: &str, message: &str) -> Value {
    Value::obj().with("status", Value::str(status)).with("message", Value::str(message))
}

/// Longest parameter text put in front of the person.
const MAX_SHOWN_PARAMS: usize = 1500;

pub struct PrepareActionTool {
    spec: ToolSpec,
    engine: Arc<PermissionEngine>,
    dispatcher: Arc<Dispatcher>,
    exec: Weak<Executor>,
}

/// Why running this operation would be refused outright (not asked about) once the person said yes, or None. It reads the tool's own
/// declared needs and applies the engine's fixed rules (protected folders, the principal's categories and write roots). Asking the
/// person a question that can only end in a refusal is worse than saying so first.
fn would_be_refused(engine: &PermissionEngine, exec: &Executor, principal: &nexdra_kernel::permissions::Principal, op: &str, params: &Value) -> Option<String> {
    let (_, tool, action, _) = MAP.iter().find(|m| m.0 == op)?;
    let t = exec.get_tool(tool)?;
    let needs = t.needs(&params.clone().with("action", Value::str(action))).ok()?;
    for n in needs {
        if !principal.has(n.category) {
            return Some(format!("this agent does not hold {} access, so the operation would be refused", n.category.name()));
        }
        if let nexdra_kernel::permissions::Target::Path(p) = &n.target {
            if engine.is_protected_path(p) {
                return Some("the AI may not change files in the workspace's own data folder while the workspace is in 'ask' mode; only the person can set 'auto_safe' (nexdra-host wos, or the Workspace screen) so that the AI can make ordinary workspace changes".into());
            }
            if matches!(n.category, Category::Write | Category::Delete) && !principal.write_roots().iter().any(|r| p.starts_with(r)) {
                return Some("the folder is outside what this agent may write to".into());
            }
        }
    }
    None
}

impl PrepareActionTool {
    pub fn new(engine: Arc<PermissionEngine>, dispatcher: Arc<Dispatcher>, exec: &Arc<Executor>) -> PrepareActionTool {
        PrepareActionTool {
            spec: spec(
                "prepare_action",
                "Ask the person for permission to run one registered operation (for example workspace.create_project) with exact parameters. Returns a prepared_id only if they say yes; pass it to execute_action with the same operation and parameters.",
                r#"{"operation":{"type":"string","maxLength":80},"params":{"type":"object"},"reason":{"type":"string","maxLength":300}}"#,
                Effect::ReadOnly,
            ),
            engine,
            dispatcher,
            exec: Arc::downgrade(exec),
        }
    }
}

impl Tool for PrepareActionTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        skill()
    }
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }
    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let id = input.get("operation").and_then(|v| v.as_str()).unwrap_or("");
        let params = input.get("params").cloned().unwrap_or_else(Value::obj);
        let Some(op) = operations::lookup(id) else { return Ok(reply("refused", "That operation is not in the registry. Use the harness tool's actions search to find the right id.")) };
        if op.auth == AuthMode::Forbidden || id.starts_with("tool.") {
            return Ok(reply("refused", "That cannot be run from chat."));
        }
        if !self.dispatcher.is_registered(id) {
            return Ok(reply("not_available", "No handler is registered for that operation in this session, so there is nothing to prepare. Nothing was asked and nothing changed."));
        }
        if op.auth == AuthMode::None {
            return Ok(reply("not_needed", "This operation needs no approval; call execute_action directly."));
        }
        if self.engine.lockdown_on() {
            return Ok(reply("refused", "Emergency Lockdown is on: nothing can be approved or run until the person turns it off."));
        }
        if let Some(why) = self.exec.upgrade().and_then(|e| would_be_refused(&self.engine, &e, &ctx.principal, id, &params)) {
            return Ok(reply("not_available", &format!("Not asked: {}. Nothing was prepared or changed.", why)));
        }
        // The person sees everything they are approving, or is not asked: a cut-off list could hide what matters.
        let shown = nexdra_kernel::json::to_string(&params);
        if shown.chars().count() > MAX_SHOWN_PARAMS {
            return Ok(reply("not_available", "Not asked: the parameters are too long to show in full. Nothing was prepared or changed."));
        }
        let target = format!("{} ({}) with {}", op.title, op.id, shown);
        let mark = if op.auth == AuthMode::FreshEachTime { crate::session::ASK_EVERY_TIME } else { "" };
        let why = format!("{}the agent asks to run {} (the agent says: {})", mark, op.id, input.get("reason").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>());
        let risk = match op.risk {
            "RED" => Risk::Red,
            "GREEN" => Risk::Green,
            _ => Risk::Yellow,
        };
        match self.engine.ask_person(&ctx.principal, Category::Write, target.clone(), why, risk) {
            Ok(true) => {
                let pid = self.dispatcher.record_approval(id, &params, &ctx.principal, &target).map_err(ToolError::Failed)?;
                Ok(reply("prepared", "The person said yes. Call execute_action once with this operation, exactly these params and the prepared_id.")
                    .with("prepared_id", Value::str(&pid))
                    .with("operation", Value::str(id)))
            }
            Ok(false) => Ok(reply("declined", "The person declined. Nothing was prepared or changed. Do not ask again unchanged.")),
            Err(e) => Ok(reply("not_asked", &format!("Nobody could be asked right now ({}). Nothing was prepared or changed.", e))),
        }
    }
}

pub struct ExecuteActionTool {
    spec: ToolSpec,
    dispatcher: Arc<Dispatcher>,
}

impl ExecuteActionTool {
    pub fn new(dispatcher: Arc<Dispatcher>) -> ExecuteActionTool {
        ExecuteActionTool {
            spec: spec(
                "execute_action",
                "Run a registered operation the person approved with prepare_action: same operation, same params, plus the prepared_id. Works once.",
                r#"{"operation":{"type":"string","maxLength":80},"params":{"type":"object"},"prepared_id":{"type":"string","maxLength":100}}"#,
                Effect::Mutating,
            ),
            dispatcher,
        }
    }
}

impl Tool for ExecuteActionTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        skill()
    }
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }
    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let id = input.get("operation").and_then(|v| v.as_str()).unwrap_or("");
        let params = input.get("params").cloned().unwrap_or_else(Value::obj);
        let pid = input.get("prepared_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        Ok(match self.dispatcher.execute(id, pid, &params, &ctx.principal) {
            Dispatched::Done(v) => reply("done", "The operation ran. Check the result before telling the person it worked.").with("result", v),
            Dispatched::Failed(e) => reply("failed", &format!("The operation ran and failed: {}. The approval was used; ask again if the person still wants it.", e)),
            Dispatched::Refused(m) => reply("refused", &format!("{} Nothing ran.", m)),
        })
    }
}
