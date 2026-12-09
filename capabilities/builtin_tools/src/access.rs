//! Access grants for isolated shell commands: the folders and files OUTSIDE the workspace that a person has let the sandbox see.
//!
//! The sandbox (see `sandbox.rs`) shows a command only its workspace. Anything else, such as the person's Documents, Pictures or a
//! project next door, is visible only through a grant, and a grant exists only because a PERSON said yes:
//!
//! * `nexdra access grant PATH [--write] [--for 2h|--forever] [--reason TEXT]`: the person's own command;
//! * the `request_access` tool: the agent asks, the person is asked through the normal approval prompt (the same one every other
//!   approval uses) and sees the exact path, the mode and the agent's reason; a refusal, a timeout or nobody to ask means no grant;
//! * a shell command the person has just approved that names a path outside the workspace (the permission engine already asks for
//!   those): that one path is shown to that one command, read-only (see `sandbox::shell_command`).
//!
//! Rules that hold for every grant: read-only unless `--write` was asked for and approved; it ends (default 24 h, at most 24 h when the
//! agent asked, `--forever` only from the person's own command); it can be listed and revoked at any time; paths must exist and are
//! stored fully resolved (so a symbolic link cannot lead somewhere else); and these are NEVER granted, whoever asks: the root of a
//! drive, the home directory itself or a parent of it, credential folders and files (`.ssh`, `.aws`, `.gnupg`, `.kube`, `.env`), and
//! the runtime's own storage (state and configuration). Every change is appended to `access-audit.jsonl` next to the grants file.
//!
//! Limits: a grant only matters while the sandbox is on; it does not widen the Read and Write tools, whose roots are set by ACS.

use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const FILE: &str = "access.json";
pub const AUDIT: &str = "access-audit.jsonl";
pub const DEFAULT_SECS: u64 = 24 * 3600;
pub const MAX_AGENT_SECS: u64 = 24 * 3600;

static STORE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Where the grants live (`<state>/access.json`); set by the host at the start of a session. `None` means no grants.
pub fn set_store(file: Option<PathBuf>) {
    *STORE.lock().unwrap_or_else(|e| e.into_inner()) = file;
}

pub fn store() -> Option<PathBuf> {
    STORE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccessGrant {
    pub path: PathBuf,
    pub write: bool,
    /// Unix seconds; `None` only for a grant the person made with `--forever`.
    pub expires: Option<u64>,
    /// "person" (their own command) or "approved-request" (the agent asked and the person said yes).
    pub by: String,
    pub reason: String,
    pub created: u64,
}

impl AccessGrant {
    pub fn to_value(&self) -> Value {
        let v = Value::obj()
            .with("path", Value::str(&self.path.display().to_string()))
            .with("mode", Value::str(if self.write { "write" } else { "read" }))
            .with("by", Value::str(&self.by))
            .with("reason", Value::str(&self.reason))
            .with("created", Value::Num(self.created as f64));
        match self.expires {
            Some(e) => v.with("expires", Value::Num(e as f64)),
            None => v.with("expires", Value::Null),
        }
    }

    fn from_value(v: &Value) -> Option<AccessGrant> {
        Some(AccessGrant {
            path: PathBuf::from(v.get("path")?.as_str()?),
            write: v.get("mode")?.as_str()? == "write",
            expires: v.get("expires").and_then(|e| e.as_i64()).filter(|e| *e >= 0).map(|e| e as u64),
            by: v.get("by").and_then(|b| b.as_str()).unwrap_or("person").to_string(),
            reason: v.get("reason").and_then(|b| b.as_str()).unwrap_or("").to_string(),
            created: v.get("created").and_then(|c| c.as_i64()).unwrap_or(0).max(0) as u64,
        })
    }
}

/// Every grant in `file` that has not ended. A missing or damaged file means no grants (never a failure that opens something up).
pub fn load(file: &Path, now: u64) -> Vec<AccessGrant> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    let Ok(v) = json::parse(&text) else { return Vec::new() };
    v.get("grants").and_then(|g| g.as_array()).map(|a| a.iter().filter_map(AccessGrant::from_value).filter(|g| g.expires.is_none_or(|e| e > now)).collect()).unwrap_or_default()
}

