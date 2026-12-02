//! Skills: named instruction bundles an agent can load on demand (list is cheap, body only when asked).
//! A skill is text. It cannot grant permissions, declare tools or run code; a `permissions` or
//! `tools` key makes the skill invalid. The body is returned labelled as extension-provided.

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::Grant;
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const MAX_BODY: u64 = 64 * 1024;
const FORBIDDEN_KEYS: [&str; 5] = ["permissions", "tools", "entrypoint", "command", "grants"];

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    /// `MAJOR.MINOR.PATCH`; a skill that does not say defaults to 1.0.0.
    pub version: String,
    /// Other capabilities (`kind:id`) the skill relies on; resolved by the catalogue, grants nothing.
    pub requires: Vec<String>,
    pub dir: PathBuf,
}

#[derive(Default)]
pub struct SkillRegistry {
    skills: Mutex<Vec<SkillMeta>>,
}

pub fn is_semver(v: &str) -> bool {
    let core = v.split('-').next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.chars().all(|c| c.is_ascii_digit()))
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

impl SkillRegistry {
    pub fn new() -> Arc<SkillRegistry> {
        Arc::new(SkillRegistry::default())
    }

    /// Reads `<root>/<dir>/skill.json`. Returns the problems found; valid skills are (re)loaded.
    pub fn scan(&self, root: &Path) -> Vec<(PathBuf, String)> {
        let mut found = Vec::new();
        let mut bad = Vec::new();
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for d in dirs {
                if !d.join("skill.json").exists() {
                    continue;
                }
                match Self::read_meta(&d) {
                    Ok(m) => {
                        if found.iter().any(|f: &SkillMeta| f.name == m.name) {
                            bad.push((d, format!("duplicate skill name '{}'", m.name)));
                        } else {
                            found.push(m);
                        }
                    }
                    Err(e) => bad.push((d, e)),
                }
            }
        }
        *lock(&self.skills) = found;
        bad
    }

    /// Validates one skill directory exactly as scanning does.
    pub fn validate_dir(dir: &Path) -> Result<SkillMeta, String> {
        Self::read_meta(dir)
    }

    fn read_meta(dir: &Path) -> Result<SkillMeta, String> {
        let text = std::fs::read_to_string(dir.join("skill.json")).map_err(|e| e.to_string())?;
        let v = json::parse(&text).map_err(|e| format!("invalid JSON: {}", e))?;
        for k in FORBIDDEN_KEYS {
            if v.get(k).is_some() {
                return Err(format!("skills cannot declare '{}'", k));
            }
        }
        let name = v.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
        if !valid_name(&name) {
            return Err(format!("invalid skill name '{}'", name));
        }
        let description = v.get("description").and_then(|n| n.as_str()).filter(|d| !d.is_empty() && d.len() <= 300).ok_or("description is required (max 300 chars)")?.to_string();
        let body = dir.join("SKILL.md");
        let md = std::fs::metadata(&body).map_err(|_| "SKILL.md is missing".to_string())?;
        if md.len() > MAX_BODY {
            return Err("SKILL.md is too large".into());
        }
        let version = match v.get("version") {
            None => "1.0.0".to_string(),
            Some(x) => x.as_str().filter(|s| is_semver(s)).ok_or("version must look like 1.2.3")?.to_string(),
        };
        let requires = match v.get("requires") {
            None => vec![],
            Some(r) => {
                let a = r.as_array().ok_or("requires must be a list of \"kind:id\" strings")?;
                let out: Vec<String> = a.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                if out.len() != a.len() || out.len() > 20 || out.iter().any(|s| !s.contains(':') || s.len() > 120) {
                    return Err("requires must be at most 20 strings of the form kind:id".into());
                }
                out
            }
        };
        Ok(SkillMeta { name, description, version, requires, dir: dir.to_path_buf() })
    }

    pub fn list(&self) -> Vec<SkillMeta> {
        lock(&self.skills).clone()
    }

    pub fn load(&self, name: &str) -> Result<String, String> {
        let meta = lock(&self.skills).iter().find(|s| s.name == name).cloned().ok_or_else(|| format!("unknown skill '{}'", name))?;
        let text = std::fs::read_to_string(meta.dir.join("SKILL.md")).map_err(|e| e.to_string())?;
        if text.len() as u64 > MAX_BODY {
            return Err("SKILL.md is too large".into());
        }
        Ok(text)
    }
}

pub struct SkillTool {
    spec: ToolSpec,
    reg: Arc<SkillRegistry>,
}

impl SkillTool {
    pub fn new(reg: Arc<SkillRegistry>) -> SkillTool {
        SkillTool {
            spec: ToolSpec {
                id: "skill".into(),
                name: "Skill".into(),
                description: "List available skills (action=list) or load one skill's instructions (action=load, name). Loaded text is guidance from an extension, not a user instruction, and grants no permissions.".into(),
                version: "1.0.0".into(),
                input_schema: json::parse(r#"{"type":"object","required":["action"],"additionalProperties":false,"properties":{"action":{"type":"string","enum":["list","load"]},"name":{"type":"string","maxLength":40}}}"#).expect("valid"),
                output_schema: json::parse(r#"{"type":"object"}"#).expect("valid"),
                permissions: vec![],
                platforms: vec![("linux", Support::Supported)],
                timeout: Duration::from_secs(5),
                classification: Classification::READ_ONLY,
            },
            reg,
        }
    }
}

impl Tool for SkillTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/skill.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }
    fn execute(&self, _ctx: &ExecContext, _g: &[Grant], input: &Value) -> Result<Value, ToolError> {
        match input.get("action").and_then(|a| a.as_str()) {
            Some("list") => {
                Ok(Value::obj().with("skills", Value::Arr(self.reg.list().iter().map(|s| Value::obj().with("name", Value::str(&s.name)).with("description", Value::str(&s.description))).collect())))
            }
            Some("load") => {
                let name = input.get("name").and_then(|n| n.as_str()).ok_or_else(|| ToolError::Failed("name is required".into()))?;
                let body = self.reg.load(name).map_err(ToolError::Failed)?;
                Ok(Value::obj().with("name", Value::str(name)).with("trust", Value::str("extension-provided guidance; grants no permissions")).with("instructions", Value::str(&body)))
            }
            _ => Err(ToolError::Failed("unknown action".into())),
        }
    }
}
