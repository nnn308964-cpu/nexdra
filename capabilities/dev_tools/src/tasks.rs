//! Task list tools: task_create, task_get, task_list, task_update, and task_stop (the separate `todo_write` tool lives in the orchestration crate).
//! The list is one JSON file under the state directory, rewritten atomically under a process-wide lock.

use crate::search::{platforms, schema};
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_TASKS: usize = 2000;
const STATUSES: [&str; 4] = ["pending", "in_progress", "completed", "stopped"];

struct Store {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Store {
    fn load(&self) -> Result<(u64, Vec<Value>), ToolError> {
        match fs::read_to_string(&self.path) {
            Ok(t) => {
                let v = json::parse(&t).map_err(|e| ToolError::Failed(format!("task list is corrupt: {}", e.msg)))?;
                let next = v.get("next_id").and_then(|n| n.as_i64()).unwrap_or(1).max(1) as u64;
                let tasks = v.get("tasks").and_then(|t| t.as_array()).cloned().unwrap_or_default();
                Ok((next, tasks))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((1, vec![])),
            Err(e) => Err(ToolError::Failed(format!("cannot read task list: {}", e))),
        }
    }
    fn save(&self, next: u64, tasks: &[Value]) -> Result<(), ToolError> {
        let doc = Value::obj().with("next_id", Value::Num(next as f64)).with("tasks", Value::Arr(tasks.to_vec()));
        if let Some(d) = self.path.parent() {
            fs::create_dir_all(d).map_err(|e| ToolError::Failed(format!("cannot create state dir: {}", e)))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json::to_string(&doc)).and_then(|_| fs::rename(&tmp, &self.path)).map_err(|e| ToolError::Failed(format!("cannot save task list: {}", e)))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Create,
    Get,
    List,
    Update,
    Stop,
}

pub struct TaskTool {
    spec: ToolSpec,
    kind: Kind,
    store: Arc<Store>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}
fn bad(m: &str) -> ToolError {
    ToolError::Failed(m.into())
}
fn view(t: &Value) -> Value {
    t.clone()
}
fn find(tasks: &[Value], id: &str) -> Result<usize, ToolError> {
    tasks.iter().position(|t| s(t, "id") == Some(id)).ok_or_else(|| ToolError::Failed(format!("no task with id '{}'", id)))
}

fn mk(id: &str, name: &str, desc: &str, props: &str, required: &str) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: name.into(),
        description: desc.into(),
        version: "1.0.0".into(),
        input_schema: schema(&format!(r#"{{"type":"object","required":[{}],"additionalProperties":false,"properties":{{{}}}}}"#, required, props)),
        output_schema: schema(r#"{"type":"object"}"#),
        permissions: vec![],
        platforms: platforms(),
        timeout: Duration::from_secs(10),
        classification: if id == "task_get" || id == "task_list" { Classification::READ_ONLY } else { Classification::WRITE },
    }
}

impl Tool for TaskTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        let body = include_str!("../skills/tasks.md");
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: body.to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        match self.kind {
            Kind::Create if s(input, "subject").map(|x| x.trim().is_empty()).unwrap_or(true) => Err("subject must not be empty".into()),
            Kind::Get | Kind::Update | Kind::Stop if s(input, "id").is_none() => Err("missing id".into()),
            _ => Ok(vec![]),
        }
    }
    fn execute(&self, _ctx: &ExecContext, _g: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let _guard = self.store.lock.lock().unwrap_or_else(|p| p.into_inner());
        let (mut next, mut tasks) = self.store.load()?;
        match self.kind {
            Kind::Create => {
                if tasks.len() >= MAX_TASKS {
                    return Err(bad("the task list is full; complete or remove tasks first"));
                }
                let id = next.to_string();
                next += 1;
                let mut t = Value::obj()
                    .with("id", Value::str(&id))
                    .with("subject", Value::str(s(input, "subject").unwrap_or("").trim()))
                    .with("description", Value::str(s(input, "description").unwrap_or("")))
                    .with("status", Value::str("pending"))
                    .with("blocked_by", Value::Arr(vec![]));
                if let Some(a) = s(input, "active_form") {
                    t = t.with("active_form", Value::str(a));
                }
                tasks.push(t.clone());
                self.store.save(next, &tasks)?;
                Ok(Value::obj().with("task", view(&t)))
            }
            Kind::Get => Ok(Value::obj().with("task", view(&tasks[find(&tasks, s(input, "id").unwrap_or(""))?]))),
            Kind::List => {
                let want = s(input, "status");
                let rows: Vec<Value> = tasks.iter().filter(|t| want.is_none() || s(t, "status") == want).cloned().collect();
                let open = tasks.iter().filter(|t| matches!(s(t, "status"), Some("pending") | Some("in_progress"))).count();
                Ok(Value::obj().with("tasks", Value::Arr(rows)).with("open", Value::Num(open as f64)).with("total", Value::Num(tasks.len() as f64)))
            }
            Kind::Update => {
                let id = s(input, "id").unwrap_or("").to_string();
                let i = find(&tasks, &id)?;
                let mut t = match &tasks[i] {
                    Value::Obj(o) => o.clone(),
                    _ => return Err(bad("task record is corrupt")),
                };
                if let Some(st) = s(input, "status") {
                    if !STATUSES.contains(&st) {
                        return Err(bad("status must be pending, in_progress, completed or stopped"));
                    }
                    if st == "in_progress" {
                        // Only one task may be in progress at a time: the list should show the one thing being done.
                        if let Some(o) = tasks.iter().find(|o| s(o, "status") == Some("in_progress") && s(o, "id") != Some(&id)) {
                            return Err(ToolError::Failed(format!("task {} is already in progress; finish or stop it first", s(o, "id").unwrap_or("?"))));
                        }
                    }
                    if st == "in_progress" || st == "completed" {
                        let blockers = t.get("blocked_by").and_then(|b| b.as_array()).cloned().unwrap_or_default();
                        for b in blockers {
                            let bid = b.as_str().unwrap_or("");
                            if let Some(j) = tasks.iter().position(|x| s(x, "id") == Some(bid)) {
                                if s(&tasks[j], "status") != Some("completed") && s(&tasks[j], "status") != Some("stopped") {
                                    return Err(ToolError::Failed(format!("task {} is blocked by unfinished task {}", id, bid)));
                                }
                            }
                        }
                    }
                    t.insert("status".into(), Value::str(st));
                }
                for k in ["subject", "description", "active_form"] {
                    if let Some(v) = s(input, k) {
                        if k == "subject" && v.trim().is_empty() {
                            return Err(bad("subject must not be empty"));
                        }
                        t.insert(k.into(), Value::str(v));
                    }
                }
                if let Some(Value::Arr(b)) = input.get("blocked_by") {
                    let mut ids = vec![];
                    for x in b {
                        let bid = x.as_str().ok_or_else(|| bad("blocked_by must list task ids"))?;
                        if bid == id {
                            return Err(bad("a task cannot block itself"));
                        }
                        find(&tasks, bid)?;
                        ids.push(Value::str(bid));
                    }
                    t.insert("blocked_by".into(), Value::Arr(ids));
                }
                tasks[i] = Value::Obj(t);
                self.store.save(next, &tasks)?;
                Ok(Value::obj().with("task", view(&tasks[i])))
            }
            Kind::Stop => {
                let i = find(&tasks, s(input, "id").unwrap_or(""))?;
                if let Value::Obj(o) = &mut tasks[i] {
                    if matches!(o.get("status").and_then(|x| x.as_str()), Some("completed")) {
                        return Err(bad("the task is already completed"));
                    }
                    o.insert("status".into(), Value::str("stopped"));
                    if let Some(r) = s(input, "reason") {
                        o.insert("stop_reason".into(), Value::str(r));
                    }
                }
                self.store.save(next, &tasks)?;
                Ok(Value::obj().with("task", view(&tasks[i])))
            }
        }
    }
}

pub fn register(exec: &Executor, state_dir: &std::path::Path) -> Result<(), String> {
    let store = Arc::new(Store { path: state_dir.join("tasks.json"), lock: Mutex::new(()) });
    let st = r#""status":{"type":"string","enum":["pending","in_progress","completed","stopped"]}"#;
    let defs: Vec<(Kind, ToolSpec)> = vec![
        (
            Kind::Create,
            mk(
                "task_create",
                "TaskCreate",
                "Add a task to the task list.",
                r#""subject":{"type":"string","minLength":1,"maxLength":500},"description":{"type":"string","maxLength":20000},"active_form":{"type":"string","maxLength":200}"#,
                r#""subject""#,
            ),
        ),
        (Kind::Get, mk("task_get", "TaskGet", "Read one task by id.", r#""id":{"type":"string","minLength":1,"maxLength":20}"#, r#""id""#)),
        (Kind::List, mk("task_list", "TaskList", "List tasks, optionally only those with one status.", st, "")),
        (
            Kind::Update,
            mk(
                "task_update",
                "TaskUpdate",
                "Change a task's status, text or blockers.",
                &format!(
                    r#""id":{{"type":"string","minLength":1,"maxLength":20}},{},"subject":{{"type":"string","maxLength":500}},"description":{{"type":"string","maxLength":20000}},"active_form":{{"type":"string","maxLength":200}},"blocked_by":{{"type":"array","maxItems":200,"items":{{"type":"string"}}}}"#,
                    st
                ),
                r#""id""#,
            ),
        ),
        (
            Kind::Stop,
            mk(
                "task_stop",
                "TaskStop",
                "Mark a task as stopped, with an optional reason.",
                r#""id":{"type":"string","minLength":1,"maxLength":20},"reason":{"type":"string","maxLength":1000}"#,
                r#""id""#,
            ),
        ),
    ];
    for (kind, spec) in defs {
        exec.register(Arc::new(TaskTool { spec, kind, store: store.clone() }))?;
    }
    Ok(())
}
