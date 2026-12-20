//! Platform Capability Contract (PCC): what this machine can actually do, with the evidence for it.
//!
//! A *declaration* ("this platform should support X") is not a *verification* ("X was exercised here and worked").
//! Every record says which of the two it is, how it was checked, when, and for how long the answer may be trusted.
//! Rules enforced here, in code and by tests:
//!   * `Available` and `Partial` cannot be created from a declaration alone (`Record::new` refuses);
//!   * an expired record reads as `Unknown`, never as its old status;
//!   * `Unknown` is not usable; neither is `Unsupported` or `Failed`;
//!   * records are scoped (platform, probe version), so evidence from one probe or machine is not reused for another.
//! Probes live next to the thing they check (the PTY probe in `nexdra-dev-tools`, the sandbox probe in `nexdra-builtin-tools`)
//! and are registered by the host; the kernel only holds the contract.

use crate::json::Value;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Available,
    Partial,
    Unsupported,
    Unknown,
    Failed,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Available => "AVAILABLE",
            Status::Partial => "PARTIAL",
            Status::Unsupported => "UNSUPPORTED",
            Status::Unknown => "UNKNOWN",
            Status::Failed => "FAILED",
        }
    }
}

/// How the status was established, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Written down, never checked on this machine.
    Declared,
    /// Something that should exist was found (a program on the path, a file).
    Observed,
    /// The feature was exercised with a small test and behaved as expected.
    Probed,
    /// The effect itself was shown (for example, a forbidden action was attempted and was refused).
    Verified,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Declared => "declared",
            Level::Observed => "observed",
            Level::Probed => "probed",
            Level::Verified => "verified",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub id: String,
    pub status: Status,
    pub level: Level,
    pub evidence: String,
    pub scope: String,
    pub checked_at: u64,
    pub probe_version: u32,
    pub ttl_secs: u64,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Record {
    /// Refuses to call something available or partial on the strength of a declaration.
    pub fn new(id: &str, status: Status, level: Level, evidence: &str, probe_version: u32, ttl_secs: u64) -> Result<Record, String> {
        if matches!(status, Status::Available | Status::Partial) && level < Level::Observed {
            return Err(format!("capability '{}': a declaration is not evidence; {} needs at least an observation", id, status.name()));
        }
        if evidence.trim().is_empty() {
            return Err(format!("capability '{}': evidence must say what was checked", id));
        }
        let scope = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        Ok(Record { id: id.to_string(), status, level, evidence: evidence.to_string(), scope, checked_at: now(), probe_version, ttl_secs })
    }
    pub fn unknown(id: &str, why: &str) -> Record {
        Record {
            id: id.to_string(),
            status: Status::Unknown,
            level: Level::Declared,
            evidence: why.to_string(),
            scope: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            checked_at: now(),
            probe_version: 0,
            ttl_secs: 0,
        }
    }
    pub fn expired(&self, at: u64) -> bool {
        self.ttl_secs > 0 && at.saturating_sub(self.checked_at) > self.ttl_secs
    }
    /// The status as of `at`: an expired answer is `Unknown`.
    pub fn status_at(&self, at: u64) -> Status {
        if self.expired(at) {
            Status::Unknown
        } else {
            self.status
        }
    }
    pub fn usable_at(&self, at: u64) -> bool {
        matches!(self.status_at(at), Status::Available | Status::Partial)
    }
    pub fn to_value(&self, at: u64) -> Value {
        Value::obj()
            .with("id", Value::str(&self.id))
            .with("status", Value::str(self.status_at(at).name()))
            .with("recorded_status", Value::str(self.status.name()))
            .with("expired", Value::Bool(self.expired(at)))
            .with("level", Value::str(self.level.name()))
            .with("evidence", Value::str(&self.evidence))
            .with("scope", Value::str(&self.scope))
            .with("checked_at", Value::Num(self.checked_at as f64))
            .with("probe_version", Value::Num(self.probe_version as f64))
            .with("ttl_secs", Value::Num(self.ttl_secs as f64))
    }
}

type Probe = Box<dyn Fn() -> Record + Send + Sync>;

/// Holds the latest record per capability and the probe that produces it. Probes run on `refresh`, never implicitly.
#[derive(Default)]
pub struct Registry {
    records: Mutex<BTreeMap<String, Record>>,
    probes: Mutex<BTreeMap<String, Probe>>,
}

