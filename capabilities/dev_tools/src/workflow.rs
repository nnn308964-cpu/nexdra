//! `workflow`: run a short, fixed sequence of other tool calls in one call. Every step goes through the same Executor
//! and permission engine as a direct call, under the caller's own principal, so a workflow can never do more than its
//! caller could. A step input may take a string value from an earlier step's result with `"$step_id.path.to.field"`.

use crate::search::{platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

const MAX_STEPS: usize = 20;

pub struct WorkflowTool {
    spec: ToolSpec,
    exec: Weak<Executor>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

fn lookup(results: &BTreeMap<String, Value>, path: &str) -> Result<Value, String> {
    let mut parts = path.split('.');
    let id = parts.next().unwrap_or("");
    let mut cur = results.get(id).ok_or_else(|| format!("'${}' refers to a step that has not run (or has no result)", path))?.clone();
    for p in parts {
        cur = match &cur {
            Value::Obj(o) => o.get(p).cloned().ok_or_else(|| format!("'${}': no field '{}'", path, p))?,
            Value::Arr(a) => p.parse::<usize>().ok().and_then(|i| a.get(i).cloned()).ok_or_else(|| format!("'${}': no item '{}'", path, p))?,
            _ => return Err(format!("'${}': '{}' is not inside an object", path, p)),
        };
    }
    Ok(cur)
}

/// Replaces every string that is exactly `$step.path` by that value (any type), recursively.
fn substitute(v: &Value, results: &BTreeMap<String, Value>) -> Result<Value, String> {
    Ok(match v {
        Value::Str(t) if t.starts_with('$') && t.len() > 1 && !t.starts_with("$$") => lookup(results, &t[1..])?,
        Value::Str(t) if t.starts_with("$$") => Value::str(&t[1..]), // "$$x" is a literal "$x"
        Value::Arr(a) => Value::Arr(a.iter().map(|x| substitute(x, results)).collect::<Result<_, _>>()?),
        Value::Obj(o) => Value::Obj(o.iter().map(|(k, x)| substitute(x, results).map(|y| (k.clone(), y))).collect::<Result<_, _>>()?),
        other => other.clone(),
    })
}

impl WorkflowTool {
    pub fn new(exec: &Arc<Executor>) -> WorkflowTool {
        WorkflowTool {
            exec: Arc::downgrade(exec),
            spec: ToolSpec {
                id: "workflow".into(),
                name: "Workflow".into(),
                description: "Run up to 20 tool calls in order in one call; later steps can use earlier results.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["steps"],"additionalProperties":false,"properties":{
                        "steps":{"type":"array","maxItems":20,"items":{"type":"object","required":["id","tool"],"additionalProperties":false,"properties":{
                            "id":{"type":"string","minLength":1,"maxLength":40},"tool":{"type":"string","minLength":1,"maxLength":100},"input":{"type":"object"},
                            "on_error":{"type":"string","enum":["stop","continue"]}}}}}}"#,
                ),
                output_schema: schema(r#"{"type":"object"}"#),
                permissions: vec![],
                platforms: platforms(),
                timeout: Duration::from_secs(300),
                classification: Classification::EXECUTE,
            },
        }
    }
}

impl Tool for WorkflowTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/workflow.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let steps = input.get("steps").and_then(|a| a.as_array()).ok_or("missing steps")?;
        if steps.is_empty() {
            return Err("a workflow needs at least one step".into());
        }
        if steps.len() > MAX_STEPS {
            return Err(format!("at most {} steps", MAX_STEPS));
        }
        let mut seen = std::collections::BTreeSet::new();
        for st in steps {
            let id = s(st, "id").unwrap_or("");
            if !seen.insert(id.to_string()) || id.contains('.') {
                return Err(format!("step id '{}' must be unique and contain no '.'", id));
            }
            if s(st, "tool") == Some("workflow") {
                return Err("a workflow cannot start another workflow".into());
            }
        }
        Ok(vec![])
    }
    fn execute(&self, ctx: &ExecContext, _g: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let exec = self.exec.upgrade().ok_or_else(|| ToolError::Failed("the tool executor is gone".into()))?;
        let steps = input.get("steps").and_then(|a| a.as_array()).cloned().unwrap_or_default();
        let mut results: BTreeMap<String, Value> = BTreeMap::new();
        let mut report = vec![];
        let mut stopped_at: Option<String> = None;
        for st in &steps {
            let (id, tool) = (s(st, "id").unwrap_or(""), s(st, "tool").unwrap_or(""));
            if ctx.cancel.load(Ordering::SeqCst) {
                return Err(ToolError::Cancelled);
            }
            let row = Value::obj().with("id", Value::str(id)).with("tool", Value::str(tool));
            let outcome = match substitute(st.get("input").unwrap_or(&Value::obj()), &results) {
                Err(e) => Err(e),
                Ok(inp) => exec.execute(&ctx.principal, tool, &inp, Some(ctx.cancel.clone())).map_err(|e| format!("{:?}", e)),
            };
            match outcome {
                Ok(v) => {
                    results.insert(id.to_string(), v.clone());
                    report.push(row.with("ok", Value::Bool(true)).with("result", v));
                }
                Err(e) => {
                    report.push(row.with("ok", Value::Bool(false)).with("error", Value::str(&e)));
                    if s(st, "on_error") != Some("continue") {
                        stopped_at = Some(id.to_string());
                        break;
                    }
                }
            }
        }
        let ran = report.len();
        let mut out = Value::obj()
            .with("steps", Value::Arr(report))
            .with("completed", Value::Bool(stopped_at.is_none()))
            .with("ran", Value::Num(ran as f64))
            .with("skipped", Value::Num((steps.len() - ran) as f64));
        if let Some(id) = stopped_at {
            out = out.with("stopped_at", Value::str(&id));
        }
        Ok(out)
    }
}

pub fn register(exec: &Arc<Executor>) -> Result<(), String> {
    exec.register(Arc::new(WorkflowTool::new(exec)))
}
