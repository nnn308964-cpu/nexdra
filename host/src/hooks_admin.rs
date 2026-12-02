//! `nexdra-host hooks ...`: the person's view of, and control over, extension hooks.
//!
//! A hook can only restrict (block a call that was already authorized). Switching one off therefore REMOVES a safety
//! restriction, so it is an administrative act: it needs the person at the command line, takes a reason, is audited,
//! and there is no tool by which a model could do it. Disabled hooks are stored in `hooks.json` in the configuration
//! directory and are honoured by running sessions on their next tool call.

use nexdra_extensions::hooks::{read_disabled, write_disabled};
use nexdra_kernel::json::{self, Value};
use std::io::Write;
use std::path::Path;

struct Declared {
    id: String,
    event: String,
    tools: Vec<String>,
    has_skill: bool,
}

fn declared(ext_dir: Option<&Path>) -> Result<Vec<Declared>, String> {
    let Some(d) = ext_dir else { return Ok(vec![]) };
    let (found, _bad) = nexdra_extensions::discover(d);
    Ok(found
        .into_iter()
        .flat_map(|m| {
            m.hooks.iter().map(|h| Declared { id: format!("{}:{}", m.base.module_id, h.name), event: h.event.clone(), tools: h.tools.clone(), has_skill: h.skill.is_some() }).collect::<Vec<_>>()
        })
        .collect())
}

fn audit(dir: &Path, action: &str, id: &str, reason: &str) {
    let line = Value::obj()
        .with("at", Value::Num(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as f64).unwrap_or(0.0)))
        .with("action", Value::str(action))
        .with("hook", Value::str(id))
        .with("reason", Value::str(reason));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("hooks-audit.log")) {
        let _ = writeln!(f, "{}", json::to_string(&line));
    }
}

/// Built-in lifecycle hooks: (id, event, summary). Their behaviour lives in `builtin_hooks`.
const BUILTIN: &[(&str, &str, &str)] = &[
    (crate::builtin_hooks::SESSION_CLOSE_ID, "session_close", "deletes the closing session's unpinned artifacts"),
    (crate::builtin_hooks::SECRET_ARGS_ID, "pre_tool_use", "blocks a tool call whose arguments contain a credential's value from the environment"),
];

pub fn hooks_command(sub: &str, config_dir: &Path, ext_dir: Option<&Path>, id: Option<&str>, reason: Option<&str>) -> Result<Value, String> {
    let file = config_dir.join("hooks.json");
    let mut disabled = read_disabled(&file).map_err(|e| format!("{} (not changing anything)", e))?;
    match sub {
        "list" | "" => {
            let decl = declared(ext_dir)?;
            let mut rows = Vec::new();
            for ev in ["pre_tool_use", "post_tool_use"] {
                let same: Vec<&Declared> = decl.iter().filter(|d| d.event == ev).collect();
                for (i, d) in same.iter().enumerate() {
                    let overlaps: Vec<Value> = same
                        .iter()
                        .filter(|o| o.id != d.id && (o.tools.iter().any(|t| t == "*") || d.tools.iter().any(|t| t == "*") || o.tools.iter().any(|t| d.tools.contains(t))))
                        .map(|o| Value::str(&o.id))
                        .collect();
                    let mut r = Value::obj()
                        .with("id", Value::str(&d.id))
                        .with("event", Value::str(ev))
                        .with("run_order", Value::Num((i + 1) as f64))
                        .with("applies_to", Value::Arr(d.tools.iter().map(|t| Value::str(t)).collect()))
                        .with("has_skill", Value::Bool(d.has_skill))
                        .with("overlaps_with", Value::Arr(overlaps));
                    if let Some(why) = disabled.get(&d.id) {
                        r = r.with("disabled", Value::str(why));
                    }
                    rows.push(r);
                }
            }
            // Built-in lifecycle hooks (not declared by any extension).
            for (bid, event, what) in BUILTIN {
                let mut r =
                    Value::obj().with("id", Value::str(bid)).with("event", Value::str(event)).with("builtin", Value::Bool(true)).with("summary", Value::str(what)).with("has_skill", Value::Bool(true));
                if let Some(why) = disabled.get(*bid) {
                    r = r.with("disabled", Value::str(why));
                }
                rows.push(r);
            }
            let stale: Vec<Value> = disabled.keys().filter(|k| !decl.iter().any(|d| &d.id == *k) && !BUILTIN.iter().any(|b| b.0 == k.as_str())).map(|k| Value::str(k)).collect();
            Ok(Value::obj()
                .with("type", Value::str("hooks"))
                .with("hooks", Value::Arr(rows))
                .with("disabled_without_installed_hook", Value::Arr(stale))
                .with("order_note", Value::str("pre-tool hooks run in this order; the first block stops the call")))
        }
        "disable" => {
            let id = id.ok_or("--id is required")?;
            let why = reason.filter(|r| !r.trim().is_empty()).ok_or("--reason is required: disabling a hook removes a safety restriction")?;
            if !BUILTIN.iter().any(|b| b.0 == id) {
                if ext_dir.is_none() {
                    return Err("--extensions DIR is required so the hook id can be checked".into());
                }
                if !declared(ext_dir)?.iter().any(|d| d.id == id) {
                    return Err(format!("no installed hook '{}' (see `hooks list --extensions DIR`)", id));
                }
            }
            disabled.insert(id.to_string(), why.chars().take(200).collect());
            write_disabled(&file, &disabled)?;
            audit(config_dir, "disable", id, why);
            Ok(Value::obj().with("type", Value::str("hooks_changed")).with("action", Value::str("disable")).with("hook", Value::str(id)))
        }
        "enable" => {
            let id = id.ok_or("--id is required")?;
            if disabled.remove(id).is_none() {
                return Err(format!("hook '{}' is not disabled", id));
            }
            write_disabled(&file, &disabled)?;
            audit(config_dir, "enable", id, "re-enabled");
            Ok(Value::obj().with("type", Value::str("hooks_changed")).with("action", Value::str("enable")).with("hook", Value::str(id)))
        }
        other => Err(format!("unknown hooks command '{}': use list, disable or enable", other)),
    }
}
