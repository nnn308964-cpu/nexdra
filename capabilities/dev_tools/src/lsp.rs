//! `lsp`: ask a language server about code, the way an editor does: diagnostics (errors and warnings), go to
//! definition, find references, hover (type/doc) and document symbols. Servers are configured in
//! `<state>/lsp.json` (`{"servers": {"rust": {"command": ["rust-analyzer"], "extensions": ["rs"]}}}`); each call starts
//! the server, asks, and stops it, so nothing stays running. Starting a server needs the same permission as a command.

use crate::rpc::{Framing, Rpc};
use crate::search::{platforms, schema};
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub struct LspTool {
    spec: ToolSpec,
    config: PathBuf,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

pub struct ServerCfg {
    pub name: String,
    pub command: Vec<String>,
    pub language: String,
}

pub fn load_server(config: &Path, path: &str, wanted: Option<&str>) -> Result<ServerCfg, String> {
    let text = std::fs::read_to_string(config).map_err(|_| format!("no language servers are configured: create {} (see the lsp skill)", config.display()))?;
    let cfg = json::parse(&text).map_err(|e| format!("{} is not valid JSON: {}", config.display(), e.msg))?;
    let servers = match cfg.get("servers") {
        Some(Value::Obj(o)) => o,
        _ => return Err(format!("{} has no \"servers\" object", config.display())),
    };
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
    for (name, sv) in servers {
        let exts: Vec<&str> = sv.get("extensions").and_then(|e| e.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        if wanted.map(|w| w == name).unwrap_or_else(|| exts.contains(&ext)) {
            let command: Vec<String> = sv.get("command").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if command.is_empty() {
                return Err(format!("server '{}' has no command", name));
            }
            return Ok(ServerCfg { name: name.clone(), command, language: s(sv, "language").unwrap_or(ext).to_string() });
        }
    }
    Err(match wanted {
        Some(w) => format!("no server named '{}' in {}", w, config.display()),
        None => format!("no configured server handles .{} files", ext),
    })
}

fn uri(p: &Path) -> String {
    let mut o = String::from("file://");
    for b in p.display().to_string().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            _ => o.push_str(&format!("%{:02X}", b)),
        }
    }
    o
}
fn unuri(u: &str) -> String {
    let t = u.strip_prefix("file://").unwrap_or(u).as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < t.len() {
        if t[i] == b'%' && t.len() >= i + 3 {
            if let Ok(b) = u8::from_str_radix(std::str::from_utf8(&t[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(t[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pos(v: &Value) -> (i64, i64) {
    (v.get("line").and_then(|l| l.as_i64()).unwrap_or(0) + 1, v.get("character").and_then(|l| l.as_i64()).unwrap_or(0) + 1)
}
fn location(l: &Value) -> Value {
    // Location or LocationLink
    let (u, r) = match (l.get("uri"), l.get("targetUri")) {
        (Some(u), _) => (u, l.get("range")),
        (_, Some(u)) => (u, l.get("targetSelectionRange").or_else(|| l.get("targetRange"))),
        _ => return Value::Null,
    };
    let (line, ch) = r.and_then(|r| r.get("start")).map(pos).unwrap_or((1, 1));
    Value::obj().with("path", Value::str(&unuri(u.as_str().unwrap_or("")))).with("line", Value::Num(line as f64)).with("character", Value::Num(ch as f64))
}
fn locations(v: &Value) -> Value {
    let list: Vec<Value> = match v {
        Value::Arr(a) => a.iter().map(location).filter(|l| *l != Value::Null).collect(),
        Value::Null => vec![],
        one => vec![location(one)].into_iter().filter(|l| *l != Value::Null).collect(),
    };
    Value::Arr(list)
}
fn marked(v: &Value) -> String {
    match v {
        Value::Str(t) => t.clone(),
        Value::Arr(a) => a.iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        Value::Obj(_) => s(v, "value").unwrap_or("").to_string(),
        _ => String::new(),
    }
}
const KINDS: [&str; 26] = [
    "",
    "File",
    "Module",
    "Namespace",
    "Package",
    "Class",
    "Method",
    "Property",
    "Field",
    "Constructor",
    "Enum",
    "Interface",
    "Function",
    "Variable",
    "Constant",
    "String",
    "Number",
    "Boolean",
    "Array",
    "Object",
    "Key",
    "Null",
    "EnumMember",
    "Struct",
    "Event",
    "Operator",
];
fn symbols(v: &Value, out: &mut Vec<Value>, depth: usize) {
    if let Value::Arr(a) = v {
        for sy in a {
            let kind = sy.get("kind").and_then(|k| k.as_i64()).and_then(|k| KINDS.get(k as usize)).copied().unwrap_or("Symbol");
            let range = sy.get("selectionRange").or_else(|| sy.get("range")).or_else(|| sy.get("location").and_then(|l| l.get("range")));
            let (line, _) = range.and_then(|r| r.get("start")).map(pos).unwrap_or((1, 1));
            if out.len() < 2000 {
                out.push(
                    Value::obj().with("name", Value::str(s(sy, "name").unwrap_or(""))).with("kind", Value::str(kind)).with("line", Value::Num(line as f64)).with("depth", Value::Num(depth as f64)),
                );
            }
            if let Some(c) = sy.get("children") {
                symbols(c, out, depth + 1);
            }
        }
    }
}

impl LspTool {
    pub fn new(state_dir: &Path) -> LspTool {
        LspTool {
            config: state_dir.join("lsp.json"),
            spec: ToolSpec {
                id: "lsp".into(),
                name: "LSP".into(),
                description: "Code intelligence from a language server: diagnostics, definition, references, hover, symbols.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["action","path"],"additionalProperties":false,"properties":{
                        "action":{"type":"string","enum":["diagnostics","definition","references","hover","symbols"]},
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1},
                        "server":{"type":"string","maxLength":100},"root":{"type":"string","maxLength":4096},
                        "timeout_ms":{"type":"integer","minimum":1000,"maximum":120000}}}"#,
                ),
                output_schema: schema(r#"{"type":"object"}"#),
                permissions: vec![Category::Execute, Category::Read],
                platforms: platforms(),
                timeout: Duration::from_secs(150),
                classification: Classification::EXECUTE,
            },
        }
    }
}

impl Tool for LspTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/lsp.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let path = s(input, "path").ok_or("missing path")?;
        let action = s(input, "action").ok_or("missing action")?;
        if matches!(action, "definition" | "references" | "hover") && (input.get("line").is_none() || input.get("character").is_none()) {
            return Err(format!("'{}' needs line and character (1-based)", action));
        }
        let server = load_server(&self.config, path, s(input, "server"))?;
        Ok(vec![
            Need { category: Category::Execute, target: Target::Command(server.command.join(" ")), cwd: s(input, "root").map(|r| r.into()) },
            Need { category: Category::Read, target: Target::Path(path.into()), cwd: None },
        ])
    }
    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let fail = |m: String| ToolError::Failed(m);
        let (g_cmd, g_file) = (grants.first().ok_or_else(|| fail("missing grant".into()))?, grants.get(1).and_then(|g| g.path()).ok_or_else(|| fail("missing file grant".into()))?);
        let root = g_cmd.cwd().ok_or_else(|| fail("no working directory".into()))?;
        let argv: Vec<String> = g_cmd.command().unwrap_or("").split(' ').map(str::to_string).collect();
        let server = load_server(&self.config, &g_file.display().to_string(), s(input, "server")).map_err(fail)?;
        if server.command.join(" ") != argv.join(" ") {
            return Err(fail("the configured server changed after the permission check".into()));
        }
        let text = std::fs::read_to_string(g_file).map_err(|e| fail(format!("cannot read the file as text: {}", e)))?;
        let wait = Duration::from_millis(input.get("timeout_ms").and_then(|t| t.as_i64()).unwrap_or(20_000) as u64);
        let mut rpc = Rpc::spawn(&server.command, root, Framing::ContentLength).map_err(fail)?;
        let ru = uri(root);
        let init = Value::obj()
            .with("processId", Value::Num(std::process::id() as f64))
            .with("rootUri", Value::str(&ru))
            .with("workspaceFolders", Value::Arr(vec![Value::obj().with("uri", Value::str(&ru)).with("name", Value::str("workspace"))]))
            .with(
                "capabilities",
                Value::obj().with(
                    "textDocument",
                    Value::obj()
                        .with("publishDiagnostics", Value::obj())
                        .with("hover", Value::obj().with("contentFormat", Value::Arr(vec![Value::str("plaintext")])))
                        .with("documentSymbol", Value::obj().with("hierarchicalDocumentSymbolSupport", Value::Bool(true))),
                ),
            );
        rpc.request("initialize", init, wait).map_err(fail)?;
        rpc.notify("initialized", Value::obj()).map_err(fail)?;
        let fu = uri(g_file);
        rpc.notify(
            "textDocument/didOpen",
            Value::obj()
                .with("textDocument", Value::obj().with("uri", Value::str(&fu)).with("languageId", Value::str(&server.language)).with("version", Value::Num(1.0)).with("text", Value::str(&text))),
        )
        .map_err(fail)?;
        let tdoc = Value::obj().with("uri", Value::str(&fu));
        let at = || {
            Value::obj().with("textDocument", tdoc.clone()).with(
                "position",
                Value::obj()
                    .with("line", Value::Num((input.get("line").and_then(|l| l.as_i64()).unwrap_or(1) - 1) as f64))
                    .with("character", Value::Num((input.get("character").and_then(|l| l.as_i64()).unwrap_or(1) - 1) as f64)),
            )
        };
        let action = s(input, "action").unwrap_or("");
        let mut out = Value::obj().with("action", Value::str(action)).with("server", Value::str(&server.name));
        match action {
            "diagnostics" => {
                let want = fu.clone();
                let p = rpc.wait_note("textDocument/publishDiagnostics", &|p| s(p, "uri") == Some(&want), wait);
                let Some(p) = p else { return Err(fail("the server published no diagnostics in time (it may not support them, or is still indexing); raise timeout_ms".into())) };
                let list: Vec<Value> = p
                    .get("diagnostics")
                    .and_then(|d| d.as_array())
                    .map(|a| {
                        a.iter()
                            .take(500)
                            .map(|d| {
                                let (line, ch) = d.get("range").and_then(|r| r.get("start")).map(pos).unwrap_or((1, 1));
                                let sev = ["", "error", "warning", "information", "hint"].get(d.get("severity").and_then(|x| x.as_i64()).unwrap_or(1) as usize).copied().unwrap_or("error");
                                Value::obj()
                                    .with("severity", Value::str(sev))
                                    .with("line", Value::Num(line as f64))
                                    .with("character", Value::Num(ch as f64))
                                    .with("message", Value::str(s(d, "message").unwrap_or("")))
                                    .with("source", Value::str(s(d, "source").unwrap_or("")))
                                    .with("code", d.get("code").cloned().unwrap_or(Value::Null))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let errors = list.iter().filter(|d| s(d, "severity") == Some("error")).count();
                out = out.with("count", Value::Num(list.len() as f64)).with("errors", Value::Num(errors as f64)).with("diagnostics", Value::Arr(list));
            }
            "definition" => out = out.with("locations", locations(&rpc.request("textDocument/definition", at(), wait).map_err(fail)?)),
            "references" => {
                let mut p = at();
                if let Value::Obj(o) = &mut p {
                    o.insert("context".into(), Value::obj().with("includeDeclaration", Value::Bool(true)));
                }
                out = out.with("locations", locations(&rpc.request("textDocument/references", p, wait).map_err(fail)?));
            }
            "hover" => {
                let r = rpc.request("textDocument/hover", at(), wait).map_err(fail)?;
                let t = r.get("contents").map(marked).unwrap_or_default();
                out = out.with("text", if t.is_empty() { Value::Null } else { Value::str(&t) });
            }
            _ => {
                let r = rpc.request("textDocument/documentSymbol", Value::obj().with("textDocument", tdoc.clone()), wait).map_err(fail)?;
                let mut list = vec![];
                symbols(&r, &mut list, 0);
                out = out.with("symbols", Value::Arr(list));
            }
        }
        if ctx.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ToolError::Cancelled);
        }
        let _ = rpc.request("shutdown", Value::Null, Duration::from_secs(2));
        let _ = rpc.notify("exit", Value::Null);
        Ok(out)
    }
}

pub fn register(exec: &Executor, state_dir: &Path) -> Result<(), String> {
    exec.register(Arc::new(LspTool::new(state_dir)))
}
