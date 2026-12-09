//! Storage report and retention policy (`nexdra storage`, `/storage`).
//!
//! The state directory only grows: conversations, plan checkpoints, suspended tasks, rollback journals and tool memory are kept
//! until someone removes them. This module (1) reports what uses the space, and (2) applies an OPTIONAL retention policy that
//! the person sets (`<state>/retention.json`). Nothing is deleted until a policy is set AND `prune --apply` is run: `prune`
//! alone is a dry run that lists what would go.
//!
//! Only five areas can ever be pruned, each by age (last modification), and only inside their own folder of the state directory:
//!
//! | key               | what it removes                                                        |
//! |-------------------|-------------------------------------------------------------------------|
//! | `snapshots_days`   | `snapshots/*.snap` (saved conversations: the transcript is gone, so is `--resume`) |
//! | `journal_days`     | `journal/<session>/` (the rollback journal of a session: it can no longer be rolled back) |
//! | `checkpoints_days` | `checkpoints/*.json` (plan checkpoints of unfinished runs)               |
//! | `tasks_days`       | `tasks/*.json` (suspended-task records)                                 |
//! | `tool_memory_days` | `tool_memory/*.json`                                                    |
//!
//! Never pruned, whatever the policy: the event log (append-only, checksummed), user memory, the secret vault and its keys,
//! and every file outside those five folders. Symbolic links are never followed or removed.

use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const FILE: &str = "retention.json";
pub const DAYS_RANGE: (i64, i64) = (1, 3650);

/// (policy key, folder inside the state directory, what is pruned there).
const AREAS: [(&str, &str, Kind); 5] = [
    ("snapshots_days", "snapshots", Kind::Files("snap")),
    ("journal_days", "journal", Kind::Dirs),
    ("checkpoints_days", "checkpoints", Kind::Files("json")),
    ("tasks_days", "tasks", Kind::Files("json")),
    ("tool_memory_days", "tool_memory", Kind::Files("json")),
];

#[derive(Clone, Copy)]
enum Kind {
    /// Regular files with this extension.
    Files(&'static str),
    /// Whole sub-directories (one per session).
    Dirs,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Policy {
    pub days: BTreeMap<String, i64>,
    /// Set when the file was damaged or held a bad value; that part was ignored.
    pub warning: Option<String>,
}

impl Policy {
    pub fn any(&self) -> bool {
        !self.days.is_empty()
    }

    pub fn to_value(&self) -> Value {
        let mut v = Value::obj();
        for (k, _, _) in AREAS {
            v = v.with(k, self.days.get(k).map(|d| Value::Num(*d as f64)).unwrap_or(Value::str("off")));
        }
        v
    }
}

pub fn keys() -> Vec<&'static str> {
    AREAS.iter().map(|a| a.0).collect()
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {}", path.display(), e))
}

/// Reads the policy. A damaged file or a bad value never stops anything: that part is ignored and `warning` says why.
pub fn load(state: &Path) -> Policy {
    let mut p = Policy::default();
    let Ok(text) = std::fs::read_to_string(state.join(FILE)) else { return p };
    let Ok(v) = json::parse(&text) else {
        p.warning = Some(format!("{} is not valid JSON and was ignored (nothing will be pruned)", FILE));
        return p;
    };
    let Some(obj) = v.as_object() else {
        p.warning = Some(format!("{} is not a JSON object and was ignored", FILE));
        return p;
    };
    let mut bad = Vec::new();
    for (k, val) in obj {
        if !AREAS.iter().any(|a| a.0 == k) {
            bad.push(format!("unknown key '{}'", k));
            continue;
        }
        match val.as_i64() {
            Some(d) if (DAYS_RANGE.0..=DAYS_RANGE.1).contains(&d) => {
                p.days.insert(k.clone(), d);
            }
            _ => bad.push(format!("'{}' must be a whole number of days from {} to {}", k, DAYS_RANGE.0, DAYS_RANGE.1)),
        }
    }
    if !bad.is_empty() {
        p.warning = Some(format!("{}: {}; those entries were ignored", FILE, bad.join(", ")));
    }
    p
}

fn save(state: &Path, p: &Policy) -> Result<(), String> {
    std::fs::create_dir_all(state).map_err(|e| e.to_string())?;
    let mut v = Value::obj();
    for (k, d) in &p.days {
        v = v.with(k, Value::Num(*d as f64));
    }
    write_atomic(&state.join(FILE), &json::to_string(&v))
}

/// `value` is a number of days, or `off` to keep that area for ever.
pub fn set(state: &Path, key: &str, value: &str) -> Result<Policy, String> {
    if !AREAS.iter().any(|a| a.0 == key) {
        return Err(format!("unknown key '{}': use one of {}", key, keys().join(", ")));
    }
    let mut p = load(state);
    p.warning = None;
    if value == "off" {
        p.days.remove(key);
    } else {
        let d: i64 = value.parse().map_err(|_| format!("'{}' must be a number of days or off", key))?;
        if !(DAYS_RANGE.0..=DAYS_RANGE.1).contains(&d) {
            return Err(format!("'{}' must be from {} to {} days (or off)", key, DAYS_RANGE.0, DAYS_RANGE.1));
        }
        p.days.insert(key.to_string(), d);
    }
    save(state, &p)?;
    Ok(p)
}

pub fn reset(state: &Path) -> Result<Policy, String> {
    match std::fs::remove_file(state.join(FILE)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove {}: {}", FILE, e)),
    }
    Ok(Policy::default())
}

// ---- usage ---------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct AreaUsage {
    pub name: String,
    pub files: u64,
    pub bytes: u64,
    /// Age in days of the oldest file, when there is one.
    pub oldest_days: Option<u64>,
}

