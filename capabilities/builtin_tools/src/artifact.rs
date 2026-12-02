//! Artifact tool: bounded, read-only access to data-plane artifacts by reference. The session is
//! fixed when the tool is registered, so a model cannot name another session's artifacts.

use crate::{file_tool_platforms, schema};
use nexdra_kernel::artifacts::{ArtifactError, ArtifactManager};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::sync::Arc;
use std::time::Duration;

pub struct ArtifactTool {
    spec: ToolSpec,
    manager: Arc<ArtifactManager>,
    session: String,
}

impl ArtifactTool {
    pub fn new(manager: Arc<ArtifactManager>, session: &str) -> ArtifactTool {
        ArtifactTool {
            spec: ToolSpec {
                id: "artifact".into(),
                name: "Artifact".into(),
                description: "Inspect a stored artifact (large tool output) by reference: info, lines, tail or search.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["ref","operation"],"additionalProperties":false,"properties":{
                        "ref":{"type":"string","minLength":1,"maxLength":200},
                        "operation":{"type":"string","enum":["info","lines","tail","search"]},
                        "start":{"type":"integer","minimum":1},
                        "count":{"type":"integer","minimum":1,"maximum":2000},
                        "patterns":{"type":"array","items":{"type":"string","minLength":1,"maxLength":200}},
                        "case_insensitive":{"type":"boolean"}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["operation","ref"]}"#),
                permissions: vec![Category::Read],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(30),
                classification: Classification::READ_ONLY,
            },
            manager,
            session: session.to_string(),
        }
    }
}

fn map(e: ArtifactError) -> ToolError {
    ToolError::Failed(e.to_string())
}

fn lines_json(r: &nexdra_kernel::artifacts::LineRead) -> Vec<(&'static str, Value)> {
    vec![
        ("start_line", Value::Num(r.start_line as f64)),
        ("total_lines", Value::Num(r.total_lines as f64)),
        ("has_more", Value::Bool(r.has_more)),
        ("line_truncated", Value::Bool(r.line_truncated)),
        ("lines", Value::Arr(r.lines.iter().map(|l| Value::str(l)).collect())),
    ]
}

impl Tool for ArtifactTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/artifact.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let r = input.get("ref").and_then(|r| r.as_str()).ok_or("missing ref")?;
        Ok(vec![Need { category: Category::Read, target: Target::Artifact(r.to_string()), cwd: None }])
    }

    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let reference = match grants.first().map(|g| g.target()) {
            Some(Target::Artifact(r)) => r.clone(),
            _ => return Err(ToolError::Failed("missing artifact grant".into())),
        };
        let op = input.get("operation").and_then(|v| v.as_str()).unwrap_or("info");
        let count = input.get("count").and_then(|v| v.as_i64()).map(|n| n as usize).unwrap_or(100);
        let mut out = Value::obj().with("operation", Value::str(op)).with("ref", Value::str(&reference));
        let m = &self.manager;
        match op {
            "info" => {
                let i = m.info(&self.session, &reference).map_err(map)?;
                out = out.with("info", i.to_json());
            }
            "lines" => {
                let start = input.get("start").and_then(|v| v.as_i64()).unwrap_or(1) as u64;
                let r = m.read_lines(&self.session, &reference, start, count).map_err(map)?;
                for (k, v) in lines_json(&r) {
                    out = out.with(k, v);
                }
            }
            "tail" => {
                let r = m.tail(&self.session, &reference, count).map_err(map)?;
                for (k, v) in lines_json(&r) {
                    out = out.with(k, v);
                }
            }
            "search" => {
                let pats: Vec<String> = input
                    .get("patterns")
                    .and_then(|p| p.as_array())
                    .ok_or_else(|| ToolError::Failed("search needs patterns".into()))?
                    .iter()
                    .filter_map(|p| p.as_str().map(|s| s.to_string()))
                    .collect();
                let ci = input.get("case_insensitive").and_then(|v| v.as_bool()).unwrap_or(true);
                let r = m.search(&self.session, &reference, &pats, ci, count).map_err(map)?;
                let hits = r.hits.iter().map(|h| Value::obj().with("line", Value::Num(h.line as f64)).with("text", Value::str(&h.text))).collect();
                out = out.with("hits", Value::Arr(hits)).with("scanned_lines", Value::Num(r.scanned_lines as f64)).with("more_matches", Value::Bool(r.more_matches));
            }
            other => return Err(ToolError::Failed(format!("unknown operation '{}'", other))),
        }
        Ok(out)
    }
}
