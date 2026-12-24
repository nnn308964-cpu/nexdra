//! Capability knowledge and reuse (NUCS): what was learned about a capability is kept, so the next run reuses it instead of
//! discovering it again, and is told when it can no longer be trusted.
//!
//! A record is keyed by `source_id:name`, carries a fingerprint of the capability's schema, and has a lifecycle state:
//!   Discovered -> Verified (a call succeeded) -> Stale (not seen or verified within the freshness window)
//!   any -> Changed (the schema fingerprint differs from the recorded one) -> Verified again only after a new success
//!   any -> Retired (the source no longer lists it).
//! Reuse is allowed only for Verified records whose fingerprint still matches and that are fresh. Nothing here runs or authorizes
//! anything: it is memory about capabilities, and a capability still goes through the permission engine every time.

use nexdra_kernel::checksum::sha256_hex;
use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Discovered,
    Verified,
    Stale,
    Changed,
    Retired,
}
impl Life {
    pub fn name(self) -> &'static str {
        match self {
            Life::Discovered => "discovered",
            Life::Verified => "verified",
            Life::Stale => "stale",
            Life::Changed => "changed",
            Life::Retired => "retired",
        }
    }
    fn parse(s: &str) -> Option<Life> {
        [Life::Discovered, Life::Verified, Life::Stale, Life::Changed, Life::Retired].into_iter().find(|l| l.name() == s)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub key: String,
    pub fingerprint: String,
    pub life: Life,
    pub first_seen: u64,
    pub last_seen: u64,
    pub last_verified: u64,
    pub uses: u64,
}

/// What `observe` found out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    New,
    Unchanged,
    /// The schema differs from the one learned earlier; anything learned about it is no longer trusted.
    SchemaChanged,
}

/// Why a record can or cannot be reused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reuse {
    Yes,
    No(String),
}

/// Fingerprint of a schema: SHA-256 of its canonical JSON (object keys are ordered, so equal schemas hash equally).
pub fn fingerprint(schema: &Value) -> String {
    sha256_hex(json::to_string(schema).as_bytes())
}

pub struct Knowledge {
    items: Mutex<BTreeMap<String, Record>>,
    path: Option<PathBuf>,
    /// Seconds a Verified record stays fresh.
    pub fresh_secs: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Knowledge {
    pub fn in_memory(fresh_secs: u64) -> Knowledge {
        Knowledge { items: Mutex::new(BTreeMap::new()), path: None, fresh_secs }
    }

    /// Opens (or creates) the store file. A file that cannot be read as this format is an error, never silently replaced.
    pub fn open(path: PathBuf, fresh_secs: u64) -> Result<Knowledge, String> {
        let mut items = BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            let v = json::parse(&text).map_err(|e| format!("{} is not valid: {:?}", path.display(), e))?;
            for r in v.get("records").and_then(|r| r.as_array()).ok_or_else(|| format!("{} has no records list", path.display()))? {
                let g = |k: &str| r.get(k).and_then(|x| x.as_str()).map(String::from);
                let n = |k: &str| r.get(k).and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64;
                let (Some(key), Some(fp), Some(life)) = (g("key"), g("fingerprint"), g("life").and_then(|l| Life::parse(&l))) else {
                    return Err(format!("{} has a record that cannot be read", path.display()));
                };
                items.insert(key.clone(), Record { key, fingerprint: fp, life, first_seen: n("first_seen"), last_seen: n("last_seen"), last_verified: n("last_verified"), uses: n("uses") });
            }
        }
        Ok(Knowledge { items: Mutex::new(items), path: Some(path), fresh_secs })
    }

