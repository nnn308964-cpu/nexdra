//! Read tool: bounded file reads, directory listings and metadata.

use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

pub const MAX_READ_BYTES: u64 = 1 << 20;
const MAX_LIST_ENTRIES: usize = 1000;

pub struct ReadTool {
    spec: ToolSpec,
}

impl Default for ReadTool {
    fn default() -> Self {
        Self::new()
    }
}

impl ReadTool {
    pub fn new() -> ReadTool {
        ReadTool {
            spec: ToolSpec {
                id: "read".into(),
                name: "Read".into(),
                description: "Read a file (bounded range), list a directory, or inspect metadata.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["path"],"additionalProperties":false,"properties":{
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "operation":{"type":"string","enum":["read","list","stat"]},
                        "offset":{"type":"integer","minimum":0},
                        "limit":{"type":"integer","minimum":1,"maximum":1048576}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["operation","path"]}"#),
                permissions: vec![Category::Read],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(30),
                classification: Classification::READ_ONLY,
            },
        }
    }
}

fn op_of(input: &Value) -> &str {
    input.get("operation").and_then(|v| v.as_str()).unwrap_or("read")
}

fn kind_of(ft: &fs::FileType) -> &'static str {
    if ft.is_symlink() {
        "symlink"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_file() {
        "file"
    } else {
        "other"
    }
}

fn fail<E: std::fmt::Display>(what: &str, e: E) -> ToolError {
    ToolError::Failed(format!("{}: {}", what, e))
}

impl Tool for ReadTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/read.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let path = input.get("path").and_then(|p| p.as_str()).ok_or("missing path")?;
        Ok(vec![Need { category: Category::Read, target: Target::Path(path.into()), cwd: None }])
    }

    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let path: &Path = grants.first().and_then(|g| g.path()).ok_or_else(|| ToolError::Failed("missing grant".into()))?;
        let shown = Value::str(&path.display().to_string());
        let meta = fs::metadata(path).map_err(|e| fail("cannot access path", e))?;
        match op_of(input) {
            "stat" => Ok(Value::obj()
                .with("operation", Value::str("stat"))
                .with("path", shown)
                .with("is_file", Value::Bool(meta.is_file()))
                .with("is_dir", Value::Bool(meta.is_dir()))
                .with("size", Value::Num(meta.len() as f64))),
            "list" => {
                if !meta.is_dir() {
                    return Err(ToolError::Failed("not a directory".into()));
                }
                let mut entries: Vec<(String, &'static str, u64)> = Vec::new();
                let mut truncated = false;
                for entry in fs::read_dir(path).map_err(|e| fail("cannot list directory", e))? {
                    let entry = entry.map_err(|e| fail("cannot read entry", e))?;
                    if entries.len() >= MAX_LIST_ENTRIES {
                        truncated = true;
                        break;
                    }
                    let m = entry.metadata().ok();
                    let kind = entry.file_type().map(|t| kind_of(&t)).unwrap_or("other");
                    entries.push((entry.file_name().to_string_lossy().into_owned(), kind, m.map(|m| m.len()).unwrap_or(0)));
                }
                entries.sort();
                let list = entries.into_iter().map(|(n, k, s)| Value::obj().with("name", Value::str(&n)).with("kind", Value::str(k)).with("size", Value::Num(s as f64))).collect();
                Ok(Value::obj().with("operation", Value::str("list")).with("path", shown).with("entries", Value::Arr(list)).with("truncated", Value::Bool(truncated)))
            }
            _ => {
                if !meta.is_file() {
                    return Err(ToolError::Failed("not a regular file".into()));
                }
                let offset = input.get("offset").and_then(|v| v.as_i64()).unwrap_or(0) as u64;
                let limit = (input.get("limit").and_then(|v| v.as_i64()).unwrap_or(MAX_READ_BYTES as i64) as u64).min(MAX_READ_BYTES);
                let mut f = fs::File::open(path).map_err(|e| fail("cannot open file", e))?;
                f.seek(SeekFrom::Start(offset)).map_err(|e| fail("cannot seek", e))?;
                let mut buf = Vec::new();
                f.take(limit).read_to_end(&mut buf).map_err(|e| fail("cannot read file", e))?;
                let size = meta.len();
                let truncated = offset + (buf.len() as u64) < size;
                let utf8 = std::str::from_utf8(&buf).is_ok();
                Ok(Value::obj()
                    .with("operation", Value::str("read"))
                    .with("path", shown)
                    .with("size", Value::Num(size as f64))
                    .with("offset", Value::Num(offset as f64))
                    .with("bytes_read", Value::Num(buf.len() as f64))
                    .with("truncated", Value::Bool(truncated))
                    .with("utf8", Value::Bool(utf8))
                    .with("content", Value::str(&String::from_utf8_lossy(&buf))))
            }
        }
    }
}
