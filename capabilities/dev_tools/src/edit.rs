//! Edit (exact, safe text replacement) and NotebookEdit (Jupyter cells). Both write atomically, keep the file's
//! permissions, and are journaled so a session can roll them back.

use crate::search::{platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const MAX_FILE: u64 = 8 << 20;
static TMP: AtomicU64 = AtomicU64::new(0);

fn fail<E: std::fmt::Display>(what: &str, e: E) -> ToolError {
    ToolError::Failed(format!("{}: {}", what, e))
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<(), ToolError> {
    let dir = path.parent().ok_or_else(|| ToolError::Failed("path has no parent directory".into()))?;
    let name = path.file_name().ok_or_else(|| ToolError::Failed("path has no file name".into()))?.to_string_lossy();
    let tmp: PathBuf = dir.join(format!(".{}.nexdra-tmp-{}-{}", name, std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
    let perms = fs::metadata(path).ok().map(|m| m.permissions());
    let r = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        if let Some(p) = perms {
            fs::set_permissions(&tmp, p)?;
        }
        fs::rename(&tmp, path)
    })();
    if let Err(e) = r {
        let _ = fs::remove_file(&tmp);
        return Err(fail("write failed", e));
    }
    Ok(())
}

fn line_of(text: &str, byte: usize) -> usize {
    text[..byte].matches('\n').count() + 1
}

// ---------------------------------------------------------------- Edit

pub struct EditTool {
    spec: ToolSpec,
}
impl Default for EditTool {
    fn default() -> Self {
        Self::new()
    }
}
impl EditTool {
    pub fn new() -> EditTool {
        EditTool {
            spec: ToolSpec {
                id: "edit".into(),
                name: "Edit".into(),
                description: "Replace exact text in an existing file. The old text must match exactly once (or set replace_all); a miss explains why.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["path","old_string","new_string"],"additionalProperties":false,"properties":{
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "old_string":{"type":"string","minLength":1,"maxLength":4194304},
                        "new_string":{"type":"string","maxLength":4194304},
                        "replace_all":{"type":"boolean"},
                        "expected_replacements":{"type":"integer","minimum":1,"maximum":100000}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["path","replacements"]}"#),
                permissions: vec![Category::Write],
                platforms: platforms(),
                timeout: Duration::from_secs(30),
                classification: Classification::WRITE,
            },
        }
    }
}

/// Why `old` was not found: a near match that differs only in whitespace or line endings, or the nearest line.
fn explain_miss(text: &str, old: &str) -> String {
    let want: Vec<&str> = old.lines().map(str::trim).collect();
    let have: Vec<&str> = text.lines().collect();
    if !want.is_empty() && !want[0].is_empty() {
        for i in 0..have.len() {
            if have.len() - i >= want.len() && want.iter().enumerate().all(|(k, w)| have[i + k].trim() == *w) {
                return format!(
                    "no exact match, but lines {}-{} match when whitespace is ignored: the indentation or spacing differs. Read the file again and copy the text exactly",
                    i + 1,
                    i + want.len()
                );
            }
        }
        if let Some(i) = have.iter().position(|l| l.trim() == want[0]) {
            return format!("no exact match; the first line of old_string appears at line {}, but what follows differs. Read that part of the file again", i + 1);
        }
        if let Some(i) = have.iter().position(|l| l.contains(want[0])) {
            return format!("no exact match; a line containing the start of old_string is at line {}. Read it again and copy the whole text", i + 1);
        }
    }
    "old_string was not found in the file. Read the file again; it may have changed".into()
}

fn diff_excerpt(before: &str, after: &str, first_byte: usize) -> Value {
    let (b, a): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let start = line_of(before, first_byte) - 1;
    let mut lo = start;
    while lo > 0 && lo < b.len() && lo < a.len() && b[lo] == a[lo] && lo < start {
        lo += 1;
    }
    let (mut tail_b, mut tail_a) = (b.len(), a.len());
    while tail_b > start && tail_a > start && b[tail_b - 1] == a[tail_a - 1] {
        tail_b -= 1;
        tail_a -= 1;
    }
    let mut out = vec![];
    let ctx_from = start.saturating_sub(2);
    for (i, l) in b.iter().enumerate().take(start).skip(ctx_from) {
        out.push(Value::str(&format!("  {:>5} {}", i + 1, l)));
    }
    for (i, l) in b.iter().enumerate().take(tail_b).skip(start) {
        if out.len() < 30 {
            out.push(Value::str(&format!("- {:>5} {}", i + 1, l)));
        }
    }
    for (i, l) in a.iter().enumerate().take(tail_a).skip(start) {
        if out.len() < 60 {
            out.push(Value::str(&format!("+ {:>5} {}", i + 1, l)));
        }
    }
    Value::Arr(out)
}

impl Tool for EditTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/edit.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let path = input.get("path").and_then(|p| p.as_str()).ok_or("missing path")?;
        let (o, n) = (input.get("old_string").and_then(|v| v.as_str()).ok_or("missing old_string")?, input.get("new_string").and_then(|v| v.as_str()).ok_or("missing new_string")?);
        if o == n {
            return Err("old_string and new_string are identical; nothing to change".into());
        }
        Ok(vec![Need { category: Category::Write, target: Target::Path(path.into()), cwd: None }])
    }
    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let path = grants.first().and_then(|g| g.path()).ok_or_else(|| ToolError::Failed("missing grant".into()))?;
        let meta = fs::metadata(path).map_err(|e| fail("cannot access file (Edit changes existing files; use write to create one)", e))?;
        if !meta.is_file() {
            return Err(ToolError::Failed("not a regular file".into()));
        }
        if meta.len() > MAX_FILE {
            return Err(ToolError::Failed("file is too large to edit".into()));
        }
        let text = fs::read_to_string(path).map_err(|e| fail("cannot read file as UTF-8 text", e))?;
        let mut old = input.get("old_string").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut new = input.get("new_string").and_then(|v| v.as_str()).unwrap_or("").to_string();
        // A CRLF file edited with LF text keeps its line endings.
        if text.contains("\r\n") && !old.contains("\r\n") && old.contains('\n') {
            old = old.replace('\n', "\r\n");
            new = new.replace('\r', "").replace('\n', "\r\n");
        }
        let positions: Vec<usize> = text.match_indices(&old).map(|(i, _)| i).collect();
        if positions.is_empty() {
            return Err(ToolError::Failed(explain_miss(&text, &old)));
        }
        let all = input.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false);
        let expected = input.get("expected_replacements").and_then(|v| v.as_i64());
        if let Some(e) = expected {
            if e as usize != positions.len() {
                return Err(ToolError::Failed(format!("expected {} replacement(s) but old_string occurs {} time(s); nothing was changed", e, positions.len())));
            }
        } else if positions.len() > 1 && !all {
            let at: Vec<String> = positions.iter().take(8).map(|p| line_of(&text, *p).to_string()).collect();
            return Err(ToolError::Failed(format!("old_string occurs {} times (lines {}); add surrounding text to make it unique or set replace_all", positions.len(), at.join(", "))));
        }
        let patched = if all || expected.is_some() { text.replace(&old, &new) } else { text.replacen(&old, &new, 1) };
        let pending = nexdra_builtin_tools::journal::begin(path);
        atomic_write(path, patched.as_bytes())?;
        if let Some(p) = pending {
            nexdra_builtin_tools::journal::commit(p, path, "edit");
        }
        let n_done = if all || expected.is_some() { positions.len() } else { 1 };
        Ok(Value::obj()
            .with("path", Value::str(&path.display().to_string()))
            .with("replacements", Value::Num(n_done as f64))
            .with("bytes_written", Value::Num(patched.len() as f64))
            .with("diff", diff_excerpt(&text, &patched, positions[0])))
    }
}