fn age_days(m: SystemTime, now: SystemTime) -> u64 {
    now.duration_since(m).unwrap_or(Duration::ZERO).as_secs() / 86_400
}

/// (files, bytes, oldest modification) under `path`, never following symbolic links.
fn walk(path: &Path) -> (u64, u64, Option<SystemTime>) {
    let Ok(md) = std::fs::symlink_metadata(path) else { return (0, 0, None) };
    if md.file_type().is_symlink() {
        return (0, 0, None);
    }
    if md.is_file() {
        return (1, md.len(), md.modified().ok());
    }
    let (mut files, mut bytes, mut oldest) = (0u64, 0u64, None::<SystemTime>);
    for e in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let (f, b, o) = walk(&e.path());
        files += f;
        bytes += b;
        oldest = match (oldest, o) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    (files, bytes, oldest)
}

/// What each top-level entry of the state directory holds, largest first.
pub fn usage(state: &Path, now: SystemTime) -> Vec<AreaUsage> {
    let mut v: Vec<AreaUsage> = std::fs::read_dir(state)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let (files, bytes, oldest) = walk(&e.path());
            AreaUsage { name: e.file_name().to_string_lossy().into_owned(), files, bytes, oldest_days: oldest.map(|o| age_days(o, now)) }
        })
        .filter(|a| a.files > 0)
        .collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(&b.name)));
    v
}

// ---- pruning -------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Pruned {
    pub area: &'static str,
    pub path: PathBuf,
    pub bytes: u64,
    pub age_days: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PruneReport {
    pub items: Vec<Pruned>,
    pub failed: Vec<String>,
    pub applied: bool,
}

impl PruneReport {
    pub fn bytes(&self) -> u64 {
        self.items.iter().map(|i| i.bytes).sum()
    }
}

fn safe_session_dir_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 128 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Applies the policy. Without `apply` nothing is removed. Only direct children of the five folders are considered, by
/// last-modification age; a journal directory counts as old only when its NEWEST file is old.
pub fn prune(state: &Path, policy: &Policy, now: SystemTime, apply: bool) -> PruneReport {
    let mut rep = PruneReport { applied: apply, ..PruneReport::default() };
    for (key, folder, kind) in AREAS {
        let Some(days) = policy.days.get(key) else { continue };
        let limit = Duration::from_secs(*days as u64 * 86_400);
        let dir = state.join(folder);
        // The folder itself must be a real directory inside the state directory, not a link to somewhere else.
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
            continue;
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else { continue };
            if md.file_type().is_symlink() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let eligible = match kind {
                Kind::Files(ext) => md.is_file() && path.extension().and_then(|x| x.to_str()) == Some(ext),
                Kind::Dirs => md.is_dir() && safe_session_dir_name(&name),
            };
            if !eligible {
                continue;
            }
            // A directory is as young as its newest file.
            let newest = match kind {
                Kind::Files(_) => md.modified().ok(),
                Kind::Dirs => newest_mtime(&path).or_else(|| md.modified().ok()),
            };
            let Some(newest) = newest else { continue };
            if now.duration_since(newest).unwrap_or(Duration::ZERO) <= limit {
                continue;
            }
            let (_, bytes, _) = walk(&path);
            let item = Pruned { area: key, path: path.clone(), bytes, age_days: age_days(newest, now) };
            if apply {
                let res = if md.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
                if let Err(err) = res {
                    rep.failed.push(format!("{}: {}", path.display(), err));
                    continue;
                }
            }
            rep.items.push(item);
        }
    }
    rep.items.sort_by(|a, b| a.path.cmp(&b.path));
    rep
}

