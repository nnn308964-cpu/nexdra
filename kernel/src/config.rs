//! Configuration manager: validated load, environment overrides, safe reload
//! with rollback to the last valid configuration.

use crate::event::Event;
use crate::event_bus::EventBus;
use crate::identity::Identity;
use crate::json::{self, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Known feature flags and their safe defaults (all off).
pub const KNOWN_FEATURES: [&str; 4] = ["multi_agent", "experimental_memory", "dynamic_model_routing", "distributed_execution"];

const SECRET_KEY_HINTS: [&str; 6] = ["api_key", "apikey", "secret", "password", "token", "private_key"];

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub identity: Identity,
    pub features: BTreeMap<String, bool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Secrets must not live in ordinary configuration files.
fn reject_secret_keys(v: &Value, file: &str) -> Result<(), String> {
    match v {
        Value::Obj(m) => {
            for (k, child) in m {
                let lk = k.to_lowercase();
                if SECRET_KEY_HINTS.iter().any(|h| lk.contains(h)) {
                    return Err(format!("{}: key '{}' looks like a secret; secrets must not be stored in config files", file, k));
                }
                reject_secret_keys(child, file)?;
            }
            Ok(())
        }
        Value::Arr(a) => a.iter().try_for_each(|c| reject_secret_keys(c, file)),
        _ => Ok(()),
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
    json::parse(&text).map_err(|e| format!("{}: {}", path.display(), e))
}

fn default_features() -> BTreeMap<String, bool> {
    KNOWN_FEATURES.iter().map(|k| (k.to_string(), false)).collect()
}

/// Env overrides: `NEXDRA_FEATURE_<NAME>=true|false|1|0`.
pub fn apply_env_overrides(features: &mut BTreeMap<String, bool>, env: &[(String, String)]) -> Result<(), String> {
    for (k, v) in env {
        if let Some(name) = k.strip_prefix("NEXDRA_FEATURE_") {
            let name = name.to_lowercase();
            if !KNOWN_FEATURES.contains(&name.as_str()) {
                return Err(format!("environment override for unknown feature '{}'", name));
            }
            let b = match v.to_lowercase().as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                other => return Err(format!("invalid boolean '{}' for {}", other, k)),
            };
            features.insert(name, b);
        }
    }
    Ok(())
}

/// Loads and validates a configuration directory without touching any manager state.
pub fn load_dir(dir: &Path, env: &[(String, String)]) -> Result<Config, String> {
    let id_path = dir.join("identity.json");
    let id_val = read_json(&id_path)?;
    reject_secret_keys(&id_val, "identity.json")?;
    let identity = Identity::from_json(&id_val)?;

    let mut features = default_features();
    let feat_path = dir.join("features.json");
    if feat_path.exists() {
        let fv = read_json(&feat_path)?;
        reject_secret_keys(&fv, "features.json")?;
        let obj = fv.get("features").and_then(|f| f.as_object()).ok_or("features.json: missing 'features' object")?;
        for (k, v) in obj {
            if !KNOWN_FEATURES.contains(&k.as_str()) {
                return Err(format!("features.json: unknown feature '{}'", k));
            }
            let b = v.as_bool().ok_or_else(|| format!("features.json: feature '{}' must be true or false", k))?;
            features.insert(k.clone(), b);
        }
    }
    apply_env_overrides(&mut features, env)?;
    Ok(Config { identity, features })
}

pub struct ConfigManager {
    dir: PathBuf,
    current: Mutex<Config>,
    bus: Arc<EventBus>,
}

impl ConfigManager {
    pub fn load(dir: &Path, bus: Arc<EventBus>) -> Result<ConfigManager, String> {
        let env: Vec<(String, String)> = std::env::vars().collect();
        Self::load_with_env(dir, &env, bus)
    }

    pub fn load_with_env(dir: &Path, env: &[(String, String)], bus: Arc<EventBus>) -> Result<ConfigManager, String> {
        let cfg = load_dir(dir, env)?;
        Ok(ConfigManager { dir: dir.to_path_buf(), current: Mutex::new(cfg), bus })
    }

    pub fn current(&self) -> Config {
        lock(&self.current).clone()
    }

    pub fn feature_enabled(&self, name: &str) -> bool {
        lock(&self.current).features.get(name).copied().unwrap_or(false)
    }

    /// Reloads from disk. An invalid configuration is rejected and the last valid one is kept.
    /// `system_id` can never change at runtime.
    pub fn reload(&self) -> Result<bool, String> {
        let env: Vec<(String, String)> = std::env::vars().collect();
        self.reload_with_env(&env)
    }

    pub fn reload_with_env(&self, env: &[(String, String)]) -> Result<bool, String> {
        let fail = |bus: &EventBus, msg: String| -> Result<bool, String> {
            let _ = bus.publish(Event::new("configuration.rejected", "config-manager", Value::obj().with("error", Value::str(&msg))));
            Err(msg)
        };
        let new_cfg = match load_dir(&self.dir, env) {
            Ok(c) => c,
            Err(e) => return fail(&self.bus, e),
        };
        let mut cur = lock(&self.current);
        if new_cfg.identity.system_id != cur.identity.system_id {
            drop(cur);
            return fail(&self.bus, "system_id cannot change at runtime".to_string());
        }
        if *cur == new_cfg {
            return Ok(false);
        }
        *cur = new_cfg;
        drop(cur);
        let _ = self.bus.publish(Event::new("configuration.updated", "config-manager", Value::obj()));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-cfg-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const ID: &str = r#"{"system_id":"nexdra","name":"Nexdra","display_name":"Nexdra","version":"1.0.0","description":"d"}"#;

    #[test]
    fn loads_defaults_when_features_file_absent() {
        let d = tmp("defaults");
        std::fs::write(d.join("identity.json"), ID).unwrap();
        let c = load_dir(&d, &[]).unwrap();
        assert!(c.features.values().all(|v| !*v));
        assert_eq!(c.features.len(), KNOWN_FEATURES.len());
    }

    #[test]
    fn env_override_and_validation() {
        let d = tmp("env");
        std::fs::write(d.join("identity.json"), ID).unwrap();
        let env = vec![("NEXDRA_FEATURE_MULTI_AGENT".to_string(), "true".to_string())];
        assert!(load_dir(&d, &env).unwrap().features["multi_agent"]);
        let bad = vec![("NEXDRA_FEATURE_NOPE".to_string(), "true".to_string())];
        assert!(load_dir(&d, &bad).is_err());
        let badval = vec![("NEXDRA_FEATURE_MULTI_AGENT".to_string(), "maybe".to_string())];
        assert!(load_dir(&d, &badval).is_err());
    }

    #[test]
    fn rejects_secrets_unknown_features_and_bad_types() {
        let d = tmp("reject");
        std::fs::write(d.join("identity.json"), ID).unwrap();
        std::fs::write(d.join("features.json"), r#"{"features":{"multi_agent":true},"api_key":"x"}"#).unwrap();
        assert!(load_dir(&d, &[]).unwrap_err().contains("secret"));
        std::fs::write(d.join("features.json"), r#"{"features":{"warp_drive":true}}"#).unwrap();
        assert!(load_dir(&d, &[]).is_err());
        std::fs::write(d.join("features.json"), r#"{"features":{"multi_agent":"yes"}}"#).unwrap();
        assert!(load_dir(&d, &[]).is_err());
        std::fs::write(d.join("features.json"), "not json").unwrap();
        assert!(load_dir(&d, &[]).is_err());
    }

    #[test]
    fn missing_identity_is_an_error() {
        let d = tmp("noid");
        assert!(load_dir(&d, &[]).is_err());
    }

    #[test]
    fn reload_rolls_back_on_invalid_config() {
        let d = tmp("rollback");
        std::fs::write(d.join("identity.json"), ID).unwrap();
        let bus = Arc::new(EventBus::new());
        let m = ConfigManager::load_with_env(&d, &[], bus.clone()).unwrap();
        let before = m.current();
        std::fs::write(d.join("features.json"), "{ broken").unwrap();
        assert!(m.reload_with_env(&[]).is_err());
        assert_eq!(m.current(), before);
        assert_eq!(bus.history_matching("configuration.rejected").len(), 1);
    }

    #[test]
    fn reload_applies_valid_change_and_blocks_system_id_change() {
        let d = tmp("reload");
        std::fs::write(d.join("identity.json"), ID).unwrap();
        let bus = Arc::new(EventBus::new());
        let m = ConfigManager::load_with_env(&d, &[], bus.clone()).unwrap();
        assert!(!m.feature_enabled("multi_agent"));
        std::fs::write(d.join("features.json"), r#"{"features":{"multi_agent":true}}"#).unwrap();
        assert_eq!(m.reload_with_env(&[]), Ok(true));
        assert!(m.feature_enabled("multi_agent"));
        assert_eq!(m.reload_with_env(&[]), Ok(false));
        std::fs::write(d.join("identity.json"), ID.replace("\"nexdra\"", "\"changed\"")).unwrap();
        assert!(m.reload_with_env(&[]).is_err());
        assert_eq!(m.current().identity.system_id, "nexdra");
    }
}