// ---------------------------------------------------------------- NotebookEdit

fn esc(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Jupyter's own layout: indent 1, sorted keys, non-ASCII kept, trailing newline.
pub fn pretty(v: &Value, level: usize, out: &mut String) {
    let pad = |n: usize| " ".repeat(n);
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                out.push_str(&format!("{}", *n as i64))
            } else {
                out.push_str(&format!("{}", n))
            }
        }
        Value::Str(s) => esc(s, out),
        Value::Arr(a) if a.is_empty() => out.push_str("[]"),
        Value::Arr(a) => {
            out.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                out.push_str(&pad(level + 1));
                pretty(x, level + 1, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(level));
            out.push(']');
        }
        Value::Obj(o) if o.is_empty() => out.push_str("{}"),
        Value::Obj(o) => {
            out.push_str("{\n");
            let n = o.len();
            for (i, (k, x)) in o.iter().enumerate() {
                out.push_str(&pad(level + 1));
                esc(k, out);
                out.push_str(": ");
                pretty(x, level + 1, out);
                out.push_str(if i + 1 < n { ",\n" } else { "\n" });
            }
            out.push_str(&pad(level));
            out.push('}');
        }
    }
}

fn source_lines(src: &str) -> Value {
    let mut v = vec![];
    let mut rest = src;
    while let Some(i) = rest.find('\n') {
        v.push(Value::str(&rest[..=i]));
        rest = &rest[i + 1..];
    }
    if !rest.is_empty() {
        v.push(Value::str(rest));
    }
    Value::Arr(v)
}