fn newest_mtime(path: &Path) -> Option<SystemTime> {
    let md = std::fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() {
        return None;
    }
    if md.is_file() {
        return md.modified().ok();
    }
    std::fs::read_dir(path).ok()?.flatten().filter_map(|e| newest_mtime(&e.path())).max()
}

// ---- JSON for the command ------------------------------------------------------------------------------------------

pub fn show_value(state: &Path, now: SystemTime) -> Value {
    let p = load(state);
    let areas = usage(state, now);
    let total: u64 = areas.iter().map(|a| a.bytes).sum();
    let mut v = Value::obj()
        .with("type", Value::str("storage"))
        .with("state", Value::str(&state.display().to_string()))
        .with("total_bytes", Value::Num(total as f64))
        .with(
            "areas",
            Value::Arr(
                areas
                    .iter()
                    .map(|a| {
                        Value::obj()
                            .with("name", Value::str(&a.name))
                            .with("files", Value::Num(a.files as f64))
                            .with("bytes", Value::Num(a.bytes as f64))
                            .with("oldest_days", a.oldest_days.map(|d| Value::Num(d as f64)).unwrap_or(Value::Null))
                    })
                    .collect(),
            ),
        )
        .with("retention", p.to_value())
        .with("retention_active", Value::Bool(p.any()))
        .with("file", Value::str(&state.join(FILE).display().to_string()))
        .with("never_pruned", Value::str("event_log, user_memory, resources (secret vault), keys, and every folder not named in the retention keys"));
    if let Some(w) = &p.warning {
        v = v.with("warning", Value::str(w));
    }
    v
}

