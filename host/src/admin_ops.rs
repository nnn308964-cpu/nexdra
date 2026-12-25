//! Handlers for four administrative operations, each a thin, checked layer over code that already exists:
//!   config.change        -> `storage::set` (retention days per area; the ONLY settings this operation may change)
//!   logs.clear           -> `storage::prune` (only what the person's own retention policy already calls old; audit logs are not in its areas)
//!   tools.enable_disable -> `features_admin::features_command` enable / disable (installed features: the skills, workflows and agents they provide)
//!   skills.install       -> `features_admin::features_command` validate + install (installed DISABLED; enabling is a separate approval)
//! They run only through `Dispatcher::execute`, i.e. after the person approved this exact call (fresh each time, bound to the parameters),
//! with Emergency Lockdown off. Each writes a hash-chained audit entry and reads the result back before it reports success.
//! `agents.manage` and `updates.apply` have no handler here on purpose: see docs/UNIFIED_ROADMAP_STATUS.md.

use crate::{features_admin, storage};
use nexdra_kernel::dispatch::Dispatcher;
use nexdra_kernel::json::Value;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn text(p: &Value, k: &str) -> String {
    match p.get(k) {
        Some(Value::Str(s)) => s.clone(),
        Some(Value::Num(n)) if n.fract() == 0.0 => format!("{}", *n as i64),
        _ => String::new(),
    }
}

fn audit(state: &Path, op: &str, subject: &str, detail: &str) {
    let _ = nexdra_kernel::acs::audit(state, op, subject, detail, "dispatcher");
}

/// Sets one retention setting. Allowed keys are exactly `storage::keys()`; the value is a number of days in the allowed range, or `off`.
/// The previous value is returned so the change can be undone by calling this operation again with it.
pub fn config_change(state: &Path, p: &Value) -> Result<Value, String> {
    let (key, value) = (text(p, "key"), text(p, "value"));
    if !storage::keys().contains(&key.as_str()) {
        return Err(format!("'{}' is not a setting this operation may change; the allowed ones are: {}", key, storage::keys().join(", ")));
    }
    let before = storage::load(state).days.get(&key).copied();
    storage::set(state, &key, &value)?;
    let now = storage::load(state).days.get(&key).copied();
    let wanted = if value == "off" { None } else { value.parse::<i64>().ok() };
    if now != wanted {
        return Err(format!("the setting was written but reading it back gave {:?}, not {:?}", now, wanted));
    }
    audit(state, "config.change", &key, &format!("{} -> {}", before.map(|d| d.to_string()).unwrap_or("off".into()), value));
    let prev = before.map(|d| d.to_string()).unwrap_or_else(|| "off".into());
    Ok(Value::obj()
        .with("key", Value::str(&key))
        .with("previous", Value::str(&prev))
        .with("now", Value::str(&value))
        .with("undo", Value::str(&format!("run config.change again with key={} value={}", key, prev))))
}

/// Deletes what the retention policy already marks as old, in the five areas the policy covers. Needs a policy (the person sets one with
/// config.change); with none it refuses. `dry_run: true` only lists. Deleted files cannot be restored, which is why a dry run exists.
pub fn logs_clear(state: &Path, p: &Value) -> Result<Value, String> {
    let policy = storage::load(state);
    if !policy.any() {
        return Err("no retention policy is set, so nothing counts as old; the person sets one first (config.change, for example journal_days)".into());
    }
    let dry = p.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
    let now = SystemTime::now();
    let rep = storage::prune(state, &policy, now, !dry);
    if !dry {
        let left = storage::prune(state, &policy, now, false);
        if !left.items.is_empty() || !rep.failed.is_empty() {
            return Err(format!("not everything old was removed: {} still there, {} failed ({})", left.items.len(), rep.failed.len(), rep.failed.join("; ")));
        }
        audit(state, "logs.clear", "retention", &format!("removed {} item(s), {} bytes", rep.items.len(), rep.bytes()));
    }
    Ok(storage::prune_value(&rep).with("dry_run", Value::Bool(dry)).with("undo", Value::str("none: removed files cannot be restored")))
}

fn feature_enabled(config: &Path, id: &str) -> Option<bool> {
    let list = features_admin::features_command("list", config, None, None).ok()?;
    list.get("features")?.as_array()?.iter().find(|f| f.get("id").and_then(|v| v.as_str()) == Some(id)).and_then(|f| f.get("enabled").and_then(|v| v.as_bool()))
}

