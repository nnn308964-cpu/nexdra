//! The Workspace Manager: which folder an agent works in, who owns each file in it, and what survives a restart.
//!
//! What it keeps (all under `<state>/workspaces/`, never inside a project and never touched by an update):
//! * `registry.json`: one record per workspace the person has worked in: a stable `workspace_id` (derived from the project id, so
//!   the same project is the same workspace whatever folder name or terminal directory it is opened from), its type, root path,
//!   the conversations that used it, timestamps and a status (`active`, or `missing` when the folder is gone).
//! * `<workspace_id>/files.json`: file provenance, recorded from the rollback journal (what the agent actually wrote), not guessed from
//!   names: a file the agent CREATED is `agent`; a file that existed before and which the agent changed stays `user` (it keeps its owner)
//!   and counts the agent's edits. Files nobody recorded are the person's: Nexdra does not claim them.
//!
//! What it does NOT do (so nothing here is claimed that is not enforced): it does not enforce boundaries. The permission engine does
//! (roots, protected storage, the sandbox); this module only records identity and provenance. Shell commands that create files are
//! journaled by the same snapshot mechanism, so they are included; files changed outside what the journal can see are not.
//! The state and configuration folders can never be registered as a project. The installation can (Nexdra can be developed with Nexdra),
//! but its system files are guarded by the permission engine (see system_files.rs): readable, not changeable without the person's say-so.

use crate::persist;
use nexdra_kernel::checksum::sha256_hex;
use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SKIP_DIRS: [&str; 6] = [".git", "target", "node_modules", ".venv", "__pycache__", ".nexdra"];
const SCAN_LIMIT: usize = 20_000;

pub fn dir(state: &Path) -> PathBuf {
    state.join("workspaces")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// A path as text, without the `\?\` prefix Windows puts on canonical paths (it is noise to a person and not needed to open the folder).
fn plain(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix("\\\\?\\").map(String::from).unwrap_or(s)
}

/// A workspace's stable id: the project id decides it, so it does not depend on the path it was opened from.
pub fn workspace_id(project_id: &str) -> String {
    format!("ws-{}", &sha256_hex(project_id.as_bytes())[..12])
}

fn registry_path(state: &Path) -> PathBuf {
    dir(state).join("registry.json")
}

fn load_registry(state: &Path) -> Vec<Value> {
    std::fs::read_to_string(registry_path(state)).ok().and_then(|t| json::parse(&t).ok()).and_then(|v| v.get("workspaces").and_then(|w| w.as_array()).cloned()).unwrap_or_default()
}

fn save_registry(state: &Path, list: Vec<Value>) -> Result<(), String> {
    write_atomic(&registry_path(state), &json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("workspaces", Value::Arr(list))))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// Refuses the folders that belong to Nexdra itself (the installation, state and configuration): they are the system workspace.
pub fn check_not_system(root: &Path, protected: &[PathBuf]) -> Result<(), String> {
    for p in protected {
        let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        if root == p || root.starts_with(&p) || p.starts_with(root) {
            return Err(format!("{} is part of Nexdra itself (installation, state or configuration), not a project: it cannot be a workspace", root.display()));
        }
    }
    Ok(())
}

/// Registers (or refreshes) the workspace for `root` and returns its record. `conversation` is added to the record when given.
pub fn register(state: &Path, root: &Path, conversation: Option<&str>, protected: &[PathBuf]) -> Result<Value, String> {
    let root = std::fs::canonicalize(root).map_err(|e| format!("{}: {}", root.display(), e))?;
    if !root.is_dir() {
        return Err(format!("{} is not a directory", root.display()));
    }
    check_not_system(&root, protected)?;
    let project = persist::project_id(state, &root);
    let id = workspace_id(&project);
    let mut list = load_registry(state);
    let now = now_ms();
    let root_s = plain(&root);
    let rec = match list.iter().position(|r| s(r, "workspace_id") == id) {
        Some(i) => {
            let old = list.remove(i);
            let mut convs: Vec<Value> = old.get("conversation_ids").and_then(|c| c.as_array()).cloned().unwrap_or_default();
            if let Some(c) = conversation {
                if !convs.iter().any(|x| x.as_str() == Some(c)) {
                    convs.push(Value::str(c));
                }
            }
            old.with("root_path", Value::str(&root_s)).with("updated_at", Value::Num(now as f64)).with("status", Value::str("active")).with("conversation_ids", Value::Arr(convs))
        }
        None => Value::obj()
            .with("workspace_id", Value::str(&id))
            .with("workspace_type", Value::str("project"))
            .with("project_id", Value::str(&project))
            .with("root_path", Value::str(&root_s))
            .with("conversation_ids", Value::Arr(conversation.map(|c| vec![Value::str(c)]).unwrap_or_default()))
            .with("created_at", Value::Num(now as f64))
            .with("updated_at", Value::Num(now as f64))
            .with("status", Value::str("active")),
    };
    list.push(rec.clone());
    save_registry(state, list)?;
    Ok(rec)
}

/// All registered workspaces, each with a fresh status: `missing` when its folder no longer exists.
pub fn list(state: &Path) -> Vec<Value> {
    let mut v: Vec<Value> = load_registry(state)
        .into_iter()
        .map(|r| {
            let exists = Path::new(&s(&r, "root_path")).is_dir();
            r.with("status", Value::str(if exists { "active" } else { "missing" }))
        })
        .collect();
    v.sort_by_key(|r| std::cmp::Reverse(r.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0)));
    v
}

