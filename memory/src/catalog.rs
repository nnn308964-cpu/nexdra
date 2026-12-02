//! Phase 2: the metadata catalog. A sorted key space (LSM style) that maps stable identifiers, versions, sources and
//! namespaces to journal addresses without scanning the journal. It is derived data: `rebuild` recreates it from the
//! journal, and `verify` proves every reference still points at a matching journal record.
//!
//! Layout: a bounded in-memory table (the newest keys) plus immutable sorted run files on disk. Each run has
//!  * the data file `run-N.run` (one `key TAB value` line per key, sorted),
//!  * a sparse index `run-N.sidx` (every 128th key with its data offset),
//!  * a Bloom filter `run-N.bloom`, and a small `run-N.meta` holding a top-level index (every 64th sparse entry).
//!
//! RAM per run is therefore about one key per 8192 stored keys plus its Bloom filter (kept on disk for big runs),
//! so the catalog does not have to fit in memory. Runs are published atomically through `CATALOG.json`.
//!
//! Key space (components escaped, joined with U+0001):
//!   i/<id>            latest version        v/<id>/<ver:012>   every version
//!   n/<ns>/<id>       namespace routing     s/<source>/<id>    source lookup
//!   g/o/<from>/<type>/<to>, g/i/<to>/<type>/<from>   relationship adjacency (see graph.rs)

use crate::store::{Addr, Entry, Op, Position, Store, HEADER};
use crate::util::{atomic_write, crc32_update, Bloom};
use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub const SEP: char = '\u{1}';
const DATA_BLOCK: usize = 128;
const INDEX_BLOCK: usize = 64;
const FORMAT: i64 = 1;

pub fn esc(s: &str) -> String {
    if s.is_empty() {
        return "%e".into();
    }
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => o.push_str("%25"),
            '\t' => o.push_str("%09"),
            '\n' => o.push_str("%0A"),
            '\r' => o.push_str("%0D"),
            ' ' => o.push_str("%20"),
            '\u{1}' => o.push_str("%01"),
            c => o.push(c),
        }
    }
    o
}

pub fn unesc(s: &str) -> String {
    if s == "%e" {
        return String::new();
    }
    s.replace("%20", " ").replace("%01", "\u{1}").replace("%0D", "\r").replace("%0A", "\n").replace("%09", "\t").replace("%25", "%")
}

