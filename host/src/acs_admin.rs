//! `nexdra-host acs ...`: the permission settings of an agent (mode and ACS policy), read and changed by the person.
//!
//! Every change needs a real reason, is validated before anything is written, is written atomically, is recorded in the
//! hash-chained `acs.audit.jsonl`, and reaches a running session before its next decision (the engine re-reads the file).
//! The model cannot reach any of this: the configuration directory is protected from every tool.

use nexdra_kernel::acs::{self, PermissionMode, ProfileSettings};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Category;
use std::path::Path;

#[derive(Default)]
pub struct AcsInput {
    pub agent: Option<String>,
    pub to: Option<String>,
    pub reason: Option<String>,
    pub id: Option<String>,
    pub auto_delegation: Option<String>,
    pub temporary: Option<String>,
    pub auto_categories: Option<String>,
    pub auto_max_risk: Option<String>,
    pub baseline: Option<String>,
    pub default_duration: Option<String>,
    pub max_duration: Option<String>,
    pub max_active: Option<String>,
    pub limit: Option<String>,
    pub task: Option<String>,
}

fn on_off(name: &str, v: &str) -> Result<bool, String> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "enabled" => Ok(true),
        "off" | "false" | "no" | "disabled" => Ok(false),
        _ => Err(format!("--{} must be on or off", name)),
    }
}

fn cats(name: &str, v: &str) -> Result<std::collections::BTreeSet<Category>, String> {
    let mut out = std::collections::BTreeSet::new();
    for c in v.split(',').map(|c| c.trim()).filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("none")) {
        let cat = Category::parse(&c.to_ascii_uppercase()).ok_or_else(|| format!("--{}: unknown category '{}'", name, c))?;
        if !acs::delegable(cat) {
            return Err(format!("--{}: {} can never be delegated", name, cat.name()));
        }
        out.insert(cat);
    }
    Ok(out)
}

fn num(name: &str, v: &str) -> Result<u64, String> {
    v.trim().parse::<u64>().map_err(|_| format!("--{} must be a whole number", name))
}

fn describe(agent: &str, s: &ProfileSettings, stored: bool, warnings: &[String]) -> Value {
    Value::obj()
        .with("type", Value::str("acs_settings"))
        .with("agent", Value::str(agent))
        .with("stored", Value::Bool(stored))
        .with("mode", Value::str(s.mode.name()))
        .with("mode_label", Value::str(s.mode.label()))
        .with("migrated_from_earlier_version", Value::Bool(s.migrated))
        .with("policy", s.policy.to_json())
        .with("warnings", Value::Arr(warnings.iter().map(|w| Value::str(w)).collect()))
}

