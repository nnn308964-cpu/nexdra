//! Pending requests: what the agent asked for while nobody could be asked, waiting for the person.
//!
//! When `request_access` finds no one to ask (an unattended run, no approval prompt), it used to refuse and the work stopped. Now the
//! request is QUEUED here, the agent is told it was queued and that it has no effect yet, and the person decides later:
//! `nexdra pending list`, `nexdra pending approve ID`, `nexdra pending reject ID`. Rules:
//!
//! * a queued request changes NOTHING by itself; only the person's own `approve` command turns it into a grant (and the path is checked
//!   again then, so what was refusable at asking time is still refused);
//! * no bulk approval: there is no "approve all", because each request widens what the sandbox may see and the person should look at
//!   each one (`reject` of everything, `clear`, is allowed: it only removes);
//! * a request expires after 24 hours; at most 20 wait at once; the same request is not queued twice;
//! * the agent can neither list, approve nor reject: these are commands of the person, not tools.
//!
//! Stored in `<state>/pending.json`, next to the grants; every change is audited in `access-audit.jsonl`.

use crate::access::{self, AccessGrant};
use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};

pub const FILE: &str = "pending.json";
pub const TTL_SECS: u64 = 24 * 3600;
pub const MAX_PENDING: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub id: String,
    pub path: PathBuf,
    pub write: bool,
    pub secs: u64,
    pub reason: String,
    pub created: u64,
    pub expires: u64,
}

impl Pending {
    pub fn to_value(&self) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("kind", Value::str("access_grant"))
            .with("path", Value::str(&self.path.display().to_string()))
            .with("mode", Value::str(if self.write { "write" } else { "read" }))
            .with("duration_seconds", Value::Num(self.secs as f64))
            .with("reason", Value::str(&self.reason))
            .with("created", Value::Num(self.created as f64))
            .with("expires", Value::Num(self.expires as f64))
    }

    fn from_value(v: &Value) -> Option<Pending> {
        Some(Pending {
            id: v.get("id")?.as_str()?.to_string(),
            path: PathBuf::from(v.get("path")?.as_str()?),
            write: v.get("mode")?.as_str()? == "write",
            secs: v.get("duration_seconds")?.as_i64()?.max(1) as u64,
            reason: v.get("reason").and_then(|r| r.as_str()).unwrap_or("").to_string(),
            created: v.get("created").and_then(|c| c.as_i64()).unwrap_or(0).max(0) as u64,
            expires: v.get("expires")?.as_i64()?.max(0) as u64,
        })
    }
}

/// The requests still waiting (expired ones are not returned). A missing or damaged file means none.
pub fn load(file: &Path, now: u64) -> Vec<Pending> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    let Ok(v) = json::parse(&text) else { return Vec::new() };
    v.get("pending").and_then(|p| p.as_array()).map(|a| a.iter().filter_map(Pending::from_value).filter(|p| p.expires > now).collect()).unwrap_or_default()
}

fn save(file: &Path, list: &[Pending]) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let doc = Value::obj().with("version", Value::Num(1.0)).with("pending", Value::Arr(list.iter().map(|p| p.to_value()).collect()));
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, json::to_string(&doc)).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, file).map_err(|e| format!("{}: {}", file.display(), e))
}

fn audit(file: &Path, action: &str, p: &Pending) {
    use std::io::Write;
    let Some(dir) = file.parent() else { return };
    let rec = Value::obj().with("ts", Value::Num(access::now_secs() as f64)).with("action", Value::str(action)).with("pending", p.to_value());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(access::AUDIT)) {
        let _ = writeln!(f, "{}", json::to_string(&rec));
    }
}

fn new_id(now: u64, n: usize) -> String {
    format!("p{}-{}", now % 1_000_000, n + 1)
}

/// Queues a request. `path` must already be a checked, resolved path (`access::check_path`). Returns the entry, or why not.
pub fn queue(file: &Path, path: PathBuf, write: bool, secs: u64, reason: &str, now: u64) -> Result<Pending, String> {
    let mut all = load(file, now);
    if let Some(same) = all.iter().find(|p| p.path == path && p.write == write) {
        return Ok(same.clone());
    }
    if all.len() >= MAX_PENDING {
        return Err(format!("{} requests are already waiting for the person; nothing more is queued until they decide", MAX_PENDING));
    }
    let p = Pending { id: new_id(now, all.len()), path, write, secs: secs.clamp(1, access::MAX_AGENT_SECS), reason: reason.chars().take(300).collect(), created: now, expires: now + TTL_SECS };
    // Ids must be unique even when requests arrive in the same second.
    let mut p = p;
    let mut n = all.len();
    while all.iter().any(|x| x.id == p.id) {
        n += 1;
        p.id = new_id(now, n);
    }
    audit(file, "pending", &p);
    all.push(p.clone());
    save(file, &all)?;
    Ok(p)
}

/// The person approves one request: it becomes a grant (the path is checked again) and leaves the queue.
pub fn approve(pending_file: &Path, grants_file: &Path, id: &str, home: Option<&Path>, protected: &[PathBuf], now: u64) -> Result<AccessGrant, String> {
    let mut all = load(pending_file, now);
    let Some(i) = all.iter().position(|p| p.id == id) else { return Err(format!("no pending request '{}' (it may have expired)", id)) };
    let p = all[i].clone();
    let path = access::check_path(&p.path.display().to_string(), home, protected)?;
    let g = AccessGrant { path, write: p.write, expires: Some(now + p.secs), by: "approved-pending".into(), reason: p.reason.clone(), created: now };
    access::add(grants_file, g.clone())?;
    audit(pending_file, "approve", &p);
    all.remove(i);
    save(pending_file, &all)?;
    Ok(g)
}

