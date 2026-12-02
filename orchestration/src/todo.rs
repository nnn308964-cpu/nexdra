//! TodoWrite: each agent (principal) keeps its own short task list. The list is working state for
//! the agent and the UI; it grants nothing and is not a source of truth for task completion.

use nexdra_kernel::json;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::Classification;
use nexdra_tool_runtime::{ExecContext, Need, Tool, ToolError, ToolSpec};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const MAX_ITEMS: usize = 50;
const MAX_CONTENT: usize = 300;

#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    pub content: String,
    pub status: String, // pending | in_progress | completed
}

#[derive(Default)]
pub struct TodoStore {
    lists: Mutex<HashMap<String, Vec<Todo>>>,
}

fn schema(text: &str) -> Value {
    json::parse(text).expect("built-in schema is valid JSON")
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl TodoStore {
    pub fn new() -> Arc<TodoStore> {
        Arc::new(TodoStore::default())
    }
    pub fn get(&self, principal: &str) -> Vec<Todo> {
        lock(&self.lists).get(principal).cloned().unwrap_or_default()
    }
}

pub struct TodoWriteTool {
    spec: ToolSpec,
    store: Arc<TodoStore>,
}

impl TodoWriteTool {
    pub fn new(store: Arc<TodoStore>) -> TodoWriteTool {
        TodoWriteTool {
            spec: ToolSpec {
                id: "todo_write".into(),
                name: "TodoWrite".into(),
                description: "Replace your own task list. Each item has content and status (pending, in_progress, completed); at most one in_progress.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["todos"],"additionalProperties":false,"properties":{"todos":{"type":"array","items":{"type":"object","required":["content","status"],"additionalProperties":false,"properties":{"content":{"type":"string","minLength":1,"maxLength":300},"status":{"type":"string","enum":["pending","in_progress","completed"]}}}}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["count"]}"#),
                permissions: vec![],
                platforms: vec![("linux", Support::Supported), ("macos", Support::Supported), ("windows", Support::Supported), ("android", Support::Supported)],
                timeout: Duration::from_secs(5),
                classification: Classification { effect: nexdra_tool_runtime::Effect::Mutating, parallel_safe: false, destructive: false, idempotent: true, aborts_siblings: false },
            },
            store,
        }
    }
}

impl Tool for TodoWriteTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/todo_write.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }
    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let items = input.get("todos").and_then(|t| t.as_array()).ok_or_else(|| ToolError::Failed("todos must be a list".into()))?;
        if items.len() > MAX_ITEMS {
            return Err(ToolError::Failed(format!("at most {} items", MAX_ITEMS)));
        }
        let mut list = Vec::new();
        for i in items {
            let content = i.get("content").and_then(|c| c.as_str()).unwrap_or("");
            if content.trim().is_empty() || content.len() > MAX_CONTENT {
                return Err(ToolError::Failed("each item needs non-empty content under 300 bytes".into()));
            }
            list.push(Todo { content: content.to_string(), status: i.get("status").and_then(|s| s.as_str()).unwrap_or("pending").to_string() });
        }
        if list.iter().filter(|t| t.status == "in_progress").count() > 1 {
            return Err(ToolError::Failed("at most one item may be in_progress".into()));
        }
        let count = |s: &str| Value::Num(list.iter().filter(|t| t.status == s).count() as f64);
        let out = Value::obj().with("count", Value::Num(list.len() as f64)).with("pending", count("pending")).with("in_progress", count("in_progress")).with("completed", count("completed"));
        lock(&self.store.lists).insert(ctx.principal.id().to_string(), list);
        Ok(out)
    }
}