impl Registry {
    pub fn new() -> Registry {
        Registry::default()
    }
    pub fn register_probe(&self, id: &str, probe: Probe) {
        self.probes.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), probe);
    }
    /// Stores a record directly (for a result a caller already has, such as the PTY check done at start-up).
    pub fn put(&self, r: Record) {
        self.records.lock().unwrap_or_else(|p| p.into_inner()).insert(r.id.clone(), r);
    }
    /// Runs the probe for `id` and keeps its record. A probe that panics is recorded as FAILED, never as a guess.
    pub fn refresh(&self, id: &str) -> Record {
        let result = {
            let probes = self.probes.lock().unwrap_or_else(|p| p.into_inner());
            match probes.get(id) {
                Some(p) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p())).unwrap_or_else(|_| Record {
                    status: Status::Failed,
                    evidence: "the check itself crashed".into(),
                    ..Record::unknown(id, "")
                }),
                None => Record::unknown(id, "no probe is registered for this capability"),
            }
        };
        self.put(result.clone());
        result
    }
    pub fn refresh_all(&self) -> Vec<Record> {
        let ids: Vec<String> = self.probes.lock().unwrap_or_else(|p| p.into_inner()).keys().cloned().collect();
        ids.iter().map(|i| self.refresh(i)).collect()
    }
    /// The record for `id`; one that was never checked is `Unknown`.
    pub fn get(&self, id: &str) -> Record {
        self.records.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned().unwrap_or_else(|| Record::unknown(id, "never checked on this machine"))
    }
    pub fn is_usable(&self, id: &str) -> bool {
        self.get(id).usable_at(now())
    }
    pub fn list(&self) -> Vec<Record> {
        self.records.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect()
    }
}

/// The process-wide registry the host and tools share.
pub fn global() -> &'static Registry {
    static G: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    G.get_or_init(Registry::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declaration_cannot_make_a_capability_available() {
        assert!(Record::new("x", Status::Available, Level::Declared, "docs say so", 1, 60).is_err());
        assert!(Record::new("x", Status::Partial, Level::Declared, "docs say so", 1, 60).is_err());
        assert!(Record::new("x", Status::Unsupported, Level::Declared, "not on this platform", 1, 60).is_ok());
        assert!(Record::new("x", Status::Available, Level::Probed, "", 1, 60).is_err(), "evidence is required");
        assert!(Record::new("x", Status::Available, Level::Observed, "found on PATH", 1, 60).is_ok());
    }

    #[test]
    fn an_expired_record_reads_as_unknown_and_is_not_usable() {
        let mut r = Record::new("x", Status::Available, Level::Probed, "ran it", 1, 10).unwrap();
        r.checked_at = 1000;
        assert_eq!(r.status_at(1005), Status::Available);
        assert!(r.usable_at(1005));
        assert_eq!(r.status_at(1011), Status::Unknown);
        assert!(!r.usable_at(1011));
        assert_eq!(r.status, Status::Available, "the recorded status is kept for the record; only the reading changes");
    }

    #[test]
    fn unknown_unsupported_and_failed_are_never_usable_and_partial_is_reported_as_partial() {
        let reg = Registry::new();
        assert_eq!(reg.get("never").status, Status::Unknown);
        assert!(!reg.is_usable("never"));
        for (s, usable) in [(Status::Unsupported, false), (Status::Failed, false), (Status::Unknown, false), (Status::Partial, true), (Status::Available, true)] {
            reg.put(Record::new("c", s, Level::Probed, "e", 1, 0).unwrap());
            assert_eq!(reg.is_usable("c"), usable, "{:?}", s);
        }
        assert_eq!(reg.get("c").status, Status::Available);
    }

    #[test]
    fn a_probe_is_run_only_on_refresh_and_a_crashing_probe_is_failed_not_guessed() {
        let reg = Registry::new();
        reg.register_probe("ok", Box::new(|| Record::new("ok", Status::Available, Level::Probed, "did it", 2, 0).unwrap()));
        reg.register_probe("boom", Box::new(|| panic!("probe bug")));
        assert_eq!(reg.get("ok").status, Status::Unknown, "registering a probe does not run it");
        assert_eq!(reg.refresh("ok").status, Status::Available);
        assert_eq!(reg.get("ok").probe_version, 2);
        assert_eq!(reg.refresh("boom").status, Status::Failed);
        assert_eq!(reg.refresh("nothing").status, Status::Unknown);
    }
}
