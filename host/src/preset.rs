//! Project presets (`nexdra preset`, `/preset`): the permission mode a PROJECT FOLDER starts in.
//!
//! The permission mode (ACS Only, Traditional Only, Hybrid) is otherwise a property of the agent. A preset lets one folder differ: the
//! mode stored for the project is used whenever a session starts there and no `--permission-mode` was given. The order is
//! flag > project preset > the agent's stored mode > the default for a new agent.
//!
//! A project is identified like everywhere else (`persist::project_id`: the repository's origin URL without credentials, else an id
//! remembered for the folder, else a `.nexdra-project` file), so a preset survives moving the folder when it is a git checkout.
//! The presets live in `<config>/presets.json`, i.e. with the person's own settings, never inside the project: a repository cannot
//! ship its own preset to loosen the mode of whoever opens it. A preset only selects one of the three existing modes; it cannot
//! grant anything the person's rules and approvals do not.

use nexdra_kernel::acs::PermissionMode;
use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE: &str = "presets.json";

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub mode: PermissionMode,
    pub set_at: u64,
    pub folder: String,
}

fn load_all(config: &Path) -> BTreeMap<String, Preset> {
    let Ok(text) = std::fs::read_to_string(config.join(FILE)) else { return BTreeMap::new() };
    let Ok(v) = json::parse(&text) else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    for (k, e) in v.get("projects").and_then(|p| p.as_object()).into_iter().flatten() {
        if let Some(mode) = e.get("mode").and_then(|m| m.as_str()).and_then(PermissionMode::parse) {
            out.insert(
                k.clone(),
                Preset { mode, set_at: e.get("set_at").and_then(|n| n.as_i64()).unwrap_or(0).max(0) as u64, folder: e.get("folder").and_then(|f| f.as_str()).unwrap_or("").to_string() },
            );
        }
    }
    out
}

fn save_all(config: &Path, all: &BTreeMap<String, Preset>) -> Result<(), String> {
    std::fs::create_dir_all(config).map_err(|e| e.to_string())?;
    let mut projects = Value::obj();
    for (k, p) in all {
        projects = projects.with(k, Value::obj().with("mode", Value::str(p.mode.name())).with("set_at", Value::Num(p.set_at as f64)).with("folder", Value::str(&p.folder)));
    }
    let doc = Value::obj().with("version", Value::Num(1.0)).with("projects", projects);
    let path = config.join(FILE);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json::to_string(&doc)).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {}", path.display(), e))
}

/// The mode stored for `project`, if there is one. A damaged file or an unknown mode word means no preset (never a looser mode).
pub fn mode_for(config: &Path, project: &str) -> Option<PermissionMode> {
    load_all(config).get(project).map(|p| p.mode)
}

pub fn set(config: &Path, project: &str, folder: &str, mode: &str, now: u64) -> Result<Preset, String> {
    let mode = PermissionMode::parse(mode).ok_or_else(|| format!("'{}' is not a permission mode: use acs, traditional or hybrid", mode))?;
    let mut all = load_all(config);
    let p = Preset { mode, set_at: now, folder: folder.chars().take(500).collect() };
    all.insert(project.to_string(), p.clone());
    save_all(config, &all)?;
    Ok(p)
}

pub fn clear(config: &Path, project: &str) -> Result<bool, String> {
    let mut all = load_all(config);
    let had = all.remove(project).is_some();
    save_all(config, &all)?;
    Ok(had)
}

pub fn value(config: &Path, current: &str) -> Value {
    let all = load_all(config);
    let rows: Vec<Value> = all
        .iter()
        .map(|(k, p)| {
            Value::obj()
                .with("project", Value::str(k))
                .with("mode", Value::str(p.mode.name()))
                .with("label", Value::str(p.mode.label()))
                .with("folder", Value::str(&p.folder))
                .with("current", Value::Bool(k == current))
                .with("set_at", Value::Num(p.set_at as f64))
        })
        .collect();
    Value::obj()
        .with("type", Value::str("preset"))
        .with("project", Value::str(current))
        .with("preset", all.get(current).map(|p| Value::str(p.mode.name())).unwrap_or(Value::Null))
        .with("presets", Value::Arr(rows))
        .with("file", Value::str(&config.join(FILE).display().to_string()))
        .with("note", Value::str("A project preset is the permission mode a session in that project starts in when no --permission-mode is given (order: flag, project preset, the agent's stored mode, the default). It is stored with your settings, never inside the project."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-preset-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_preset_is_stored_per_project_read_back_and_cleared() {
        let c = temp("crud");
        assert_eq!(mode_for(&c, "git:https://example.com/a/b"), None);
        set(&c, "git:https://example.com/a/b", "/work/b", "Hybrid", 7).unwrap();
        set(&c, "proj-1", "/work/other", "traditional", 8).unwrap();
        assert_eq!(mode_for(&c, "git:https://example.com/a/b"), Some(PermissionMode::Hybrid));
        assert_eq!(mode_for(&c, "proj-1"), Some(PermissionMode::Traditional));
        assert_eq!(mode_for(&c, "proj-2"), None, "another project is unaffected");
        set(&c, "proj-1", "/work/other", "acs-only", 9).unwrap();
        assert_eq!(mode_for(&c, "proj-1"), Some(PermissionMode::Acs));
        assert!(clear(&c, "proj-1").unwrap());
        assert!(!clear(&c, "proj-1").unwrap());
        assert_eq!(mode_for(&c, "proj-1"), None);
        let v = value(&c, "git:https://example.com/a/b");
        assert_eq!(v.get("preset").and_then(|p| p.as_str()), Some("hybrid"));
    }

    #[test]
    fn an_unknown_mode_is_refused_and_a_damaged_file_means_no_preset() {
        let c = temp("bad");
        assert!(set(&c, "p", "/f", "yolo", 1).unwrap_err().contains("not a permission mode"));
        std::fs::write(c.join(FILE), "{broken").unwrap();
        assert_eq!(mode_for(&c, "p"), None);
        std::fs::write(c.join(FILE), r#"{"projects":{"p":{"mode":"unrestricted"},"q":{"mode":"hybrid"}}}"#).unwrap();
        assert_eq!(mode_for(&c, "p"), None, "a mode word that does not exist is ignored, never read as a looser mode");
        assert_eq!(mode_for(&c, "q"), Some(PermissionMode::Hybrid));
    }
}
