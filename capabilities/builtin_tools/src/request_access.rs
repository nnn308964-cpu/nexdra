//! `request_access`: how the agent asks the PERSON to let isolated shell commands see a folder or file outside the workspace.
//!
//! The tool has no authority of its own. It validates the path (see `access::check_path`: never a drive root, the home directory,
//! credential folders or Nexdra's own storage), then asks the person through the engine's normal approval prompt, showing the
//! exact path, the mode and the agent's reason. Only an explicit yes creates a grant; a refusal, a timeout, nobody to ask or an
//! error creates nothing. The grant is read-only unless write was asked for (and approved), lasts at most 24 hours, and can be
//! revoked by the person at any time (`nexdra access`).

use crate::access::{self, AccessGrant};
use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine, Risk};
use nexdra_tool_runtime::{Classification, Effect, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct RequestAccessTool {
    spec: ToolSpec,
    engine: Arc<PermissionEngine>,
    /// Runtime folders that may never be granted (state, configuration).
    protected: Vec<PathBuf>,
}

impl RequestAccessTool {
    pub fn new(engine: Arc<PermissionEngine>, protected: Vec<PathBuf>) -> RequestAccessTool {
        RequestAccessTool {
            engine,
            protected,
            spec: ToolSpec {
                id: "request_access".into(),
                name: "Request access".into(),
                description: "Ask the person to let your shell commands see a folder or file outside the workspace (their documents, pictures, another project). Only needed while the sandbox is on; the person is asked and decides; read-only unless you ask for write.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["path","reason"],"additionalProperties":false,"properties":{
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "mode":{"type":"string","enum":["read","write"]},
                        "reason":{"type":"string","minLength":1,"maxLength":500},
                        "duration_seconds":{"type":"integer","minimum":1,"maximum":86400}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                // A person may be asked; the engine's approval wait must fit inside.
                timeout: Duration::from_secs(360),
                classification: Classification { effect: Effect::ReadOnly, parallel_safe: false, destructive: false, idempotent: false, aborts_siblings: false },
            },
        }
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

impl Tool for RequestAccessTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/request_access.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// No needs: the tool touches nothing; what it asks for is decided by the person.
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let out = |status: &str, msg: &str| Value::obj().with("status", Value::str(status)).with("message", Value::str(msg));
        let raw = input.get("path").and_then(|v| v.as_str()).ok_or_else(|| ToolError::Failed("path is required".into()))?;
        let reason = input.get("reason").and_then(|v| v.as_str()).ok_or_else(|| ToolError::Failed("reason is required: say why you need it".into()))?;
        let write = match input.get("mode").and_then(|v| v.as_str()).unwrap_or("read") {
            "read" => false,
            "write" => true,
            _ => return Err(ToolError::Failed("mode must be read or write".into())),
        };
        let secs = match input.get("duration_seconds") {
            None => access::DEFAULT_SECS,
            Some(v) => v
                .as_i64()
                .and_then(|n| u64::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| ToolError::Failed("duration_seconds must be a positive whole number".into()))?
                .min(access::MAX_AGENT_SECS),
        };
        if crate::sandbox::Config::from_env().map_err(ToolError::Failed)?.mode == crate::sandbox::Mode::Off {
            return Ok(out("not_needed", "The sandbox is off, so shell commands are not restricted to the workspace and no access has to be granted. Nothing was changed."));
        }
        let Some(file) = access::store() else { return Ok(out("denied", "No place to keep grants is configured in this session, so access cannot be granted.")) };
        let path = match access::check_path(raw, home().as_deref(), &self.protected) {
            Ok(p) => p,
            Err(why) => return Ok(out("denied", &format!("{}. Nothing was granted; tell the person what you could not do.", why))),
        };
        let now = access::now_secs();
        if access::load(&file, now).iter().any(|g| g.path == path && (g.write || !write)) {
            return Ok(out("already_granted", "The person already granted this access; use the path as it is."));
        }
        let target = format!("Let the sandboxed shell {} {} for up to {}", if write { "READ AND CHANGE" } else { "read" }, path.display(), describe(secs));
        let reason_shown = format!("sandbox access request (the agent says: {})", reason.chars().take(300).collect::<String>());
        let (category, risk) = if write { (Category::Write, Risk::Red) } else { (Category::Read, Risk::Yellow) };
        match self.engine.ask_person(&ctx.principal, category, target, reason_shown, risk) {
            Ok(true) => {
                let g = AccessGrant { path: path.clone(), write, expires: Some(now + secs), by: "approved-request".into(), reason: reason.chars().take(300).collect(), created: now };
                access::add(&file, g).map_err(|e| ToolError::Failed(format!("the grant could not be saved: {}", e)))?;
                Ok(out(
                    "granted",
                    &format!(
                        "The person approved {} access to {} for {}. Commands you run from now on can use it.",
                        if write { "read and write" } else { "read-only" },
                        path.display(),
                        describe(secs)
                    ),
                )
                .with("path", Value::str(&path.display().to_string()))
                .with("expires_in_seconds", Value::Num(secs as f64)))
            }
            Ok(false) => Ok(out("denied", "The person declined. Do not ask again unchanged; offer what you can do without it.")),
            Err(e) => {
                // Nobody can be asked right now (an unattended run): the request waits for the person instead of being lost. It changes
                // nothing until they approve it with their own command (`nexdra pending approve ID`).
                let pending_file = file.with_file_name(crate::pending::FILE);
                match crate::pending::queue(&pending_file, path.clone(), write, secs, reason, now) {
                    Ok(p) => Ok(out("queued", &format!("Nobody could be asked right now ({}). Your request is queued for the person as '{}' and has NO effect yet: it is not granted until they approve it (nexdra pending approve {}). Carry on with what does not need it, and tell them what is waiting.", e, p.id, p.id)).with("pending_id", Value::str(&p.id))),
                    Err(why) => Ok(out("denied", &format!("Nobody could be asked ({}) and the request could not be queued: {}. Report that you could not do this.", e, why))),
                }
            }
        }
    }
}

fn describe(secs: u64) -> String {
    match secs {
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{} s", s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tool_has_a_valid_skill() {
        let engine = Arc::new(PermissionEngine::new(Arc::new(nexdra_kernel::event_bus::EventBus::new())));
        let t = RequestAccessTool::new(engine, vec![]);
        nexdra_tool_runtime::catalog::check_skill(t.spec(), &t.skill().expect("a skill")).unwrap();
    }

    #[test]
    fn durations_are_shown_in_the_largest_whole_unit() {
        assert_eq!(describe(86_400), "24 h");
        assert_eq!(describe(5400), "90 min");
        assert_eq!(describe(45), "45 s");
    }
}
