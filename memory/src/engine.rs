//! The engine: one handle over the journal (authoritative), the catalog, the lexical index, the vector indexes and the
//! relationship graph. All writes go through here, one at a time, with optimistic version checks so that concurrent
//! updates never silently overwrite each other.

use crate::catalog::{Catalog, CatalogConfig, CatalogVerify, Val};
use crate::graph;
use crate::lexical::{LexConfig, Lexical};
use crate::store::{Addr, Entry, NewEntry, Op, Profile, Store};
use crate::util::now_ms;
use crate::vector::{catch_up, coverage, CatchUp, EmbedPolicy, Embedder, VecIndex};
use nexdra_kernel::json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

#[derive(Debug, Clone, PartialEq)]
pub enum EngineError {
    /// Somebody else changed the record since `expected` was read.
    Conflict {
        id: String,
        expected: u64,
        actual: u64,
    },
    NotFound(String),
    Invalid(String),
    Storage(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Conflict { id, expected, actual } => write!(f, "version conflict on {}: expected version {}, found {}", id, expected, actual),
            EngineError::NotFound(id) => write!(f, "no record {}", id),
            EngineError::Invalid(m) => write!(f, "invalid request: {}", m),
            EngineError::Storage(m) => write!(f, "storage error: {}", m),
        }
    }
}

impl From<String> for EngineError {
    fn from(s: String) -> Self {
        EngineError::Storage(s)
    }
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub profile: Profile,
    pub catalog: CatalogConfig,
    pub lex: LexConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { profile: Profile::standard(), catalog: CatalogConfig::default(), lex: LexConfig::default() }
    }
}

impl EngineConfig {
    /// Low-memory profile for Android Termux / ARM32.
    pub fn mobile() -> Self {
        EngineConfig { profile: Profile::mobile(), catalog: CatalogConfig::mobile(), lex: LexConfig::mobile() }
    }
}

#[derive(Clone, Debug)]
pub struct Record {
    pub id: String,
    pub ns: String,
    pub kind: String,
    pub ver: u64,
    pub seq: u64,
    pub ts: u64,
    pub src: String,
    pub body: Value,
    pub deleted: bool,
    pub addr: Addr,
}

