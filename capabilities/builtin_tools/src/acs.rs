//! `request_capability`: how the model asks ACS for the capabilities it needs.
//!
//! The tool has no authority of its own. It forwards the request, on behalf of the calling principal (taken from the
//! execution context, never from the input), to `PermissionEngine::acs_request`, which evaluates it by policy, and
//! reports the engine's answer. The model cannot name another principal, change a policy or choose its own limits.

use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{CapabilityRequest, DenialKind, Grant, PermissionEngine, RequestOutcome, ScopeRequest};
use nexdra_tool_runtime::{Classification, Effect, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::sync::Arc;
use std::time::Duration;

pub struct RequestCapabilityTool {
    spec: ToolSpec,
    engine: Arc<PermissionEngine>,
}

impl RequestCapabilityTool {
    pub fn new(engine: Arc<PermissionEngine>) -> RequestCapabilityTool {
        RequestCapabilityTool {
            engine,
            spec: ToolSpec {
                id: "request_capability".into(),
                name: "Request capability".into(),
                description: "Ask for, widen, list or release the capabilities you need (ACS). The runtime decides; every use is checked again.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","additionalProperties":false,"properties":{
                        "action":{"type":"string","enum":["request","list","revoke","kinds"]},
                        "capability":{"type":"string","minLength":1,"maxLength":64},
                        "scope":{"type":"object","additionalProperties":false,"properties":{
                            "path":{"type":"string","minLength":1,"maxLength":4096},
                            "pattern":{"type":"string","minLength":1,"maxLength":256},
                            "workspace":{"type":"boolean"}}},
                        "tools":{"type":"array","maxItems":8,"items":{"type":"string","minLength":1,"maxLength":64}},
                        "reason":{"type":"string","maxLength":500},
                        "duration_seconds":{"type":"integer","minimum":1,"maximum":86400},
                        "max_uses":{"type":"integer","minimum":1,"maximum":100000},
                        "delegation_id":{"type":"string","minLength":1,"maxLength":64}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                // A person may be asked; the engine's approval wait (300 s by default) must fit inside.
                timeout: Duration::from_secs(360),
                // It changes no file and runs nothing, so it is allowed before a plan exists; it is not parallel-safe
                // (it may wait for a person) and not idempotent (it issues grants).
                classification: Classification { effect: Effect::ReadOnly, parallel_safe: false, destructive: false, idempotent: false, aborts_siblings: false },
            },
        }
    }
}

fn kind_text(k: DenialKind) -> &'static str {
    k.name()
}

fn next_step(k: DenialKind, user: bool) -> &'static str {
    match k {
        DenialKind::Explicit => "This is forbidden by a rule or restriction the person set; asking again cannot change it. Tell the person what you could not do.",
        DenialKind::Invariant if user => "Only the person can change this boundary. Tell them what you need and why; do not look for another route.",
        DenialKind::Invariant => "Change the request (scope, reason, duration) if you can; otherwise tell the person what you could not do.",
        DenialKind::ApprovalDeclined => "The person declined. Do not ask again unchanged; offer what you can do without it.",
        DenialKind::ApprovalRequired => "Nobody can be asked right now. Report that you could not do this.",
        DenialKind::Unavailable => "ACS is not available for this request. Report what you could not do.",
        _ => "The request failed and nothing was granted. Do not assume you have the capability.",
    }
}

fn outcome_json(o: &RequestOutcome, now: u64) -> Value {
    match o {
        RequestOutcome::Granted { delegation, extended, notes, approved_by_user } => {
            let mut v = Value::obj()
                .with("capability", Value::str(&delegation.kind))
                .with("status", Value::str("granted"))
                .with("extended_existing", Value::Bool(*extended))
                .with("approved_by_user", Value::Bool(*approved_by_user))
                .with("delegation", delegation.to_json(now));
            if !notes.is_empty() {
                v = v.with("notes", Value::Arr(notes.iter().map(|n| Value::str(n)).collect()));
            }
            v
        }
        RequestOutcome::Denied { capability, kind, reason, requires_user } => Value::obj()
            .with("capability", Value::str(capability))
            .with("status", Value::str("denied"))
            .with("kind", Value::str(kind_text(*kind)))
            .with("reason", Value::str(reason))
            .with("requires_user", Value::Bool(*requires_user))
            .with("next", Value::str(next_step(*kind, *requires_user))),
    }
}