    fn save(&self, items: &BTreeMap<String, Record>) {
        let Some(p) = &self.path else { return };
        let arr: Vec<Value> = items
            .values()
            .map(|r| {
                Value::obj()
                    .with("key", Value::str(&r.key))
                    .with("fingerprint", Value::str(&r.fingerprint))
                    .with("life", Value::str(r.life.name()))
                    .with("first_seen", Value::Num(r.first_seen as f64))
                    .with("last_seen", Value::Num(r.last_seen as f64))
                    .with("last_verified", Value::Num(r.last_verified as f64))
                    .with("uses", Value::Num(r.uses as f64))
            })
            .collect();
        let tmp = p.with_extension("tmp");
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if std::fs::write(&tmp, json::to_string(&Value::obj().with("records", Value::Arr(arr)))).is_ok() {
            let _ = std::fs::rename(&tmp, p);
        }
    }

    /// A source listed this capability with this schema, at time `now`.
    pub fn observe(&self, key: &str, schema: &Value, now: u64) -> Seen {
        let fp = fingerprint(schema);
        let mut g = lock(&self.items);
        let out = match g.get_mut(key) {
            None => {
                g.insert(key.into(), Record { key: key.into(), fingerprint: fp, life: Life::Discovered, first_seen: now, last_seen: now, last_verified: 0, uses: 0 });
                Seen::New
            }
            Some(r) if r.fingerprint != fp => {
                r.fingerprint = fp;
                r.life = Life::Changed;
                r.last_seen = now;
                r.last_verified = 0;
                Seen::SchemaChanged
            }
            Some(r) => {
                r.last_seen = now;
                if r.life == Life::Retired {
                    r.life = Life::Discovered; // it came back; it must prove itself again
                    r.last_verified = 0;
                }
                Seen::Unchanged
            }
        };
        self.save(&g);
        out
    }

    /// A call of this capability succeeded: it is Verified (a Changed record becomes trusted again only through this).
    pub fn verified(&self, key: &str, now: u64) -> bool {
        let mut g = lock(&self.items);
        let Some(r) = g.get_mut(key) else { return false };
        if r.life == Life::Retired {
            return false;
        }
        r.life = Life::Verified;
        r.last_verified = now;
        r.uses += 1;
        self.save(&g);
        true
    }

    /// The source stopped listing these keys: everything of `source_prefix` not in `still_listed` is Retired.
    pub fn retire_missing(&self, source_prefix: &str, still_listed: &[String]) -> usize {
        let mut g = lock(&self.items);
        let mut n = 0;
        for r in g.values_mut().filter(|r| r.key.starts_with(source_prefix) && r.life != Life::Retired && !still_listed.contains(&r.key)) {
            r.life = Life::Retired;
            n += 1;
        }
        if n > 0 {
            self.save(&g);
        }
        n
    }

    /// Verified records not verified within the freshness window become Stale.
    pub fn age(&self, now: u64) -> usize {
        let mut g = lock(&self.items);
        let mut n = 0;
        for r in g.values_mut().filter(|r| r.life == Life::Verified && now.saturating_sub(r.last_verified) > self.fresh_secs) {
            r.life = Life::Stale;
            n += 1;
        }
        if n > 0 {
            self.save(&g);
        }
        n
    }

    pub fn get(&self, key: &str) -> Option<Record> {
        lock(&self.items).get(key).cloned()
    }

    /// May what was learned about `key` be reused now, given the schema the source lists today?
    pub fn can_reuse(&self, key: &str, current_schema: &Value, now: u64) -> Reuse {
        let Some(r) = self.get(key) else { return Reuse::No("never seen".into()) };
        if r.fingerprint != fingerprint(current_schema) {
            return Reuse::No("its schema changed since it was learned".into());
        }
        match r.life {
            Life::Verified if now.saturating_sub(r.last_verified) <= self.fresh_secs => Reuse::Yes,
            Life::Verified | Life::Stale => Reuse::No("it was not verified recently".into()),
            Life::Discovered => Reuse::No("it was never verified by a successful call".into()),
            Life::Changed => Reuse::No("it changed and has not succeeded since".into()),
            Life::Retired => Reuse::No("its source no longer lists it".into()),
        }
    }

