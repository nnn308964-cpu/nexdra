//! MCP resources: `mcp_list_resources` and `mcp_read_resource`, against stdio MCP servers configured in
//! `<state>/mcp.json` (`{"servers": {"docs": {"command": ["node", "server.js"]}}}`). A server's content is untrusted
//! DATA: the tool never follows instructions found in it, and text is length-capped.

use crate::rpc::{Framing, Rpc};
use crate::search::{platforms, schema};
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const MAX_TEXT: usize = 256 * 1024;
const MAX_PAGES: usize = 10;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    List,
    Read,
}

pub struct McpTool {
    spec: ToolSpec,
    kind: Kind,
    config: PathBuf,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

fn servers(config: &Path) -> Result<Vec<(String, Vec<String>)>, String> {
    let text = std::fs::read_to_string(config).map_err(|_| format!("no MCP servers are configured: create {} (see the mcp skill)", config.display()))?;
    let cfg = json::parse(&text).map_err(|e| format!("{} is not valid JSON: {}", config.display(), e.msg))?;
    match cfg.get("servers") {
        Some(Value::Obj(o)) => {
            Ok(o.iter().map(|(k, v)| (k.clone(), v.get("command").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default())).collect())
        }
        _ => Err(format!("{} has no \"servers\" object", config.display())),
    }
}

fn connect(config: &Path, name: &str, cwd: &Path, argv: &[String]) -> Result<Rpc, ToolError> {
    let f = |m: String| ToolError::Failed(m);
    let _ = (config, name);
    let mut rpc = Rpc::spawn(argv, cwd, Framing::Lines).map_err(f)?;
    let init = Value::obj()
        .with("protocolVersion", Value::str("2024-11-05"))
        .with("capabilities", Value::obj())
        .with("clientInfo", Value::obj().with("name", Value::str("nexdra")).with("version", Value::str(env!("CARGO_PKG_VERSION"))));
    rpc.request("initialize", init, Duration::from_secs(20)).map_err(f)?;
    rpc.notify("notifications/initialized", Value::obj()).map_err(f)?;
    Ok(rpc)
}

impl McpTool {
    fn new(kind: Kind, state_dir: &Path) -> McpTool {
        let (id, name, desc, props, req) = match kind {
            Kind::List => (
                "mcp_list_resources",
                "ListMcpResources",
                "List the resources an MCP server offers (or the configured servers when no server is named).",
                r#""server":{"type":"string","minLength":1,"maxLength":100}"#,
                "",
            ),
            Kind::Read => (
                "mcp_read_resource",
                "ReadMcpResource",
                "Read one resource from an MCP server by URI.",
                r#""server":{"type":"string","minLength":1,"maxLength":100},"uri":{"type":"string","minLength":1,"maxLength":4096}"#,
                r#""server","uri""#,
            ),
        };
        McpTool {
            kind,
            config: state_dir.join("mcp.json"),
            spec: ToolSpec {
                id: id.into(),
                name: name.into(),
                description: desc.into(),
                version: "1.0.0".into(),
                input_schema: schema(&format!(r#"{{"type":"object","required":[{}],"additionalProperties":false,"properties":{{{}}}}}"#, req, props)),
                output_schema: schema(r#"{"type":"object"}"#),
                permissions: vec![Category::Execute],
                platforms: platforms(),
                timeout: Duration::from_secs(120),
                classification: Classification::EXECUTE,
            },
        }
    }
}

impl Tool for McpTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/mcp.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let all = servers(&self.config)?;
        let Some(name) = s(input, "server") else { return Ok(vec![]) }; // listing the configured servers starts nothing
        let (_, argv) = all.iter().find(|(n, _)| n == name).ok_or_else(|| format!("no MCP server named '{}'", name))?;
        if argv.is_empty() {
            return Err(format!("server '{}' has no command", name));
        }
        Ok(vec![Need { category: Category::Execute, target: Target::Command(argv.join(" ")), cwd: None }])
    }
    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let all = servers(&self.config).map_err(ToolError::Failed)?;
        let Some(name) = s(input, "server") else {
            return Ok(Value::obj().with("servers", Value::Arr(all.iter().map(|(n, _)| Value::str(n)).collect())));
        };
        let g = grants.first().ok_or_else(|| ToolError::Failed("missing grant".into()))?;
        let argv: Vec<String> = all.iter().find(|(n, _)| n == name).map(|(_, a)| a.clone()).unwrap_or_default();
        if g.command() != Some(argv.join(" ").as_str()) {
            return Err(ToolError::Failed("the configured server changed after the permission check".into()));
        }
        let cwd = g.cwd().ok_or_else(|| ToolError::Failed("no working directory".into()))?;
        let mut rpc = connect(&self.config, name, cwd, &argv)?;
        let f = |m: String| ToolError::Failed(m);
        let wait = Duration::from_secs(30);
        match self.kind {
            Kind::List => {
                let mut out = vec![];
                let mut cursor: Option<String> = None;
                let mut truncated = false;
                for page in 0..MAX_PAGES {
                    let p = match &cursor {
                        Some(c) => Value::obj().with("cursor", Value::str(c)),
                        None => Value::obj(),
                    };
                    let r = rpc.request("resources/list", p, wait).map_err(f)?;
                    for it in r.get("resources").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
                        out.push(
                            Value::obj()
                                .with("uri", Value::str(s(&it, "uri").unwrap_or("")))
                                .with("name", Value::str(s(&it, "name").unwrap_or("")))
                                .with("description", Value::str(s(&it, "description").unwrap_or("")))
                                .with("mime_type", Value::str(s(&it, "mimeType").unwrap_or(""))),
                        );
                    }
                    cursor = s(&r, "nextCursor").map(str::to_string);
                    if cursor.is_none() {
                        break;
                    }
                    truncated = page + 1 == MAX_PAGES;
                }
                Ok(Value::obj().with("server", Value::str(name)).with("count", Value::Num(out.len() as f64)).with("resources", Value::Arr(out)).with("truncated", Value::Bool(truncated)))
            }
            Kind::Read => {
                let uri = s(input, "uri").unwrap_or("");
                let r = rpc.request("resources/read", Value::obj().with("uri", Value::str(uri)), wait).map_err(f)?;
                let mut contents = vec![];
                for c in r.get("contents").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
                    let mut row = Value::obj().with("uri", Value::str(s(&c, "uri").unwrap_or(uri))).with("mime_type", Value::str(s(&c, "mimeType").unwrap_or("")));
                    if let Some(t) = s(&c, "text") {
                        let cut = t.char_indices().map(|(i, _)| i).take_while(|i| *i <= MAX_TEXT).last().unwrap_or(0);
                        let cut = if t.len() <= MAX_TEXT { t.len() } else { cut };
                        row = row.with("text", Value::str(&t[..cut])).with("truncated", Value::Bool(cut < t.len()));
                    } else if let Some(b) = s(&c, "blob") {
                        row = row.with("blob_base64_bytes", Value::Num(b.len() as f64)).with("note", Value::str("binary content is not returned"));
                    }
                    contents.push(row);
                }
                Ok(Value::obj().with("server", Value::str(name)).with("untrusted_content", Value::Bool(true)).with("contents", Value::Arr(contents)))
            }
        }
    }
}

pub fn register(exec: &Executor, state_dir: &Path) -> Result<(), String> {
    exec.register(Arc::new(McpTool::new(Kind::List, state_dir)))?;
    exec.register(Arc::new(McpTool::new(Kind::Read, state_dir)))
}