pub fn prune_value(rep: &PruneReport) -> Value {
    Value::obj()
        .with("type", Value::str("storage_prune"))
        .with("applied", Value::Bool(rep.applied))
        .with("items", Value::Num(rep.items.len() as f64))
        .with("bytes", Value::Num(rep.bytes() as f64))
        .with(
            "removed",
            Value::Arr(
                rep.items
                    .iter()
                    .map(|i| {
                        Value::obj()
                            .with("area", Value::str(i.area))
                            .with("path", Value::str(&i.path.display().to_string()))
                            .with("bytes", Value::Num(i.bytes as f64))
                            .with("age_days", Value::Num(i.age_days as f64))
                    })
                    .collect(),
            ),
        )
        .with("failed", Value::Arr(rep.failed.iter().map(|s| Value::str(s)).collect()))
        .with(
            "note",
            Value::str(if rep.applied {
                "The listed files were removed. A removed snapshot cannot be resumed and a removed journal cannot be rolled back."
            } else {
                "Dry run: nothing was removed. Run again with --apply to remove these. Nothing is ever pruned until a retention policy is set (nexdra storage set KEY DAYS)."
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-storage-{}-{}-{:?}", name, std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn aged(path: &Path, text: &str, days: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400 + 60)).unwrap();
    }

    #[test]
    fn policy_is_validated_saved_and_a_damaged_file_means_nothing_is_pruned() {
        let d = temp("policy");
        assert!(!load(&d).any());
        let p = set(&d, "snapshots_days", "90").unwrap();
        assert_eq!(p.days.get("snapshots_days"), Some(&90));
        assert!(set(&d, "snapshots_days", "0").is_err());
        assert!(set(&d, "snapshots_days", "soon").is_err());
        assert!(set(&d, "event_log_days", "5").unwrap_err().contains("unknown key"), "the event log cannot be given a retention");
        set(&d, "tasks_days", "7").unwrap();
        assert_eq!(load(&d).days.len(), 2);
        assert!(!set(&d, "snapshots_days", "off").unwrap().days.contains_key("snapshots_days"));
        fs::write(d.join(FILE), "{broken").unwrap();
        let p = load(&d);
        assert!(!p.any() && p.warning.is_some());
        fs::write(d.join(FILE), r#"{"snapshots_days": 0, "journal_days": 5, "bogus": 1}"#).unwrap();
        let p = load(&d);
        assert_eq!(p.days.len(), 1);
        assert!(p.warning.unwrap().contains("bogus"));
        assert!(!reset(&d).unwrap().any());
        assert!(!d.join(FILE).exists());
    }

    #[test]
    fn nothing_is_pruned_without_a_policy_and_a_dry_run_removes_nothing() {
        let d = temp("dry");
        aged(&d.join("snapshots").join("session-a.0000000001.snap"), "old", 400);
        let none = prune(&d, &Policy::default(), SystemTime::now(), true);
        assert!(none.items.is_empty());
        assert!(d.join("snapshots").join("session-a.0000000001.snap").exists());
        let p = set(&d, "snapshots_days", "30").unwrap();
        let dry = prune(&d, &p, SystemTime::now(), false);
        assert_eq!(dry.items.len(), 1);
        assert!(!dry.applied && d.join("snapshots").join("session-a.0000000001.snap").exists());
        let done = prune(&d, &p, SystemTime::now(), true);
        assert_eq!(done.items.len(), 1);
        assert!(!d.join("snapshots").join("session-a.0000000001.snap").exists());
    }

    #[test]
    fn only_old_items_of_the_five_areas_go_and_everything_else_is_untouched() {
        let d = temp("areas");
        aged(&d.join("snapshots").join("old.0000000001.snap"), "x", 100);
        aged(&d.join("snapshots").join("new.0000000001.snap"), "x", 1);
        aged(&d.join("snapshots").join("notes.txt"), "x", 100); // not a .snap
        aged(&d.join("checkpoints").join("c.json"), "x", 100);
        aged(&d.join("tasks").join("t.json"), "x", 100);
        aged(&d.join("journal").join("s-old").join("journal.jsonl"), "x", 100);
        aged(&d.join("journal").join("s-old").join("blobs").join("1"), "x", 100);
        aged(&d.join("journal").join("s-active").join("journal.jsonl"), "x", 100);
        aged(&d.join("journal").join("s-active").join("blobs").join("1"), "x", 0); // a young file keeps the whole session
        aged(&d.join("event_log").join("events-000001.log"), "x", 1000);
        aged(&d.join("user_memory").join("m.json"), "x", 1000);
        aged(&d.join("resources").join("vault.sealed"), "x", 1000);
        let mut p = Policy::default();
        for k in keys() {
            p.days.insert(k.to_string(), 30);
        }
        let rep = prune(&d, &p, SystemTime::now(), true);
        let gone: Vec<String> = rep.items.iter().map(|i| i.path.strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(gone, vec!["checkpoints/c.json", "journal/s-old", "snapshots/old.0000000001.snap", "tasks/t.json"], "{:?}", gone);
        assert!(d.join("snapshots/new.0000000001.snap").exists() && d.join("snapshots/notes.txt").exists());
        assert!(d.join("journal/s-active/journal.jsonl").exists());
        assert!(d.join("event_log/events-000001.log").exists() && d.join("user_memory/m.json").exists() && d.join("resources/vault.sealed").exists());
        assert!(rep.failed.is_empty());
    }

    #[test]
    fn usage_reports_sizes_and_age_largest_first() {
        let d = temp("usage");
        aged(&d.join("snapshots").join("a.0000000001.snap"), &"x".repeat(500), 40);
        aged(&d.join("tasks").join("t.json"), "xx", 2);
        let u = usage(&d, SystemTime::now());
        assert_eq!(u[0].name, "snapshots");
        assert_eq!((u[0].files, u[0].bytes, u[0].oldest_days), (1, 500, Some(40)));
        assert_eq!(u[1].name, "tasks");
        let v = show_value(&d, SystemTime::now());
        assert_eq!(v.get("total_bytes").and_then(|x| x.as_i64()), Some(502));
        assert_eq!(v.get("retention_active").and_then(|x| x.as_bool()), Some(false));
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_is_never_followed_or_removed() {
        let d = temp("link");
        let outside = temp("link-outside");
        aged(&outside.join("precious.snap"), "keep", 500);
        fs::create_dir_all(d.join("snapshots")).unwrap();
        std::os::unix::fs::symlink(outside.join("precious.snap"), d.join("snapshots").join("link.snap")).unwrap();
        fs::remove_dir_all(d.join("journal")).ok();
        std::os::unix::fs::symlink(&outside, d.join("journal")).unwrap();
        let mut p = Policy::default();
        p.days.insert("snapshots_days".into(), 1);
        p.days.insert("journal_days".into(), 1);
        let rep = prune(&d, &p, SystemTime::now(), true);
        assert!(rep.items.is_empty(), "{:?}", rep);
        assert!(outside.join("precious.snap").exists());
    }
}
