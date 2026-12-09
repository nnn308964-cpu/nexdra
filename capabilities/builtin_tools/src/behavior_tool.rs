//! `manage_behavior`: how the agent turns "from now on, always do X" into a stored behavioral rule, and lists, changes or removes one,
//! when the person asks in ordinary language.
//!
//! The tool has no authority of its own. Reading is free; every change shows the person the exact rule and asks for a yes through the
//! engine's normal approval prompt, and nothing is stored on a no, a timeout or when nobody can be asked. The result reports what was
//! really stored (the rule as saved, with its id), never what was intended, and the person can undo the last change at any time
//! (`nexdra behavior undo`).

use crate::behavior::{Meta, Store};
use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine, Risk};
use nexdra_tool_runtime::{Classification, Effect, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct ManageBehaviorTool {
    spec: ToolSpec,
    engine: Arc<PermissionEngine>,
    dir: PathBuf,
    project_id: String,
}

impl ManageBehaviorTool {
    pub fn new(engine: Arc<PermissionEngine>, dir: PathBuf, project_id: String) -> ManageBehaviorTool {
        ManageBehaviorTool {
            engine,
            dir,
            project_id,
            spec: ToolSpec {
                id: "manage_behavior".into(),
                name: "Manage behavioral rules".into(),
                description: "List, add, edit, disable, enable, delete or undo the person's persistent behavioral rules (how they want you to work in future conversations). Changes are shown to the person and need their yes.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["action"],"additionalProperties":false,"properties":{
                        "action":{"type":"string","enum":["list","add","edit","disable","enable","delete","undo"]},
                        "id":{"type":"string","maxLength":16},
                        "text":{"type":"string","maxLength":600},
                        "scope":{"type":"string","enum":["global","project","task"]},
                        "task_type":{"type":"string","maxLength":80},
                        "topic":{"type":"string","maxLength":40},
                        "priority":{"type":"integer","minimum":-100,"maximum":100},
                        "reason":{"type":"string","maxLength":300}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(360),
                classification: Classification { effect: Effect::ReadOnly, parallel_safe: false, destructive: false, idempotent: false, aborts_siblings: false },
            },
        }
    }
}

impl Tool for ManageBehaviorTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/manage_behavior.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let out = |status: &str, msg: &str| Value::obj().with("status", Value::str(status)).with("message", Value::str(msg));
        let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let action = s("action");
        let mut store = Store::load(&self.dir);
        if action == "list" {
            let ap = store.applicable(&self.project_id);
            return Ok(Value::obj()
                .with("status", Value::str("ok"))
                .with("rules", Value::Arr(store.rules.iter().map(|r| r.to_value().with("applies_here", Value::Bool(ap.iter().any(|a| a.id == r.id)))).collect())));
        }
        // Describe the change exactly, validate it, and only then ask: the person is never asked about something that cannot be stored.
        let scope = if s("scope").is_empty() { "global".to_string() } else { s("scope") };
        let describe = match action.as_str() {
            "add" => format!("Add a behavioral rule ({}{}): \"{}\"", scope, if scope == "task" { format!(" when {}", s("task_type")) } else { String::new() }, s("text")),
            "edit" => format!("Change behavioral rule {} to: \"{}\"", s("id"), s("text")),
            "disable" | "enable" | "delete" => {
                let what = store.rules.iter().find(|r| r.id == s("id")).map(|r| r.text.clone()).unwrap_or_default();
                format!("{} behavioral rule {} (\"{}\")", action, s("id"), what)
            }
            "undo" => "Undo the last change to the behavioral rules".to_string(),
            _ => return Err(ToolError::Failed("unknown action".into())),
        };
        let mut trial = store.clone();
        let check = match action.as_str() {
            "add" => {
                let (task_type, topic) = (s("task_type"), s("topic"));
                trial
                    .add(
                        &s("text"),
                        Meta {
                            scope: &scope,
                            project_id: &self.project_id,
                            task_type: &task_type,
                            topic: &topic,
                            priority: input.get("priority").and_then(|p| p.as_i64()).unwrap_or(0),
                            source: "natural_language",
                        },
                    )
                    .map(|_| ())
            }
            "edit" => {
                let new_text = s("text");
                trial.edit(&s("id"), if new_text.is_empty() { None } else { Some(new_text.as_str()) }, input.get("priority").and_then(|p| p.as_i64()), None).map(|_| ())
            }
            "disable" => trial.set_enabled(&s("id"), false).map(|_| ()),
            "enable" => trial.set_enabled(&s("id"), true).map(|_| ()),
            "delete" => trial.delete(&s("id")).map(|_| ()),
            _ => trial.undo().map(|_| ()),
        };
        if let Err(why) = check {
            return Ok(out("refused", &format!("{}. Nothing was changed; tell the person.", why)));
        }
        let reason = format!("behavioral rule change (the agent says: {})", s("reason").chars().take(200).collect::<String>());
        match self.engine.ask_person(&ctx.principal, Category::Administration, describe.clone(), reason, Risk::Yellow) {
            Ok(true) => {
                trial.save(&self.dir).map_err(|e| ToolError::Failed(format!("the rule could not be saved: {}", e)))?;
                store = Store::load(&self.dir);
                Ok(Value::obj()
                    .with("status", Value::str("applied"))
                    .with("message", Value::str(&format!("Done and saved: {}. The person can see it with `nexdra behavior list` and undo it with `nexdra behavior undo`.", describe)))
                    .with("rules", Value::Arr(store.rules.iter().map(|r| r.to_value()).collect())))
            }
            Ok(false) => Ok(out("declined", "The person declined. Nothing was changed. Do not ask again unchanged.")),
            Err(e) => Ok(out("not_asked", &format!("Nobody could be asked right now ({}). Nothing was changed; the person can add the rule with `nexdra behavior add`.", e))),
        }
    }
}
