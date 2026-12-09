//! Small durable records the host keeps between requests and restarts, all under the state directory:
//! the session tool-reference memory of a conversation, the record of a suspended (unfinished) task, and the stable
//! identity of a project. Every write is atomic (temporary file, then rename); every read tolerates damage.

use nexdra_kernel::json::{self, Value};
use nexdra_tool_runtime::session_memory::{RefMeta, SavedRef};
use std::path::{Path, PathBuf};

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---- session tool-reference memory, per conversation ------------------------------------------------------------

pub fn tool_memory_file(state_dir: &Path, conversation: &str) -> PathBuf {
    state_dir.join("tool_memory").join(format!("{}.json", safe_name(conversation)))
}

pub fn load_tool_memory(file: &Path) -> Vec<SavedRef> {
    let Some(v) = std::fs::read_to_string(file).ok().and_then(|t| json::parse(&t).ok()) else { return Vec::new() };
    let s = |x: &Value, k: &str| x.get(k).and_then(|y| y.as_str()).unwrap_or("").to_string();
    v.get("refs")
        .and_then(|r| r.as_array())
        .map(|a| {
            a.iter()
                .filter(|x| !s(x, "tool_id").is_empty())
                .map(|x| SavedRef {
                    meta: RefMeta { tool_id: s(x, "tool_id"), name: s(x, "name"), purpose: s(x, "purpose"), signature: s(x, "signature"), schema_fingerprint: s(x, "schema_fingerprint") },
                    uses: x.get("uses").and_then(|u| u.as_i64()).unwrap_or(0).max(0) as u64,
                    last_used: x.get("last_used").and_then(|u| u.as_i64()).unwrap_or(0).max(0) as u64,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_tool_memory(file: &Path, refs: &[SavedRef]) -> Result<(), String> {
    let list = refs
        .iter()
        .map(|r| {
            Value::obj()
                .with("tool_id", Value::str(&r.meta.tool_id))
                .with("name", Value::str(&r.meta.name))
                .with("purpose", Value::str(&r.meta.purpose))
                .with("signature", Value::str(&r.meta.signature))
                .with("schema_fingerprint", Value::str(&r.meta.schema_fingerprint))
                .with("uses", Value::Num(r.uses as f64))
                .with("last_used", Value::Num(r.last_used as f64))
        })
        .collect();
    write_atomic(file, &json::to_string(&Value::obj().with("refs", Value::Arr(list))))
}

/// Clears the saved tool memory of one conversation (only that file).
pub fn clear_tool_memory(state_dir: &Path, conversation: &str) -> bool {
    std::fs::remove_file(tool_memory_file(state_dir, conversation)).is_ok()
}

// ---- suspended task record ---------------------------------------------------------------------------------------

pub fn task_file(state_dir: &Path, conversation: &str) -> PathBuf {
    state_dir.join("tasks").join(format!("{}.json", safe_name(conversation)))
}

/// Everything needed to carry on later, including after a restart: what was asked, how far it got and why it stopped.
pub struct SuspendedTask<'a> {
    pub conversation: &'a str,
    pub session: &'a str,
    pub objective: &'a str,
    pub status: &'a str,
    pub reason: &'a str,
    pub steps: usize,
    pub tools_run: Vec<(String, String)>,
    pub unverified: Vec<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub models: Vec<String>,
}

pub fn write_task(state_dir: &Path, t: &SuspendedTask) -> Result<(), String> {
    let v = Value::obj()
        .with("type", Value::str("suspended_task"))
        .with("task_id", Value::str(&format!("task-{}", t.session)))
        .with("conversation", Value::str(t.conversation))
        .with("session", Value::str(t.session))
        .with("objective", Value::str(&nexdra_kernel::redact::redact_text(&t.objective.chars().take(4000).collect::<String>()).text))
        .with("status", Value::str(t.status))
        .with("reason", Value::str(t.reason))
        .with("steps", Value::Num(t.steps as f64))
        .with("tools_run", Value::Arr(t.tools_run.iter().rev().take(50).rev().map(|(n, s)| Value::obj().with("tool", Value::str(n)).with("status", Value::str(s))).collect()))
        .with("unverified_steps", Value::Arr(t.unverified.iter().map(|s| Value::str(s)).collect()))
        .with("input_tokens", Value::Num(t.input_tokens as f64))
        .with("output_tokens", Value::Num(t.output_tokens as f64))
        .with("models", Value::Arr(t.models.iter().map(|m| Value::str(m)).collect()))
        .with("saved_ms", Value::Num(now_ms() as f64));
    write_atomic(&task_file(state_dir, t.conversation), &json::to_string(&v))
}

pub fn remove_task(state_dir: &Path, conversation: &str) {
    let _ = std::fs::remove_file(task_file(state_dir, conversation));
}

/// The most recently saved unfinished task, if there is one (and it is under 30 days old).
pub fn latest_task(state_dir: &Path) -> Option<Value> {
    let dir = state_dir.join("tasks");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(&dir).ok()?.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
            if best.as_ref().is_none_or(|(t, _)| m > *t) {
                best = Some((m, p));
            }
        }
    }
    let (t, p) = best?;
    if std::time::SystemTime::now().duration_since(t).ok()? > std::time::Duration::from_secs(30 * 24 * 3600) {
        return None;
    }
    json::parse(&std::fs::read_to_string(p).ok()?).ok()
}

// ---- stable project identity -------------------------------------------------------------------------------------

/// A project id that survives moving the folder: the repository's `origin` URL (credentials removed) when the
/// workspace is a git checkout, otherwise a random id remembered for the folder in `projects.json`, otherwise the
/// folder name. A `.nexdra-project` file containing an id overrides everything (copy it when moving a project).
pub fn project_id(state_dir: &Path, workspace: &Path) -> String {
    if let Ok(t) = std::fs::read_to_string(workspace.join(".nexdra-project")) {
        let t = t.trim();
        if !t.is_empty() && t.len() < 200 {
            return t.to_string();
        }
    }
    if let Ok(cfg) = std::fs::read_to_string(workspace.join(".git").join("config")) {
        let mut in_origin = false;
        for line in cfg.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_origin = l.starts_with("[remote \"origin\"");
            } else if in_origin {
                if let Some(url) = l.strip_prefix("url") {
                    let url = url.trim_start().trim_start_matches('=').trim();
                    let clean = match url.split_once("://") {
                        Some((scheme, rest)) => format!("{}://{}", scheme, rest.rsplit_once('@').map(|(_, h)| h).unwrap_or(rest)),
                        None => url.to_string(),
                    };
                    if !clean.is_empty() {
                        return format!("git:{}", clean.trim_end_matches(".git"));
                    }
                }
            }
        }
    }
    let key = std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf()).display().to_string();
    let file = state_dir.join("projects.json");
    let known = std::fs::read_to_string(&file).ok().and_then(|t| json::parse(&t).ok()).unwrap_or_else(Value::obj);
    if let Some(id) = known.get(&key).and_then(|v| v.as_str()) {
        return id.to_string();
    }
    // Two folders registered within the same millisecond must not share an id: take the next free number.
    let taken: Vec<String> = known.as_object().map(|m| m.values().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    let mut n = now_ms();
    while taken.contains(&format!("proj-{:x}", n)) {
        n += 1;
    }
    let id = format!("proj-{:x}", n);
    let _ = write_atomic(&file, &json::to_string(&known.with(&key, Value::str(&id))));
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-persist-{}-{}-{:?}", name, now_ms(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tool_memory_round_trips_and_a_damaged_file_is_just_empty() {
        let d = temp("toolmem");
        let f = tool_memory_file(&d, "conv/1");
        let refs =
            vec![SavedRef { meta: RefMeta { tool_id: "read".into(), name: "read".into(), purpose: "p".into(), signature: "path".into(), schema_fingerprint: "f".into() }, uses: 3, last_used: 7 }];
        save_tool_memory(&f, &refs).unwrap();
        assert_eq!(load_tool_memory(&f), refs);
        std::fs::write(&f, "{broken").unwrap();
        assert!(load_tool_memory(&f).is_empty());
        assert!(!clear_tool_memory(&d, "other"));
    }

    #[test]
    fn a_suspended_task_is_found_after_a_restart_and_can_be_removed() {
        let d = temp("task");
        assert!(latest_task(&d).is_none());
        let t = SuspendedTask {
            conversation: "c1",
            session: "s1",
            objective: "build the site",
            status: "SUSPENDED",
            reason: "step budget",
            steps: 50,
            tools_run: vec![("write".into(), "ok".into())],
            unverified: vec![],
            input_tokens: 10,
            output_tokens: 5,
            models: vec!["m".into()],
        };
        write_task(&d, &t).unwrap();
        let v = latest_task(&d).unwrap();
        assert_eq!(v.get("objective").and_then(|x| x.as_str()), Some("build the site"));
        assert_eq!(v.get("session").and_then(|x| x.as_str()), Some("s1"));
        remove_task(&d, "c1");
        assert!(latest_task(&d).is_none());
    }

    #[test]
    fn project_identity_survives_moving_the_folder_and_hides_credentials() {
        let d = temp("proj");
        let a = d.join("a");
        std::fs::create_dir_all(a.join(".git")).unwrap();
        std::fs::write(a.join(".git").join("config"), "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = https://user:tok@example.com/me/nexdra.git\n").unwrap();
        let id = project_id(&d, &a);
        assert_eq!(id, "git:https://example.com/me/nexdra");
        let b = d.join("moved");
        std::fs::create_dir_all(b.join(".git")).unwrap();
        std::fs::copy(a.join(".git").join("config"), b.join(".git").join("config")).unwrap();
        assert_eq!(project_id(&d, &b), id);
        // no git: a remembered random id, stable for the same folder
        let c = d.join("plain");
        std::fs::create_dir_all(&c).unwrap();
        assert_eq!(project_id(&d, &c), project_id(&d, &c));
        std::fs::write(c.join(".nexdra-project"), "my-id\n").unwrap();
        assert_eq!(project_id(&d, &c), "my-id");
    }

    #[test]
    fn folders_registered_in_the_same_instant_get_different_project_ids() {
        let base = std::env::temp_dir().join(format!("nexdra-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (state, a, b, c) = (base.join("state"), base.join("a"), base.join("b"), base.join("c"));
        for d in [&state, &a, &b, &c] {
            std::fs::create_dir_all(d).unwrap();
        }
        let ids = [project_id(&state, &a), project_id(&state, &b), project_id(&state, &c)];
        assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2], "{:?}", ids);
        assert_eq!(project_id(&state, &a), ids[0], "and a folder keeps its id");
    }
}