pub fn acs_command(sub: &str, dir: &Path, i: &AcsInput) -> Result<Value, String> {
    let agent = i.agent.clone().unwrap_or_else(|| acs::DEFAULT_PROFILE.to_string());
    let reason = || i.reason.as_deref().ok_or_else(|| "--reason is required: say why this is being changed".to_string());
    match sub {
        "" | "show" => {
            acs::initialize(dir)?;
            let (cfg, mut warnings) = match acs::load(dir) {
                Ok(Some(l)) => (l.config, l.warnings),
                Ok(None) => (acs::AcsConfig::default(), vec![]),
                Err(e) => return Err(format!("{}. Inspect the files, then `acs adopt --reason ...` to accept them, or restore a copy you trust.", e)),
            };
            if let Err(e) = acs::integrity(dir) {
                if !warnings.iter().any(|w| w.contains("outside the permission commands")) {
                    warnings.push(e);
                }
            }
            match cfg.profiles.get(&agent) {
                Some(s) => Ok(describe(&agent, s, true, &warnings)),
                None => {
                    Ok(describe(&agent, &ProfileSettings::new(cfg.new_agent_mode), false, &warnings).with("note", Value::str("this agent has not run yet; it starts in the new-agent mode shown here")))
                }
            }
        }
        "plan" => {
            let task = i.task.as_deref().ok_or("--task \"what you want done\" is required")?;
            if task.trim().is_empty() {
                return Err("--task must not be empty".into());
            }
            acs::initialize(dir)?;
            let s = match acs::load(dir) {
                Ok(Some(l)) => l.config.profiles.get(&agent).cloned().unwrap_or_else(|| ProfileSettings::new(l.config.new_agent_mode)),
                Ok(None) => ProfileSettings::new(acs::NEW_AGENT_MODE),
                Err(e) => return Err(e),
            };
            Ok(nexdra_kernel::acs_plan::plan(task, &s.policy, s.mode).to_json().with("agent", Value::str(&agent)))
        }
        "style" => crate::acs_styles::command(dir, &agent, i.to.as_deref(), i.reason.as_deref()),
        "mode" => {
            let to = PermissionMode::parse(i.to.as_deref().ok_or("--to acs|traditional|hybrid is required")?).ok_or("--to must be acs, traditional or hybrid")?;
            let before = acs::load(dir)?.and_then(|l| l.config.profiles.get(&agent).map(|s| s.mode));
            let s = acs::update_profile(dir, &agent, "mode", reason()?, |s| {
                s.mode = to;
                Ok(())
            })?;
            Ok(describe(&agent, &s, true, &[])
                .with("type", Value::str("acs_changed"))
                .with("changed", Value::str(&format!("mode {} -> {}", before.map(|m| m.name()).unwrap_or("(new)"), to.name())))
                .with("note", Value::str("a running session picks this up before its next decision; every delegation it holds is revoked, so nothing carries over between modes")))
        }
        "new-agent-mode" => {
            let to = PermissionMode::parse(i.to.as_deref().ok_or("--to is required")?).ok_or("--to must be acs, traditional or hybrid")?;
            acs::check_reason(reason()?)?;
            acs::initialize(dir)?;
            let mut cfg = acs::load(dir)?.map(|l| l.config).unwrap_or_default();
            cfg.new_agent_mode = to;
            acs::save(dir, &cfg)?;
            acs::audit(dir, "new-agent-mode", "-", reason()?, "user")?;
            Ok(Value::obj().with("type", Value::str("acs_changed")).with("changed", Value::str(&format!("new agents start in {}", to.name()))))
        }
        "policy" => {
            let s = acs::update_profile(dir, &agent, "policy", reason()?, |s| {
                if let Some(v) = &i.auto_delegation {
                    s.policy.auto_delegation = on_off("auto-delegation", v)?;
                }
                if let Some(v) = &i.temporary {
                    s.policy.temporary_capabilities = on_off("temporary", v)?;
                }
                if let Some(v) = &i.auto_categories {
                    s.policy.auto_categories = cats("auto-categories", v)?;
                }
                if let Some(v) = &i.auto_max_risk {
                    s.policy.auto_max_risk = nexdra_kernel::acs::parse_auto_risk(v).ok_or_else(|| "--auto-max-risk must be GREEN, YELLOW or RED (CRITICAL is never automatic)".to_string())?;
                }
                if let Some(v) = &i.baseline {
                    s.policy.baseline = cats("baseline", v)?;
                }
                if let Some(v) = &i.max_duration {
                    s.policy.max_duration_secs = num("max-duration", v)?;
                }
                if let Some(v) = &i.default_duration {
                    s.policy.default_duration_secs = num("default-duration", v)?;
                }
                if let Some(v) = &i.max_active {
                    s.policy.max_active_per_principal = usize::try_from(num("max-active", v)?).map_err(|_| "--max-active is too large".to_string())?;
                }
                // validate the whole policy as the loader would
                let mut w = Vec::new();
                let checked = acs::AcsPolicy::from_json(&s.policy.to_json(), &mut w);
                if !w.is_empty() {
                    return Err(w.join("; "));
                }
                s.policy = checked;
                Ok(())
            })?;
            Ok(describe(&agent, &s, true, &[])
                .with("type", Value::str("acs_changed"))
                .with("note", Value::str("tightening a policy withdraws delegations it no longer allows; loosening it grants nothing by itself")))
        }
        "revoke" => {
            let id = i.id.clone().ok_or("--id is required")?;
            let s = acs::update_profile(dir, &agent, "revoke", reason()?, |s| {
                if !s.revoked_ids.contains(&id) {
                    s.revoked_ids.push(id.clone());
                }
                Ok(())
            })?;
            Ok(describe(&agent, &s, true, &[]).with("type", Value::str("acs_changed")).with("changed", Value::str(&format!("revoked {}", id))))
        }
        "revoke-all" => {
            let s = acs::update_profile(dir, &agent, "revoke-all", reason()?, |s| {
                s.revoke_epoch += 1;
                Ok(())
            })?;
            Ok(describe(&agent, &s, true, &[])
                .with("type", Value::str("acs_changed"))
                .with("changed", Value::str("every delegation of this agent's running sessions is revoked at their next decision")))
        }
        "audit" => {
            let n = i.limit.as_deref().and_then(|s| s.parse::<usize>().ok()).unwrap_or(20).min(200);
            let text = std::fs::read_to_string(dir.join(acs::AUDIT_FILE)).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let tail: Vec<Value> = lines[lines.len().saturating_sub(n)..].iter().filter_map(|l| nexdra_kernel::json::parse(l).ok()).collect();
            let (intact, detail) = match acs::verify_audit(dir) {
                Ok(n) => (true, format!("{} lines, chain intact", n)),
                Err(e) => (false, e),
            };
            let (matches, mdetail) = match acs::integrity(dir) {
                Ok(()) => (true, "acs.json is the configuration the permission commands last wrote".to_string()),
                Err(e) => (false, e),
            };
            Ok(Value::obj()
                .with("type", Value::str("acs_audit"))
                .with("intact", Value::Bool(intact))
                .with("detail", Value::str(&detail))
                .with("config_matches_record", Value::Bool(matches))
                .with("config_detail", Value::str(&mdetail))
                .with("entries", Value::Arr(tail)))
        }
        "adopt" => {
            // The person's explicit decision to accept what the files now say, after a change made outside the commands.
            acs::check_reason(reason()?)?;
            let cfg = acs::load_unchecked(dir)?;
            acs::save(dir, &cfg)?;
            acs::audit(dir, "adopt", "-", reason()?, "user")?;
            Ok(Value::obj()
                .with("type", Value::str("acs_changed"))
                .with("changed", Value::str("the current ACS settings were adopted and recorded"))
                .with("agents", Value::Arr(cfg.profiles.iter().map(|(k, v)| Value::obj().with("agent", Value::str(k)).with("mode", Value::str(v.mode.name()))).collect())))
        }
        other => Err(format!("unknown acs command '{}': use show, plan, mode, policy, revoke, revoke-all, new-agent-mode, audit or adopt", other)),
    }
}
