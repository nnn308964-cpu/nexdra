//! Adapters: the technical interface between Nexdra and a resource. Declared by a manifest, validated before they can
//! be used, registered/enabled/disabled/unloaded at runtime. An adapter is trusted Rust code compiled into the host or
//! (future) a validated, approved package; model-generated code never runs here (AI adapter generation: NOT IMPLEMENTED).

use crate::model::{valid_cap_id, Effect, AUTH_METHODS};
use crate::secrets::Secret;
use nexdra_kernel::json::Value;
use nexdra_tool_runtime::schema;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    pub id: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub effect: Effect,
    /// Safe to repeat with the same input. The broker never retries an operation that is not.
    pub idempotent: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdapterManifest {
    pub id: String,
    pub version: String,
    pub resource_types: Vec<String>,
    pub auth_methods: Vec<String>,
    pub operations: Vec<Operation>,
    pub timeout_ms: u64,
    pub platforms: Vec<String>,
    pub restrictions: Vec<String>,
}

impl AdapterManifest {
    pub fn op(&self, id: &str) -> Option<&Operation> {
        self.operations.iter().find(|o| o.id == id)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !crate::model::valid_id(&self.id) {
            return Err(format!("invalid adapter id `{}`", self.id.chars().take(40).collect::<String>()));
        }
        if self.version.is_empty() || self.version.len() > 24 {
            return Err("adapter version is required".into());
        }
        if self.resource_types.is_empty() {
            return Err("an adapter must declare the resource types it supports".into());
        }
        if self.auth_methods.iter().any(|a| !AUTH_METHODS.contains(&a.as_str())) {
            return Err("adapter declares an unknown authentication method".into());
        }
        if self.operations.is_empty() {
            return Err("an adapter must declare at least one operation".into());
        }
        if self.timeout_ms == 0 || self.timeout_ms > 600_000 {
            return Err("adapter timeout must be between 1 ms and 10 minutes".into());
        }
        if self.platforms.is_empty() {
            return Err("an adapter must declare platform compatibility".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for o in &self.operations {
            if !valid_cap_id(&o.id) || !seen.insert(o.id.clone()) {
                return Err(format!("adapter operation id `{}` is invalid or duplicated", o.id.chars().take(40).collect::<String>()));
            }
            schema::check_schema(&o.input_schema).map_err(|e| format!("operation `{}` input schema: {}", o.id, e))?;
            schema::check_schema(&o.output_schema).map_err(|e| format!("operation `{}` output schema: {}", o.id, e))?;
        }
        Ok(())
    }

    pub fn supports_platform(&self) -> bool {
        self.platforms.iter().any(|p| p == "any" || p == std::env::consts::OS)
    }

    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("version", Value::str(&self.version))
            .with("resource_types", Value::Arr(self.resource_types.iter().map(|x| Value::str(x)).collect()))
            .with("auth_methods", Value::Arr(self.auth_methods.iter().map(|x| Value::str(x)).collect()))
            .with(
                "operations",
                Value::Arr(
                    self.operations.iter().map(|o| Value::obj().with("id", Value::str(&o.id)).with("effect", Value::str(o.effect.name())).with("idempotent", Value::Bool(o.idempotent))).collect(),
                ),
            )
            .with("timeout_ms", Value::Num(self.timeout_ms as f64))
            .with("platforms", Value::Arr(self.platforms.iter().map(|x| Value::str(x)).collect()))
            .with("restrictions", Value::Arr(self.restrictions.iter().map(|x| Value::str(x)).collect()))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AdapterError {
    Failed(String),
    Timeout,
    Cancelled,
}

pub trait Adapter: Send + Sync {
    fn manifest(&self) -> &AdapterManifest;
    /// Runs one operation. The secret (if the resource has one) is handed over here and nowhere else; it must not be
    /// returned, logged or placed in an error (the broker also redacts it from whatever comes back).
    fn execute(&self, op: &str, input: &Value, secret: Option<&Secret>, deadline: Instant, cancel: &AtomicBool) -> Result<Value, AdapterError>;
}

struct Entry {
    adapter: Arc<dyn Adapter>,
    enabled: bool,
}

#[derive(Default)]
pub struct AdapterRegistry {
    items: BTreeMap<String, Entry>,
}

impl AdapterRegistry {
    pub fn new() -> AdapterRegistry {
        AdapterRegistry::default()
    }

    /// Validates the manifest, then registers (a same-id adapter of a different version replaces the old one; the
    /// caller should then mark dependent resources NEEDS_REVALIDATION).
    pub fn register(&mut self, a: Arc<dyn Adapter>) -> Result<(), String> {
        a.manifest().validate()?;
        let id = a.manifest().id.clone();
        self.items.insert(id, Entry { adapter: a, enabled: true });
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Adapter>> {
        self.items.get(id).filter(|e| e.enabled).map(|e| e.adapter.clone())
    }

    pub fn manifest(&self, id: &str) -> Option<AdapterManifest> {
        self.items.get(id).map(|e| e.adapter.manifest().clone())
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.items.get(id).map(|e| e.enabled).unwrap_or(false)
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) -> Result<(), String> {
        self.items.get_mut(id).map(|e| e.enabled = on).ok_or_else(|| format!("adapter `{}` is not registered", id))
    }

    pub fn unload(&mut self, id: &str) -> bool {
        self.items.remove(id).is_some()
    }

    pub fn list(&self) -> Vec<(AdapterManifest, bool)> {
        self.items.values().map(|e| (e.adapter.manifest().clone(), e.enabled)).collect()
    }

    pub fn for_type(&self, rtype: &str) -> Vec<AdapterManifest> {
        self.items.values().filter(|e| e.enabled && e.adapter.manifest().resource_types.iter().any(|t| t == rtype)).map(|e| e.adapter.manifest().clone()).collect()
    }
}