/// The workspace a conversation last used, so reopening it restores the place it worked in (None: unknown, or the folder is gone).
pub fn for_conversation(state: &Path, conversation: &str) -> Option<Value> {
    list(state).into_iter().find(|r| r.get("conversation_ids").and_then(|c| c.as_array()).map(|c| c.iter().any(|x| x.as_str() == Some(conversation))).unwrap_or(false) && s(r, "status") == "active")
}

// ---------------------------------------------------------------- provenance

fn files_path(state: &Path, id: &str) -> PathBuf {
    dir(state).join(id).join("files.json")
}

fn load_files(state: &Path, id: &str) -> BTreeMap<String, Value> {
    std::fs::read_to_string(files_path(state, id)).ok().and_then(|t| json::parse(&t).ok()).and_then(|v| v.get("files").and_then(|f| f.as_object()).cloned()).unwrap_or_default()
}

/// Records what a run did, from the rollback journal's `changes` (each has `path`, `created`, `op`). Paths outside `root` are ignored.
pub fn record_run(state: &Path, id: &str, root: &Path, session: &str, changes: &[Value]) -> Result<usize, String> {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut files = load_files(state, id);
    let now = now_ms();
    let mut n = 0;
    for c in changes {
        let Ok(rel) = Path::new(&s(c, "path")).strip_prefix(&root).map(|p| p.to_string_lossy().replace('\\', "/")) else { continue };
        if rel.is_empty() {
            continue;
        }
        let created = c.get("created").and_then(|b| b.as_bool()).unwrap_or(false);
        let prev = files.get(&rel).cloned();
        let modified = prev.as_ref().and_then(|p| p.get("agent_edits").and_then(|x| x.as_i64())).unwrap_or(0) + if created && prev.is_none() { 0 } else { 1 };
        let origin = match &prev {
            Some(p) => s(p, "origin"),
            None if created => "agent".to_string(),
            None => "user".to_string(),
        };
        let rec = Value::obj()
            .with("origin", Value::str(&origin))
            .with("agent_edits", Value::Num(modified as f64))
            .with("first_recorded", prev.as_ref().and_then(|p| p.get("first_recorded").cloned()).unwrap_or(Value::Num(now as f64)))
            .with("last_modified", Value::Num(now as f64))
            .with("last_session", Value::str(session));
        files.insert(rel, rec);
        n += 1;
    }
    if n > 0 {
        let mut o = Value::obj();
        for (k, v) in files {
            o = o.with(&k, v);
        }
        write_atomic(&files_path(state, id), &json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("files", o)))?;
    }
    Ok(n)
}