pub fn reject(pending_file: &Path, id: &str, now: u64) -> Result<bool, String> {
    let mut all = load(pending_file, now);
    let Some(i) = all.iter().position(|p| p.id == id) else { return Ok(false) };
    audit(pending_file, "reject", &all[i]);
    all.remove(i);
    save(pending_file, &all)?;
    Ok(true)
}

/// Removes every waiting request (never approves any). Returns how many.
pub fn clear(pending_file: &Path, now: u64) -> Result<usize, String> {
    let all = load(pending_file, now);
    for p in &all {
        audit(pending_file, "reject", p);
    }
    save(pending_file, &[])?;
    Ok(all.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-pending-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    #[test]
    fn a_queued_request_changes_nothing_until_the_person_approves_it() {
        let d = temp("flow");
        let (pf, gf) = (d.join(FILE), d.join(access::FILE));
        let pics = d.join("Pictures");
        std::fs::create_dir_all(&pics).unwrap();
        let q = queue(&pf, pics.clone(), false, 3600, "the person asked for their photos", 100).unwrap();
        assert!(access::load(&gf, 100).is_empty(), "queueing grants nothing");
        assert_eq!(load(&pf, 100), vec![q.clone()]);
        let g = approve(&pf, &gf, &q.id, None, &[], 200).unwrap();
        assert!(!g.write && g.by == "approved-pending" && g.expires == Some(3800));
        assert_eq!(access::load(&gf, 200).len(), 1);
        assert!(load(&pf, 200).is_empty(), "an approved request leaves the queue");
        assert!(approve(&pf, &gf, &q.id, None, &[], 200).unwrap_err().contains("no pending request"));
    }

    #[test]
    fn a_request_is_refused_again_at_approval_time_if_the_path_is_no_longer_allowed() {
        let d = temp("recheck");
        let (pf, gf) = (d.join(FILE), d.join(access::FILE));
        let docs = d.join("Documents");
        std::fs::create_dir_all(&docs).unwrap();
        let q = queue(&pf, docs.clone(), true, 600, "x", 1).unwrap();
        // the folder is now Nexdra's own storage
        let err = approve(&pf, &gf, &q.id, None, std::slice::from_ref(&docs), 2).unwrap_err();
        assert!(err.contains("own state"), "{}", err);
        assert!(access::load(&gf, 2).is_empty());
        std::fs::remove_dir_all(&docs).unwrap();
        assert!(approve(&pf, &gf, &q.id, None, &[], 2).is_err(), "a path that vanished cannot be granted");
    }

    #[test]
    fn requests_expire_are_not_duplicated_and_are_capped() {
        let d = temp("limits");
        let pf = d.join(FILE);
        let a = d.join("a");
        std::fs::create_dir_all(&a).unwrap();
        let first = queue(&pf, a.clone(), false, 60, "r", 10).unwrap();
        let again = queue(&pf, a.clone(), false, 60, "r", 20).unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(load(&pf, 20).len(), 1, "the same request is queued once");
        assert!(load(&pf, 10 + TTL_SECS + 1).is_empty(), "after a day it is gone");
        for i in 0..MAX_PENDING {
            let p = d.join(format!("f{}", i));
            std::fs::create_dir_all(&p).unwrap();
            let _ = queue(&pf, p, false, 60, "r", 30);
        }
        let extra = d.join("extra");
        std::fs::create_dir_all(&extra).unwrap();
        assert!(queue(&pf, extra, false, 60, "r", 30).unwrap_err().contains("already waiting"));
        let ids: Vec<String> = load(&pf, 30).iter().map(|p| p.id.clone()).collect();
        let mut dedup = ids.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(ids.len(), dedup.len(), "ids are unique even for requests made in the same second");
    }

    #[test]
    fn reject_and_clear_only_remove_and_everything_is_audited() {
        let d = temp("reject");
        let (pf, gf) = (d.join(FILE), d.join(access::FILE));
        let (a, b) = (d.join("a"), d.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let qa = queue(&pf, a, false, 60, "r", 1).unwrap();
        queue(&pf, b, true, 60, "r", 1).unwrap();
        assert!(reject(&pf, &qa.id, 2).unwrap());
        assert!(!reject(&pf, &qa.id, 2).unwrap());
        assert_eq!(clear(&pf, 2).unwrap(), 1);
        assert!(load(&pf, 2).is_empty() && access::load(&gf, 2).is_empty(), "nothing was granted by rejecting");
        let log = std::fs::read_to_string(d.join(access::AUDIT)).unwrap();
        assert!(log.matches("\"action\":\"pending\"").count() == 2 && log.matches("\"action\":\"reject\"").count() == 2, "{}", log);
    }

    #[test]
    fn a_damaged_file_means_nothing_is_waiting() {
        let d = temp("damaged");
        std::fs::write(d.join(FILE), "{broken").unwrap();
        assert!(load(&d.join(FILE), 1).is_empty());
    }
}
