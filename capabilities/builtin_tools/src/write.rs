//! Write tool: create, overwrite, append and exact-match replace (controlled patch).
//! Overwrite and replace are atomic (temporary file in the same directory, then rename).

use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const MAX_WRITE_BYTES: usize = 4 << 20;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct WriteTool {
    spec: ToolSpec,
}

impl Default for WriteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl WriteTool {
    pub fn new() -> WriteTool {
        WriteTool {
            spec: ToolSpec {
                id: "write".into(),
                name: "Write".into(),
                description: "Create, overwrite, append to or patch a file inside the authorized workspace.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["path","operation"],"additionalProperties":false,"properties":{
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "operation":{"type":"string","enum":["create","overwrite","append","replace"]},
                        "content":{"type":"string","maxLength":4194304},
                        "old":{"type":"string","minLength":1,"maxLength":4194304},
                        "create_dirs":{"type":"boolean"}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["operation","path","bytes_written"]}"#),
                permissions: vec![Category::Write],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(30),
                classification: Classification::WRITE,
            },
        }
    }
}

fn fail<E: std::fmt::Display>(what: &str, e: E) -> ToolError {
    ToolError::Failed(format!("{}: {}", what, e))
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<(), ToolError> {
    let dir = path.parent().ok_or_else(|| ToolError::Failed("path has no parent directory".into()))?;
    let name = path.file_name().ok_or_else(|| ToolError::Failed("path has no file name".into()))?.to_string_lossy();
    let tmp: PathBuf = dir.join(format!(".{}.nexdra-tmp-{}-{}", name, std::process::id(), TMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(fail("write failed", e));
    }
    Ok(())
}

impl Tool for WriteTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/write.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let path = input.get("path").and_then(|p| p.as_str()).ok_or("missing path")?;
        let op = input.get("operation").and_then(|p| p.as_str()).ok_or("missing operation")?;
        let has = |k: &str| input.get(k).is_some();
        match op {
            "create" | "overwrite" | "append" if !has("content") => return Err(format!("operation '{}' requires 'content'", op)),
            "replace" if !(has("old") && has("content")) => return Err("operation 'replace' requires 'old' and 'content'".into()),
            _ => {}
        }
        if op != "replace" && has("old") {
            return Err("'old' is only valid with operation 'replace'".into());
        }
        Ok(vec![Need { category: Category::Write, target: Target::Path(path.into()), cwd: None }])
    }

    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let path: &Path = grants.first().and_then(|g| g.path()).ok_or_else(|| ToolError::Failed("missing grant".into()))?;
        let op = input.get("operation").and_then(|v| v.as_str()).unwrap_or("");
        let content = input.get("content").and_then(|v| v.as_str()).unwrap_or("");
        if content.len() > MAX_WRITE_BYTES {
            return Err(ToolError::Failed("content exceeds the size limit".into()));
        }
        let create_dirs = input.get("create_dirs").and_then(|v| v.as_bool()).unwrap_or(false);
        if create_dirs {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| fail("cannot create directories", e))?;
            }
        }
        if path.is_dir() {
            return Err(ToolError::Failed("path is a directory".into()));
        }
        let existed = path.exists();
        // Keep the previous content so the change can be rolled back (a no-op unless journaling is on).
        let pending = crate::journal::begin(path);
        let written = match op {
            "create" => {
                let mut f = OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| fail("cannot create file (it may already exist)", e))?;
                f.write_all(content.as_bytes()).map_err(|e| fail("write failed", e))?;
                content.len()
            }
            "overwrite" => {
                atomic_write(path, content.as_bytes())?;
                content.len()
            }
            "append" => {
                let mut f = OpenOptions::new().append(true).create(true).open(path).map_err(|e| fail("cannot open file", e))?;
                f.write_all(content.as_bytes()).map_err(|e| fail("write failed", e))?;
                content.len()
            }
            "replace" => {
                let old = input.get("old").and_then(|v| v.as_str()).unwrap_or("");
                let meta = fs::metadata(path).map_err(|e| fail("cannot access file", e))?;
                if meta.len() as usize > MAX_WRITE_BYTES * 2 {
                    return Err(ToolError::Failed("file is too large to patch".into()));
                }
                let text = fs::read_to_string(path).map_err(|e| fail("cannot read file as UTF-8", e))?;
                let count = text.matches(old).count();
                if count != 1 {
                    return Err(ToolError::Failed(format!("'old' text must occur exactly once, found {} times", count)));
                }
                let patched = text.replacen(old, content, 1);
                atomic_write(path, patched.as_bytes())?;
                patched.len()
            }
            other => return Err(ToolError::Failed(format!("unknown operation '{}'", other))),
        };
        if let Some(p) = pending {
            crate::journal::commit(p, path, op);
        }
        Ok(Value::obj()
            .with("operation", Value::str(op))
            .with("path", Value::str(&path.display().to_string()))
            .with("bytes_written", Value::Num(written as f64))
            .with("created", Value::Bool(!existed)))
    }
}