/// Counts the regular files of the workspace (skipping build output and VCS folders), up to a limit.
fn count_files(root: &Path) -> (usize, bool) {
    let mut n = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_symlink() {
                continue;
            }
            if t.is_dir() {
                if !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) {
                    stack.push(e.path());
                }
            } else if t.is_file() {
                n += 1;
                if n >= SCAN_LIMIT {
                    return (n, true);
                }
            }
        }
    }
    (n, false)
}

/// What `workspace status` shows: the record, whether the folder exists, and counts from the provenance.
pub fn status(state: &Path, root: &Path, protected: &[PathBuf]) -> Result<Value, String> {
    let rec = register(state, root, None, protected)?;
    let id = s(&rec, "workspace_id");
    let files = load_files(state, &id);
    let created = files.values().filter(|v| s(v, "origin") == "agent").count();
    let edited_user = files.values().filter(|v| s(v, "origin") == "user").count();
    let (total, capped) = count_files(Path::new(&s(&rec, "root_path")));
    Ok(rec
        .with("type", Value::str("workspace"))
        .with("files_total", Value::Num(total as f64))
        .with("files_total_capped", Value::Bool(capped))
        .with("created_by_agent", Value::Num(created as f64))
        .with("yours_edited_by_agent", Value::Num(edited_user as f64))
        .with("note", Value::str("Ownership is recorded from what the agent wrote (the rollback journal). Files not listed under `workspace files` are yours: Nexdra has not changed them.")))
}

/// Removes what the agent left behind in its scratch folder (`<workspace>/.nexdra/scratch`): only files the provenance records as CREATED by
/// the agent, and only those not modified for `older_than_secs`. Anything else, even inside that folder, is left alone: a file the person put
/// there, or one that was never recorded, is theirs. Nothing is deleted unless `apply` is true; without it the answer lists what would go.
pub fn clean(state: &Path, root: &Path, protected: &[PathBuf], apply: bool, older_than_secs: u64) -> Result<Value, String> {
    let rec = register(state, root, None, protected)?;
    let id = s(&rec, "workspace_id");
    let root_c = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    let mut files = load_files(state, &id);
    let now = now_ms();
    let prefix = ".nexdra/scratch/";
    let mut eligible: Vec<String> = Vec::new();
    let mut kept: Vec<Value> = Vec::new();
    for (rel, v) in files.iter() {
        if !rel.starts_with(prefix) || rel.contains("..") {
            continue;
        }
        let full = root_c.join(rel);
        if !full.is_file() {
            continue;
        }
        let age_ms = now.saturating_sub(v.get("last_modified").and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64);
        if s(v, "origin") != "agent" {
            kept.push(Value::obj().with("path", Value::str(rel)).with("why", Value::str("not created by the agent: it is yours")));
        } else if age_ms < older_than_secs.saturating_mul(1000) {
            kept.push(Value::obj().with("path", Value::str(rel)).with("why", Value::str("too recent")));
        } else {
            eligible.push(rel.clone());
        }
    }
    let mut removed = Vec::new();
    if apply {
        for rel in &eligible {
            if std::fs::remove_file(root_c.join(rel)).is_ok() {
                files.remove(rel);
                removed.push(rel.clone());
            }
        }
        // drop folders the cleaning emptied (never the scratch folder's parent)
        let mut dirs: Vec<PathBuf> = removed.iter().filter_map(|r| root_c.join(r).parent().map(|p| p.to_path_buf())).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        dirs.dedup();
        for d in dirs {
            if d.starts_with(root_c.join(".nexdra").join("scratch")) {
                let _ = std::fs::remove_dir(&d);
            }
        }
        let mut o = Value::obj();
        for (k, v) in files {
            o = o.with(&k, v);
        }
        write_atomic(&files_path(state, &id), &json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("files", o)))?;
    }
    Ok(Value::obj()
        .with("type", Value::str("workspace_clean"))
        .with("workspace_id", Value::str(&id))
        .with("applied", Value::Bool(apply))
        .with("would_remove", Value::Arr(eligible.iter().map(|e| Value::str(e)).collect()))
        .with("removed", Value::Arr(removed.iter().map(|e| Value::str(e)).collect()))
        .with("kept", Value::Arr(kept))
        .with(
            "note",
            Value::str(if apply {
                "Removed only files the agent created in .nexdra/scratch. Nothing else was touched."
            } else {
                "Dry run: nothing was removed. Add --apply to remove exactly the listed files. Only files the agent created in .nexdra/scratch are ever eligible."
            }),
        ))
}

