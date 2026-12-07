//! `nexdra-host complete --kind tools|workflows|hooks|adapters`: the items a slash command offers after its name, read from
//! the real registries every time (a tool, workflow, hook or adapter added later shows up without any change here).
//!
//! Deterministic and local: no model is called and no network is used. Each item has a name, a kind, a short description
//! and, where the registry says it cannot be used, `blocked` with the reason (a disabled hook, a tool not supported on this
//! system, an adapter that is only a draft). Skills and MCP servers are listed by the extension manager
//! (capabilities/mcp/mcp_manager.py), which the interface asks directly, so there is one implementation for each list.

use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::PermissionEngine;
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::Executor;
use std::path::Path;
use std::sync::Arc;

fn item(name: &str, kind: &str, description: &str, blocked: Option<&str>) -> Value {
    let mut v = Value::obj().with("name", Value::str(name)).with("kind", Value::str(kind)).with("description", Value::str(&description.chars().take(120).collect::<String>()));
    if let Some(b) = blocked {
        v = v.with("blocked", Value::str(b));
    }
    v
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").trim().to_string()
}

/// The built-in and developer tools a session registers, with their platform support on this system.
pub fn tools() -> Result<Vec<Value>, String> {
    let bus = Arc::new(EventBus::new());
    let exec = Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus)));
    nexdra_builtin_tools::register_all(&exec)?;
    let tmp = std::env::temp_dir().join(format!("nexdra-complete-{}", std::process::id()));
    let r = nexdra_dev_tools::register_all(&exec, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    r?;
    let mut out = Vec::new();
    for id in exec.tool_ids() {
        let Some(spec) = exec.spec_of(&id) else { continue };
        let blocked = match spec.platforms.iter().find(|(os, _)| *os == std::env::consts::OS).map(|(_, s)| s) {
            None => Some(format!("not available on {}", std::env::consts::OS)),
            Some(Support::Unsupported(why)) => Some(format!("not supported here: {}", why)),
            _ => None,
        };
        out.push(item(&id, "tool", &first_line(&spec.description), blocked.as_deref()));
    }
    Ok(out)
}

pub fn workflows(config: &Path) -> Vec<Value> {
    let (ok, bad) = nexdra_features::workflow::scan(&config.join("workflows"));
    let mut out: Vec<Value> = ok.iter().map(|w| item(&w.id, "workflow", &w.summary, None)).collect();
    out.extend(bad.iter().map(|(label, why)| item(label, "workflow", "", Some(why))));
    out
}

pub fn hooks(config: &Path, ext_dir: Option<&Path>) -> Result<Vec<Value>, String> {
    let v = crate::hooks_admin::hooks_command("list", config, ext_dir, None, None)?;
    let mut out = Vec::new();
    for h in v.get("hooks").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
        let id = h.get("id").and_then(|x| x.as_str()).unwrap_or("");
        let what = h.get("summary").and_then(|x| x.as_str()).map(String::from).unwrap_or_else(|| format!("{} hook", h.get("event").and_then(|x| x.as_str()).unwrap_or("")));
        let blocked = h.get("disabled").and_then(|x| x.as_str()).map(|r| format!("disabled: {}", r));
        out.push(item(id, "hook", &what, blocked.as_deref()));
    }
    Ok(out)
}

pub fn adapters(config: &Path) -> Vec<Value> {
    crate::adapters_admin::rows(config, &nexdra_resources::adapter::AdapterRegistry::new())
        .iter()
        .map(|r| {
            let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let status = s("status");
            let blocked = match status.as_str() {
                "ACTIVE" => None,
                "DRAFT" => Some("draft: declared adapters have no runtime yet".to_string()),
                other => Some(other.to_lowercase()),
            };
            item(&s("id"), "adapter", format!("{} {}", status, s("description")).trim(), blocked.as_deref())
        })
        .collect()
}

pub fn complete(kind: &str, config: &Path, ext_dir: Option<&Path>) -> Result<Value, String> {
    let mut items = match kind {
        "tools" => tools()?,
        "workflows" => workflows(config),
        "hooks" => hooks(config, ext_dir)?,
        "adapters" => adapters(config),
        other => return Err(format!("unknown completion kind `{}` (tools, workflows, hooks, adapters)", other)),
    };
    items.sort_by_key(|v| v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_lowercase());
    Ok(Value::obj().with("type", Value::str("completions")).with("kind", Value::str(kind)).with("items", Value::Arr(items)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_come_from_the_registered_tools_sorted() {
        let v = complete("tools", &std::env::temp_dir(), None).unwrap();
        let names: Vec<String> = v.get("items").unwrap().as_array().unwrap().iter().map(|i| i.get("name").unwrap().as_str().unwrap().to_string()).collect();
        assert!(names.iter().any(|n| n == "read") && names.iter().any(|n| n == "grep"), "{:?}", names);
        let mut sorted = names.clone();
        sorted.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, sorted);
    }

    #[test]
    fn hooks_include_the_builtin_ones_and_unknown_kinds_are_refused() {
        let d = std::env::temp_dir().join(format!("nx-complete-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let v = nexdra_kernel::json::to_string(&complete("hooks", &d, None).unwrap());
        assert!(v.contains("builtin:secret-in-arguments"), "{}", v);
        assert!(complete("nope", &d, None).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
