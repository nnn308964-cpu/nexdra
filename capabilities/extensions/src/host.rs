//! One running extension process and the tools it provides. Every call goes through the normal
//! Executor, so the kernel's permission engine authorizes the declared needs first; the module only
//! receives the resolved, confined paths (never the raw input paths).

use crate::manifest::{Access, ExtensionManifest, ToolDecl};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_kernel::platform::Support;
use nexdra_kernel::process::{CallError, ModuleProcess};
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct ExtensionHost {
    pub module_id: String,
    proc: Mutex<Option<ModuleProcess>>,
}

impl ExtensionHost {
    pub fn new(module_id: &str, p: ModuleProcess) -> Arc<ExtensionHost> {
        Arc::new(ExtensionHost { module_id: module_id.to_string(), proc: Mutex::new(Some(p)) })
    }

    /// Calls are serialized: one request at a time per extension process.
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, CallError> {
        let mut g = lock(&self.proc);
        match g.as_mut() {
            None => Err(CallError::Exited),
            Some(p) => p.request(method, params, timeout),
        }
    }

    pub fn is_alive(&self) -> bool {
        lock(&self.proc).as_mut().is_some_and(|p| p.is_alive())
    }

    pub fn stderr_tail(&self) -> String {
        lock(&self.proc).as_ref().map(|p| p.stderr_tail()).unwrap_or_default()
    }

    pub fn stop(&self) {
        if let Some(p) = lock(&self.proc).take() {
            p.shutdown();
        }
    }
}

pub struct ExternalTool {
    spec: ToolSpec,
    host: Arc<ExtensionHost>,
    decl: ToolDecl,
    module_id: String,
    skill: Option<nexdra_tool_runtime::catalog::ToolSkill>,
}

pub fn spec_for(m: &ExtensionManifest, d: &ToolDecl) -> ToolSpec {
    let mut perms = Vec::new();
    for p in &d.paths {
        let c = if p.access == Access::Read { Category::Read } else { Category::Write };
        if !perms.contains(&c) {
            perms.push(c);
        }
    }
    if d.network {
        perms.push(Category::Network);
    }
    if d.side_effects {
        perms.push(Category::ExternalSideEffect);
    }
    let classification = if d.read_only { Classification::READ_ONLY } else { Classification::WRITE };
    ToolSpec {
        id: m.tool_id(&d.name),
        name: d.name.clone(),
        description: d.description.clone(),
        version: m.base.version.clone(),
        input_schema: d.input_schema.clone(),
        output_schema: Value::obj().with("type", Value::str("object")),
        permissions: perms,
        platforms: vec![("linux", Support::Supported)],
        timeout: Duration::from_millis(d.timeout_ms),
        classification,
    }
}

/// Reads the tool's declared skill file. A missing, oversized or unreadable file means no skill (the tool is then
/// reported as unloadable), never a guessed or empty one. The file is text; it grants nothing.
fn load_skill(m: &ExtensionManifest, d: &ToolDecl) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
    read_skill(&m.dir, d.skill.as_ref()?, &m.base.version)
}

/// Shared by tools and hooks: a regular text file inside the extension directory, at most 64 KiB.
pub fn read_skill(dir: &std::path::Path, rel: &str, version: &str) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
    let path = dir.join(rel);
    let canon = std::fs::canonicalize(&path).ok()?;
    if !canon.starts_with(std::fs::canonicalize(dir).ok()?) {
        return None; // a symlink out of the extension directory
    }
    let meta = std::fs::metadata(&canon).ok()?;
    if !meta.is_file() || meta.len() as usize > nexdra_tool_runtime::catalog::MAX_SKILL_BYTES {
        return None;
    }
    let body = std::fs::read_to_string(&canon).ok()?;
    Some(nexdra_tool_runtime::catalog::ToolSkill { version: version.to_string(), tool_version: version.to_string(), body })
}

impl ExternalTool {
    pub fn new(m: &ExtensionManifest, d: &ToolDecl, host: Arc<ExtensionHost>) -> ExternalTool {
        ExternalTool { spec: spec_for(m, d), host, decl: d.clone(), module_id: m.base.module_id.clone(), skill: load_skill(m, d) }
    }
}

impl Tool for ExternalTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        self.skill.clone()
    }

    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let mut out = Vec::new();
        for p in &self.decl.paths {
            match input.get(&p.arg) {
                None => continue,
                Some(v) => {
                    let s = v.as_str().ok_or_else(|| format!("'{}' must be a path string", p.arg))?;
                    let category = if p.access == Access::Read { Category::Read } else { Category::Write };
                    out.push(Need { category, target: Target::Path(s.into()), cwd: None });
                }
            }
        }
        let label = format!("ext:{}:{}", self.module_id, self.decl.name);
        if self.decl.network {
            out.push(Need { category: Category::Network, target: Target::Command(label.clone()), cwd: None });
        }
        if self.decl.side_effects {
            out.push(Need { category: Category::ExternalSideEffect, target: Target::Command(label), cwd: None });
        }
        Ok(out)
    }

    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        if ctx.cancel.load(Ordering::SeqCst) {
            return Err(ToolError::Cancelled);
        }
        // Replace each declared path argument by the kernel-resolved path.
        let mut args = input.clone();
        let mut gi = 0;
        for p in &self.decl.paths {
            if input.get(&p.arg).is_some() {
                let g = grants.get(gi).ok_or_else(|| ToolError::Failed("missing grant".into()))?;
                gi += 1;
                let resolved = g.path().ok_or_else(|| ToolError::Failed("grant has no path".into()))?;
                if let Value::Obj(m) = &mut args {
                    m.insert(p.arg.clone(), Value::str(&resolved.to_string_lossy()));
                }
            }
        }
        let remaining = ctx.deadline.saturating_duration_since(Instant::now());
        let timeout = remaining.min(Duration::from_millis(self.decl.timeout_ms));
        let params = Value::obj().with("tool", Value::str(&self.decl.name)).with("input", args).with("correlation_id", Value::str(&ctx.correlation_id));
        match self.host.call("tool.call", params, timeout) {
            Ok(v) => match v.get("output") {
                Some(o) if o.as_object().is_some() => Ok(o.clone()),
                _ => Err(ToolError::Failed("extension returned no 'output' object".into())),
            },
            Err(CallError::Timeout) => Err(ToolError::Timeout),
            Err(CallError::Remote { code, message }) => Err(ToolError::Failed(format!("extension error {}: {}", code, message))),
            Err(e) => Err(ToolError::Failed(format!("extension '{}' failed: {}", self.module_id, e))),
        }
    }
}
