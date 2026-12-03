//! Model management commands: discover what a provider offers, show it, select one.

use crate::intel::{self, IntelSetup};
use crate::userconfig::UserConfig;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use std::path::PathBuf;
use std::sync::Arc;

pub fn setup_for(config: &UserConfig, repo_root: PathBuf, python: &str) -> Result<IntelSetup, String> {
    Ok(IntelSetup {
        repo_root,
        python: python.to_string(),
        providers_file: config.providers_path(),
        registry_file: config.registry_path(),
        extra_env: config.module_env()?,
        allow_test_providers: false,
    })
}

fn model_json(m: &Value) -> Value {
    let mut o = Value::obj();
    for k in ["model_id", "display_name", "context_tokens", "max_output_tokens", "tools", "vision", "streaming", "structured", "availability", "verification"] {
        if let Some(v) = m.get(k) {
            o = o.with(k, v.clone());
        }
    }
    o.with("key", m.get("key").cloned().unwrap_or(Value::Null))
}

/// Asks the provider for its models (network call made by the Python module), stores them in the registry
/// and returns them. `refresh=false` returns what was stored by an earlier discovery without calling the API.
pub fn list_models(config: &UserConfig, repo_root: PathBuf, python: &str, provider: &str, refresh: bool) -> Result<Value, String> {
    if !config.providers()?.iter().any(|p| p.name == provider) {
        return Err(format!("unknown provider '{}'", provider));
    }
    let setup = setup_for(config, repo_root.clone(), python)?;
    let bus = Arc::new(EventBus::new());
    let engine = intel::engine_for_commands(bus, &setup);
    let launcher = intel::launcher(&setup, &[config.dir().to_path_buf()])?;
    let mut proc = intel::start(&engine, &launcher, &setup)?;
    let mut problem = Value::Null;
    if refresh {
        // A failed discovery is reported in `problem`; the models already known are still listed below.
        let discovered = intel::call(&mut proc, "models.discover", Value::obj().with("provider", Value::str(provider)), 90);
        if let Err(e) = &discovered {
            problem = Value::str(&format!("discovery failed: {}", e));
        }
        if let Some(rep) = discovered.as_ref().ok().and_then(|r| r.get("reports")).and_then(|r| r.as_array()).and_then(|a| a.first()) {
            let err = rep.get("error").and_then(|e| e.as_str()).unwrap_or("");
            let note = rep.get("note").and_then(|e| e.as_str()).unwrap_or("");
            if !err.is_empty() {
                problem = Value::str(err);
            } else if !note.is_empty() {
                problem = Value::str(note);
            }
        }
    }
    // Only this provider's models, only the fields shown and selected: a full catalogue does not fit one protocol line.
    let listed = intel::call(&mut proc, "models.list", Value::obj().with("provider", Value::str(provider)).with("slim", Value::Bool(true)), 30);
    proc.shutdown();
    let all = match listed {
        Ok(v) => v,
        Err(e) => {
            // Even when listing fails the answer is a normal one with the reason, so the person can still enter a model by hand.
            if matches!(problem, Value::Null) {
                problem = Value::str(&format!("the model list could not be read: {}", e));
            }
            Value::obj()
        }
    };
    let models: Vec<Value> =
        all.get("models").and_then(|m| m.as_array()).map(|a| a.iter().filter(|m| m.get("provider").and_then(|p| p.as_str()) == Some(provider)).map(model_json).collect()).unwrap_or_default();
    Ok(Value::obj().with("provider", Value::str(provider)).with("refreshed", Value::Bool(refresh)).with("problem", problem).with("models", Value::Arr(models)))
}

/// One call to a model-intelligence handler (`models.cards`, `models.card`, ...). Starts the local Python module, makes
/// the call and stops it. No model is called; only `models.refresh` / `models.benchmark` may touch a provider, and the
/// latter refuses unless the caller passed `authorize`.
pub fn intel_call(config: &UserConfig, repo_root: PathBuf, python: &str, method: &str, params: Value, timeout_s: u64) -> Result<Value, String> {
    let setup = setup_for(config, repo_root, python)?;
    let bus = Arc::new(EventBus::new());
    let engine = intel::engine_for_commands(bus, &setup);
    let launcher = intel::launcher(&setup, &[config.dir().to_path_buf()])?;
    let mut proc = intel::start(&engine, &launcher, &setup)?;
    let r = intel::call(&mut proc, method, params, timeout_s);
    proc.shutdown();
    r
}
