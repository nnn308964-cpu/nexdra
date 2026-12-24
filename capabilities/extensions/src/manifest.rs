//! Extension manifests (`extension.json`). Discovery only reads and validates these files; it never
//! executes anything from the extension directory.

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::registry::Manifest;
use std::path::{Path, PathBuf};

pub const MAX_TOOLS: usize = 32;
pub const MAX_HOOKS: usize = 8;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    Read,
    Write,
}

/// An input argument that holds a path. The kernel confines it; the module only ever sees the resolved path.
#[derive(Debug, Clone, PartialEq)]
pub struct PathArg {
    pub arg: String,
    pub access: Access,
}

#[derive(Debug, Clone)]
pub struct ToolDecl {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub paths: Vec<PathArg>,
    pub network: bool,
    pub side_effects: bool,
    pub timeout_ms: u64,
    /// Relative path (inside the extension directory) of this tool's own usage skill. Guidance text only; without it
    /// the tool can run but is never offered as loadable in discovery mode.
    pub skill: Option<String>,
    /// The tool's exact name on the server when it differs from `name` (MCP names are sanitized for local use; calls use this one).
    pub remote_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookDecl {
    pub event: String,      // pre_tool_use | post_tool_use
    pub tools: Vec<String>, // tool ids or "*"
    /// Stable id within the extension (default `<event>-<index>`), used for discovery as `<extension>:<name>`.
    pub name: String,
    pub description: String,
    /// Relative path of this hook's own usage skill (text). Without it the hook runs but is not documented as loadable.
    pub skill: Option<String>,
}

#[derive(Debug, Clone)]
pub struct McpDecl {
    /// Categories every tool of this server is assumed to need (user-declared, never discovered).
    pub permissions: Vec<String>,
    /// The program to start (stdio servers). Empty when the server is reached by `url` instead.
    pub command: String,
    pub args: Vec<String>,
    /// A server reached over HTTP (MCP Streamable HTTP) instead of started as a program. Plain `http` is accepted only for this
    /// machine (loopback); anything else must be `https`, and the address may not carry a user name or password.
    pub url: Option<String>,
    /// Name of the environment variable that holds a bearer token for `url`. Only the NAME is in the manifest.
    pub bearer_env: Option<String>,
    /// The server signs the person in with OAuth (authorization code + PKCE; see capabilities/mcp/mcp_oauth.py). The tokens live in a private file
    /// next to the config folder, never in the manifest. Exclusive with `bearer_env`.
    pub oauth: bool,
    /// Names of environment variables the server needs (tokens, keys). Only the NAMES are in the manifest; the values
    /// are read from the host's own environment when the server starts and are never stored or logged.
    pub env: Vec<String>,
    /// MCP tool name -> relative path of its own usage skill. The server cannot supply these: a tool the manifest
    /// has no skill for is discoverable but not loadable.
    pub skills: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct ExtensionManifest {
    pub base: Manifest,
    pub raw: Value,
    pub dir: PathBuf,
    pub tools: Vec<ToolDecl>,
    pub hooks: Vec<HookDecl>,
    pub mcp: Option<McpDecl>,
}

fn strs(v: &Value, key: &str) -> Result<Vec<String>, String> {
    match v.get(key) {
        None => Ok(vec![]),
        Some(a) => {
            a.as_array().ok_or_else(|| format!("'{}' must be an array", key))?.iter().map(|x| x.as_str().map(|s| s.to_string()).ok_or_else(|| format!("'{}' must contain strings", key))).collect()
        }
    }
}

fn check_env_name(e: &str, what: &str) -> Result<(), String> {
    if e.is_empty() || e.len() > 64 || !e.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') || e.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Err(format!("{} '{}' must be an environment variable NAME such as MY_TOKEN", what, e));
    }
    Ok(())
}

/// An MCP server address: https, or http only for this machine; no user name or password in it (a secret in a manifest would be stored and shown).
pub fn check_mcp_url(u: &str) -> Result<(), String> {
    let (scheme, rest) = u.split_once("://").ok_or("mcp.url must start with https:// (or http:// for this machine)")?;
    if u.len() > 2000 || u.chars().any(|c| c.is_control() || c == ' ') {
        return Err("mcp.url is not a valid address".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("mcp.url must name a host and carry no user name or password (use mcp.bearer_env for a token)".into());
    }
    let host = if let Some(h) = authority.strip_prefix('[') { h.split(']').next().unwrap_or("") } else { authority.rsplit_once(':').map(|(h, _)| h).unwrap_or(authority) };
    let local = matches!(host, "localhost" | "127.0.0.1" | "::1");
    match scheme {
        "https" => Ok(()),
        "http" if local => Ok(()),
        "http" => Err("mcp.url uses plain http to another machine; use https (http is allowed only for localhost)".into()),
        _ => Err("mcp.url must start with https:// (or http:// for this machine)".into()),
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl ExtensionManifest {
    pub fn load(dir: &Path) -> Result<ExtensionManifest, String> {
        let file = dir.join("extension.json");
        let meta = std::fs::metadata(&file).map_err(|e| format!("{}: {}", file.display(), e))?;
        if meta.len() > MAX_MANIFEST_BYTES {
            return Err("manifest is too large".into());
        }
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {}", file.display(), e))?;
        let v = json::parse(&text).map_err(|e| format!("{}: invalid JSON: {}", file.display(), e))?;
        Self::from_json(&v, dir)
    }

    pub fn from_json(v: &Value, dir: &Path) -> Result<ExtensionManifest, String> {
        let base = Manifest::from_json(v)?;
        if !["tool", "hook", "mcp"].contains(&base.module_type.as_str()) {
            return Err(format!("extension type '{}' is not loadable as an executable extension (skills are loaded by the skill registry)", base.module_type));
        }
        let mut tools = Vec::new();
        if let Some(arr) = v.get("tools") {
            for t in arr.as_array().ok_or("'tools' must be an array")? {
                tools.push(parse_tool(t, &base.permissions)?);
            }
        }
        if tools.len() > MAX_TOOLS {
            return Err("too many tools".into());
        }
        let mut seen = std::collections::HashSet::new();
        for t in &tools {
            if !seen.insert(t.name.clone()) {
                return Err(format!("duplicate tool '{}'", t.name));
            }
        }
        let mut hooks = Vec::new();
        if let Some(arr) = v.get("hooks") {
            for h in arr.as_array().ok_or("'hooks' must be an array")? {
                let event = h.get("event").and_then(|e| e.as_str()).unwrap_or("").to_string();
                if event != "pre_tool_use" && event != "post_tool_use" {
                    return Err(format!("unknown hook event '{}'", event));
                }
                let tools = strs(h, "tools")?;
                if tools.is_empty() {
                    return Err("a hook must name the tools it applies to (or \"*\")".into());
                }
                let name = h.get("name").and_then(|n| n.as_str()).map(String::from).unwrap_or_else(|| format!("{}-{}", if event == "pre_tool_use" { "pre" } else { "post" }, hooks.len() + 1));
                if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
                    return Err(format!("hook name '{}' may only use a-z, 0-9, '-' and '_' (max 40)", name));
                }
                if hooks.iter().any(|x: &HookDecl| x.name == name) {
                    return Err(format!("duplicate hook '{}'", name));
                }
                let description: String = h.get("description").and_then(|d| d.as_str()).unwrap_or("").chars().take(300).collect();
                let skill = match h.get("skill") {
                    None => None,
                    Some(v) => {
                        let rel = v.as_str().ok_or_else(|| format!("hook '{}': skill must be a relative file path", name))?;
                        let path = Path::new(rel);
                        if rel.is_empty() || path.is_absolute() || path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                            return Err(format!("hook '{}': skill must be a plain relative path inside the extension directory", name));
                        }
                        Some(rel.to_string())
                    }
                };
                hooks.push(HookDecl { event, tools, name, description, skill });
            }
        }
        if hooks.len() > MAX_HOOKS {
            return Err("too many hooks".into());
        }
        let mcp = match v.get("mcp") {
            None => None,
            Some(m) => {
                let perms = strs(m, "permissions")?;
                for p in &perms {
                    if !base.permissions.contains(p) {
                        return Err(format!("mcp permission {} is not in the manifest permissions", p));
                    }
                }
                let url = m.get("url").and_then(|c| c.as_str()).map(|u| u.to_string());
                let command = match (&url, m.get("command").and_then(|c| c.as_str()).filter(|c| !c.is_empty())) {
                    (Some(_), Some(_)) => return Err("mcp needs either 'command' or 'url', not both".into()),
                    (Some(_), None) => String::new(),
                    (None, Some(c)) => c.to_string(),
                    (None, None) => return Err("mcp.command (or mcp.url) is required".into()),
                };
                if let Some(u) = &url {
                    check_mcp_url(u)?;
                }
                let bearer_env = m.get("bearer_env").and_then(|c| c.as_str()).map(|b| b.to_string());
                if let Some(b) = &bearer_env {
                    if url.is_none() {
                        return Err("mcp.bearer_env only applies to an mcp.url server".into());
                    }
                    check_env_name(b, "mcp.bearer_env")?;
                }
                let oauth = m.get("oauth").and_then(|c| c.as_bool()).unwrap_or(false);
                if oauth && (url.is_none() || bearer_env.is_some()) {
                    return Err("mcp.oauth needs an mcp.url server and cannot be combined with mcp.bearer_env".into());
                }
                let mut skills = Vec::new();
                if let Some(obj) = m.get("skills").and_then(|x| x.as_object()) {
                    for (tool, rel) in obj {
                        let rel = rel.as_str().ok_or_else(|| format!("mcp.skills.{} must be a relative file path", tool))?;
                        let path = Path::new(rel);
                        if rel.is_empty() || path.is_absolute() || path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                            return Err(format!("mcp.skills.{} must be a plain relative path inside the extension directory", tool));
                        }
                        skills.push((tool.clone(), rel.to_string()));
                    }
                }
                let mut env = strs(m, "env")?;
                for e in &env {
                    check_env_name(e, "mcp.env entry")?;
                }
                if let Some(b) = &bearer_env {
                    if !env.contains(b) {
                        env.push(b.clone());
                    }
                }
                Some(McpDecl { permissions: perms, command, args: strs(m, "args")?, url, bearer_env, oauth, env, skills })
            }
        };
        match base.module_type.as_str() {
            "tool" if tools.is_empty() => return Err("a tool extension must declare at least one tool".into()),
            "hook" if hooks.is_empty() => return Err("a hook extension must declare at least one hook".into()),
            "mcp" if mcp.is_none() => return Err("an mcp extension needs an 'mcp' section".into()),
            _ => {}
        }
        Ok(ExtensionManifest { base, raw: v.clone(), dir: dir.to_path_buf(), tools, hooks, mcp })
    }

    pub fn tool_id(&self, tool: &str) -> String {
        format!("{}.{}", self.base.module_id.replace('_', "-"), tool.replace('-', "_"))
    }
}

fn parse_tool(t: &Value, allowed: &[String]) -> Result<ToolDecl, String> {
    let name = t.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
    if !valid_name(&name) {
        return Err(format!("invalid tool name '{}'", name));
    }
    let description = t.get("description").and_then(|d| d.as_str()).filter(|d| !d.is_empty()).ok_or("tool description is required")?.to_string();
    let input_schema = t.get("input_schema").cloned().ok_or("tool input_schema is required")?;
    let read_only = t.get("read_only").and_then(|b| b.as_bool()).unwrap_or(false);
    let network = t.get("network").and_then(|b| b.as_bool()).unwrap_or(false);
    let side_effects = t.get("side_effects").and_then(|b| b.as_bool()).unwrap_or(false);
    let mut paths = Vec::new();
    if let Some(arr) = t.get("paths") {
        for p in arr.as_array().ok_or("'paths' must be an array")? {
            let arg = p.get("arg").and_then(|a| a.as_str()).filter(|a| !a.is_empty()).ok_or("path entry needs 'arg'")?.to_string();
            let access = match p.get("access").and_then(|a| a.as_str()) {
                Some("read") => Access::Read,
                Some("write") => Access::Write,
                _ => return Err("path access must be 'read' or 'write'".into()),
            };
            paths.push(PathArg { arg, access });
        }
    }
    let need = |perm: &str| -> Result<(), String> {
        if allowed.iter().any(|a| a == perm) {
            Ok(())
        } else {
            Err(format!("tool '{}' needs {} which the extension manifest does not declare", name, perm))
        }
    };
    for p in &paths {
        match p.access {
            Access::Read => need("READ")?,
            Access::Write => need("WRITE")?,
        }
    }
    if network {
        need("NETWORK")?;
    }
    if side_effects {
        need("EXTERNAL_SIDE_EFFECT")?;
    }
    if read_only && (network || side_effects || paths.iter().any(|p| p.access == Access::Write)) {
        return Err(format!("tool '{}' is declared read_only but needs write, network or side effects", name));
    }
    let timeout_ms = t.get("timeout_ms").and_then(|n| n.as_i64()).unwrap_or(30_000);
    if !(100..=600_000).contains(&timeout_ms) {
        return Err("timeout_ms must be between 100 and 600000".into());
    }
    let skill = match t.get("skill") {
        None => None,
        Some(v) => {
            let rel = v.as_str().ok_or_else(|| format!("tool '{}': skill must be a relative file path", name))?;
            let path = Path::new(rel);
            if rel.is_empty() || path.is_absolute() || path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
                return Err(format!("tool '{}': skill must be a plain relative path inside the extension directory", name));
            }
            Some(rel.to_string())
        }
    };
    Ok(ToolDecl { name, description, input_schema, read_only, paths, network, side_effects, timeout_ms: timeout_ms as u64, skill, remote_name: None })
}

/// Reads every `<dir>/<name>/extension.json` below `root`. Invalid manifests are reported, not loaded.
pub fn discover(root: &Path) -> (Vec<ExtensionManifest>, Vec<(PathBuf, String)>) {
    let mut ok = Vec::new();
    let mut bad = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else { return (ok, bad) };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        if !d.join("extension.json").exists() {
            continue;
        }
        match ExtensionManifest::load(&d) {
            Ok(m) => ok.push(m),
            Err(e) => bad.push((d, e)),
        }
    }
    (ok, bad)
}