pub fn key(parts: &[&str]) -> String {
    parts.iter().map(|p| esc(p)).collect::<Vec<_>>().join(&SEP.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Val {
    pub seq: u64,
    pub addr: Addr,
    pub ver: u64,
    pub del: bool,
    pub ns: String,
    pub src: String,
    pub aux: String,
}

impl Val {
    fn encode(&self) -> String {
        format!("{} {} {} {} {} {} {} {} {}", self.seq, self.addr.seg, self.addr.off, self.addr.len, self.ver, self.del as u8, esc(&self.ns), esc(&self.src), esc(&self.aux))
    }
    fn decode(s: &str) -> Option<Val> {
        let mut p = s.split(' ');
        let mut n = || p.next();
        Some(Val {
            seq: n()?.parse().ok()?,
            addr: Addr { seg: n()?.parse().ok()?, off: n()?.parse().ok()?, len: n()?.parse().ok()? },
            ver: n()?.parse().ok()?,
            del: n()? == "1",
            ns: unesc(n()?),
            src: unesc(n()?),
            aux: unesc(n()?),
        })
    }
}

#[derive(Clone, Debug)]
pub struct CatalogConfig {
    pub memtable_entries: usize,
    pub fanout: usize,
    /// Runs with more keys than this keep their Bloom filter on disk instead of in memory.
    pub bloom_in_memory_up_to: u64,
}

impl Default for CatalogConfig {
    fn default() -> Self {
        CatalogConfig { memtable_entries: 50_000, fanout: 4, bloom_in_memory_up_to: 1_000_000 }
    }
}

impl CatalogConfig {
    pub fn mobile() -> Self {
        CatalogConfig { memtable_entries: 5_000, fanout: 4, bloom_in_memory_up_to: 200_000 }
    }
}

struct Run {
    id: u64,
    level: u32,
    count: u64,
    top: Vec<(String, u64)>,
    bloom: Option<Bloom>,
    bloom_bits: u64,
    bloom_k: u32,
    dir: PathBuf,
}

impl Run {
    fn path(&self, ext: &str) -> PathBuf {
        self.dir.join(format!("run-{:08}.{}", self.id, ext))
    }

    fn may_contain(&self, k: &str) -> bool {
        if let Some(b) = &self.bloom {
            return b.may_contain(k.as_bytes());
        }
        // File-backed: read just the bytes the key hashes to.
        let n = self.bloom_bits;
        let (a, b) = (crate::util::fnv64(k.as_bytes(), 11), crate::util::fnv64(k.as_bytes(), 23) | 1);
        let Ok(mut f) = File::open(self.path("bloom")) else { return true };
        for i in 0..self.bloom_k as u64 {
            let p = a.wrapping_add(i.wrapping_mul(b)) % n;
            let mut byte = [0u8; 1];
            if f.seek(SeekFrom::Start(p / 8)).and_then(|_| f.read_exact(&mut byte)).is_err() {
                return true; // unreadable filter: fall through to the real lookup
            }
            if byte[0] & (1 << (p % 8)) == 0 {
                return false;
            }
        }
        true
    }

    /// Data offset of the block that may hold `target` (the last sparse entry <= target).
    fn seek(&self, target: &str) -> Result<u64, String> {
        let at = match self.top.partition_point(|(k, _)| k.as_str() <= target) {
            0 => return Ok(0),
            n => self.top[n - 1].1,
        };
        let mut f = BufReader::new(File::open(self.path("sidx")).map_err(|e| e.to_string())?);
        f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        let mut best = 0u64;
        let mut line = String::new();
        for _ in 0..=INDEX_BLOCK {
            line.clear();
            if f.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                break;
            }
            let (k, off) = line.trim_end_matches('\n').split_once('\t').ok_or("damaged sparse index")?;
            if k > target {
                break;
            }
            best = off.parse().map_err(|_| "damaged sparse index")?;
        }
        Ok(best)
    }

    fn lines_from(&self, off: u64) -> Result<RunIter, String> {
        let mut f = File::open(self.path("run")).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        Ok(RunIter { r: BufReader::with_capacity(1 << 15, f), line: String::new() })
    }

    fn get(&self, k: &str) -> Result<Option<Val>, String> {
        if !self.may_contain(k) {
            return Ok(None);
        }
        let mut it = self.lines_from(self.seek(k)?)?;
        while let Some((key, v)) = it.next_pair()? {
            if key == k {
                return Ok(Some(v));
            }
            if key.as_str() > k {
                break;
            }
        }
        Ok(None)
    }
}

struct RunIter {
    r: BufReader<File>,
    line: String,
}

impl RunIter {
    fn next_pair(&mut self) -> Result<Option<(String, Val)>, String> {
        self.line.clear();
        if self.r.read_line(&mut self.line).map_err(|e| e.to_string())? == 0 {
            return Ok(None);
        }
        let l = self.line.trim_end_matches('\n');
        let (k, v) = l.split_once('\t').ok_or("damaged catalog run")?;
        Ok(Some((k.to_string(), Val::decode(v).ok_or("damaged catalog value")?)))
    }
}

struct Inner {
    mem: BTreeMap<String, Val>,
    runs: Vec<Run>, // oldest first
    next_run: u64,
    flushed: Position,
    applied: Position,
}

pub struct Catalog {
    dir: PathBuf,
    cfg: CatalogConfig,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default, Clone)]
pub struct CatalogReport {
    pub rebuilt: bool,
    pub reason: String,
    pub replayed: u64,
    pub runs: usize,
    pub orphan_runs_removed: usize,
}

#[derive(Debug, Default, Clone)]
pub struct CatalogVerify {
    pub latest_records: u64,
    pub missing_references: Vec<String>,
    pub dangling_routes: Vec<String>,
    pub bad_runs: Vec<String>,
}