fn save(file: &Path, grants: &[AccessGrant]) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let doc = Value::obj().with("version", Value::Num(1.0)).with("grants", Value::Arr(grants.iter().map(|g| g.to_value()).collect()));
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, json::to_string(&doc)).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, file).map_err(|e| format!("{}: {}", file.display(), e))
}

fn audit(file: &Path, action: &str, g: &AccessGrant) {
    use std::io::Write;
    let Some(dir) = file.parent() else { return };
    let rec = Value::obj().with("ts", Value::Num(now_secs() as f64)).with("action", Value::str(action)).with("grant", g.to_value());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(AUDIT)) {
        let _ = writeln!(f, "{}", json::to_string(&rec));
    }
}

/// A path that may be granted, fully resolved, or the reason it may not. `home` is the person's home directory (everything
/// above it, and it itself, is refused: it would expose credential folders); `protected` are the runtime's own folders.
pub fn check_path(raw: &str, home: Option<&Path>, protected: &[PathBuf]) -> Result<PathBuf, String> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("the path is empty or invalid".into());
    }
    let p = std::fs::canonicalize(raw).map_err(|e| format!("'{}' cannot be used: {}", raw, e))?;
    // canonicalize on Windows yields \\?\ paths; the grant only needs a stable absolute path.
    if p.parent().is_none() {
        return Err("the root of a drive cannot be granted".into());
    }
    if let Some(h) = home.and_then(|h| std::fs::canonicalize(h).ok()) {
        if p == h || h.starts_with(&p) {
            return Err("the home directory itself, or a parent of it, cannot be granted (it contains credential folders); grant the folder you mean".into());
        }
    }
    if nexdra_kernel::permissions::is_sensitive_path(&p) {
        return Err("credential folders and files (.ssh, .aws, .gnupg, .kube, .env) are never granted".into());
    }
    for r in protected {
        if let Ok(r) = std::fs::canonicalize(r) {
            if p.starts_with(&r) || r.starts_with(&p) {
                return Err("Nexdra's own state and configuration are never granted".into());
            }
        }
    }
    Ok(p)
}

/// Adds (or replaces) the grant for `path`. A write grant replaces a read grant of the same path and the other way round.
pub fn add(file: &Path, grant: AccessGrant) -> Result<(), String> {
    let mut all = load(file, now_secs());
    all.retain(|g| g.path != grant.path);
    audit(file, "grant", &grant);
    all.push(grant);
    save(file, &all)
}

/// Revokes the grant for `path` (as given or resolved). Returns whether one existed.
pub fn revoke(file: &Path, raw: &str) -> Result<bool, String> {
    let resolved = std::fs::canonicalize(raw).ok();
    let mut all = load(file, now_secs());
    let before = all.len();
    let (gone, keep): (Vec<_>, Vec<_>) = all.drain(..).partition(|g| g.path == Path::new(raw) || Some(&g.path) == resolved.as_ref());
    for g in &gone {
        audit(file, "revoke", g);
    }
    save(file, &keep)?;
    Ok(keep.len() != before)
}

pub fn clear(file: &Path) -> Result<usize, String> {
    let all = load(file, now_secs());
    for g in &all {
        audit(file, "revoke", g);
    }
    save(file, &[])?;
    Ok(all.len())
}

/// The paths to show to an isolated command: (read-only, read-write), from the active grants of the current store.
pub fn active_paths() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let Some(file) = store() else { return (Vec::new(), Vec::new()) };
    let mut ro = Vec::new();
    let mut rw = Vec::new();
    for g in load(&file, now_secs()) {
        if g.write {
            rw.push(g.path);
        } else {
            ro.push(g.path);
        }
    }
    (ro, rw)
}