impl Record {
    pub fn from_entry(e: Entry, addr: Addr) -> Record {
        Record { id: e.id, ns: e.ns, kind: e.kind, ver: e.ver, seq: e.seq, ts: e.ts, src: e.src, body: e.body, deleted: e.op == Op::Del, addr }
    }
    pub fn text(&self) -> String {
        crate::lexical::text_of(&Entry {
            seq: self.seq,
            id: self.id.clone(),
            ns: self.ns.clone(),
            kind: self.kind.clone(),
            ver: self.ver,
            op: Op::Put,
            ts: self.ts,
            src: self.src.clone(),
            body: self.body.clone(),
        })
        .unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct NewRecord {
    pub id: Option<String>,
    pub ns: String,
    pub kind: String,
    pub src: String,
    pub body: Value,
    /// `Some(n)`: the latest version must be exactly `n` (0 = the record must not exist yet).
    pub expect_ver: Option<u64>,
    /// Inside `put_batch`: delete the record `id` (namespace, kind and body are taken from the record being deleted).
    pub delete: bool,
}

impl NewRecord {
    pub fn new(ns: &str, kind: &str, src: &str, body: Value) -> NewRecord {
        NewRecord { id: None, ns: ns.into(), kind: kind.into(), src: src.into(), body, expect_ver: None, delete: false }
    }
    /// A deletion of the record `id`, for use in a batch (atomic with the other records of the batch).
    pub fn tombstone(id: &str) -> NewRecord {
        NewRecord { id: Some(id.into()), ns: "-".into(), kind: "-".into(), src: String::new(), body: Value::Null, expect_ver: None, delete: true }
    }
    pub fn id(mut self, id: &str) -> Self {
        self.id = Some(id.into());
        self
    }
    pub fn expect(mut self, v: u64) -> Self {
        self.expect_ver = Some(v);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    pub id: String,
    pub ver: u64,
    pub seq: u64,
    pub addr: Addr,
}

#[derive(Debug, Default)]
pub struct EngineVerify {
    pub store_ok: bool,
    pub store_damage: usize,
    pub catalog: CatalogVerify,
    pub lexical_bad: Vec<String>,
    pub vector_models: Vec<(String, u64, f64)>,
    pub orphan_relations: usize,
}

impl EngineVerify {
    pub fn ok(&self) -> bool {
        self.store_ok && self.catalog.ok() && self.lexical_bad.is_empty()
    }
}

type ModelMap = BTreeMap<String, (Arc<dyn Embedder>, Arc<VecIndex>)>;

pub struct Engine {
    pub dir: PathBuf,
    pub store: Arc<Store>,
    catalog_cell: RwLock<Arc<Catalog>>,
    lex_cell: RwLock<Arc<Lexical>>,
    cfg: EngineConfig,
    models: RwLock<ModelMap>,
    write: Mutex<()>,
    counter: AtomicU64,
    pub metrics: Metrics,
}

#[derive(Clone, Debug)]
pub struct PurgeOutcome {
    pub report: crate::store::PurgeReport,
    pub models_reset: Vec<String>,
}

/// Operation counters since this engine was opened (observability; `stats()` reports them).
#[derive(Default)]
pub struct Metrics {
    pub puts: AtomicU64,
    pub put_errors: AtomicU64,
    pub searches: AtomicU64,
    pub search_errors: AtomicU64,
    pub search_method_failures: AtomicU64,
    pub search_micros_total: AtomicU64,
    pub search_micros_max: AtomicU64,
}

fn valid_name(s: &str, what: &str, max: usize) -> Result<(), EngineError> {
    if s.is_empty() || s.chars().count() > max || s.chars().any(|c| c.is_control()) {
        return Err(EngineError::Invalid(format!("{} must be 1-{} characters without control characters", what, max)));
    }
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Engines that are open in this process, by canonical directory. A weak reference: the registry never keeps an engine alive, so the store
/// (and its lock file) is released as soon as the last user lets go.
fn shared_engines() -> &'static Mutex<std::collections::HashMap<PathBuf, std::sync::Weak<Engine>>> {
    static R: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, std::sync::Weak<Engine>>>> = std::sync::OnceLock::new();
    R.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

impl Engine {
    /// The ONE engine of a directory in this process. A second caller (the next request of a long-lived host, a sub-agent, a request whose
    /// predecessor is still winding down after a cancel) gets the same engine instead of the error "store is already open"; the engine is
    /// internally synchronised for that. When the last user lets go the store is closed and the directory can be opened again. A genuinely
    /// foreign holder (another process) is still reported as such.
    pub fn open_shared(dir: &Path, cfg: EngineConfig) -> Result<Arc<Engine>, EngineError> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let key = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
        let mut last = None;
        // A previous owner that is being dropped right now still holds the directory for a moment: wait for it instead of failing.
        for _ in 0..50 {
            {
                let mut reg = shared_engines().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(e) = reg.get(&key).and_then(|w| w.upgrade()) {
                    return Ok(e);
                }
                match Engine::open(&key, cfg.clone()) {
                    Ok(e) => {
                        let e = Arc::new(e);
                        reg.retain(|_, w| w.strong_count() > 0);
                        reg.insert(key.clone(), Arc::downgrade(&e));
                        return Ok(e);
                    }
                    Err(e) if e.to_string().contains("already open in this process") => last = Some(e),
                    Err(e) => return Err(e),
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(last.unwrap_or_else(|| EngineError::Storage("the memory store stayed busy".into())))
    }

    pub fn open(dir: &Path, cfg: EngineConfig) -> Result<Engine, EngineError> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let dir = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
        let cfg_keep = cfg.clone();
        // A purge that was interrupted may have left indexes whose addresses no longer match the journal: rebuild them.
        let marker = dir.join("PURGE_PENDING");
        if marker.exists() {
            Engine::drop_derived_indexes(&dir)?;
            let _ = std::fs::remove_dir_all(dir.join("vec"));
        }
        let store = Arc::new(Store::open(&dir.join("store"), cfg.profile)?);
        let (catalog, _) = Catalog::open(&dir.join("catalog"), &store, cfg.catalog)?;
        let _ = &marker;
        let catalog = Arc::new(catalog);
        let (lex, _) = Lexical::open(&dir.join("lexical"), &store, cfg.lex)?;
        let lex = Arc::new(lex);
        let c = catalog.clone();
        lex.set_liveness(Arc::new(move |d| c.latest(&d.id).ok().flatten().map(|v| v.seq == d.seq).unwrap_or(false)));
        if marker.exists() {
            let _ = std::fs::remove_file(&marker);
        }
        Ok(Engine {
            dir,
            store,
            catalog_cell: RwLock::new(catalog),
            lex_cell: RwLock::new(lex),
            cfg: cfg_keep,
            models: RwLock::new(BTreeMap::new()),
            write: Mutex::new(()),
            counter: AtomicU64::new(0),
            metrics: Metrics::default(),
        })
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        self.catalog_cell.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn lex(&self) -> Arc<Lexical> {
        self.lex_cell.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn recovery_report(&self) -> &crate::store::RecoveryReport {
        &self.store.report
    }

    /// Deletes the derived indexes (catalog, lexical) so the next `open` recreates them from the journal. The journal
    /// and the vector files are untouched.
    pub fn drop_derived_indexes(dir: &Path) -> Result<(), String> {
        for d in ["catalog", "lexical"] {
            let p = dir.join(d);
            if p.exists() {
                std::fs::remove_dir_all(&p).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// PHYSICAL erase. Removes every version of the given records from the journal files (the old bytes are overwritten
    /// with zeros before the files are unlinked), together with what was derived from them: relationship records and audit
    /// entries that name them, summaries listing them as a source, and artifact chunks whose parent they are. Then every index is
    /// rebuilt from the cleaned journal and the vector files are dropped (re-embed with `embed_pending`).
    /// Caveats that cannot be controlled here: a copy-on-write or journaling file system, SSD wear levelling, and
    /// snapshots or backups outside this directory may still hold the old blocks; replicas made earlier keep their copy.
    pub fn purge(&self, ids: &[String]) -> Result<PurgeOutcome, EngineError> {
        if ids.is_empty() || ids.len() > 10_000 {
            return Err(EngineError::Invalid("purge needs between 1 and 10000 ids".into()));
        }
        let _w = lock(&self.write);
        let set: std::collections::HashSet<String> = ids.iter().cloned().collect();
        let strs = |b: &Value, k: &str| -> Vec<String> { b.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default() };
        let pred = |e: &crate::store::Entry| -> bool {
            if set.contains(&e.id) {
                return true;
            }
            let s = |k: &str| e.body.get(k).and_then(|x| x.as_str()).unwrap_or("");
            (e.kind == "rel" && (set.contains(s("from")) || set.contains(s("to"))))
                || (e.kind == "summary" && strs(&e.body, "source_ids").iter().any(|i| set.contains(i)))
                || (e.kind == "chunk" && set.contains(s("parent")))
                || (e.kind == "audit" && set.contains(s("target")))
        };
        let marker = self.dir.join("PURGE_PENDING");
        crate::util::atomic_write(&marker, b"purge in progress: derived indexes must be rebuilt").map_err(|e| e.to_string())?;
        let needles: Vec<Vec<u8>> = ids.iter().map(|i| i.as_bytes().to_vec()).collect();
        let rep = self.store.purge(&pred, &needles)?;
        // Rebuild derived state from the cleaned journal and swap it in.
        let (cat, _) = Catalog::rebuild(&self.dir.join("catalog"), &self.store, self.cfg.catalog.clone())?;
        let cat = Arc::new(cat);
        let (lex, _) = Lexical::rebuild(&self.dir.join("lexical"), &self.store, self.cfg.lex.clone())?;
        let lex = Arc::new(lex);
        let c = cat.clone();
        lex.set_liveness(Arc::new(move |d| c.latest(&d.id).ok().flatten().map(|v| v.seq == d.seq).unwrap_or(false)));
        *self.catalog_cell.write().unwrap_or_else(|e| e.into_inner()) = cat;
        *self.lex_cell.write().unwrap_or_else(|e| e.into_inner()) = lex;
        let mut models_reset = vec![];
        {
            let mut g = self.models.write().unwrap_or_else(|e| e.into_inner());
            let names: Vec<String> = g.keys().cloned().collect();
            for n in names {
                if let Some((emb, _old)) = g.remove(&n) {
                    let _ = std::fs::remove_dir_all(self.dir.join("vec").join(n.replace(['/', '\\', ':'], "_")));
                    let idx = Arc::new(VecIndex::open(&self.dir, emb.model(), emb.dim())?);
                    g.insert(n.clone(), (emb, idx));
                    models_reset.push(n);
                }
            }
        }
        if models_reset.is_empty() {
            let _ = std::fs::remove_dir_all(self.dir.join("vec"));
        }
        let _ = std::fs::remove_file(&marker);
        Ok(PurgeOutcome { report: rep, models_reset })
    }

    pub fn put(&self, r: NewRecord) -> Result<Stored, EngineError> {
        let res = self.put_inner(r);
        self.metrics.puts.fetch_add(1, Ordering::Relaxed);
        if res.is_err() {
            self.metrics.put_errors.fetch_add(1, Ordering::Relaxed);
        }
        res
    }

    fn put_inner(&self, r: NewRecord) -> Result<Stored, EngineError> {
        valid_name(&r.ns, "namespace", 200)?;
        valid_name(&r.kind, "kind", 40)?;
        if r.src.chars().count() > 300 {
            return Err(EngineError::Invalid("source must be at most 300 characters".into()));
        }
        let id = match r.id {
            Some(i) => {
                valid_name(&i, "id", 300)?;
                i
            }
            None => format!("{}-{:x}-{:x}", r.kind, now_ms(), self.counter.fetch_add(1, Ordering::SeqCst)),
        };
        let _w = lock(&self.write);
        let cur = self.catalog().versions(&id)?.into_iter().map(|v| v.ver).max().unwrap_or(0);
        if let Some(exp) = r.expect_ver {
            if exp != cur {
                return Err(EngineError::Conflict { id, expected: exp, actual: cur });
            }
        }
        self.append(NewEntry { id: id.clone(), ns: r.ns, kind: r.kind, ver: cur + 1, op: Op::Put, src: r.src, body: r.body })
    }

    /// Writes up to 5000 records as ONE durable unit (one sync): all are acknowledged or none is. Versions and
    /// `expect` checks behave as for `put`, including several records with the same id inside the batch.
    pub fn put_batch(&self, rs: Vec<NewRecord>) -> Result<Vec<Stored>, EngineError> {
        if rs.is_empty() || rs.len() > 5000 {
            return Err(EngineError::Invalid("a batch holds 1-5000 records".into()));
        }
        let _w = lock(&self.write);
        let mut cur: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
        let mut entries = Vec::with_capacity(rs.len());
        for r in rs {
            if r.delete {
                let id = r.id.clone().ok_or_else(|| EngineError::Invalid("a deletion needs an id".into()))?;
                let latest = self.catalog().latest(&id)?.ok_or_else(|| EngineError::NotFound(id.clone()))?;
                let have = cur.get(&id).copied().unwrap_or(latest.ver);
                if let Some(exp) = r.expect_ver {
                    if exp != have {
                        return Err(EngineError::Conflict { id, expected: exp, actual: have });
                    }
                }
                let body = if latest.aux == "rel" {
                    let old = self.record_of(&latest)?.body;
                    Value::obj()
                        .with("from", old.get("from").cloned().unwrap_or(Value::Null))
                        .with("to", old.get("to").cloned().unwrap_or(Value::Null))
                        .with("type", old.get("type").cloned().unwrap_or(Value::Null))
                } else {
                    Value::Null
                };
                cur.insert(id.clone(), have + 1);
                entries.push(NewEntry { id, ns: latest.ns.clone(), kind: latest.aux.clone(), ver: have + 1, op: Op::Del, src: latest.src.clone(), body });
                continue;
            }
            valid_name(&r.ns, "namespace", 200)?;
            valid_name(&r.kind, "kind", 40)?;
            if r.src.chars().count() > 300 {
                return Err(EngineError::Invalid("source must be at most 300 characters".into()));
            }
            let id = match r.id {
                Some(i) => {
                    valid_name(&i, "id", 300)?;
                    i
                }
                None => format!("{}-{:x}-{:x}", r.kind, now_ms(), self.counter.fetch_add(1, Ordering::SeqCst)),
            };
            let have = match cur.get(&id) {
                Some(v) => *v,
                None => self.catalog().versions(&id)?.into_iter().map(|v| v.ver).max().unwrap_or(0),
            };
            if let Some(exp) = r.expect_ver {
                if exp != have {
                    return Err(EngineError::Conflict { id, expected: exp, actual: have });
                }
            }
            cur.insert(id.clone(), have + 1);
            entries.push(NewEntry { id, ns: r.ns, kind: r.kind, ver: have + 1, op: Op::Put, src: r.src, body: r.body });
        }
        let vers: Vec<u64> = entries.iter().map(|e| e.ver).collect();
        let committed = self.store.append_batch(entries)?;
        let (cat, lex) = (self.catalog(), self.lex());
        let mut out = Vec::with_capacity(committed.len());
        for (c, ver) in committed.into_iter().zip(vers) {
            let e = self.store.read(c.addr)?;
            cat.apply(&e, c.addr)?;
            lex.apply(&e, c.addr)?;
            out.push(Stored { id: e.id, ver, seq: c.seq, addr: c.addr });
        }
        self.metrics.puts.fetch_add(out.len() as u64, Ordering::Relaxed);
        Ok(out)
    }

    fn append(&self, n: NewEntry) -> Result<Stored, EngineError> {
        let ver = n.ver;
        let c = self.store.append(n)?;
        let e = self.store.read(c.addr)?;
        self.catalog().apply(&e, c.addr)?;
        self.lex().apply(&e, c.addr)?;
        Ok(Stored { id: e.id, ver, seq: c.seq, addr: c.addr })
    }

    /// Marks the record deleted (a new version; every earlier version stays readable through `get_version`).
    pub fn delete(&self, id: &str, expect_ver: Option<u64>) -> Result<Stored, EngineError> {
        let _w = lock(&self.write);
        let latest = self.catalog().latest(id)?.ok_or_else(|| EngineError::NotFound(id.to_string()))?;
        if let Some(exp) = expect_ver {
            if exp != latest.ver {
                return Err(EngineError::Conflict { id: id.to_string(), expected: exp, actual: latest.ver });
            }
        }
        // A deleted relationship keeps its endpoints in the tombstone: the adjacency index is derived from the body, so without them the edge
        // would stay visible to neighbour queries after `unrelate`.
        let body = if latest.aux == "rel" {
            let old = self.record_of(&latest)?.body;
            Value::obj()
                .with("from", old.get("from").cloned().unwrap_or(Value::Null))
                .with("to", old.get("to").cloned().unwrap_or(Value::Null))
                .with("type", old.get("type").cloned().unwrap_or(Value::Null))
        } else {
            Value::Null
        };
        self.append(NewEntry { id: id.to_string(), ns: latest.ns.clone(), kind: latest.aux.clone(), ver: latest.ver + 1, op: Op::Del, src: latest.src.clone(), body })
    }

    fn record_of(&self, v: &Val) -> Result<Record, EngineError> {
        Ok(Record::from_entry(self.store.read(v.addr)?, v.addr))
    }

    pub fn get(&self, id: &str) -> Result<Option<Record>, EngineError> {
        match self.catalog().latest(id)? {
            Some(v) => Ok(Some(self.record_of(&v)?)),
            None => Ok(None),
        }
    }

    pub fn get_version(&self, id: &str, ver: u64) -> Result<Option<Record>, EngineError> {
        match self.catalog().version(id, ver)? {
            Some(v) => Ok(Some(self.record_of(&v)?)),
            None => Ok(None),
        }
    }

    pub fn history(&self, id: &str) -> Result<Vec<Record>, EngineError> {
        self.catalog().versions(id)?.iter().map(|v| self.record_of(v)).collect()
    }

    pub fn in_namespace(&self, ns: &str, after: Option<&str>, limit: usize) -> Result<Vec<Record>, EngineError> {
        self.catalog().in_namespace(ns, after, limit)?.iter().map(|(_, v)| self.record_of(v)).collect()
    }

    /// Live records of a namespace in id order, `limit` at a time, starting after the record id `after`.
    pub fn page_ns(&self, ns: &str, after_id: Option<&str>, limit: usize) -> Result<Vec<Record>, EngineError> {
        let after = after_id.map(|id| crate::catalog::key(&["n", ns, id]));
        self.in_namespace(ns, after.as_deref(), limit)
    }

    pub fn by_source(&self, src: &str, limit: usize) -> Result<Vec<Record>, EngineError> {
        self.catalog().by_source(src, limit)?.iter().map(|(_, v)| self.record_of(v)).collect()
    }

    /// Records a relationship (or updates its confidence/provenance as a new version).
    pub fn relate(&self, from: &str, to: &str, rel_type: &str, confidence: f64, src: &str, ns: &str) -> Result<Stored, EngineError> {
        valid_name(from, "from", 300)?;
        valid_name(to, "to", 300)?;
        valid_name(rel_type, "relationship type", 64)?;
        if !(0.0..=1.0).contains(&confidence) {
            return Err(EngineError::Invalid("confidence must be between 0 and 1".into()));
        }
        let body = Value::obj().with("from", Value::str(from)).with("to", Value::str(to)).with("type", Value::str(rel_type)).with("confidence", Value::Num(confidence));
        self.put(NewRecord { id: Some(graph::rel_id(from, rel_type, to)), ns: ns.to_string(), kind: "rel".into(), src: src.to_string(), body, expect_ver: None, delete: false })
    }

    pub fn unrelate(&self, from: &str, to: &str, rel_type: &str) -> Result<Stored, EngineError> {
        self.delete(&graph::rel_id(from, rel_type, to), None)
    }

    // ---- embeddings

    /// Registers an embedding model version. Its vectors live in their own store; existing records are embedded by `embed_pending`.
    pub fn add_model(&self, emb: Arc<dyn Embedder>) -> Result<(), EngineError> {
        let idx = Arc::new(VecIndex::open(&self.dir, emb.model(), emb.dim())?);
        self.models.write().unwrap_or_else(|e| e.into_inner()).insert(emb.model().to_string(), (emb, idx));
        Ok(())
    }

    pub fn model_names(&self) -> Vec<String> {
        self.models.read().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    pub fn model(&self, name: &str) -> Option<(Arc<dyn Embedder>, Arc<VecIndex>)> {
        self.models.read().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }

    /// The registered model with the best coverage of the journal (ties: the newest name).
    pub fn best_model(&self, min_coverage: f64) -> Option<(Arc<dyn Embedder>, Arc<VecIndex>, f64)> {
        let g = self.models.read().unwrap_or_else(|e| e.into_inner());
        g.values().map(|(e, i)| (e.clone(), i.clone(), coverage(i, &self.store))).filter(|(_, _, c)| *c >= min_coverage).max_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal))
    }

    pub fn embed_pending(&self, model: &str, batch: usize, max_batches: usize, force: bool) -> Result<CatchUp, EngineError> {
        let (e, i) = self.model(model).ok_or_else(|| EngineError::NotFound(format!("model {}", model)))?;
        Ok(catch_up(&i, &self.store, e.as_ref(), &EmbedPolicy::default(), batch, max_batches, force)?)
    }

    pub fn stats(&self) -> Value {
        let p = self.store.position();
        let models: Vec<Value> = self
            .model_names()
            .iter()
            .filter_map(|m| self.model(m))
            .map(|(e, i)| {
                Value::obj().with("model", Value::str(e.model())).with("vectors", Value::Num(i.count() as f64)).with("coverage", Value::Num((coverage(&i, &self.store) * 1000.0).round() / 1000.0))
            })
            .collect();
        Value::obj()
            .with("records_written", Value::Num(p.seq as f64))
            .with("journal_bytes", Value::Num(self.store.size_bytes() as f64))
            .with("journal_segments", Value::Num(self.store.segment_ids().len() as f64))
            .with("catalog_runs", Value::Num(self.catalog().run_count() as f64))
            .with("lexical_segments", Value::Num(self.lex().segment_count() as f64))
            .with("lexical_docs", Value::Num(self.lex().doc_count() as f64))
            .with("models", Value::Arr(models))
            .with("metrics", {
                let m = &self.metrics;
                let (n, tot) = (m.searches.load(Ordering::Relaxed), m.search_micros_total.load(Ordering::Relaxed));
                Value::obj()
                    .with("puts", Value::Num(m.puts.load(Ordering::Relaxed) as f64))
                    .with("put_errors", Value::Num(m.put_errors.load(Ordering::Relaxed) as f64))
                    .with("searches", Value::Num(n as f64))
                    .with("search_errors", Value::Num(m.search_errors.load(Ordering::Relaxed) as f64))
                    .with("search_method_failures", Value::Num(m.search_method_failures.load(Ordering::Relaxed) as f64))
                    .with("search_avg_us", Value::Num((tot / n.max(1)) as f64))
                    .with("search_max_us", Value::Num(m.search_micros_max.load(Ordering::Relaxed) as f64))
            })
    }

    pub fn flush(&self) -> Result<(), EngineError> {
        self.catalog().flush()?;
        self.lex().flush()?;
        Ok(())
    }

    pub fn verify(&self) -> Result<EngineVerify, EngineError> {
        let sv = self.store.verify()?;
        let mut v = EngineVerify { store_ok: sv.ok(), store_damage: sv.damage.len() + sv.manifest_problems.len(), ..Default::default() };
        v.catalog = self.catalog().verify(&self.store)?;
        v.lexical_bad = self.lex().verify()?.bad_files;
        for m in self.model_names() {
            if let Some((_, i)) = self.model(&m) {
                v.vector_models.push((m, i.verify()?, coverage(&i, &self.store)));
            }
        }
        v.orphan_relations = graph::orphans(&self.catalog(), 1000)?.len();
        Ok(v)
    }

    /// True when the journal record at `addr` (sequence `seq`) is still the current version of its id.
    pub fn is_live(&self, addr: Addr, seq: u64) -> bool {
        self.store.read(addr).ok().map(|e| self.catalog().latest(&e.id).ok().flatten().map(|v| v.seq == seq).unwrap_or(false)).unwrap_or(false)
    }

    /// Removes vectors, postings and routes of replaced or deleted records.
    pub fn compact(&self) -> Result<(), EngineError> {
        self.catalog().compact_all()?;
        self.lex().compact_all()?;
        for m in self.model_names() {
            if let Some((_, i)) = self.model(&m) {
                i.compact(&|r| self.is_live(r.addr, r.seq))?;
            }
        }
        Ok(())
    }
}
