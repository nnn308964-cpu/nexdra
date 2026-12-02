//! Discovery sources for the EXISTING catalogue: kind `resource` (public metadata, usage guidance bundle) and kind
//! `adapter`. Capabilities are found as tools (see tool.rs), so there is no second capability registry. Nothing returned
//! here contains a secret alias, a credential or resource contents. Finding, inspecting and loading authorize nothing.

use crate::adapter::AdapterRegistry;
use crate::model::Status as RStatus;
use crate::registry::Registry;
use crate::tool::tool_id;
use nexdra_kernel::json::Value;
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Descriptor, Status};
use std::sync::{Arc, Mutex};

pub struct ResourceSource {
    pub registry: Arc<Mutex<Registry>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl CapabilitySource for ResourceSource {
    fn kind(&self) -> &str {
        "resource"
    }

    fn list(&self) -> Vec<Descriptor> {
        let reg = lock(&self.registry);
        reg.list()
            .iter()
            .map(|r| {
                let status = match r.status {
                    RStatus::Active => Status::Available,
                    other => Status::Invalid(format!("{}: {}", other.name().to_lowercase(), r.status_reason)),
                };
                let mut tags = vec![r.rtype.clone(), r.provider.to_lowercase()];
                tags.extend(r.aliases.iter().map(|a| a.to_lowercase()));
                Descriptor {
                    id: r.id.clone(),
                    kind: "resource".into(),
                    name: r.name.clone(),
                    version: r.version.to_string(),
                    summary: r.description.clone(),
                    tags,
                    source: format!("ral:{}", r.scope),
                    status,
                    requires: vec![],
                }
            })
            .collect()
    }

    fn inspect(&self, id: &str) -> Result<Value, String> {
        let reg = lock(&self.registry);
        let r = reg.get(id).ok_or_else(|| format!("no resource `{}`", id))?;
        let mut v = r.public_json();
        if let Some(s) = reg.spec(id) {
            v = v
                .with(
                    "capabilities",
                    Value::Arr(
                        s.capabilities
                            .iter()
                            .map(|c| {
                                Value::obj()
                                    .with("id", Value::str(&c.id))
                                    .with("tool", Value::str(&tool_id(id, &c.id)))
                                    .with("effect", Value::str(c.effect.name()))
                                    .with("description", Value::str(&c.description))
                            })
                            .collect(),
                    ),
                )
                .with(
                    "usage_specification",
                    Value::obj()
                        .with("version", Value::Num(s.version as f64))
                        .with("source", Value::str(&s.source_type))
                        .with("validation", Value::str(&s.validation))
                        .with("reviewed", Value::Bool(s.user_reviewed)),
                );
        } else {
            v = v.with("usage_specification", Value::str("MISSING: execution blocked"));
        }
        Ok(v)
    }

    /// Loading exposes the guidance and makes the resource's capability tools loadable in this catalogue. It does not
    /// authorize a call: every call still goes through the permission engine, and the broker re-checks status.
    fn load(&self, id: &str) -> Result<Bundle, String> {
        let reg = lock(&self.registry);
        let r = reg.get(id).ok_or_else(|| format!("no resource `{}`", id))?;
        if r.status != RStatus::Active {
            return Err(format!("resource `{}` is {} ({}); it cannot be loaded", id, r.status.name(), r.status_reason));
        }
        let s = reg.spec(id).ok_or("the resource has no usage specification")?;
        let tools: Vec<String> = s.capabilities.iter().map(|c| tool_id(id, &c.id)).collect();
        let guidance = format!(
            "Resource {} ({}). {}\nCapabilities (call them as tools): {}\nConstraints: {}\nNever ask for or handle credentials: Nexdra injects them internally. If a call is refused, report the refusal; do not look for another way around it.",
            r.name,
            r.id,
            s.description,
            s.capabilities.iter().map(|c| format!("{} [{}]", tool_id(id, &c.id), c.effect.name())).collect::<Vec<_>>().join(", "),
            if s.constraints.is_empty() { "none recorded".into() } else { s.constraints.join(" | ") }
        );
        Ok(Bundle { id: id.into(), kind: "resource".into(), details: r.public_json(), guidance, activates: tools })
    }
}

pub struct AdapterSource {
    pub adapters: Arc<Mutex<AdapterRegistry>>,
}

impl CapabilitySource for AdapterSource {
    fn kind(&self) -> &str {
        "adapter"
    }
    fn list(&self) -> Vec<Descriptor> {
        lock(&self.adapters)
            .list()
            .into_iter()
            .map(|(m, enabled)| Descriptor {
                id: m.id.clone(),
                kind: "adapter".into(),
                name: m.id.clone(),
                version: m.version.clone(),
                summary: format!("adapter for {}: {} operation(s)", m.resource_types.join(", "), m.operations.len()),
                tags: m.resource_types.clone(),
                source: "ral".into(),
                status: if !enabled {
                    Status::Invalid("disabled".into())
                } else if !m.supports_platform() {
                    Status::Incompatible(format!("not available on {}", std::env::consts::OS))
                } else {
                    Status::Available
                },
                requires: vec![],
            })
            .collect()
    }
    fn inspect(&self, id: &str) -> Result<Value, String> {
        lock(&self.adapters).manifest(id).map(|m| m.to_json()).ok_or_else(|| format!("no adapter `{}`", id))
    }
    fn load(&self, id: &str) -> Result<Bundle, String> {
        let m = lock(&self.adapters).manifest(id).ok_or_else(|| format!("no adapter `{}`", id))?;
        Ok(Bundle {
            id: id.into(),
            kind: "adapter".into(),
            details: m.to_json(),
            guidance: format!("Adapter {} v{}: informational. Adapters are used through resources, not called directly.", m.id, m.version),
            activates: vec![],
        })
    }
}
