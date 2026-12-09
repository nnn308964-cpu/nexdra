//! `retrieve_output`: how the agent gets back the part of a long tool result that it was not shown.
//!
//! A result over the size limit is kept whole under an id (see `nexdra_kernel::nacl`); the model sees a shorter version or a cut-off one
//! with a note naming the id. This tool returns exactly the original text (numbered lines, a range or the lines containing some text),
//! in pieces of at most 500 lines. Read-only; only ids the runtime issued in this session exist; nothing is summarised or rewritten.

use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::nacl;
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::time::Duration;

pub const DEFAULT_LINES: usize = 200;
pub const MAX_LINES: usize = 500;

pub struct RetrieveOutputTool {
    spec: ToolSpec,
}

impl Default for RetrieveOutputTool {
    fn default() -> Self {
        Self::new()
    }
}

impl RetrieveOutputTool {
    pub fn new() -> RetrieveOutputTool {
        RetrieveOutputTool {
            spec: ToolSpec {
                id: "retrieve_output".into(),
                name: "Retrieve output".into(),
                description: "Get lines of a long tool result that was shortened or cut (the note names its id: out-N). A range of lines, or the lines containing some text. Read-only; returns the original text.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string","maxLength":24},"from_line":{"type":"integer","minimum":1},"to_line":{"type":"integer","minimum":1},"contains":{"type":"string","minLength":1,"maxLength":200},"max_lines":{"type":"integer","minimum":1,"maximum":500}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(10),
                classification: Classification::READ_ONLY,
            },
        }
    }
}

impl Tool for RetrieveOutputTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/retrieve_output.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, _ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let ids = nacl::ids();
        let Some(id) = input.get("id").and_then(|i| i.as_str()) else {
            return Ok(Value::obj().with("status", Value::str("ok")).with("available", Value::Arr(ids.iter().map(|i| Value::str(i)).collect())));
        };
        let Some(text) = nacl::get(id) else {
            return Ok(Value::obj()
                .with("status", Value::str("unknown_id"))
                .with("available", Value::Arr(ids.iter().map(|i| Value::str(i)).collect()))
                .with("message", Value::str("That output is not kept (a different session, or it was dropped to save memory). Run the command again if you need it.")));
        };
        let int = |k: &str| input.get(k).and_then(|v| v.as_i64()).filter(|n| *n >= 1).map(|n| n as usize);
        let limit = int("max_lines").unwrap_or(DEFAULT_LINES).min(MAX_LINES);
        let (from, to) = (int("from_line").unwrap_or(1), int("to_line").unwrap_or(usize::MAX));
        let (part, total, more) = nacl::slice_lines(&text, from, to, input.get("contains").and_then(|c| c.as_str()), limit);
        Ok(Value::obj()
            .with("status", Value::str("ok"))
            .with("id", Value::str(id))
            .with("total_lines", Value::Num(total as f64))
            .with("text", Value::str(&part))
            .with("more", Value::Bool(more))
            .with("note", Value::str(if more { "More lines match: ask again with a later from_line." } else { "End of the requested lines." })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tool_has_a_valid_skill() {
        let t = RetrieveOutputTool::new();
        nexdra_tool_runtime::catalog::check_skill(t.spec(), &t.skill().expect("a skill")).unwrap();
    }
}
