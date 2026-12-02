//! Runtime supervisor: boots the kernel components, starts and stops the runtime,
//! and reports component health. Automatic restart of components is NOT implemented
//! yet (see ALPHA_RELEASE_NOTES.md).

use crate::config::ConfigManager;
use crate::event::Event;
use crate::event_bus::EventBus;
use crate::identity::IdentityManager;
use crate::json::Value;
use crate::platform::{self, PlatformInfo};
use crate::registry::ModuleRegistry;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState {
    Created,
    Running,
    Stopping,
    Stopped,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Health {
    Healthy,
    Degraded(String),
    Failed(String),
}

pub type HealthCheck = Box<dyn Fn() -> Health + Send + Sync>;

pub struct Supervisor {
    pub bus: Arc<EventBus>,
    pub identity: Arc<IdentityManager>,
    pub config: Arc<ConfigManager>,
    pub registry: Arc<ModuleRegistry>,
    pub platform: PlatformInfo,
    state: Mutex<RuntimeState>,
    checks: Mutex<Vec<(String, HealthCheck)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Supervisor {
    pub fn boot(config_dir: &Path) -> Result<Supervisor, String> {
        let env: Vec<(String, String)> = std::env::vars().collect();
        Self::boot_with_env(config_dir, &env)
    }

    pub fn boot_with_env(config_dir: &Path, env: &[(String, String)]) -> Result<Supervisor, String> {
        let platform = platform::detect();
        let bus = Arc::new(EventBus::new());
        let config = Arc::new(ConfigManager::load_with_env(config_dir, env, bus.clone())?);
        let identity = Arc::new(IdentityManager::new(config.current().identity, bus.clone())?);
        let registry = Arc::new(ModuleRegistry::new(bus.clone()));
        Ok(Supervisor { bus, identity, config, registry, platform, state: Mutex::new(RuntimeState::Created), checks: Mutex::new(Vec::new()) })
    }

    pub fn state(&self) -> RuntimeState {
        *lock(&self.state)
    }

    pub fn start(&self) -> Result<(), String> {
        {
            let mut st = lock(&self.state);
            if *st != RuntimeState::Created {
                return Err(format!("cannot start from state {:?}", *st));
            }
            *st = RuntimeState::Running;
        }
        let id = self.identity.current();
        let features = self.config.current().features.iter().fold(Value::obj(), |o, (k, v)| o.with(k, Value::Bool(*v)));
        let caps = platform::KNOWN_CAPABILITIES.iter().fold(Value::obj(), |o, name| {
            let s = platform::capability(name, &self.platform);
            o.with(name, Value::obj().with("status", Value::str(s.label())).with("note", Value::str(s.note())))
        });
        let payload = Value::obj()
            .with("system_id", Value::str(&id.system_id))
            .with("display_name", Value::str(&id.display_name))
            .with("version", Value::str(&id.version))
            .with("os", Value::str(self.platform.os))
            .with("arch", Value::str(self.platform.arch))
            .with("termux", Value::Bool(self.platform.termux))
            .with("features", features)
            .with("capabilities", caps);
        self.bus.publish(Event::new("system.started", "supervisor", payload))?;
        Ok(())
    }

    pub fn register_health_check(&self, name: &str, check: HealthCheck) {
        lock(&self.checks).push((name.to_string(), check));
    }

    /// Runs every health check (a panicking check counts as Failed) and reports unhealthy ones as events.
    pub fn check_health(&self) -> Vec<(String, Health)> {
        // Run checks without holding the lock so a check may register others.
        let names_and_results: Vec<(String, Health)> = {
            let checks = lock(&self.checks);
            checks
                .iter()
                .map(|(name, f)| {
                    let h = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Health::Failed("health check panicked".to_string()));
                    (name.clone(), h)
                })
                .collect()
        };
        for (name, h) in &names_and_results {
            let (status, detail) = match h {
                Health::Healthy => continue,
                Health::Degraded(d) => ("degraded", d.as_str()),
                Health::Failed(d) => ("failed", d.as_str()),
            };
            let payload = Value::obj().with("component", Value::str(name)).with("status", Value::str(status)).with("detail", Value::str(detail));
            let _ = self.bus.publish(Event::new("system.component.unhealthy", "supervisor", payload));
        }
        names_and_results
    }

    /// Safe shutdown: stop modules (dependents first), then publish `system.stopped`. Idempotent.
    pub fn shutdown(&self) -> Result<(), String> {
        {
            let mut st = lock(&self.state);
            match *st {
                RuntimeState::Stopped | RuntimeState::Stopping => return Ok(()),
                RuntimeState::Created => {
                    *st = RuntimeState::Stopped;
                    return Ok(());
                }
                RuntimeState::Running => *st = RuntimeState::Stopping,
            }
        }
        let _ = self.bus.publish(Event::new("system.stopping", "supervisor", Value::obj()));
        let stopped = self.registry.stop_all();
        *lock(&self.state) = RuntimeState::Stopped;
        let payload = Value::obj().with("modules_stopped", Value::Num(stopped.len() as f64));
        let _ = self.bus.publish(Event::new("system.stopped", "supervisor", payload));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn cfg_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-sup-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("identity.json"), r#"{"system_id":"nexdra","name":"Nexdra","display_name":"Nexdra","version":"1.0.0","description":"d"}"#).unwrap();
        d
    }

    #[test]
    fn start_and_shutdown_publish_events_in_order() {
        let s = Supervisor::boot_with_env(&cfg_dir("order"), &[]).unwrap();
        s.start().unwrap();
        assert_eq!(s.state(), RuntimeState::Running);
        s.shutdown().unwrap();
        assert_eq!(s.state(), RuntimeState::Stopped);
        let types: Vec<String> = s.bus.history().into_iter().map(|e| e.event_type).collect();
        assert_eq!(types, vec!["system.started", "system.stopping", "system.stopped"]);
    }

    #[test]
    fn cannot_start_twice_and_shutdown_is_idempotent() {
        let s = Supervisor::boot_with_env(&cfg_dir("twice"), &[]).unwrap();
        s.start().unwrap();
        assert!(s.start().is_err());
        s.shutdown().unwrap();
        s.shutdown().unwrap();
        assert_eq!(s.bus.history_matching("system.stopped").len(), 1);
        assert!(s.start().is_err());
    }

    #[test]
    fn boot_fails_on_invalid_config() {
        let d = cfg_dir("bad");
        std::fs::write(d.join("features.json"), "garbage").unwrap();
        assert!(Supervisor::boot_with_env(&d, &[]).is_err());
        assert!(Supervisor::boot_with_env(&std::env::temp_dir().join("nexdra-does-not-exist"), &[]).is_err());
    }

    #[test]
    fn unhealthy_and_panicking_checks_are_reported() {
        let s = Supervisor::boot_with_env(&cfg_dir("health"), &[]).unwrap();
        s.start().unwrap();
        s.register_health_check("ok", Box::new(|| Health::Healthy));
        s.register_health_check("slow", Box::new(|| Health::Degraded("lagging".into())));
        s.register_health_check("crash", Box::new(|| panic!("bad")));
        let r = s.check_health();
        assert_eq!(r.len(), 3);
        assert!(matches!(r[2].1, Health::Failed(_)));
        assert_eq!(s.bus.history_matching("system.component.unhealthy").len(), 2);
    }

    #[test]
    fn shutdown_stops_active_modules() {
        let s = Supervisor::boot_with_env(&cfg_dir("mods"), &[]).unwrap();
        s.start().unwrap();
        let m = crate::json::parse(r#"{"module_id":"m1","name":"M","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":["READ"],"entrypoint":"main.py"}"#).unwrap();
        s.registry.register_json(&m).unwrap();
        s.registry.activate("m1").unwrap();
        s.shutdown().unwrap();
        assert_eq!(s.registry.state_of("m1"), Some(crate::registry::ModuleState::Stopped));
    }
}
