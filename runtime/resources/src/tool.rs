//! A resource capability exposed as an ordinary `Tool`, so it is discovered through the existing Catalog (`tool`
//! kind), authorized by the existing Executor (Rules Engine + ACS) and executed through the Broker. Nothing here grants
//! anything: `needs()` asks the permission engine for `Network` (read-only) or `ExternalSideEffect` (everything else)
//! with the command-style target `resource:<id>/<capability>`. The engine analyzes command targets and an unknown command is category EXECUTE, so resource rules are written as category `execute` with pattern `resource:<id>/<capability>` (globs allowed); a DENY there is final. Verified by tests Q/R.

use crate::broker::{Broker, Outcome};
use crate::model::{Effect, Status};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::catalog::ToolSkill;
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::sync::Arc;
use std::time::Instant;

pub fn tool_id(rid: &str, cap: &str) -> String {
    format!("res.{}.{}", rid, cap)
}

pub fn rule_target(rid: &str, cap: &str) -> String {
    format!("resource:{}/{}", rid, cap)
}

pub struct ResourceTool {
    spec: ToolSpec,
    rid: String,
    cap: String,
    effect: Effect,
    skill: ToolSkill,
    broker: Arc<Broker>,
}

impl Tool for ResourceTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn skill(&self) -> Option<ToolSkill> {
        Some(self.skill.clone())
    }
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        let category = if self.effect == Effect::ReadOnly { Category::Network } else { Category::ExternalSideEffect };
        Ok(vec![Need { category, target: Target::Command(rule_target(&self.rid, &self.cap)), cwd: None }])
    }
    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let left = ctx.deadline.saturating_duration_since(Instant::now());
        let r = self.broker.execute(&self.rid, &self.cap, input, &ctx.correlation_id, ctx.cancel.clone(), Some(left));
        match r.outcome {
            Outcome::Completed => Ok(r.to_json()),
            Outcome::Cancelled => Err(ToolError::Cancelled),
            Outcome::Unknown => Err(ToolError::Interrupted { reason: r.error.clone().unwrap_or_default(), partial: r.to_json() }),
            Outcome::Refused | Outcome::Failed => Err(ToolError::Failed(format!("{} at {}: {}", r.outcome.name(), r.stage, r.error.unwrap_or_default()))),
        }
    }
}

/// Registers one tool per capability of every ACTIVE resource and unregisters `res.*` tools that no longer qualify
/// (disabled, revoked, removed, re-specified). Call after any registry change. Returns (registered, unregistered).
/// A tool that is somehow still loaded after this is still refused by the broker on every call.
pub fn sync_tools(exec: &Executor, broker: &Arc<Broker>) -> (Vec<String>, Vec<String>) {
    let mut want: std::collections::BTreeMap<String, Arc<ResourceTool>> = Default::default();
    {
        let reg = broker.registry.lock().unwrap_or_else(|e| e.into_inner());
        let ad = broker.adapters.lock().unwrap_or_else(|e| e.into_inner());
        for r in reg.list().iter().filter(|r| r.status == Status::Active) {
            let (Some(spec), Some(aid)) = (reg.spec(&r.id), r.adapter.as_ref()) else { continue };
            let Some(man) = ad.manifest(aid) else { continue };
            for c in &spec.capabilities {
                let Some(op) = man.op(&c.id) else { continue };
                let id = tool_id(&r.id, &c.id);
                let class = Classification {
                    effect: if c.effect == Effect::ReadOnly { nexdra_tool_runtime::Effect::ReadOnly } else { nexdra_tool_runtime::Effect::Mutating },
                    parallel_safe: c.effect == Effect::ReadOnly,
                    destructive: c.effect == Effect::Destructive,
                    idempotent: op.idempotent,
                    aborts_siblings: c.effect != Effect::ReadOnly,
                };
                let body = format!(
                    "Tool `{id}` — {desc}\nResource: {name} ({rid}). Effect: {eff}. Specification v{ver} (source: {src}).\nConstraints: {cons}\nThis tool never receives or returns credentials. Using it is still subject to the permission rules; loading this guidance grants nothing.\n",
                    id = id,
                    desc = c.description,
                    name = r.name,
                    rid = r.id,
                    eff = c.effect.name(),
                    ver = spec.version,
                    src = spec.source_type,
                    cons = if spec.constraints.is_empty() { "none recorded".to_string() } else { spec.constraints.join(" | ") }
                );
                let ts = ToolSpec {
                    id: id.clone(),
                    name: format!("{}: {}", r.name, c.id),
                    description: crate::model::clean(&c.description, 160),
                    version: "1.0".into(),
                    input_schema: c.input_schema.clone(),
                    output_schema: Value::obj().with("type", Value::str("object")),
                    permissions: vec![if c.effect == Effect::ReadOnly { Category::Network } else { Category::ExternalSideEffect }],
                    platforms: vec![("linux", Support::Supported), ("windows", Support::Supported), ("android", Support::Supported), ("macos", Support::Supported)],
                    timeout: std::time::Duration::from_millis(man.timeout_ms),
                    classification: class,
                };
                want.insert(
                    id,
                    Arc::new(ResourceTool {
                        spec: ts,
                        rid: r.id.clone(),
                        cap: c.id.clone(),
                        effect: c.effect,
                        skill: ToolSkill { version: spec.version.to_string(), tool_version: "1.0".into(), body },
                        broker: broker.clone(),
                    }),
                );
            }
        }
    }
    let (mut added, mut removed) = (vec![], vec![]);
    for id in exec.tool_ids().into_iter().filter(|i| i.starts_with("res.")) {
        if !want.contains_key(&id) {
            exec.unregister(&id);
            removed.push(id);
        }
    }
    for (id, t) in want {
        // replace rather than skip: the specification may have changed under the same id
        if exec.get_tool(&id).is_some() {
            let _ = exec.replace(t);
        } else if exec.register(t).is_ok() {
            added.push(id);
        }
    }
    (added, removed)
}