impl CatalogVerify {
    pub fn ok(&self) -> bool {
        self.missing_references.is_empty() && self.dangling_routes.is_empty() && self.bad_runs.is_empty()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn end_of(a: Addr, seq: u64) -> Position {
    Position { seg: a.seg, off: a.off + HEADER + a.len as u64, seq }
}

type Pairs = Box<dyn Iterator<Item = Result<(String, Val), String>>>;

impl Catalog {
    pub fn open(dir: &Path, store: &Store, cfg: CatalogConfig) -> Result<(Catalog, CatalogReport), String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut rep = CatalogReport::default();
        let mut inner = Inner { mem: BTreeMap::new(), runs: vec![], next_run: 1, flushed: Position { seg: 0, off: 0, seq: 0 }, applied: Position { seg: 0, off: 0, seq: 0 } };
        let loaded = Self::load_manifest(dir, &cfg);
        let mut start: Option<Position> = None;
        match loaded {
            Ok(Some((runs, next, ck))) => {
                inner.runs = runs;
                inner.next_run = next;
                inner.flushed = ck;
                inner.applied = ck;
                start = (ck.seq > 0).then_some(ck);
                // Quick structural check: a damaged run file triggers a rebuild instead of wrong answers.
                for r in &inner.runs {
                    if let Err(e) = r.lines_from(0).and_then(|mut i| i.next_pair().map(|_| ())) {
                        rep.rebuilt = true;
                        rep.reason = format!("run {} unreadable: {}", r.id, e);
                    }
                }
            }
            Ok(None) => {
                rep.rebuilt = store.position().seq > 0;
                rep.reason = "no catalog yet".into();
            }
            Err(e) => {
                rep.rebuilt = true;
                rep.reason = e;
            }
        }
        if rep.rebuilt {
            inner.runs.clear();
            inner.mem.clear();
            start = None;
            inner.flushed = Position { seg: 0, off: 0, seq: 0 };
        }
        // Remove run files that the manifest does not list (a crash between writing a run and publishing it).
        let live: Vec<u64> = inner.runs.iter().map(|r| r.id).collect();
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if let Some(id) = n.strip_prefix("run-").and_then(|r| r.split('.').next()).and_then(|i| i.parse::<u64>().ok()) {
                    if !live.contains(&id) {
                        let _ = fs::remove_file(e.path());
                        rep.orphan_runs_removed += 1;
                    }
                }
            }
        }
        let cat = Catalog { dir: dir.to_path_buf(), cfg, inner: Mutex::new(inner) };
        // Catch up: apply every journal record newer than the checkpoint.
        let mut n = 0u64;
        let mut err: Option<String> = None;
        store.replay(start, &mut |a, e| {
            if err.is_none() {
                if let Err(x) = cat.apply(&e, a) {
                    err = Some(x);
                }
                n += 1;
            }
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        rep.replayed = n;
        rep.runs = lock(&cat.inner).runs.len();
        Ok((cat, rep))
    }

    #[allow(clippy::type_complexity)]
    fn load_manifest(dir: &Path, cfg: &CatalogConfig) -> Result<Option<(Vec<Run>, u64, Position)>, String> {
        let p = dir.join("CATALOG.json");
        let Ok(text) = fs::read_to_string(&p) else { return Ok(None) };
        let v = json::parse(&text).map_err(|_| "CATALOG.json is not valid".to_string())?;
        let want = v.get("checksum").and_then(|c| c.as_i64()).ok_or("CATALOG.json has no checksum")? as u32;
        let mut o = v.as_object().cloned().ok_or("CATALOG.json is not an object")?;
        o.remove("checksum");
        if crate::util::crc32(json::to_string(&Value::Obj(o)).as_bytes()) != want {
            return Err("CATALOG.json failed its checksum".into());
        }
        if v.get("format").and_then(|f| f.as_i64()) != Some(FORMAT) {
            return Err("catalog format changed".into());
        }
        let ck = v.get("checkpoint").ok_or("no checkpoint")?;
        let pos = Position {
            seg: ck.get("seg").and_then(|x| x.as_i64()).unwrap_or(0) as u32,
            off: ck.get("off").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
            seq: ck.get("seq").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
        };
        let mut runs = vec![];
        for r in v.get("runs").and_then(|r| r.as_array()).ok_or("no runs")? {
            let id = r.get("id").and_then(|x| x.as_i64()).ok_or("bad run")? as u64;
            let meta_p = dir.join(format!("run-{:08}.meta", id));
            let m = json::parse(&fs::read_to_string(&meta_p).map_err(|e| format!("run {} meta: {}", id, e))?).map_err(|_| format!("run {} meta damaged", id))?;
            let count = m.get("count").and_then(|x| x.as_i64()).unwrap_or(0) as u64;
            let top: Vec<(String, u64)> =
                m.get("top").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|e| Some((e.get("k")?.as_str()?.to_string(), e.get("o")?.as_i64()? as u64))).collect()).unwrap_or_default();
            let bloom_bits = m.get("bloom_bits").and_then(|x| x.as_i64()).unwrap_or(8) as u64;
            let bloom_k = m.get("bloom_k").and_then(|x| x.as_i64()).unwrap_or(7) as u32;
            let bloom = if count <= cfg.bloom_in_memory_up_to {
                let bytes = fs::read(dir.join(format!("run-{:08}.bloom", id))).map_err(|e| format!("run {} bloom: {}", id, e))?;
                Bloom::from_hex(&format!("{}:{}", bloom_k, crate::util::hex(&bytes)))
            } else {
                None
            };
            runs.push(Run { id, level: r.get("level").and_then(|x| x.as_i64()).unwrap_or(0) as u32, count, top, bloom, bloom_bits, bloom_k, dir: dir.to_path_buf() });
        }
        let next = v.get("next_run").and_then(|x| x.as_i64()).unwrap_or(1) as u64;
        Ok(Some((runs, next, pos)))
    }

    fn publish(&self, g: &Inner) -> Result<(), String> {
        let runs: Vec<Value> = g.runs.iter().map(|r| Value::obj().with("id", Value::Num(r.id as f64)).with("level", Value::Num(r.level as f64)).with("count", Value::Num(r.count as f64))).collect();
        let body = Value::obj()
            .with("format", Value::Num(FORMAT as f64))
            .with("next_run", Value::Num(g.next_run as f64))
            .with("runs", Value::Arr(runs))
            .with("checkpoint", Value::obj().with("seg", Value::Num(g.flushed.seg as f64)).with("off", Value::Num(g.flushed.off as f64)).with("seq", Value::Num(g.flushed.seq as f64)));
        let c = crate::util::crc32(json::to_string(&body).as_bytes());
        atomic_write(&self.dir.join("CATALOG.json"), json::to_string(&body.with("checksum", Value::Num(c as f64))).as_bytes()).map_err(|e| e.to_string())
    }

    fn lookup(&self, g: &Inner, k: &str) -> Result<Option<Val>, String> {
        if let Some(v) = g.mem.get(k) {
            return Ok(Some(v.clone()));
        }
        for r in g.runs.iter().rev() {
            if let Some(v) = r.get(k)? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }

    /// Records one journal entry. Idempotent for a given sequence number.
    pub fn apply(&self, e: &Entry, a: Addr) -> Result<(), String> {
        let mut g = lock(&self.inner);
        if e.seq <= g.applied.seq && g.applied.seq > 0 {
            return Ok(()); // already known (checkpoint overlap)
        }
        let del = e.op == Op::Del;
        let ik = key(&["i", &e.id]);
        let prev = self.lookup(&g, &ik)?.filter(|p| !p.del);
        let v = Val { seq: e.seq, addr: a, ver: e.ver, del, ns: e.ns.clone(), src: e.src.clone(), aux: e.kind.clone() };
        // Routes of the previous version that no longer apply are removed.
        if let Some(p) = &prev {
            let tomb = |ns_key: String, mem: &mut BTreeMap<String, Val>| {
                mem.insert(ns_key, Val { del: true, seq: e.seq, ..p.clone() });
            };
            if del || p.ns != e.ns {
                tomb(key(&["n", &p.ns, &e.id]), &mut g.mem);
            }
            if !p.src.is_empty() && (del || p.src != e.src) {
                tomb(key(&["s", &p.src, &e.id]), &mut g.mem);
            }
        }
        g.mem.insert(ik, v.clone());
        g.mem.insert(key(&["v", &e.id, &format!("{:012}", e.ver)]), v.clone());
        if !del {
            g.mem.insert(key(&["n", &e.ns, &e.id]), v.clone());
            if !e.src.is_empty() {
                g.mem.insert(key(&["s", &e.src, &e.id]), v.clone());
            }
        }
        if e.kind == "rel" {
            // Adjacency in both directions, derived from the relationship record so a rebuild restores it.
            if let (Some(f), Some(t), Some(ty)) = (e.body.get("from").and_then(|x| x.as_str()), e.body.get("to").and_then(|x| x.as_str()), e.body.get("type").and_then(|x| x.as_str())) {
                let conf = e.body.get("confidence").and_then(crate::util::as_f64).unwrap_or(1.0);
                let ev = Val { aux: format!("{}", conf), ..v.clone() };
                g.mem.insert(key(&["g", "o", f, ty, t]), ev.clone());
                g.mem.insert(key(&["g", "i", t, ty, f]), ev);
            }
        }
        g.applied = end_of(a, e.seq);
        if g.mem.len() >= self.cfg.memtable_entries {
            self.flush_locked(&mut g)?;
        }
        Ok(())
    }

    /// Sets or removes a free-form key (used by the relationship index).
    pub fn put_raw(&self, k: String, v: Val) -> Result<(), String> {
        let mut g = lock(&self.inner);
        g.mem.insert(k, v);
        if g.mem.len() >= self.cfg.memtable_entries {
            self.flush_locked(&mut g)?;
        }
        Ok(())
    }

    pub fn get_raw(&self, k: &str) -> Result<Option<Val>, String> {
        let g = lock(&self.inner);
        Ok(self.lookup(&g, k)?.filter(|v| !v.del))
    }

    pub fn latest(&self, id: &str) -> Result<Option<Val>, String> {
        self.get_raw(&key(&["i", id]))
    }

    pub fn version(&self, id: &str, ver: u64) -> Result<Option<Val>, String> {
        let g = lock(&self.inner);
        self.lookup(&g, &key(&["v", id, &format!("{:012}", ver)]))
    }

    pub fn versions(&self, id: &str) -> Result<Vec<Val>, String> {
        let prefix = format!("{}{}", key(&["v", id]), SEP);
        Ok(self.scan_inner(&prefix, None, usize::MAX, true)?.into_iter().map(|(_, v)| v).collect())
    }

    /// Records whose key starts with `prefix`, in key order, newest value per key, tombstones removed.
    /// `after` continues a previous page (exclusive).
    pub fn scan(&self, prefix: &str, after: Option<&str>, limit: usize) -> Result<Vec<(String, Val)>, String> {
        self.scan_inner(prefix, after, limit, false)
    }

    fn scan_inner(&self, prefix: &str, after: Option<&str>, limit: usize, with_deleted: bool) -> Result<Vec<(String, Val)>, String> {
        let g = lock(&self.inner);
        let start: String = match after {
            Some(a) if a >= prefix => format!("{}\u{0}", a),
            _ => prefix.to_string(),
        };
        let mut sources: Vec<Pairs> = vec![];
        let mem: Vec<(String, Val)> = g.mem.range(start.clone()..).take_while(|(k, _)| k.starts_with(prefix)).take(limit.saturating_add(1).min(1 << 20)).map(|(k, v)| (k.clone(), v.clone())).collect();
        sources.push(Box::new(mem.into_iter().map(Ok)));
        for r in g.runs.iter() {
            let off = r.seek(&start)?;
            let mut it = r.lines_from(off)?;
            let (st, pre) = (start.clone(), prefix.to_string());
            sources.push(Box::new(std::iter::from_fn(move || loop {
                match it.next_pair() {
                    Ok(Some((k, v))) => {
                        if k < st {
                            continue;
                        }
                        if !k.starts_with(&pre) {
                            return None;
                        }
                        return Some(Ok((k, v)));
                    }
                    Ok(None) => return None,
                    Err(e) => return Some(Err(e)),
                }
            })));
        }
        let mut heads: Vec<Option<(String, Val)>> = vec![];
        for s in sources.iter_mut() {
            heads.push(s.next().transpose()?);
        }
        let mut out = vec![];
        while out.len() < limit {
            let Some(min) = heads.iter().flatten().map(|(k, _)| k.clone()).min() else { break };
            let mut best: Option<Val> = None;
            for (i, h) in heads.iter_mut().enumerate() {
                if h.as_ref().map(|(k, _)| *k == min).unwrap_or(false) {
                    let (_, v) = h.take().unwrap();
                    if best.as_ref().map(|b| v.seq >= b.seq).unwrap_or(true) {
                        best = Some(v);
                    }
                    *h = sources[i].next().transpose()?;
                }
            }
            if let Some(b) = best.filter(|b| with_deleted || !b.del) {
                out.push((min, b));
            }
        }
        Ok(out)
    }

    pub fn in_namespace(&self, ns: &str, after: Option<&str>, limit: usize) -> Result<Vec<(String, Val)>, String> {
        self.scan(&format!("{}{}", key(&["n", ns]), SEP), after, limit)
    }

    pub fn by_source(&self, src: &str, limit: usize) -> Result<Vec<(String, Val)>, String> {
        self.scan(&format!("{}{}", key(&["s", src]), SEP), None, limit)
    }

    pub fn applied(&self) -> Position {
        lock(&self.inner).applied
    }

    pub fn run_count(&self) -> usize {
        lock(&self.inner).runs.len()
    }

    pub fn memtable_len(&self) -> usize {
        lock(&self.inner).mem.len()
    }

    pub fn flush(&self) -> Result<(), String> {
        let mut g = lock(&self.inner);
        self.flush_locked(&mut g)
    }

    fn flush_locked(&self, g: &mut Inner) -> Result<(), String> {
        if g.mem.is_empty() {
            return Ok(());
        }
        let id = g.next_run;
        g.next_run += 1;
        let items: Vec<(String, Val)> = std::mem::take(&mut g.mem).into_iter().collect();
        let n = items.len() as u64;
        let run = self.write_run(id, 0, n, &mut items.into_iter().map(Ok))?;
        g.runs.push(run);
        g.flushed = g.applied;
        self.publish(g)?;
        self.compact_locked(g)
    }

    fn write_run(&self, id: u64, level: u32, expected: u64, it: &mut dyn Iterator<Item = Result<(String, Val), String>>) -> Result<Run, String> {
        let base = self.dir.join(format!("run-{:08}", id));
        let io = |e: std::io::Error| e.to_string();
        let mut data = std::io::BufWriter::new(File::create(base.with_extension("run")).map_err(io)?);
        let mut sidx = std::io::BufWriter::new(File::create(base.with_extension("sidx")).map_err(io)?);
        let mut bloom = Bloom::with_capacity(expected as usize);
        let mut top: Vec<(String, u64)> = vec![];
        let (mut off, mut soff, mut count, mut sidx_n) = (0u64, 0u64, 0u64, 0usize);
        let mut last: Option<String> = None;
        let mut crc = 0u32;
        for item in it {
            let (k, v) = item?;
            if last.as_ref().map(|l| *l >= k).unwrap_or(false) {
                return Err("catalog run input is not strictly sorted".into());
            }
            let line = format!("{}\t{}\n", k, v.encode());
            if count % DATA_BLOCK as u64 == 0 {
                let s = format!("{}\t{}\n", k, off);
                if sidx_n % INDEX_BLOCK == 0 {
                    top.push((k.clone(), soff));
                }
                sidx.write_all(s.as_bytes()).map_err(io)?;
                soff += s.len() as u64;
                sidx_n += 1;
            }
            data.write_all(line.as_bytes()).map_err(io)?;
            crc = crc32_update(crc, line.as_bytes());
            off += line.len() as u64;
            bloom.add(k.as_bytes());
            last = Some(k);
            count += 1;
        }
        data.flush().map_err(io)?;
        data.get_ref().sync_all().map_err(io)?;
        sidx.flush().map_err(io)?;
        sidx.get_ref().sync_all().map_err(io)?;
        let hex = bloom.to_hex();
        let (k, h) = hex.split_once(':').unwrap();
        let bytes: Vec<u8> = (0..h.len() / 2).map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap()).collect();
        fs::write(base.with_extension("bloom"), &bytes).map_err(io)?;
        let meta = Value::obj()
            .with("count", Value::Num(count as f64))
            .with("crc", Value::Num(crc as f64))
            .with("bytes", Value::Num(off as f64))
            .with("bloom_bits", Value::Num((bytes.len() * 8) as f64))
            .with("bloom_k", Value::Num(k.parse::<f64>().unwrap_or(7.0)))
            .with("top", Value::Arr(top.iter().map(|(k, o)| Value::obj().with("k", Value::str(k)).with("o", Value::Num(*o as f64))).collect()));
        atomic_write(&base.with_extension("meta"), json::to_string(&meta).as_bytes()).map_err(io)?;
        let in_mem = count <= self.cfg.bloom_in_memory_up_to;
        Ok(Run { id, level, count, top, bloom: in_mem.then_some(bloom), bloom_bits: (bytes.len() * 8) as u64, bloom_k: k.parse().unwrap_or(7), dir: self.dir.clone() })
    }

    fn compact_locked(&self, g: &mut Inner) -> Result<(), String> {
        loop {
            // The oldest level that has `fanout` runs is merged into one run of the next level.
            let mut level_of: Option<u32> = None;
            for l in 0..32u32 {
                if g.runs.iter().filter(|r| r.level == l).count() >= self.cfg.fanout {
                    level_of = Some(l);
                    break;
                }
            }
            let Some(l) = level_of else { return Ok(()) };
            self.merge_level(g, l)?;
        }
    }

    fn merge_level(&self, g: &mut Inner, level: u32) -> Result<(), String> {
        let idx: Vec<usize> = g.runs.iter().enumerate().filter(|(_, r)| r.level == level).map(|(i, _)| i).collect();
        let total: u64 = idx.iter().map(|i| g.runs[*i].count).sum();
        let id = g.next_run;
        g.next_run += 1;
        let mut its: Vec<RunIter> = vec![];
        for i in &idx {
            its.push(g.runs[*i].lines_from(0)?);
        }
        let mut heads: Vec<Option<(String, Val)>> = vec![];
        for it in its.iter_mut() {
            heads.push(it.next_pair()?);
        }
        let mut merged = std::iter::from_fn(|| {
            let min = heads.iter().flatten().map(|(k, _)| k.clone()).min()?;
            let mut best: Option<Val> = None;
            for (i, h) in heads.iter_mut().enumerate() {
                if h.as_ref().map(|(k, _)| *k == min).unwrap_or(false) {
                    let (_, v) = h.take().unwrap();
                    if best.as_ref().map(|b| v.seq >= b.seq).unwrap_or(true) {
                        best = Some(v);
                    }
                    match its[i].next_pair() {
                        Ok(n) => *h = n,
                        Err(e) => return Some(Err(e)),
                    }
                }
            }
            Some(Ok((min, best.unwrap())))
        });
        let run = self.write_run(id, level + 1, total, &mut merged)?;
        let old: Vec<u64> = idx.iter().map(|i| g.runs[*i].id).collect();
        // Replace the merged group by the new run at the position of the newest one (age order stays valid).
        let pos = *idx.last().unwrap();
        g.runs.insert(pos + 1, run);
        g.runs.retain(|r| !old.contains(&r.id));
        self.publish(g)?;
        for id in old {
            for ext in ["run", "sidx", "bloom", "meta"] {
                let _ = fs::remove_file(self.dir.join(format!("run-{:08}.{}", id, ext)));
            }
        }
        Ok(())
    }

    /// Merges every run into one (use after bulk loads or deletes).
    pub fn compact_all(&self) -> Result<(), String> {
        let mut g = lock(&self.inner);
        self.flush_locked(&mut g)?;
        while g.runs.len() > 1 {
            let lowest = g.runs.iter().map(|r| r.level).min().unwrap_or(0);
            let same = g.runs.iter().filter(|r| r.level == lowest).count();
            if same < 2 {
                // Promote by merging the two oldest regardless of level.
                let l = g.runs[0].level;
                for r in g.runs.iter_mut().take(2) {
                    r.level = l;
                }
            }
            let lv = if same >= 2 { lowest } else { g.runs[0].level };
            self.merge_level(&mut g, lv)?;
        }
        Ok(())
    }

    /// Throws away the catalog and recreates it from the journal.
    pub fn rebuild(dir: &Path, store: &Store, cfg: CatalogConfig) -> Result<(Catalog, CatalogReport), String> {
        if dir.exists() {
            fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let (c, mut r) = Catalog::open(dir, store, cfg)?;
        c.flush()?;
        r.rebuilt = true;
        r.reason = "rebuilt from the journal".into();
        Ok((c, r))
    }

    /// Checks every latest-version reference against the journal and every route against its latest record.
    pub fn verify(&self, store: &Store) -> Result<CatalogVerify, String> {
        let mut v = CatalogVerify::default();
        {
            let g = lock(&self.inner);
            for r in &g.runs {
                let meta = json::parse(&fs::read_to_string(r.path("meta")).map_err(|e| e.to_string())?).map_err(|_| "meta".to_string())?;
                let want = meta.get("crc").and_then(|c| c.as_i64()).unwrap_or(-1);
                let mut f = File::open(r.path("run")).map_err(|e| e.to_string())?;
                let (mut crc, mut buf) = (0u32, vec![0u8; 1 << 16]);
                loop {
                    let n = f.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    crc = crc32_update(crc, &buf[..n]);
                }
                if crc as i64 != want {
                    v.bad_runs.push(format!("run {} fails its checksum", r.id));
                }
            }
        }
        if !v.bad_runs.is_empty() {
            return Ok(v);
        }
        let mut after: Option<String> = None;
        loop {
            let page = self.scan(&format!("i{}", SEP), after.as_deref(), 500)?;
            let done = page.len() < 500;
            for (k, val) in &page {
                v.latest_records += 1;
                match store.read(val.addr) {
                    Ok(e) if e.seq == val.seq && e.ver == val.ver && key(&["i", &e.id]) == *k => {}
                    Ok(_) => v.missing_references.push(format!("{} points at a different record", unesc(k))),
                    Err(e) => v.missing_references.push(format!("{}: {}", k.replace(SEP, "/"), e)),
                }
                if !val.src.is_empty() {
                    let id = k.rsplit(SEP).next().unwrap_or("");
                    if self.get_raw(&key(&["s", &val.src, &unesc(id)]))?.is_none() {
                        v.dangling_routes.push(format!("source route of {} is missing", unesc(id)));
                    }
                }
                if v.missing_references.len() > 50 {
                    return Ok(v);
                }
            }
            after = page.last().map(|(k, _)| k.clone());
            if done || after.is_none() {
                break;
            }
        }
        // Routes whose record has since moved or gone away.
        let mut after: Option<String> = None;
        loop {
            let pre = format!("n{}", SEP);
            let page = self.scan(&pre, after.as_deref(), 500)?;
            let done = page.len() < 500;
            for (k, val) in &page {
                let id = unesc(k.rsplit(SEP).next().unwrap_or(""));
                match self.latest(&id)? {
                    Some(l) if l.seq == val.seq => {}
                    _ => v.dangling_routes.push(format!("route {} points at an old or deleted record", k.replace(SEP, "/"))),
                }
            }
            after = page.last().map(|(k, _)| k.clone());
            if done || after.is_none() {
                break;
            }
        }
        Ok(v)
    }

    pub fn disk_bytes(&self) -> u64 {
        fs::read_dir(&self.dir).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewEntry, Profile};
    use crate::util::tmp_dir;

    fn put(s: &Store, c: &Catalog, id: &str, ns: &str, src: &str, ver: u64, op: Op) {
        let r = s.append(NewEntry { id: id.into(), ns: ns.into(), kind: "note".into(), ver, op, src: src.into(), body: Value::obj().with("n", Value::Num(ver as f64)) }).unwrap();
        c.apply(&s.read(r.addr).unwrap(), r.addr).unwrap();
    }

    fn small() -> CatalogConfig {
        CatalogConfig { memtable_entries: 60, fanout: 3, bloom_in_memory_up_to: 50 }
    }

    #[test]
    fn exact_version_source_and_namespace_lookups_work_across_runs_and_survive_reopen_and_rebuild() {
        let d = tmp_dir("cat");
        let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
        let (c, _) = Catalog::open(&d.join("c"), &s, small()).unwrap();
        for i in 0..400 {
            put(&s, &c, &format!("rec-{:04}", i), if i % 2 == 0 { "project:a" } else { "project:b" }, &format!("conv:{}", i % 7), 1, Op::Put);
        }
        put(&s, &c, "rec-0010", "project:a", "conv:3", 2, Op::Put);
        put(&s, &c, "rec-0011", "project:b", "conv:4", 2, Op::Put);
        put(&s, &c, "rec-0012", "project:a", "conv:5", 3, Op::Del);
        put(&s, &c, "rec-0013", "project:a", "conv:6", 2, Op::Put); // moves from project:b to project:a
        assert!(c.run_count() >= 1 && c.run_count() < 8, "tiered compaction bounds the runs: {}", c.run_count());
        let check = |c: &Catalog| {
            assert_eq!(c.latest("rec-0010").unwrap().unwrap().ver, 2);
            assert_eq!(c.version("rec-0010", 1).unwrap().unwrap().ver, 1, "history is kept");
            assert_eq!(c.versions("rec-0010").unwrap().len(), 2);
            assert!(c.latest("rec-0012").unwrap().is_none(), "deleted");
            assert_eq!(c.versions("rec-0012").unwrap().len(), 2, "deleted records keep their history");
            assert!(c.latest("nope").unwrap().is_none());
            let a: Vec<String> = c.in_namespace("project:a", None, usize::MAX).unwrap().into_iter().map(|(k, _)| unesc(k.rsplit(SEP).next().unwrap())).collect();
            assert_eq!(a.len(), 200 - 1 + 1, "200 even ids, minus deleted 0012, plus moved 0013");
            assert!(a.contains(&"rec-0013".to_string()) && !a.contains(&"rec-0012".to_string()));
            let b = c.in_namespace("project:b", None, usize::MAX).unwrap();
            assert_eq!(b.len(), 200 - 1);
            let src = c.by_source("conv:3", usize::MAX).unwrap();
            assert!(src.iter().any(|(k, _)| k.ends_with("rec-0010")));
            assert!(c.by_source("conv:5", usize::MAX).unwrap().iter().all(|(k, _)| !k.ends_with("rec-0012")), "deleted record leaves the source route");
        };
        check(&c);
        let page1 = c.in_namespace("project:a", None, 10).unwrap();
        let page2 = c.in_namespace("project:a", Some(&page1[9].0), 10).unwrap();
        assert_eq!(page1.len() + page2.len(), 20);
        assert!(page1[9].0 < page2[0].0);
        drop(c);
        let (c, rep) = Catalog::open(&d.join("c"), &s, small()).unwrap();
        assert!(!rep.rebuilt, "{:?}", rep);
        check(&c);
        let (c2, rep2) = Catalog::rebuild(&d.join("c"), &s, small()).unwrap_or_else(|_| panic!("rebuild"));
        drop(c);
        assert!(rep2.rebuilt);
        check(&c2);
        assert!(c2.verify(&s).unwrap().ok());
    }

    #[test]
    fn a_damaged_manifest_or_run_is_rebuilt_from_the_journal_and_a_flipped_byte_is_reported() {
        let d = tmp_dir("catdmg");
        let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
        {
            let (c, _) = Catalog::open(&d.join("c"), &s, small()).unwrap();
            for i in 0..200 {
                put(&s, &c, &format!("r{:03}", i), "g", "", 1, Op::Put);
            }
            c.flush().unwrap();
            // Flip a byte in the middle of a run: the checksum catches it.
            let run = fs::read_dir(d.join("c")).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().map(|e| e == "run").unwrap_or(false)).unwrap();
            let mut data = fs::read(&run).unwrap();
            let m = data.len() / 2;
            data[m] ^= 0x55;
            fs::write(&run, data).unwrap();
            assert!(!c.verify(&s).unwrap().bad_runs.is_empty());
        }
        fs::write(d.join("c").join("CATALOG.json"), "garbage").unwrap();
        let (c, rep) = Catalog::open(&d.join("c"), &s, small()).unwrap();
        assert!(rep.rebuilt, "{:?}", rep);
        assert_eq!(c.latest("r150").unwrap().unwrap().ver, 1);
        assert!(c.verify(&s).unwrap().ok());
    }

    #[test]
    fn a_reference_to_a_missing_or_changed_journal_record_is_detected() {
        let d = tmp_dir("catref");
        let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
        let (c, _) = Catalog::open(&d.join("c"), &s, small()).unwrap();
        for i in 0..5 {
            put(&s, &c, &format!("r{}", i), "g", "x", 1, Op::Put);
        }
        let victim = c.latest("r2").unwrap().unwrap().addr;
        let p = d.join("s").join("journal").join("seg-00000001.log");
        let mut data = fs::read(&p).unwrap();
        data[(victim.off + crate::store::HEADER + 3) as usize] ^= 0xFF;
        fs::write(&p, data).unwrap();
        let v = c.verify(&s).unwrap();
        assert_eq!(v.missing_references.len(), 1, "{:?}", v);
        assert!(v.missing_references[0].contains("r2"));
    }

    #[test]
    fn keys_with_awkward_characters_round_trip() {
        let d = tmp_dir("catesc");
        let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
        let (c, _) = Catalog::open(&d.join("c"), &s, small()).unwrap();
        let weird = "a b\tc\nd%e\u{1}f مرحبا";
        put(&s, &c, weird, "ns with space", "src\tx", 1, Op::Put);
        c.flush().unwrap();
        assert_eq!(c.latest(weird).unwrap().unwrap().ns, "ns with space");
        assert_eq!(c.in_namespace("ns with space", None, 5).unwrap().len(), 1);
    }

    #[test]
    fn offsets_beyond_4_gib_survive_flush_and_reopen() {
        let dir = tmp_dir("bigoff");
        let s = Store::open(&dir.join("s"), Profile::standard()).unwrap();
        let (c, _) = Catalog::open(&dir.join("c"), &s, small()).unwrap();
        let big = 5_000_000_000u64 + 12_345;
        c.put_raw("n\u{1}x\u{1}big".into(), Val { seq: 1, addr: crate::store::Addr { seg: 7, off: big, len: 100 }, ver: 1, del: false, ns: "x".into(), src: "s".into(), aux: "".into() }).unwrap();
        c.flush().unwrap();
        drop(c);
        let (c2, _) = Catalog::open(&dir.join("c"), &s, small()).unwrap();
        let v = c2.get_raw("n\u{1}x\u{1}big").unwrap().expect("entry survives");
        assert_eq!((v.addr.seg, v.addr.off, v.addr.len), (7, big, 100));
    }
}