/// Who owns `path` and whether the agent may change it: `system` (Nexdra's own file, from the update ownership profile), `agent`
/// (recorded as created by the agent), `user` (inside the workspace, not created by the agent), or `external` (outside the workspace).
pub fn classify(state: &Path, root: &Path, sys: Option<&crate::system_files::SystemFiles>, path: &Path, protected: &[PathBuf]) -> Result<Value, String> {
    let rec = register(state, root, None, protected)?;
    let id = s(&rec, "workspace_id");
    let root_c = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    let abs = if path.is_absolute() { path.to_path_buf() } else { root_c.join(path) };
    // resolve what exists (symbolic links included) so a link cannot hide a system file
    let mut existing = abs.clone();
    let mut tail = Vec::new();
    while !existing.exists() {
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent().map(|p| p.to_path_buf())) {
            (Some(n), Some(p)) => {
                tail.push(n);
                existing = p;
            }
            _ => break,
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for n in tail.iter().rev() {
        resolved.push(n);
    }
    let rel = resolved.strip_prefix(&root_c).ok().map(|r| r.to_string_lossy().replace('\\', "/"));
    let (owner, may_modify, why) = if sys.map(|x| x.is_system(&resolved)).unwrap_or(false) {
        ("system", false, "a Nexdra system file: it can be read, not changed, unless the person starts the run with --allow-system-edit")
    } else if let Some(rel) = &rel {
        if load_files(state, &id).get(rel).map(|v| s(v, "origin") == "agent").unwrap_or(false) {
            ("agent", true, "created by the agent")
        } else {
            ("user", true, "in the workspace and not created by the agent: the person's file; change it only for the task and keep the rest")
        }
    } else {
        ("external", false, "outside the workspace: only reachable through a granted capability")
    };
    Ok(Value::obj()
        .with("type", Value::str("workspace_explain"))
        .with("path", Value::str(&plain(&resolved)))
        .with("owner", Value::str(owner))
        .with("may_modify", Value::Bool(may_modify))
        .with("reason", Value::str(why)))
}

/// What `workspace files` shows: every file the agent created or changed, with its owner.
pub fn files(state: &Path, root: &Path, protected: &[PathBuf]) -> Result<Value, String> {
    let rec = register(state, root, None, protected)?;
    let id = s(&rec, "workspace_id");
    let mut rows: Vec<(i64, Value)> = load_files(state, &id)
        .into_iter()
        .map(|(path, v)| {
            let last = v.get("last_modified").and_then(|x| x.as_i64()).unwrap_or(0);
            let exists = Path::new(&s(&rec, "root_path")).join(&path).exists();
            (
                last,
                Value::obj()
                    .with("path", Value::str(&path))
                    .with("owner", Value::str(&s(&v, "origin")))
                    .with("agent_edits", v.get("agent_edits").cloned().unwrap_or(Value::Num(0.0)))
                    .with("exists", Value::Bool(exists)),
            )
        })
        .collect();
    rows.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    Ok(Value::obj()
        .with("type", Value::str("workspace_files"))
        .with("workspace_id", Value::str(&id))
        .with("root_path", Value::str(&s(&rec, "root_path")))
        .with("files", Value::Arr(rows.into_iter().map(|(_, v)| v).collect()))
        .with("note", Value::str("owner agent = created by the agent; owner user = existed before and was changed by the agent (it stays yours). Files not listed here are untouched.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-wsm-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn the_same_project_is_the_same_workspace_whatever_path_opens_it_and_two_projects_differ() {
        let base = tmp("id");
        let (state, a, b) = (base.join("state"), base.join("a"), base.join("b"));
        for d in [&state, &a, &b] {
            std::fs::create_dir_all(d).unwrap();
        }
        let r1 = register(&state, &a, Some("c1"), &[]).unwrap();
        let r2 = register(&state, &a.join("."), Some("c2"), &[]).unwrap();
        assert_eq!(s(&r1, "workspace_id"), s(&r2, "workspace_id"));
        assert_eq!(r2.get("conversation_ids").and_then(|c| c.as_array()).unwrap().len(), 2);
        let rb = register(&state, &b, Some("c3"), &[]).unwrap();
        assert_ne!(s(&r1, "workspace_id"), s(&rb, "workspace_id"));
        assert_eq!(list(&state).len(), 2);
    }

    #[test]
    fn a_conversation_reopens_its_workspace_and_a_missing_folder_is_reported_not_guessed() {
        let base = tmp("conv");
        let (state, a) = (base.join("state"), base.join("a"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&a).unwrap();
        register(&state, &a, Some("conv-1"), &[]).unwrap();
        let canon = plain(&std::fs::canonicalize(&a).unwrap());
        assert_eq!(s(&for_conversation(&state, "conv-1").unwrap(), "root_path"), canon);
        assert!(for_conversation(&state, "other").is_none());
        std::fs::remove_dir_all(&a).unwrap();
        assert!(for_conversation(&state, "conv-1").is_none(), "a folder that is gone is not restored");
        assert_eq!(s(&list(&state)[0], "status"), "missing");
    }

    #[test]
    fn the_installation_state_and_configuration_can_never_be_a_workspace() {
        let base = tmp("sys");
        let (state, project) = (base.join("state"), base.join("project"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let protected = vec![state.clone()];
        assert!(register(&state, &state, None, &protected).is_err());
        assert!(register(&state, &state.join("sub"), None, &protected).is_err());
        assert!(register(&state, &base, None, &protected).is_err(), "a folder that contains the state folder is refused too");
        assert!(register(&state, &project, None, &protected).is_ok());
    }

    #[test]
    fn provenance_comes_from_what_the_agent_wrote_and_a_users_file_stays_the_users() {
        let base = tmp("prov");
        let (state, root) = (base.join("state"), base.join("p"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let rec = register(&state, &root, None, &[]).unwrap();
        let id = s(&rec, "workspace_id");
        let rootc = std::fs::canonicalize(&root).unwrap();
        let ch = |p: &str, created: bool| Value::obj().with("path", Value::str(&rootc.join(p).display().to_string())).with("created", Value::Bool(created)).with("op", Value::str("write"));
        let elsewhere = Value::obj().with("path", Value::str(&base.join("outside.txt").display().to_string())).with("created", Value::Bool(true));
        record_run(&state, &id, &root, "s1", &[ch("new.py", true), ch("README.md", false), elsewhere]).unwrap();
        // a second run edits both again; new.py stays the agent's, README.md stays the user's
        record_run(&state, &id, &root, "s2", &[ch("new.py", false), ch("README.md", false)]).unwrap();
        let f = files(&state, &root, &[]).unwrap();
        let rows = f.get("files").and_then(|r| r.as_array()).unwrap();
        assert_eq!(rows.len(), 2, "the file outside the workspace is not recorded");
        let row = |n: &str| rows.iter().find(|r| s(r, "path") == n).unwrap();
        assert_eq!((s(row("new.py"), "owner"), s(row("README.md"), "owner")), ("agent".to_string(), "user".to_string()));
        assert_eq!(row("README.md").get("agent_edits").and_then(|x| x.as_i64()), Some(2));
        let st = status(&state, &root, &[]).unwrap();
        assert_eq!((st.get("created_by_agent").and_then(|x| x.as_i64()), st.get("yours_edited_by_agent").and_then(|x| x.as_i64())), (Some(1), Some(1)));
    }
}

#[cfg(test)]
mod classify_tests {
    use super::*;
    use crate::system_files::SystemFiles;

    #[test]
    fn explain_tells_system_agent_user_and_external_apart_and_a_link_cannot_hide_a_system_file() {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-wsx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (install, state, outside) = (base.join("install"), base.join("state"), base.join("outside"));
        for d in [install.join("update"), install.join("local"), state.clone(), outside.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(install.join("VERSION"), "1\n").unwrap();
        std::fs::write(install.join("update").join("ownership.json"), r#"{"user_zones":["local/**"]}"#).unwrap();
        std::fs::write(install.join("host.rs"), "x").unwrap();
        std::fs::write(install.join("local").join("mine.txt"), "x").unwrap();
        std::fs::write(outside.join("o.txt"), "x").unwrap();
        // the workspace is the installation itself (developing Nexdra with Nexdra)
        let sys = SystemFiles::load(&install, &install).unwrap();
        let rec = register(&state, &install, None, std::slice::from_ref(&state)).unwrap();
        let id = s(&rec, "workspace_id");
        let rootc = std::fs::canonicalize(&install).unwrap();
        record_run(&state, &id, &install, "s1", &[Value::obj().with("path", Value::str(&rootc.join("local").join("made.txt").display().to_string())).with("created", Value::Bool(true))]).unwrap();
        let who = |p: &Path| {
            let v = classify(&state, &install, Some(&sys), p, std::slice::from_ref(&state)).unwrap();
            (s(&v, "owner"), v.get("may_modify").and_then(|b| b.as_bool()).unwrap())
        };
        assert_eq!(who(Path::new("host.rs")), ("system".to_string(), false));
        assert_eq!(who(Path::new("VERSION")), ("system".to_string(), false));
        assert_eq!(who(Path::new("brand-new-file.rs")), ("system".to_string(), false), "a new file in the system area is system territory too");
        assert_eq!(who(Path::new("local/mine.txt")), ("user".to_string(), true));
        assert_eq!(who(Path::new("local/made.txt")), ("agent".to_string(), true));
        assert_eq!(who(&outside.join("o.txt")), ("external".to_string(), false));
        assert_eq!(who(Path::new("local/../host.rs")), ("system".to_string(), false), "a .. cannot step around it");
    }
}

#[cfg(test)]
mod clean_tests {
    use super::*;

    #[test]
    fn clean_removes_only_what_the_agent_created_in_its_scratch_folder_and_only_when_asked() {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-wsc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (state, root) = (base.join("state"), base.join("p"));
        let scratch = root.join(".nexdra").join("scratch");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(scratch.join("sub")).unwrap();
        let mine = scratch.join("scan.py");
        let nested = scratch.join("sub").join("tmp.txt");
        let theirs = scratch.join("notes-from-the-person.txt");
        let outside = root.join("src.py");
        for f in [&mine, &nested, &theirs, &outside] {
            std::fs::write(f, "x").unwrap();
        }
        let rec = register(&state, &root, None, &[]).unwrap();
        let id = s(&rec, "workspace_id");
        let rc = std::fs::canonicalize(&root).unwrap();
        let ch = |p: &Path, created: bool| Value::obj().with("path", Value::str(&rc.join(p.strip_prefix(&root).unwrap()).display().to_string())).with("created", Value::Bool(created));
        // the agent created scan.py and sub/tmp.txt, and also edited src.py (which was the person's); notes-from-the-person.txt was never recorded
        record_run(&state, &id, &root, "s1", &[ch(&mine, true), ch(&nested, true), ch(&outside, false)]).unwrap();
        let dry = clean(&state, &root, &[], false, 0).unwrap();
        assert_eq!(dry.get("would_remove").and_then(|a| a.as_array()).unwrap().len(), 2);
        assert!(mine.exists() && nested.exists(), "a dry run removes nothing");
        // too recent is kept
        let recent = clean(&state, &root, &[], true, 3600).unwrap();
        assert!(recent.get("removed").and_then(|a| a.as_array()).unwrap().is_empty());
        assert!(mine.exists());
        let done = clean(&state, &root, &[], true, 0).unwrap();
        assert_eq!(done.get("removed").and_then(|a| a.as_array()).unwrap().len(), 2);
        assert!(!mine.exists() && !nested.exists());
        assert!(!scratch.join("sub").exists(), "the folder the cleaning emptied is removed");
        assert!(theirs.exists() && outside.exists(), "the person's files and everything outside scratch are untouched");
        // the removed files are no longer listed as the agent's
        let listed = files(&state, &root, &[]).unwrap();
        let paths: Vec<String> = listed.get("files").and_then(|f| f.as_array()).unwrap().iter().map(|r| s(r, "path")).collect();
        assert_eq!(paths, vec!["src.py".to_string()]);
    }
}
