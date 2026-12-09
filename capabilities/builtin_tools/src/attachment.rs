//! `read_attachment`: how the agent reads a long text the person pasted (the interface saved it as an attachment instead of putting it
//! in the message).
//!
//! The attachment files live in the runtime's own state folder, which no ordinary tool may touch, so this tool is the only way in and it
//! is deliberately narrow: it serves only the attachments the host linked to THIS conversation, by plain name (no path can be built
//! from it), read-only, in pieces (`offset` and `limit` count characters) so a very large text is never forced into the context at once.
//! The text is returned exactly as saved; a file that is not valid UTF-8 is refused, never silently converted.

use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

pub const DEFAULT_LIMIT: usize = 8_000;
pub const MAX_LIMIT: usize = 16_000;
/// Larger files are refused (the person can attach a smaller piece); it bounds memory on small devices.
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

struct Store {
    dir: PathBuf,
    names: Vec<String>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

/// Sets the attachments folder and the names this conversation may read (set by the host for each run). `None` removes access.
pub fn set_store(s: Option<(PathBuf, Vec<String>)>) {
    *STORE.lock().unwrap_or_else(|e| e.into_inner()) = s.map(|(dir, names)| Store { dir, names });
}

/// A plain file name: letters, digits, `.`, `_`, `-`; no leading dot, so it can never be a path or a hidden file.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 96 && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub struct ReadAttachmentTool {
    spec: ToolSpec,
}

impl Default for ReadAttachmentTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ReadAttachmentTool {
    pub fn new() -> ReadAttachmentTool {
        ReadAttachmentTool {
            spec: ToolSpec {
                id: "read_attachment".into(),
                name: "Read attachment".into(),
                description: "Read a long text the person attached to the conversation, in pieces (offset and limit count characters). Without a name it lists the attachments. Read-only.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","additionalProperties":false,"properties":{"name":{"type":"string","minLength":1,"maxLength":96},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":16000}}}"#,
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

impl Tool for ReadAttachmentTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/read_attachment.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, _ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let guard = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = guard.as_ref() else { return Ok(Value::obj().with("status", Value::str("unavailable")).with("message", Value::str("No attachments in this conversation."))) };
        let names = || Value::Arr(store.names.iter().map(|n| Value::str(n)).collect());
        let Some(name) = input.get("name").and_then(|n| n.as_str()) else {
            return Ok(Value::obj().with("status", Value::str("ok")).with("attachments", names()));
        };
        if !valid_name(name) || !store.names.iter().any(|n| n == name) {
            return Ok(Value::obj().with("status", Value::str("unknown_attachment")).with("attachments", names()));
        }
        let path = store.dir.join(name);
        let size = std::fs::metadata(&path).map_err(|e| ToolError::Failed(format!("cannot read the attachment: {}", e)))?.len();
        if size > MAX_FILE_BYTES {
            return Ok(Value::obj()
                .with("status", Value::str("too_large"))
                .with("bytes", Value::Num(size as f64))
                .with("message", Value::str("The attachment is larger than 32 MiB; ask the person for a smaller piece.")));
        }
        let bytes = std::fs::read(&path).map_err(|e| ToolError::Failed(format!("cannot read the attachment: {}", e)))?;
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Value::obj().with("status", Value::str("not_text")).with("message", Value::str("The attachment is not valid UTF-8 text; it is not converted.")));
        };
        let total = text.chars().count();
        let offset = input.get("offset").and_then(|o| o.as_i64()).unwrap_or(0).max(0) as usize;
        let limit = (input.get("limit").and_then(|o| o.as_i64()).unwrap_or(DEFAULT_LIMIT as i64).max(1) as usize).min(MAX_LIMIT);
        let piece: String = text.chars().skip(offset).take(limit).collect();
        let end = offset.saturating_add(piece.chars().count());
        Ok(Value::obj()
            .with("status", Value::str("ok"))
            .with("name", Value::str(name))
            .with("total_chars", Value::Num(total as f64))
            .with("offset", Value::Num(offset as f64))
            .with("text", Value::str(&piece))
            .with("eof", Value::Bool(end >= total))
            .with("next_offset", if end >= total { Value::Null } else { Value::Num(end as f64) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_cannot_be_turned_into_paths() {
        for ok in ["pasted-content-001.txt", "a_b.md", "X1"] {
            assert!(valid_name(ok), "{}", ok);
        }
        for bad in ["", "../x", "a/b", "a\\b", ".hidden", "a b", "é.txt", "a:b"] {
            assert!(!valid_name(bad), "{}", bad);
        }
    }

    #[test]
    fn the_tool_has_a_valid_skill() {
        let t = ReadAttachmentTool::new();
        nexdra_tool_runtime::catalog::check_skill(t.spec(), &t.skill().expect("a skill")).unwrap();
    }
}