fn new_cell_id(n: usize) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:08x}", (t as u64 ^ (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) as u32)
}

pub struct NotebookEditTool {
    spec: ToolSpec,
}
impl Default for NotebookEditTool {
    fn default() -> Self {
        Self::new()
    }
}
impl NotebookEditTool {
    pub fn new() -> NotebookEditTool {
        NotebookEditTool {
            spec: ToolSpec {
                id: "notebook_edit".into(),
                name: "NotebookEdit".into(),
                description: "Replace, insert or delete a cell of a Jupyter notebook (.ipynb), keeping the notebook's own formatting.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["path","edit_mode"],"additionalProperties":false,"properties":{
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "edit_mode":{"type":"string","enum":["replace","insert","delete"]},
                        "cell_id":{"type":"string","minLength":1,"maxLength":200},
                        "cell_index":{"type":"integer","minimum":0},
                        "new_source":{"type":"string","maxLength":4194304},
                        "cell_type":{"type":"string","enum":["code","markdown"]}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["path","edit_mode"]}"#),
                permissions: vec![Category::Write],
                platforms: platforms(),
                timeout: Duration::from_secs(30),
                classification: Classification::WRITE,
            },
        }
    }
}

impl Tool for NotebookEditTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/notebook_edit.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let path = input.get("path").and_then(|p| p.as_str()).ok_or("missing path")?;
        if !path.ends_with(".ipynb") {
            return Err("path must be a .ipynb notebook".into());
        }
        let mode = input.get("edit_mode").and_then(|p| p.as_str()).ok_or("missing edit_mode")?;
        let has = |k: &str| input.get(k).is_some();
        if mode != "insert" && !(has("cell_id") || has("cell_index")) {
            return Err(format!("edit_mode '{}' needs cell_id or cell_index", mode));
        }
        if mode != "delete" && !has("new_source") {
            return Err(format!("edit_mode '{}' needs new_source", mode));
        }
        if mode == "insert" && !has("cell_type") {
            return Err("edit_mode 'insert' needs cell_type".into());
        }
        Ok(vec![Need { category: Category::Write, target: Target::Path(path.into()), cwd: None }])
    }
    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let path = grants.first().and_then(|g| g.path()).ok_or_else(|| ToolError::Failed("missing grant".into()))?;
        let meta = fs::metadata(path).map_err(|e| fail("cannot access notebook", e))?;
        if meta.len() > MAX_FILE {
            return Err(ToolError::Failed("notebook is too large to edit".into()));
        }
        let text = fs::read_to_string(path).map_err(|e| fail("cannot read notebook", e))?;
        let mut nb = nexdra_kernel::json::parse(&text).map_err(|e| ToolError::Failed(format!("not valid notebook JSON: {}", e.msg)))?;
        let Value::Obj(root) = &mut nb else { return Err(ToolError::Failed("notebook root is not an object".into())) };
        let Some(Value::Arr(cells)) = root.get_mut("cells") else { return Err(ToolError::Failed("notebook has no cells list".into())) };
        let mode = input.get("edit_mode").and_then(|v| v.as_str()).unwrap_or("");
        let src = input.get("new_source").and_then(|v| v.as_str()).unwrap_or("");
        let ctype = input.get("cell_type").and_then(|v| v.as_str());
        let find = |cells: &Vec<Value>| -> Result<usize, ToolError> {
            if let Some(id) = input.get("cell_id").and_then(|v| v.as_str()) {
                return cells.iter().position(|c| c.get("id").and_then(|i| i.as_str()) == Some(id)).ok_or_else(|| ToolError::Failed(format!("no cell with id '{}'", id)));
            }
            let i = input.get("cell_index").and_then(|v| v.as_i64()).unwrap_or(-1);
            if i < 0 || i as usize >= cells.len() {
                return Err(ToolError::Failed(format!("cell_index {} is out of range (the notebook has {} cells)", i, cells.len())));
            }
            Ok(i as usize)
        };
        let make = |ty: &str, id: Option<String>, n: usize| -> Value {
            let mut c: BTreeMap<String, Value> = BTreeMap::new();
            c.insert("cell_type".into(), Value::str(ty));
            c.insert("id".into(), Value::str(&id.unwrap_or_else(|| new_cell_id(n))));
            c.insert("metadata".into(), Value::obj());
            c.insert("source".into(), source_lines(src));
            if ty == "code" {
                c.insert("execution_count".into(), Value::Null);
                c.insert("outputs".into(), Value::Arr(vec![]));
            }
            Value::Obj(c)
        };
        let at;
        match mode {
            "delete" => {
                at = find(cells)?;
                cells.remove(at);
            }
            "replace" => {
                at = find(cells)?;
                let old = cells[at].clone();
                let ty = ctype.map(str::to_string).or_else(|| old.get("cell_type").and_then(|t| t.as_str()).map(str::to_string)).unwrap_or_else(|| "code".into());
                let mut c = make(&ty, old.get("id").and_then(|i| i.as_str()).map(str::to_string), at);
                if let (Value::Obj(co), Value::Obj(oo)) = (&mut c, &old) {
                    if let Some(m) = oo.get("metadata") {
                        co.insert("metadata".into(), m.clone()); // keep the cell's own metadata (tags, collapsed, ...)
                    }
                }
                cells[at] = c; // a replaced code cell loses its outputs: they belonged to the old source
            }
            _ => {
                at = if input.get("cell_id").is_some() || input.get("cell_index").is_some() { find(cells)? + 1 } else { 0 };
                let ty = ctype.unwrap_or("code");
                cells.insert(at, make(ty, None, at));
            }
        }
        let mut out = String::new();
        pretty(&nb, 0, &mut out);
        out.push('\n');
        let pending = nexdra_builtin_tools::journal::begin(path);
        atomic_write(path, out.as_bytes())?;
        if let Some(p) = pending {
            nexdra_builtin_tools::journal::commit(p, path, "notebook_edit");
        }
        let count = match &nb {
            Value::Obj(o) => o.get("cells").and_then(|c| c.as_array()).map(|c| c.len()).unwrap_or(0),
            _ => 0,
        };
        Ok(Value::obj().with("path", Value::str(&path.display().to_string())).with("edit_mode", Value::str(mode)).with("cell_index", Value::Num(at as f64)).with("cells", Value::Num(count as f64)))
    }
}