/// `30m`, `2h`, `7d`, or plain seconds.
pub fn parse_duration(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1),
        Some('m') => (&s[..s.len() - 1], 60),
        Some('h') => (&s[..s.len() - 1], 3600),
        Some('d') => (&s[..s.len() - 1], 86_400),
        _ => (s, 1),
    };
    let n: u64 = num.trim().parse().map_err(|_| format!("'{}' is not a duration: use 30m, 2h, 7d or a number of seconds", s))?;
    n.checked_mul(mult).filter(|v| *v > 0 && *v <= 365 * 86_400).ok_or_else(|| "the duration must be from 1 second to 365 days".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-access-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn grant(path: &Path, write: bool, expires: Option<u64>) -> AccessGrant {
        AccessGrant { path: path.to_path_buf(), write, expires, by: "person".into(), reason: "test".into(), created: 1 }
    }

    #[test]
    fn grants_are_saved_listed_replaced_expired_and_revoked() {
        let d = temp("crud");
        let f = d.join(FILE);
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        add(&f, grant(&a, false, Some(now_secs() + 100))).unwrap();
        add(&f, grant(&b, true, None)).unwrap();
        assert_eq!(load(&f, now_secs()).len(), 2);
        add(&f, grant(&a, true, Some(now_secs() + 100))).unwrap();
        let all = load(&f, now_secs());
        assert_eq!(all.len(), 2, "a second grant for the same path replaces the first");
        assert!(all.iter().find(|g| g.path == a).unwrap().write);
        assert_eq!(load(&f, now_secs() + 1000).len(), 1, "a grant that has ended is not loaded, a forever grant stays");
        assert!(revoke(&f, b.to_str().unwrap()).unwrap());
        assert!(!revoke(&f, b.to_str().unwrap()).unwrap());
        assert_eq!(clear(&f).unwrap(), 1);
        assert!(load(&f, now_secs()).is_empty());
        let audit_text = std::fs::read_to_string(d.join(AUDIT)).unwrap();
        assert!(audit_text.matches("\"grant\"").count() >= 3 && audit_text.contains("\"revoke\""), "{}", audit_text);
    }

    #[test]
    fn a_damaged_or_missing_file_means_no_grants() {
        let d = temp("damaged");
        let f = d.join(FILE);
        assert!(load(&f, now_secs()).is_empty());
        std::fs::write(&f, "{broken").unwrap();
        assert!(load(&f, now_secs()).is_empty());
        std::fs::write(&f, r#"{"grants":[{"path":"/x","mode":"read"},{"nope":1}]}"#).unwrap();
        assert_eq!(load(&f, now_secs()).len(), 1, "an entry that cannot be read is skipped, the rest still load");
    }

    #[test]
    fn the_dangerous_paths_are_never_granted() {
        let d = temp("check");
        let home = d.join("home");
        let docs = home.join("Documents");
        let ssh = home.join(".ssh");
        let state = d.join("state");
        for p in [&docs, &ssh, &state] {
            std::fs::create_dir_all(p).unwrap();
        }
        assert!(check_path(docs.to_str().unwrap(), Some(&home), std::slice::from_ref(&state)).is_ok());
        assert!(check_path(home.to_str().unwrap(), Some(&home), &[]).unwrap_err().contains("home directory"));
        assert!(check_path(d.to_str().unwrap(), Some(&home), &[]).unwrap_err().contains("parent of it"), "a parent of home would contain it");
        assert!(check_path(ssh.to_str().unwrap(), Some(&home), &[]).unwrap_err().contains("never granted"));
        assert!(check_path(state.to_str().unwrap(), Some(&home), std::slice::from_ref(&state)).unwrap_err().contains("own state"));
        assert!(check_path(d.join("missing").to_str().unwrap(), Some(&home), &[]).is_err(), "a path that does not exist cannot be granted");
        assert!(check_path("", None, &[]).is_err());
        let root = d.ancestors().last().unwrap();
        assert!(check_path(root.to_str().unwrap(), None, &[]).unwrap_err().contains("root of a drive"));
    }

    #[test]
    fn durations_parse_with_units_and_reject_nonsense() {
        assert_eq!(parse_duration("30m").unwrap(), 1800);
        assert_eq!(parse_duration("2h").unwrap(), 7200);
        assert_eq!(parse_duration("7d").unwrap(), 604_800);
        assert_eq!(parse_duration("90").unwrap(), 90);
        for bad in ["", "0", "soon", "-5m", "999999d"] {
            assert!(parse_duration(bad).is_err(), "{}", bad);
        }
    }
}
