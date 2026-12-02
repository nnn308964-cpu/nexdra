//! Identity manager: single source of truth for system identity.
//! `system_id` is immutable; renames change name/display_name only and keep history.

use crate::event::Event;
use crate::event_bus::EventBus;
use crate::json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub system_id: String,
    pub name: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
}

pub fn valid_system_id(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    s.len() <= 32 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn valid_display_name(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t == s && s.chars().count() <= 64 && !s.chars().any(|c| c.is_control())
}

impl Identity {
    pub fn from_json(v: &Value) -> Result<Identity, String> {
        let field = |k: &str| -> Result<String, String> { v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string()).ok_or_else(|| format!("identity: missing or non-string field '{}'", k)) };
        let id = Identity { system_id: field("system_id")?, name: field("name")?, display_name: field("display_name")?, version: field("version")?, description: field("description")? };
        id.validate()?;
        Ok(id)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !valid_system_id(&self.system_id) {
            return Err(format!("identity: invalid system_id '{}'", self.system_id));
        }
        if !valid_display_name(&self.name) {
            return Err("identity: invalid name".to_string());
        }
        if !valid_display_name(&self.display_name) {
            return Err("identity: invalid display_name".to_string());
        }
        if self.version.is_empty() || !self.version.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+') {
            return Err("identity: invalid version".to_string());
        }
        Ok(())
    }

    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("system_id", Value::str(&self.system_id))
            .with("name", Value::str(&self.name))
            .with("display_name", Value::str(&self.display_name))
            .with("version", Value::str(&self.version))
            .with("description", Value::str(&self.description))
    }
}

pub struct IdentityManager {
    current: Mutex<Identity>,
    history: Mutex<Vec<Identity>>,
    bus: Arc<EventBus>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl IdentityManager {
    pub fn new(identity: Identity, bus: Arc<EventBus>) -> Result<IdentityManager, String> {
        identity.validate()?;
        Ok(IdentityManager { current: Mutex::new(identity), history: Mutex::new(Vec::new()), bus })
    }

    pub fn current(&self) -> Identity {
        lock(&self.current).clone()
    }

    pub fn history(&self) -> Vec<Identity> {
        lock(&self.history).clone()
    }

    /// Rename transaction: validate, update, record previous identity, publish `identity.updated`.
    /// `system_id` and `version` are untouched.
    pub fn rename(&self, new_name: &str) -> Result<(), String> {
        if !valid_display_name(new_name) {
            return Err(format!("invalid name '{}'", new_name));
        }
        let (previous, updated) = {
            let mut cur = lock(&self.current);
            if cur.name == new_name && cur.display_name == new_name {
                return Ok(());
            }
            let previous = cur.clone();
            cur.name = new_name.to_string();
            cur.display_name = new_name.to_string();
            (previous, cur.clone())
        };
        lock(&self.history).push(previous.clone());
        let payload = Value::obj().with("previous", previous.to_json()).with("current", updated.to_json());
        self.bus.publish(Event::new("identity.updated", "identity-manager", payload)).map(|_| ())
    }

    /// Atomic save: write a temp file next to the target, then rename over it.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let text = crate::json::to_string(&self.current().to_json()) + "\n";
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("write {}: {}", tmp.display(), e))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("rename to {}: {}", path.display(), e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Identity {
        Identity { system_id: "nexdra".into(), name: "Nexdra".into(), display_name: "Nexdra".into(), version: "1.0.0".into(), description: "d".into() }
    }

    #[test]
    fn rename_keeps_system_id_and_audit_history() {
        let bus = Arc::new(EventBus::new());
        let m = IdentityManager::new(sample(), bus.clone()).unwrap();
        m.rename("Other").unwrap();
        let cur = m.current();
        assert_eq!(cur.system_id, "nexdra");
        assert_eq!(cur.display_name, "Other");
        assert_eq!(m.history()[0].display_name, "Nexdra");
        assert_eq!(bus.history_matching("identity.updated").len(), 1);
    }

    #[test]
    fn rejects_invalid_names_without_changing_state() {
        let bus = Arc::new(EventBus::new());
        let m = IdentityManager::new(sample(), bus.clone()).unwrap();
        for bad in ["", "  ", " pad", "line\nbreak", &"x".repeat(65)] {
            assert!(m.rename(bad).is_err(), "should reject {:?}", bad);
        }
        assert_eq!(m.current(), sample());
        assert!(bus.history().is_empty());
    }

    #[test]
    fn invalid_system_id_rejected() {
        let mut i = sample();
        i.system_id = "Bad Id".into();
        assert!(i.validate().is_err());
    }

    #[test]
    fn save_and_reload() {
        let dir = std::env::temp_dir().join(format!("nexdra-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("identity.json");
        let bus = Arc::new(EventBus::new());
        let m = IdentityManager::new(sample(), bus).unwrap();
        m.rename("Renamed").unwrap();
        m.save_to(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let loaded = Identity::from_json(&crate::json::parse(&text).unwrap()).unwrap();
        assert_eq!(loaded.display_name, "Renamed");
        assert_eq!(loaded.system_id, "nexdra");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