/// Enables or disables an installed feature, then reads the list back.
pub fn tools_enable_disable(state: &Path, config: &Path, p: &Value) -> Result<Value, String> {
    let id = text(p, "feature");
    let Some(on) = p.get("enabled").and_then(|v| v.as_bool()) else { return Err("enabled must be true or false".into()) };
    let before = feature_enabled(config, &id).ok_or_else(|| format!("no installed feature '{}'", id))?;
    features_admin::features_command(if on { "enable" } else { "disable" }, config, Some(&id), None)?;
    let now = feature_enabled(config, &id);
    if now != Some(on) {
        return Err(format!("asked for enabled={} but the list now says {:?}", on, now));
    }
    audit(state, "tools.enable_disable", &id, &format!("{} -> {}", before, on));
    Ok(Value::obj()
        .with("feature", Value::str(&id))
        .with("was_enabled", Value::Bool(before))
        .with("enabled", Value::Bool(on))
        .with("undo", Value::str(&format!("run tools.enable_disable again with enabled={}", before))))
}

/// Installs a feature package from a local folder: validated first (manifest, versions, dependencies), installed DISABLED, listed back.
pub fn skills_install(state: &Path, config: &Path, p: &Value) -> Result<Value, String> {
    let path = PathBuf::from(text(p, "path"));
    let dir = std::fs::canonicalize(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    let shown = dir.display().to_string();
    let v = features_admin::features_command("validate", config, None, Some(&shown))?;
    let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    features_admin::features_command("install", config, None, Some(&shown))?;
    match feature_enabled(config, &id) {
        Some(false) => {}
        Some(true) => return Err(format!("'{}' was installed but is enabled; it must start disabled", id)),
        None => return Err(format!("installed '{}' but it is not in the list", id)),
    }
    audit(state, "skills.install", &id, &format!("from {} (installed disabled)", shown));
    Ok(Value::obj()
        .with("feature", Value::str(&id))
        .with("version", v.get("version").cloned().unwrap_or(Value::Null))
        .with("provides_skills", v.get("provides_skills").cloned().unwrap_or(Value::Null))
        .with("enabled", Value::Bool(false))
        .with("next", Value::str("enabling it is a separate approval (tools.enable_disable)"))
        .with("undo", Value::str("the person can remove it with `nexdra features remove`")))
}

/// Registers the four handlers.
pub fn register(d: &Dispatcher, state: &Path, config: Option<&Path>) -> Result<Vec<&'static str>, String> {
    let mut done = vec![];
    let s = state.to_path_buf();
    d.register("config.change", Box::new(move |_, p| config_change(&s, p)))?;
    done.push("config.change");
    let s = state.to_path_buf();
    d.register("logs.clear", Box::new(move |_, p| logs_clear(&s, p)))?;
    done.push("logs.clear");
    if let Some(c) = config {
        let c2 = c.to_path_buf();
        d.register("policy.restrict", Box::new(move |_, p| crate::policy_ops::restrict(&c2, p)))?;
        done.push("policy.restrict");
        let c2 = c.to_path_buf();
        d.register("policy.lift", Box::new(move |_, p| crate::policy_ops::lift(&c2, p)))?;
        done.push("policy.lift");
        let c2 = c.to_path_buf();
        d.register("policy.allow_exception", Box::new(move |_, p| crate::policy_ops::allow_exception(&c2, p)))?;
        done.push("policy.allow_exception");
        let c2 = c.to_path_buf();
        d.register("policy.remove_exception", Box::new(move |_, p| crate::policy_ops::remove_exception(&c2, p)))?;
        done.push("policy.remove_exception");
        let (s2, c2) = (state.to_path_buf(), c.to_path_buf());
        d.register("locks.inspect", Box::new(move |_, _| crate::policy_ops::inspect(&c2, &s2)))?;
        done.push("locks.inspect");
        let (s, c2) = (state.to_path_buf(), c.to_path_buf());
        d.register("tools.enable_disable", Box::new(move |_, p| tools_enable_disable(&s, &c2, p)))?;
        done.push("tools.enable_disable");
        let (s, c2) = (state.to_path_buf(), c.to_path_buf());
        d.register("skills.install", Box::new(move |_, p| skills_install(&s, &c2, p)))?;
        done.push("skills.install");
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_kernel::json;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nx-admin-{}-{}-{}", tag, std::process::id(), nexdra_kernel::capability::now()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn p(s: &str) -> Value {
        json::parse(s).unwrap()
    }

    #[test]
    fn config_change_accepts_only_the_retention_settings_validates_the_value_reads_it_back_and_returns_the_undo() {
        let st = tmp("cfg");
        assert!(config_change(&st, &p(r#"{"key":"provider_key","value":"x"}"#)).unwrap_err().contains("not a setting this operation may change"));
        assert!(config_change(&st, &p(r#"{"key":"journal_days","value":"0"}"#)).is_err(), "out of range");
        assert!(config_change(&st, &p(r#"{"key":"journal_days","value":"soon"}"#)).is_err());
        let r = config_change(&st, &p(r#"{"key":"journal_days","value":30}"#)).unwrap();
        assert_eq!(r.get("previous").and_then(|v| v.as_str()), Some("off"));
        assert_eq!(storage::load(&st).days.get("journal_days"), Some(&30));
        let back = config_change(&st, &p(r#"{"key":"journal_days","value":"off"}"#)).unwrap();
        assert_eq!(back.get("previous").and_then(|v| v.as_str()), Some("30"));
        assert!(storage::load(&st).days.is_empty(), "undone");
        assert!(std::fs::read_to_string(st.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap().contains("config.change"), "audited");
    }

    #[test]
    fn logs_clear_needs_a_policy_removes_only_old_files_and_never_touches_the_audit_log() {
        let st = tmp("logs");
        std::fs::create_dir_all(st.join("tasks")).unwrap();
        let (old, fresh) = (st.join("tasks/old.json"), st.join("tasks/new.json"));
        std::fs::write(&old, "{}").unwrap();
        std::fs::write(&fresh, "{}").unwrap();
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(40 * 86_400)).unwrap();
        assert!(logs_clear(&st, &Value::obj()).unwrap_err().contains("no retention policy"), "without a policy nothing counts as old");
        assert!(old.exists());
        config_change(&st, &p(r#"{"key":"tasks_days","value":"7"}"#)).unwrap();
        let audit_before = std::fs::read_to_string(st.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap();
        let dry = logs_clear(&st, &p(r#"{"dry_run":true}"#)).unwrap();
        assert!(old.exists(), "a dry run removes nothing");
        assert_eq!(dry.get("dry_run").and_then(|v| v.as_bool()), Some(true));
        logs_clear(&st, &Value::obj()).unwrap();
        assert!(!old.exists() && fresh.exists(), "only the old one is gone");
        let audit_after = std::fs::read_to_string(st.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap();
        assert!(audit_after.starts_with(&audit_before) && audit_after.contains("logs.clear"), "the audit log only grew");
    }

    #[test]
    fn a_skill_package_is_validated_installed_disabled_then_enabled_and_disabled_only_by_name_with_read_back() {
        let (st, cfg) = (tmp("feat-s"), tmp("feat-c"));
        let pkg = tmp("feat-src").join("hello-pack");
        crate::create::scaffold(&pkg, "hello-pack", "Greets the person.").unwrap();
        assert!(skills_install(&st, &cfg, &p(r#"{"path":"/no/such/folder"}"#)).is_err());
        let bad = tmp("feat-bad");
        assert!(skills_install(&st, &cfg, &p(&format!(r#"{{"path":"{}"}}"#, bad.display()))).unwrap_err().contains("feature"), "a folder that is not a feature package is refused");
        assert_eq!(feature_enabled(&cfg, "hello-pack"), None, "nothing was installed by the refusals");
        let r = skills_install(&st, &cfg, &p(&format!(r#"{{"path":"{}"}}"#, pkg.display()))).unwrap();
        assert_eq!(r.get("enabled").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(feature_enabled(&cfg, "hello-pack"), Some(false), "installed disabled");
        let on = tools_enable_disable(&st, &cfg, &p(r#"{"feature":"hello-pack","enabled":true}"#)).unwrap();
        assert_eq!(on.get("was_enabled").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(feature_enabled(&cfg, "hello-pack"), Some(true));
        tools_enable_disable(&st, &cfg, &p(r#"{"feature":"hello-pack","enabled":false}"#)).unwrap();
        assert_eq!(feature_enabled(&cfg, "hello-pack"), Some(false));
        assert!(tools_enable_disable(&st, &cfg, &p(r#"{"feature":"ghost","enabled":true}"#)).unwrap_err().contains("no installed feature"));
        assert!(tools_enable_disable(&st, &cfg, &p(r#"{"feature":"hello-pack"}"#)).is_err(), "enabled is required");
        let audit = std::fs::read_to_string(st.join(nexdra_kernel::acs::AUDIT_FILE)).unwrap();
        assert!(audit.contains("skills.install") && audit.contains("tools.enable_disable"), "audited");
    }
}
