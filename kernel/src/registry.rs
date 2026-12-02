//! Module registry (contract: protocols/module-manifest.v1.md).
//! Phase 1 is bookkeeping only: nothing is executed (DECISIONS D-006).

use crate::event::Event;
use crate::event_bus::EventBus;
use crate::json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

pub const SUPPORTED_CONTRACT_VERSION: &str = "1";
pub const MODULE_TYPES: [&str; 7] = ["tool", "skill", "hook", "mcp", "agent", "provider", "backend"];
pub const RUNTIMES: [&str; 3] = ["rust", "python", "typescript"];
pub const PERMISSIONS: [&str; 9] = ["READ", "WRITE", "EXECUTE", "NETWORK", "DELETE", "INSTALL", "ACCESS_SECRET", "EXTERNAL_SIDE_EFFECT", "ADMINISTRATION"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleState {
    Discovered,
    Validating,
    Registered,
    Initializing,
    Active,
    Draining,
    Stopped,
    Failed,
}

impl ModuleState {
    pub fn name(&self) -> &'static str {
        match self {
            ModuleState::Discovered => "DISCOVERED",
            ModuleState::Validating => "VALIDATING",
            ModuleState::Registered => "REGISTERED",
            ModuleState::Initializing => "INITIALIZING",
            ModuleState::Active => "ACTIVE",
            ModuleState::Draining => "DRAINING",
            ModuleState::Stopped => "STOPPED",
            ModuleState::Failed => "FAILED",
        }
    }

    pub fn can_transition(self, to: ModuleState) -> bool {
        use ModuleState::*;
        if to == Failed {
            return self != Failed && self != Stopped;
        }
        matches!(
            (self, to),
            (Discovered, Validating) | (Validating, Registered) | (Registered, Initializing) | (Initializing, Active) | (Active, Draining) | (Draining, Stopped) | (Stopped, Initializing) // restart after a clean stop
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub module_id: String,
    pub name: String,
    pub version: String,
    pub module_type: String,
    pub runtime: String,
    pub contract_version: String,
    pub permissions: Vec<String>,
    pub events_published: Vec<String>,
    pub events_subscribed: Vec<String>,
    pub dependencies: Vec<String>,
    pub entrypoint: String,
}

fn str_list(v: &Value, key: &str, required: bool) -> Result<Vec<String>, String> {
    match v.get(key) {
        None if !required => Ok(Vec::new()),
        None => Err(format!("manifest: missing field '{}'", key)),
        Some(a) => {
            let arr = a.as_array().ok_or_else(|| format!("manifest: '{}' must be an array", key))?;
            arr.iter().map(|x| x.as_str().map(|s| s.to_string()).ok_or_else(|| format!("manifest: '{}' must contain only strings", key))).collect()
        }
    }
}

impl Manifest {
    pub fn from_json(v: &Value) -> Result<Manifest, String> {
        let s = |k: &str| -> Result<String, String> {
            v.get(k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(|x| x.to_string()).ok_or_else(|| format!("manifest: missing or empty string field '{}'", k))
        };
        let m = Manifest {
            module_id: s("module_id")?,
            name: s("name")?,
            version: s("version")?,
            module_type: s("type")?,
            runtime: s("runtime")?,
            contract_version: s("contract_version")?,
            permissions: str_list(v, "permissions", true)?,
            events_published: str_list(v, "events_published", false)?,
            events_subscribed: str_list(v, "events_subscribed", false)?,
            dependencies: str_list(v, "dependencies", false)?,
            entrypoint: s("entrypoint")?,
        };
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), String> {
        let id_ok = !self.module_id.is_empty() && self.module_id.len() <= 64 && self.module_id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !id_ok {
            return Err(format!("manifest: invalid module_id '{}'", self.module_id));
        }
        if !MODULE_TYPES.contains(&self.module_type.as_str()) {
            return Err(format!("manifest: unknown type '{}'", self.module_type));
        }
        if !RUNTIMES.contains(&self.runtime.as_str()) {
            return Err(format!("manifest: unknown runtime '{}'", self.runtime));
        }
        if self.contract_version != SUPPORTED_CONTRACT_VERSION {
            return Err(format!("manifest: unsupported contract_version '{}' (supported: {})", self.contract_version, SUPPORTED_CONTRACT_VERSION));
        }
        for p in &self.permissions {
            if !PERMISSIONS.contains(&p.as_str()) {
                return Err(format!("manifest: unknown permission '{}'", p));
            }
        }
        // The entrypoint must stay inside the module directory.
        let ep = &self.entrypoint;
        if ep.starts_with('/') || ep.starts_with('\\') || ep.contains("..") || ep.contains(':') {
            return Err(format!("manifest: entrypoint '{}' must be a relative path inside the module", ep));
        }
        for t in self.events_published.iter().chain(self.events_subscribed.iter()) {
            let pat = t.strip_suffix(".*").unwrap_or(t);
            if !crate::event::valid_event_type(pat) {
                return Err(format!("manifest: invalid event name '{}'", t));
            }
        }
        if self.dependencies.contains(&self.module_id) {
            return Err("manifest: a module cannot depend on itself".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ModuleRecord {
    pub manifest: Option<Manifest>,
    pub state: ModuleState,
    pub failure: Option<String>,
}

pub struct ModuleRegistry {
    modules: Mutex<BTreeMap<String, ModuleRecord>>,
    bus: Arc<EventBus>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ModuleRegistry {
    pub fn new(bus: Arc<EventBus>) -> ModuleRegistry {
        ModuleRegistry { modules: Mutex::new(BTreeMap::new()), bus }
    }

    fn emit(&self, t: &str, id: &str, extra: Option<(&str, &str)>) {
        let mut p = Value::obj().with("module_id", Value::str(id));
        if let Some((k, v)) = extra {
            p = p.with(k, Value::str(v));
        }
        let _ = self.bus.publish(Event::new(t, "module-registry", p));
    }

    pub fn state_of(&self, id: &str) -> Option<ModuleState> {
        lock(&self.modules).get(id).map(|r| r.state)
    }

    pub fn record(&self, id: &str) -> Option<ModuleRecord> {
        lock(&self.modules).get(id).cloned()
    }

    pub fn list(&self) -> Vec<(String, ModuleState)> {
        lock(&self.modules).iter().map(|(k, r)| (k.clone(), r.state)).collect()
    }

    /// DISCOVERED -> VALIDATING -> REGISTERED, or a controlled FAILED state on invalid input.
    pub fn register_json(&self, raw: &Value) -> Result<String, String> {
        let id_hint = raw.get("module_id").and_then(|v| v.as_str()).unwrap_or("<unknown>").to_string();
        self.emit("module.discovered", &id_hint, None);
        match Manifest::from_json(raw) {
            Err(e) => {
                // Only keep a failed record when the id itself is usable and not already taken.
                if id_hint != "<unknown>" {
                    let mut mods = lock(&self.modules);
                    mods.entry(id_hint.clone()).or_insert(ModuleRecord { manifest: None, state: ModuleState::Failed, failure: Some(e.clone()) });
                }
                self.emit("module.failed", &id_hint, Some(("error", &e)));
                Err(e)
            }
            Ok(m) => {
                let id = m.module_id.clone();
                {
                    let mut mods = lock(&self.modules);
                    if let Some(existing) = mods.get(&id) {
                        if existing.state != ModuleState::Failed {
                            return Err(format!("module '{}' is already registered", id));
                        }
                    }
                    mods.insert(id.clone(), ModuleRecord { manifest: Some(m), state: ModuleState::Registered, failure: None });
                }
                self.emit("module.registered", &id, None);
                Ok(id)
            }
        }
    }

    fn transition(&self, id: &str, to: ModuleState) -> Result<(), String> {
        let mut mods = lock(&self.modules);
        let rec = mods.get_mut(id).ok_or_else(|| format!("unknown module '{}'", id))?;
        if !rec.state.can_transition(to) {
            return Err(format!("illegal transition for '{}': {} -> {}", id, rec.state.name(), to.name()));
        }
        rec.state = to;
        Ok(())
    }

    /// Requires every dependency to be ACTIVE and registered. Bookkeeping only in Phase 1.
    pub fn activate(&self, id: &str) -> Result<(), String> {
        let deps = {
            let mods = lock(&self.modules);
            let rec = mods.get(id).ok_or_else(|| format!("unknown module '{}'", id))?;
            if !matches!(rec.state, ModuleState::Registered | ModuleState::Stopped) {
                return Err(format!("module '{}' is {}, cannot activate", id, rec.state.name()));
            }
            rec.manifest.as_ref().map(|m| m.dependencies.clone()).unwrap_or_default()
        };
        for d in &deps {
            match self.state_of(d) {
                Some(ModuleState::Active) => {}
                Some(s) => return Err(format!("dependency '{}' is {}, not ACTIVE", d, s.name())),
                None => return Err(format!("dependency '{}' is not registered", d)),
            }
        }
        self.transition(id, ModuleState::Initializing)?;
        self.transition(id, ModuleState::Active)?;
        self.emit("module.activated", id, None);
        Ok(())
    }

    /// ACTIVE -> DRAINING -> STOPPED. Refuses while an ACTIVE module depends on this one.
    pub fn deactivate(&self, id: &str) -> Result<(), String> {
        if self.state_of(id).is_none() {
            return Err(format!("unknown module '{}'", id));
        }
        let dependents = self.active_dependents(id);
        if !dependents.is_empty() {
            return Err(format!("module '{}' is required by active modules: {}", id, dependents.join(", ")));
        }
        self.transition(id, ModuleState::Draining)?;
        self.transition(id, ModuleState::Stopped)?;
        self.emit("module.stopped", id, None);
        Ok(())
    }

    fn active_dependents(&self, id: &str) -> Vec<String> {
        lock(&self.modules).iter().filter(|(_, r)| r.state == ModuleState::Active && r.manifest.as_ref().is_some_and(|m| m.dependencies.iter().any(|d| d == id))).map(|(k, _)| k.clone()).collect()
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        let state = self.state_of(id).ok_or_else(|| format!("unknown module '{}'", id))?;
        if matches!(state, ModuleState::Active | ModuleState::Draining | ModuleState::Initializing) {
            return Err(format!("module '{}' is {}, stop it before removal", id, state.name()));
        }
        lock(&self.modules).remove(id);
        self.emit("module.removed", id, None);
        Ok(())
    }

    /// Stops every ACTIVE module, dependents before their dependencies. Returns ids stopped.
    pub fn stop_all(&self) -> Vec<String> {
        let mut stopped = Vec::new();
        loop {
            // Collect first so the registry lock is released before active_dependents re-locks it.
            let active: Vec<String> = lock(&self.modules).iter().filter(|(_, r)| r.state == ModuleState::Active).map(|(k, _)| k.clone()).collect();
            let candidate = active.into_iter().find(|k| self.active_dependents(k).is_empty());
            match candidate {
                Some(id) => {
                    if self.deactivate(&id).is_ok() {
                        stopped.push(id);
                    } else {
                        break;
                    }
                }
                None => break,
            }
        }
        stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;

    fn manifest(id: &str, deps: &str) -> Value {
        parse(&format!(
            r#"{{"module_id":"{}","name":"N","version":"1.0.0","type":"tool","runtime":"python",
            "contract_version":"1","permissions":["READ"],"dependencies":[{}],"entrypoint":"main.py"}}"#,
            id, deps
        ))
        .unwrap()
    }

    fn reg() -> (ModuleRegistry, Arc<EventBus>) {
        let bus = Arc::new(EventBus::new());
        (ModuleRegistry::new(bus.clone()), bus)
    }

    #[test]
    fn full_lifecycle() {
        let (r, bus) = reg();
        r.register_json(&manifest("a", "")).unwrap();
        assert_eq!(r.state_of("a"), Some(ModuleState::Registered));
        r.activate("a").unwrap();
        assert_eq!(r.state_of("a"), Some(ModuleState::Active));
        r.deactivate("a").unwrap();
        assert_eq!(r.state_of("a"), Some(ModuleState::Stopped));
        r.remove("a").unwrap();
        assert_eq!(r.state_of("a"), None);
        for t in ["module.registered", "module.activated", "module.stopped", "module.removed"] {
            assert_eq!(bus.history_matching(t).len(), 1, "{}", t);
        }
    }

    #[test]
    fn invalid_manifests_fail_in_a_controlled_way() {
        let (r, bus) = reg();
        let cases = [
            r#"{"module_id":"a"}"#,
            r#"{"module_id":"a","name":"N","version":"1","type":"weird","runtime":"python","contract_version":"1","permissions":[],"entrypoint":"m.py"}"#,
            r#"{"module_id":"a","name":"N","version":"1","type":"tool","runtime":"cobol","contract_version":"1","permissions":[],"entrypoint":"m.py"}"#,
            r#"{"module_id":"a","name":"N","version":"1","type":"tool","runtime":"python","contract_version":"9","permissions":[],"entrypoint":"m.py"}"#,
            r#"{"module_id":"a","name":"N","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":["GOD_MODE"],"entrypoint":"m.py"}"#,
            r#"{"module_id":"a","name":"N","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":[],"entrypoint":"../../etc/passwd"}"#,
            r#"{"module_id":"a","name":"N","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":[],"entrypoint":"/bin/sh"}"#,
            r#"{"module_id":"Bad Id","name":"N","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":[],"entrypoint":"m.py"}"#,
        ];
        for c in cases {
            assert!(r.register_json(&parse(c).unwrap()).is_err(), "should reject {}", c);
        }
        assert!(bus.history_matching("module.failed").len() >= cases.len());
        assert_ne!(r.state_of("a"), Some(ModuleState::Registered));
    }

    #[test]
    fn duplicate_registration_rejected() {
        let (r, _) = reg();
        r.register_json(&manifest("a", "")).unwrap();
        assert!(r.register_json(&manifest("a", "")).is_err());
    }

    #[test]
    fn dependency_rules() {
        let (r, _) = reg();
        r.register_json(&manifest("base", "")).unwrap();
        r.register_json(&manifest("top", r#""base""#)).unwrap();
        assert!(r.activate("top").is_err()); // base not active
        r.activate("base").unwrap();
        r.activate("top").unwrap();
        assert!(r.deactivate("base").is_err()); // top still depends on it
        assert!(r.remove("base").is_err());
        r.deactivate("top").unwrap();
        r.deactivate("base").unwrap();
    }

    #[test]
    fn missing_dependency_blocks_activation() {
        let (r, _) = reg();
        r.register_json(&manifest("top", r#""ghost""#)).unwrap();
        assert!(r.activate("top").is_err());
        assert_eq!(r.state_of("top"), Some(ModuleState::Registered));
    }

    #[test]
    fn illegal_transitions_rejected() {
        assert!(!ModuleState::Registered.can_transition(ModuleState::Active));
        assert!(!ModuleState::Stopped.can_transition(ModuleState::Failed));
        assert!(ModuleState::Active.can_transition(ModuleState::Failed));
        let (r, _) = reg();
        r.register_json(&manifest("a", "")).unwrap();
        assert!(r.deactivate("a").is_err()); // REGISTERED cannot go to DRAINING
        assert!(r.activate("nope").is_err());
    }

    #[test]
    fn stop_all_respects_dependency_order() {
        let (r, _) = reg();
        r.register_json(&manifest("base", "")).unwrap();
        r.register_json(&manifest("top", r#""base""#)).unwrap();
        r.activate("base").unwrap();
        r.activate("top").unwrap();
        let order = r.stop_all();
        assert_eq!(order, vec!["top".to_string(), "base".to_string()]);
    }
}
