//! Shard router: one store per scope (global, project:x, conversation:y, user:z), so a project's data is physically
//! separate, can be opened, compacted, verified, copied or deleted on its own, and never inflates another scope's
//! indexes. A manifest (`SHARDS.json`, atomically replaced) maps scope -> directory. At most `max_open` engines are
//! open at once (least recently used are closed); a cross-scope search touches at most `max_fanout` shards and merges
//! their rankings by rank only (reciprocal-rank fusion), never by comparing raw scores.
use crate::engine::{Engine, EngineConfig, EngineError, NewRecord, Record, Stored};
use crate::hybrid::{self, Hit, SearchRequest};
use crate::util::{atomic_write, fnv64};
use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct ShardRouter {
    root: PathBuf,
    cfg: EngineConfig,
    max_open: usize,
    pub max_fanout: usize,
    state: Mutex<State>,
}

struct State {
    manifest: BTreeMap<String, String>, // scope -> directory name
    open: Vec<(String, Arc<Engine>)>,   // most recently used last
}

impl ShardRouter {
    pub fn open(root: &Path, cfg: EngineConfig, max_open: usize, max_fanout: usize) -> Result<ShardRouter, EngineError> {
        std::fs::create_dir_all(root.join("shards")).map_err(|e| EngineError::Storage(e.to_string()))?;
        let mut manifest = BTreeMap::new();
        if let Ok(t) = std::fs::read_to_string(root.join("SHARDS.json")) {
            let v = json::parse(&t).map_err(|e| EngineError::Storage(format!("SHARDS.json is damaged: {}", e)))?;
            if let Some(o) = v.get("shards").and_then(|x| x.as_object()) {
                for (k, d) in o {
                    if let Some(d) = d.as_str() {
                        manifest.insert(k.clone(), d.to_string());
                    }
                }
            }
        }
        Ok(ShardRouter { root: root.to_path_buf(), cfg, max_open: max_open.max(1), max_fanout: max_fanout.max(1), state: Mutex::new(State { manifest, open: vec![] }) })
    }

    pub fn scopes(&self) -> Vec<String> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).manifest.keys().cloned().collect()
    }

    pub fn open_count(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).open.len()
    }

    fn save(&self, m: &BTreeMap<String, String>) -> Result<(), EngineError> {
        let mut o = Value::obj();
        for (k, d) in m {
            o = o.with(k, Value::str(d));
        }
        atomic_write(&self.root.join("SHARDS.json"), json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("shards", o)).as_bytes()).map_err(|e| EngineError::Storage(e.to_string()))
    }

    /// The engine of a scope. `create` adds the shard to the manifest when it does not exist yet.
    pub fn shard(&self, scope: &str, create: bool) -> Result<Option<Arc<Engine>>, EngineError> {
        if scope.is_empty() || scope.len() > 200 {
            return Err(EngineError::Invalid("scope must be 1-200 characters".into()));
        }
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = g.open.iter().position(|(s, _)| s == scope) {
            let e = g.open.remove(i);
            let eng = e.1.clone();
            g.open.push(e);
            return Ok(Some(eng));
        }
        let dir = match g.manifest.get(scope) {
            Some(d) => d.clone(),
            None if create => {
                let d = format!("{:016x}", fnv64(scope.as_bytes(), 11));
                if g.manifest.values().any(|x| *x == d) {
                    return Err(EngineError::Invalid("shard directory name collision; rename the scope".into()));
                }
                let mut m = g.manifest.clone();
                m.insert(scope.to_string(), d.clone());
                self.save(&m)?;
                g.manifest = m;
                d
            }
            None => return Ok(None),
        };
        let eng = Arc::new(Engine::open(&self.root.join("shards").join(&dir), self.cfg.clone())?);
        if g.open.len() >= self.max_open {
            g.open.remove(0); // closes the least recently used engine once its last user drops it
        }
        g.open.push((scope.to_string(), eng.clone()));
        Ok(Some(eng))
    }

    pub fn put(&self, scope: &str, r: NewRecord) -> Result<Stored, EngineError> {
        self.shard(scope, true)?.ok_or_else(|| EngineError::NotFound(scope.to_string()))?.put(r)
    }

    pub fn get(&self, scope: &str, id: &str) -> Result<Option<Record>, EngineError> {
        match self.shard(scope, false)? {
            Some(e) => e.get(id),
            None => Ok(None),
        }
    }

    /// Removes a whole scope: the manifest entry first (so it is gone even if the directory removal is interrupted),
    /// then the directory. Callers must have the user's authorization for this; it is irreversible.
    pub fn drop_scope(&self, scope: &str) -> Result<bool, EngineError> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(dir) = g.manifest.get(scope).cloned() else { return Ok(false) };
        let mut m = g.manifest.clone();
        m.remove(scope);
        self.save(&m)?;
        g.manifest = m;
        g.open.retain(|(s, _)| s != scope);
        std::fs::remove_dir_all(self.root.join("shards").join(dir)).map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(true)
    }

    /// Searches the given scopes (at most `max_fanout`; the rest are reported as skipped, never silently ignored) and
    /// merges by reciprocal-rank fusion. Each hit says which scope it came from in `src`-independent `ns`.
    pub fn search(&self, query: &str, scopes: &[String], limit: usize) -> Result<(Vec<Hit>, Vec<String>), EngineError> {
        let take = scopes.len().min(self.max_fanout);
        let skipped: Vec<String> = scopes[take..].to_vec();
        let mut fused: BTreeMap<String, (f64, Hit)> = BTreeMap::new();
        for sc in &scopes[..take] {
            let Some(e) = self.shard(sc, false)? else { continue };
            let mut sr = SearchRequest::new(query, &[sc.as_str()]);
            sr.limit = limit;
            if let Ok(resp) = hybrid::search(&e, &sr) {
                for (rank, h) in resp.hits.into_iter().enumerate() {
                    let key = format!("{}\u{1}{}", sc, h.id);
                    let add = 1.0 / (60.0 + rank as f64 + 1.0);
                    fused.entry(key).and_modify(|x| x.0 += add).or_insert((add, h));
                }
            }
        }
        let mut v: Vec<(f64, Hit)> = fused.into_values().collect();
        v.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.id.cmp(&b.1.id)));
        Ok((
            v.into_iter()
                .take(limit)
                .map(|(s, mut h)| {
                    h.rrf = s;
                    h
                })
                .collect(),
            skipped,
        ))
    }
}