impl Tool for RequestCapabilityTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/request_capability.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// No needs: the tool touches nothing. What it asks for is authorized by the engine's own request flow.
    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let mode = self.engine.acs_mode();
        let base = |status: &str| Value::obj().with("status", Value::str(status)).with("mode", Value::str(mode.name()));
        match input.get("action").and_then(|a| a.as_str()).unwrap_or("request") {
            "kinds" => {
                let kinds: Vec<Value> = self
                    .engine
                    .acs_kinds()
                    .iter()
                    .map(|k| {
                        let mut v = Value::obj().with("name", Value::str(&k.name)).with("description", Value::str(&k.description));
                        if !k.tools.is_empty() {
                            v = v.with("only_through_tools", Value::Arr(k.tools.iter().map(|t| Value::str(t)).collect()));
                        }
                        if let Some(c) = k.category {
                            v = v.with("category", Value::str(c.name()));
                        } else {
                            v = v.with("expands_to", Value::Arr(k.bundle.iter().map(|b| Value::str(b)).collect()));
                        }
                        v
                    })
                    .collect();
                Ok(base("ok").with("kinds", Value::Arr(kinds)))
            }
            "list" => {
                let now = self.engine.acs_now();
                let list: Vec<Value> = self.engine.acs_list(Some(ctx.principal.id()), false).iter().map(|d| d.to_json(now)).collect();
                Ok(base("ok").with("delegations", Value::Arr(list)))
            }
            "revoke" => {
                let id = input.get("delegation_id").and_then(|v| v.as_str()).ok_or_else(|| ToolError::Failed("delegation_id is required to revoke".into()))?;
                match self.engine.acs_revoke(id, "released by the agent", Some(ctx.principal.id())) {
                    Ok(()) => Ok(base("revoked").with("delegation_id", Value::str(id))),
                    Err(e) => Ok(base("denied").with("reason", Value::str(&e))),
                }
            }
            _ => {
                let capability = input.get("capability").and_then(|v| v.as_str()).ok_or_else(|| ToolError::Failed("capability is required".into()))?;
                let reason = input.get("reason").and_then(|v| v.as_str()).ok_or_else(|| ToolError::Failed("reason is required: say why you need it".into()))?;
                let scope = match input.get("scope") {
                    None => ScopeRequest::Workspace,
                    Some(s) => {
                        let (p, g, w) = (s.get("path").and_then(|v| v.as_str()), s.get("pattern").and_then(|v| v.as_str()), s.get("workspace").and_then(|v| v.as_bool()).unwrap_or(false));
                        match (p, g, w) {
                            (Some(p), None, false) => ScopeRequest::Path(p.to_string()),
                            (None, Some(g), false) => ScopeRequest::Pattern(g.to_string()),
                            (None, None, _) => ScopeRequest::Workspace,
                            _ => return Err(ToolError::Failed("scope: give exactly one of path, pattern or workspace".into())),
                        }
                    }
                };
                // A negative or oversized number is a mistake to report, never a value to wrap into a huge one.
                let duration_secs = match input.get("duration_seconds") {
                    None => None,
                    Some(v) => Some(v.as_i64().and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0).ok_or_else(|| ToolError::Failed("duration_seconds must be a positive whole number".into()))?),
                };
                let max_uses = match input.get("max_uses") {
                    None => None,
                    Some(v) => Some(v.as_i64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0).ok_or_else(|| ToolError::Failed("max_uses must be a positive whole number".into()))?),
                };
                let req = CapabilityRequest {
                    capability: capability.to_string(),
                    scope,
                    tools: input.get("tools").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()),
                    reason: reason.to_string(),
                    duration_secs,
                    max_uses,
                };
                let outcomes = self.engine.acs_request(&ctx.principal, &req, Some(&ctx.correlation_id));
                let now = self.engine.acs_now();
                let granted = outcomes.iter().filter(|o| matches!(o, RequestOutcome::Granted { .. })).count();
                let status = if granted == outcomes.len() {
                    "granted"
                } else if granted == 0 {
                    "denied"
                } else {
                    "partial"
                };
                Ok(base(status).with("results", Value::Arr(outcomes.iter().map(|o| outcome_json(o, now)).collect())))
            }
        }
    }
}