    pub fn all(&self) -> Vec<Record> {
        lock(&self.items).values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn schema(extra: bool) -> Value {
        let o = Value::obj().with("type", Value::str("object")).with("properties", Value::obj().with("path", Value::str("string")));
        if extra {
            o.with("required", Value::Arr(vec![Value::str("path")]))
        } else {
            o
        }
    }

    #[test]
    fn a_capability_is_reused_only_when_verified_fresh_and_its_schema_is_unchanged() {
        let k = Knowledge::in_memory(100);
        assert_eq!(k.can_reuse("fs:read", &schema(false), 0), Reuse::No("never seen".into()));
        assert_eq!(k.observe("fs:read", &schema(false), 10), Seen::New);
        assert!(matches!(k.can_reuse("fs:read", &schema(false), 10), Reuse::No(_)), "discovered is not verified");
        assert!(k.verified("fs:read", 20));
        assert_eq!(k.can_reuse("fs:read", &schema(false), 50), Reuse::Yes);
        assert!(matches!(k.can_reuse("fs:read", &schema(true), 50), Reuse::No(w) if w.contains("schema changed")), "a different schema is never reused");
        assert!(matches!(k.can_reuse("fs:read", &schema(false), 500), Reuse::No(_)), "past the freshness window");
        assert_eq!(k.age(500), 1);
        assert_eq!(k.get("fs:read").unwrap().life, Life::Stale);
    }
    #[test]
    fn a_schema_change_invalidates_what_was_learned_until_a_new_success() {
        let k = Knowledge::in_memory(100);
        k.observe("a:x", &schema(false), 1);
        k.verified("a:x", 2);
        assert_eq!(k.observe("a:x", &schema(false), 3), Seen::Unchanged);
        assert_eq!(k.observe("a:x", &schema(true), 4), Seen::SchemaChanged);
        assert_eq!(k.get("a:x").unwrap().life, Life::Changed);
        assert!(matches!(k.can_reuse("a:x", &schema(true), 5), Reuse::No(_)));
        k.verified("a:x", 6);
        assert_eq!(k.can_reuse("a:x", &schema(true), 7), Reuse::Yes);
    }
    #[test]
    fn what_a_source_stops_listing_is_retired_and_must_prove_itself_again_if_it_returns() {
        let k = Knowledge::in_memory(100);
        k.observe("gh:a", &schema(false), 1);
        k.observe("gh:b", &schema(false), 1);
        k.observe("fs:c", &schema(false), 1);
        k.verified("gh:a", 2);
        assert_eq!(k.retire_missing("gh:", &["gh:a".to_string()]), 1, "only gh:b, and fs:c is another source");
        assert_eq!(k.get("gh:b").unwrap().life, Life::Retired);
        assert_eq!(k.get("fs:c").unwrap().life, Life::Discovered);
        assert!(!k.verified("gh:b", 3), "a retired capability cannot be marked verified");
        k.observe("gh:b", &schema(false), 4);
        assert_eq!(k.get("gh:b").unwrap().life, Life::Discovered);
    }
    #[test]
    fn the_store_survives_a_restart_and_a_damaged_file_is_an_error_not_a_silent_reset() {
        let dir = std::env::temp_dir().join(format!("nx-know-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let f = dir.join("knowledge.json");
        {
            let k = Knowledge::open(f.clone(), 100).unwrap();
            k.observe("fs:read", &schema(false), 1);
            k.verified("fs:read", 2);
        }
        let k = Knowledge::open(f.clone(), 100).unwrap();
        assert_eq!(k.can_reuse("fs:read", &schema(false), 5), Reuse::Yes);
        assert_eq!(k.get("fs:read").unwrap().uses, 1);
        std::fs::write(&f, "{not json").unwrap();
        assert!(Knowledge::open(f, 100).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn equal_schemas_fingerprint_equally_whatever_the_key_order() {
        let a = Value::obj().with("a", Value::Num(1.0)).with("b", Value::Num(2.0));
        let b = Value::obj().with("b", Value::Num(2.0)).with("a", Value::Num(1.0));
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert_ne!(fingerprint(&a), fingerprint(&Value::obj().with("a", Value::Num(1.0))));
    }
}
