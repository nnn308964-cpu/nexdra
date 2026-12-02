//! Phase 5: chunking, embedding management, versioned vector storage, an approximate (IVF) index, the sparse interface
//! and retryable embedding jobs.
//!
//! Honest scope: Nexdra ships one offline embedder (`HashingEmbedder`, character n-gram hashing). It finds spelling,
//! inflection and shared-sub-word similarity, NOT meaning. Retrieval by meaning with different wording needs a real
//! embedding model supplied through the `Embedder` trait (see `FnEmbedder`); everything downstream (storage,
//! versions, migration, retries, search, provenance) is model independent and tested with a deterministic stand-in
//! model. No provider is wired in by default.
//!
//! Storage: one directory per model version, `vec/<model>/vectors.bin`, an append-only file of fixed-size records
//! (journal sequence, journal address, int8 quantised vector with a per-vector scale). It is read by streaming or
//! by record index, never loaded whole. An optional IVF index (k-means centroids + inverted lists of record numbers)
//! limits a query to a few lists; records added after the index was built are scanned directly.

use crate::analysis;
use crate::lexical::text_of;
use crate::store::{Addr, Entry, Store};
use crate::util::{atomic_write, fnv64, now_ms, Rng};
use nexdra_kernel::json::{self, Value};
use std::collections::BinaryHeap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const MAGIC: &[u8; 4] = b"NXV1";
const FILE_HEADER: u64 = 16;

// ---------------------------------------------------------------- chunking

#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub index: usize,
    /// Byte range of the chunk inside the source text (provenance: the original can be re-read at this range).
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Splits text at paragraph, then sentence, then word boundaries into chunks of at most `max_chars` characters,
/// each starting `overlap` characters before the previous one ended (when the boundary allows it).
pub fn chunk(text: &str, max_chars: usize, overlap: usize) -> Vec<Chunk> {
    let max_chars = max_chars.max(40);
    let overlap = overlap.min(max_chars / 2);
    let idx: Vec<(usize, char)> = text.char_indices().collect();
    let n = idx.len();
    let byte = |i: usize| if i >= n { text.len() } else { idx[i].0 };
    let mut out = vec![];
    let mut start = 0usize;
    while start < n {
        let hard = (start + max_chars).min(n);
        let mut end = hard;
        if hard < n {
            // Prefer a paragraph break, then a sentence end, then whitespace, within the back half of the window.
            let lo = start + max_chars / 2;
            let find = |pred: &dyn Fn(usize) -> bool| (lo..hard).rev().find(|i| pred(*i));
            let para = find(&|i| idx[i].1 == '\n' && i > 0 && idx[i - 1].1 == '\n');
            let sent = find(&|i| matches!(idx[i].1, '.' | '!' | '?' | '؟' | '。') && i + 1 < n && idx[i + 1].1.is_whitespace());
            let ws = find(&|i| idx[i].1.is_whitespace());
            end = para.map(|i| i + 1).or(sent.map(|i| i + 1)).or(ws.map(|i| i + 1)).unwrap_or(hard);
        }
        let (s, e) = (byte(start), byte(end));
        let piece = &text[s..e];
        if !piece.trim().is_empty() {
            out.push(Chunk { index: out.len(), start: s, end: e, text: piece.trim().to_string() });
        }
        if end >= n {
            break;
        }
        let next = end.saturating_sub(overlap);
        start = if next > start { next } else { end };
    }
    out
}

// ---------------------------------------------------------------- embedders

pub trait Embedder: Send + Sync {
    /// Versioned model identifier, e.g. `hash-ngram@1`. A new version gets its own vector store.
    fn model(&self) -> &str;
    fn dim(&self) -> usize;
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
}

pub fn normalize_vec(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

/// Offline feature-hashing embedder over normalised words and their character 3-5-grams (see the module note).
pub struct HashingEmbedder {
    dim: usize,
    name: String,
}

impl HashingEmbedder {
    pub fn new(dim: usize) -> HashingEmbedder {
        HashingEmbedder { dim, name: format!("hash-ngram@1-{}", dim) }
    }
}

impl Embedder for HashingEmbedder {
    fn model(&self) -> &str {
        &self.name
    }
    fn dim(&self) -> usize {
        self.dim
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(texts
            .iter()
            .map(|t| {
                let mut v = vec![0f32; self.dim];
                for tok in analysis::analyze(t) {
                    let w = format!("<{}>", tok.term);
                    let chars: Vec<char> = w.chars().collect();
                    let mut add = |s: &str, weight: f32| {
                        let h = fnv64(s.as_bytes(), 7);
                        let sign = if (h >> 63) & 1 == 0 { 1.0 } else { -1.0 };
                        v[(h % self.dim as u64) as usize] += sign * weight;
                    };
                    add(&w, 2.0);
                    for n in 3..=5usize {
                        if chars.len() >= n {
                            for i in 0..=(chars.len() - n) {
                                add(&chars[i..i + n].iter().collect::<String>(), 1.0);
                            }
                        }
                    }
                }
                normalize_vec(&mut v);
                v
            })
            .collect())
    }
}

/// Adapter for a provider-backed embedding function (HTTP model, local runtime...).
pub struct FnEmbedder<F: Fn(&[String]) -> Result<Vec<Vec<f32>>, String> + Send + Sync> {
    pub name: String,
    pub dim: usize,
    pub f: F,
}

impl<F: Fn(&[String]) -> Result<Vec<Vec<f32>>, String> + Send + Sync> Embedder for FnEmbedder<F> {
    fn model(&self) -> &str {
        &self.name
    }
    fn dim(&self) -> usize {
        self.dim
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut v = (self.f)(texts)?;
        if v.len() != texts.len() || v.iter().any(|x| x.len() != self.dim) {
            return Err("embedding provider returned vectors of the wrong number or size".into());
        }
        v.iter_mut().for_each(|x| normalize_vec(x));
        Ok(v)
    }
}

// ---------------------------------------------------------------- sparse interface

/// Learned or lexical sparse representation: (term, weight) pairs. No learned sparse model ships with Nexdra;
/// `LexicalSparse` is the default and is what the hybrid planner uses when none is supplied.
pub trait SparseEncoder: Send + Sync {
    fn model(&self) -> &str;
    fn encode(&self, text: &str) -> Vec<(String, f32)>;
}

pub struct LexicalSparse;

impl SparseEncoder for LexicalSparse {
    fn model(&self) -> &str {
        "lexical-tf@1"
    }
    fn encode(&self, text: &str) -> Vec<(String, f32)> {
        let mut m: std::collections::BTreeMap<String, f32> = Default::default();
        for t in analysis::analyze(text) {
            *m.entry(t.term).or_insert(0.0) += 1.0;
        }
        m.into_iter().map(|(t, c)| (t, 1.0 + c.ln())).collect()
    }
}

pub fn sparse_dot(a: &[(String, f32)], b: &[(String, f32)]) -> f32 {
    let m: std::collections::HashMap<&str, f32> = b.iter().map(|(t, w)| (t.as_str(), *w)).collect();
    a.iter().filter_map(|(t, w)| m.get(t.as_str()).map(|x| x * w)).sum()
}

// ---------------------------------------------------------------- vector store

#[derive(Clone, Debug, PartialEq)]
pub struct VecRec {
    pub seq: u64,
    pub addr: Addr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VecHit {
    pub rec: VecRec,
    pub score: f32,
}

struct Ivf {
    k: usize,
    covered: u64,
    cent: Vec<f32>,
    offs: Vec<u64>,
}

struct VInner {
    file: File,
    count: u64,
    ivf: Option<Ivf>,
}

pub struct VecIndex {
    dir: PathBuf,
    model: String,
    dim: usize,
    rec_size: u64,
    inner: Mutex<VInner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn quantize(v: &[f32]) -> (f32, Vec<i8>) {
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    let scale = if max > 0.0 { max / 127.0 } else { 1.0 };
    (scale, v.iter().map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8).collect())
}

impl VecIndex {
    pub fn open(root: &Path, model: &str, dim: usize) -> Result<VecIndex, String> {
        let dir = root.join("vec").join(model.replace(['/', '\\', ':'], "_"));
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("vectors.bin");
        let rec_size = 8 + 4 + 8 + 4 + 4 + dim as u64;
        if !path.exists() {
            let mut h = Vec::from(&MAGIC[..]);
            h.extend_from_slice(&(dim as u32).to_le_bytes());
            h.extend_from_slice(&[0u8; 8]);
            atomic_write(&path, &h).map_err(|e| e.to_string())?;
        }
        let mut f = File::open(&path).map_err(|e| e.to_string())?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h).map_err(|_| "vector file header is cut off".to_string())?;
        if &h[..4] != MAGIC || u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize != dim {
            return Err(format!("vector file of model {} has a different format or dimension", model));
        }
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        let body = size - FILE_HEADER;
        let count = body / rec_size;
        if !body.is_multiple_of(rec_size) {
            // A record that was only partly written: it was never acknowledged, drop it.
            OpenOptions::new().write(true).open(&path).and_then(|f| f.set_len(FILE_HEADER + count * rec_size)).map_err(|e| e.to_string())?;
        }
        let file = OpenOptions::new().append(true).open(&path).map_err(|e| e.to_string())?;
        let ivf = Self::load_ivf(&dir, dim).filter(|i| i.covered <= count);
        Ok(VecIndex { dir, model: model.to_string(), dim, rec_size, inner: Mutex::new(VInner { file, count, ivf }) })
    }

    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn dim(&self) -> usize {
        self.dim
    }
    pub fn count(&self) -> u64 {
        lock(&self.inner).count
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    fn path(&self) -> PathBuf {
        self.dir.join("vectors.bin")
    }

    pub fn append(&self, items: &[(u64, Addr, Vec<f32>)]) -> Result<(), String> {
        let mut buf = Vec::with_capacity(items.len() * self.rec_size as usize);
        for (seq, a, v) in items {
            if v.len() != self.dim {
                return Err(format!("vector has {} dimensions, the model has {}", v.len(), self.dim));
            }
            let mut v = v.clone();
            normalize_vec(&mut v);
            let (scale, q) = quantize(&v);
            buf.extend_from_slice(&seq.to_le_bytes());
            buf.extend_from_slice(&a.seg.to_le_bytes());
            buf.extend_from_slice(&a.off.to_le_bytes());
            buf.extend_from_slice(&a.len.to_le_bytes());
            buf.extend_from_slice(&scale.to_le_bytes());
            buf.extend(q.iter().map(|x| *x as u8));
        }
        let mut g = lock(&self.inner);
        let base = FILE_HEADER + g.count * self.rec_size;
        if let Err(e) = g.file.write_all(&buf).and_then(|_| g.file.sync_data()) {
            let _ = OpenOptions::new().write(true).open(self.path()).and_then(|f| f.set_len(base));
            return Err(format!("vector write failed, nothing was stored: {}", e));
        }
        g.count += items.len() as u64;
        Ok(())
    }

    fn decode(&self, b: &[u8]) -> (VecRec, f32, Vec<f32>) {
        let seq = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let addr = Addr { seg: u32::from_le_bytes(b[8..12].try_into().unwrap()), off: u64::from_le_bytes(b[12..20].try_into().unwrap()), len: u32::from_le_bytes(b[20..24].try_into().unwrap()) };
        let scale = f32::from_le_bytes(b[24..28].try_into().unwrap());
        (VecRec { seq, addr }, scale, b[28..].iter().map(|x| *x as i8 as f32 * scale).collect())
    }

    pub fn read_record(&self, idx: u64) -> Result<(VecRec, Vec<f32>), String> {
        let mut f = File::open(self.path()).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(FILE_HEADER + idx * self.rec_size)).map_err(|e| e.to_string())?;
        let mut b = vec![0u8; self.rec_size as usize];
        f.read_exact(&mut b).map_err(|e| format!("vector record {}: {}", idx, e))?;
        let (r, _, v) = self.decode(&b);
        Ok((r, v))
    }

    /// Streams the records [from, to) in blocks; memory use is independent of the file size.
    fn stream(&self, from: u64, to: u64, f: &mut dyn FnMut(u64, VecRec, Vec<f32>)) -> Result<(), String> {
        let mut file = File::open(self.path()).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(FILE_HEADER + from * self.rec_size)).map_err(|e| e.to_string())?;
        let mut r = BufReader::with_capacity(1 << 20, file);
        let mut b = vec![0u8; self.rec_size as usize];
        for i in from..to {
            r.read_exact(&mut b).map_err(|e| format!("vector record {}: {}", i, e))?;
            let (rec, _, v) = self.decode(&b);
            f(i, rec, v);
        }
        Ok(())
    }

    /// Nearest records by cosine similarity. `accept` filters (liveness, scope). With an IVF index only the `nprobe`
    /// closest lists (and the not yet indexed tail) are examined; otherwise every record is scanned (exact).
    pub fn search(&self, q: &[f32], k: usize, nprobe: usize, accept: &dyn Fn(&VecRec) -> bool) -> Result<Vec<VecHit>, String> {
        if q.len() != self.dim || k == 0 {
            return Ok(vec![]);
        }
        let mut q = q.to_vec();
        normalize_vec(&mut q);
        let (count, plan) = {
            let g = lock(&self.inner);
            let plan = g.ivf.as_ref().map(|i| {
                let mut d: Vec<(f32, usize)> = (0..i.k).map(|c| (dot(&q, &i.cent[c * self.dim..(c + 1) * self.dim]), c)).collect();
                d.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                (d.into_iter().take(nprobe.max(1)).map(|x| x.1).collect::<Vec<_>>(), i.covered, i.offs.clone())
            });
            (g.count, plan)
        };
        let mut heap: BinaryHeap<Scored> = BinaryHeap::new();
        let consider = |rec: VecRec, v: &[f32], heap: &mut BinaryHeap<Scored>| {
            let s = dot(&q, v);
            if (heap.len() < k || s > heap.peek().map(|h| -h.0 .0).unwrap_or(f32::MIN)) && accept(&rec) {
                heap.push(Scored(Rev(-s), rec));
                if heap.len() > k {
                    heap.pop();
                }
            }
        };
        match plan {
            None => self.stream(0, count, &mut |_, rec, v| consider(rec, &v, &mut heap))?,
            Some((lists, covered, offs)) => {
                let mut lf = File::open(self.dir.join("ivf.lists")).map_err(|e| e.to_string())?;
                for c in lists {
                    let (a, b) = (offs[c], offs[c + 1]);
                    let mut raw = vec![0u8; ((b - a) * 8) as usize];
                    lf.seek(SeekFrom::Start(a * 8)).and_then(|_| lf.read_exact(&mut raw)).map_err(|e| e.to_string())?;
                    for ch in raw.chunks_exact(8) {
                        let idx = u64::from_le_bytes(ch.try_into().unwrap());
                        let (rec, v) = self.read_record(idx)?;
                        consider(rec, &v, &mut heap);
                    }
                }
                self.stream(covered, count, &mut |_, rec, v| consider(rec, &v, &mut heap))?;
            }
        }
        let mut out: Vec<VecHit> = heap.into_iter().map(|s| VecHit { rec: s.1, score: -s.0 .0 }).collect();
        out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(b.rec.seq.cmp(&a.rec.seq)));
        Ok(out)
    }

    fn load_ivf(dir: &Path, dim: usize) -> Option<Ivf> {
        let m = json::parse(&fs::read_to_string(dir.join("ivf.meta")).ok()?).ok()?;
        let k = m.get("k")?.as_i64()? as usize;
        let covered = m.get("covered")?.as_i64()? as u64;
        let offs: Vec<u64> = m.get("offs")?.as_array()?.iter().filter_map(|x| x.as_i64().map(|n| n as u64)).collect();
        let raw = fs::read(dir.join("ivf.cent")).ok()?;
        if offs.len() != k + 1 || raw.len() != k * dim * 4 || fs::metadata(dir.join("ivf.lists")).ok()?.len() != offs[k] * 8 {
            return None;
        }
        Some(Ivf { k, covered, cent: raw.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect(), offs })
    }

    /// Builds (or rebuilds) the IVF index over all records now present. Deterministic for a given seed.
    pub fn build_ivf(&self, seed: u64) -> Result<usize, String> {
        let count = lock(&self.inner).count;
        if count < 64 {
            return Ok(0);
        }
        let k = ((count as f64).sqrt() / 2.0).round().clamp(8.0, 1024.0) as usize;
        let mut rng = Rng(seed | 1);
        // Sample up to 20k records for the centroids.
        let stride = (count / 20_000).max(1);
        let mut sample: Vec<Vec<f32>> = vec![];
        self.stream(0, count, &mut |i, _, v| {
            if i % stride == 0 {
                sample.push(v);
            }
        })?;
        let mut cent: Vec<Vec<f32>> = (0..k).map(|_| sample[(rng.next() % sample.len() as u64) as usize].clone()).collect();
        for _ in 0..6 {
            let mut sums = vec![vec![0f32; self.dim]; k];
            let mut cnt = vec![0usize; k];
            for v in &sample {
                let c = nearest(&cent, v);
                cnt[c] += 1;
                for (s, x) in sums[c].iter_mut().zip(v) {
                    *s += x;
                }
            }
            for c in 0..k {
                if cnt[c] > 0 {
                    normalize_vec(&mut sums[c]);
                    cent[c] = sums[c].clone();
                }
            }
        }
        let mut assign: Vec<u32> = Vec::with_capacity(count as usize);
        self.stream(0, count, &mut |_, _, v| assign.push(nearest(&cent, &v) as u32))?;
        let mut offs = vec![0u64; k + 1];
        for a in &assign {
            offs[*a as usize + 1] += 1;
        }
        for c in 0..k {
            offs[c + 1] += offs[c];
        }
        let mut fill = offs.clone();
        let mut lists = vec![0u64; count as usize];
        for (i, a) in assign.iter().enumerate() {
            lists[fill[*a as usize] as usize] = i as u64;
            fill[*a as usize] += 1;
        }
        atomic_write(&self.dir.join("ivf.lists"), &lists.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).map_err(|e| e.to_string())?;
        atomic_write(&self.dir.join("ivf.cent"), &cent.iter().flatten().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).map_err(|e| e.to_string())?;
        let meta = Value::obj().with("k", Value::Num(k as f64)).with("covered", Value::Num(count as f64)).with("offs", Value::Arr(offs.iter().map(|o| Value::Num(*o as f64)).collect()));
        atomic_write(&self.dir.join("ivf.meta"), json::to_string(&meta).as_bytes()).map_err(|e| e.to_string())?;
        let ivf = Self::load_ivf(&self.dir, self.dim).ok_or("IVF index could not be re-read after writing")?;
        lock(&self.inner).ivf = Some(ivf);
        Ok(k)
    }

    pub fn has_ivf(&self) -> bool {
        lock(&self.inner).ivf.is_some()
    }

    /// Reads every record; a record that cannot be read is damage.
    pub fn verify(&self) -> Result<u64, String> {
        let count = lock(&self.inner).count;
        let mut n = 0;
        self.stream(0, count, &mut |_, _, v| {
            if v.len() == self.dim {
                n += 1
            }
        })?;
        Ok(n)
    }

    /// Rewrites the store without the records `keep` rejects (replaced or deleted source records). Invalidates the IVF index.
    pub fn compact(&self, keep: &dyn Fn(&VecRec) -> bool) -> Result<(u64, u64), String> {
        let mut g = lock(&self.inner);
        let tmp = self.dir.join("vectors.compact");
        let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
        let mut h = Vec::from(&MAGIC[..]);
        h.extend_from_slice(&(self.dim as u32).to_le_bytes());
        h.extend_from_slice(&[0u8; 8]);
        out.write_all(&h).map_err(|e| e.to_string())?;
        let mut src = BufReader::new(File::open(self.path()).map_err(|e| e.to_string())?);
        src.seek(SeekFrom::Start(FILE_HEADER)).map_err(|e| e.to_string())?;
        let (mut kept, mut b) = (0u64, vec![0u8; self.rec_size as usize]);
        for _ in 0..g.count {
            src.read_exact(&mut b).map_err(|e| e.to_string())?;
            let (rec, _, _) = self.decode(&b);
            if keep(&rec) {
                out.write_all(&b).map_err(|e| e.to_string())?;
                kept += 1;
            }
        }
        out.sync_all().map_err(|e| e.to_string())?;
        let before = g.count;
        for f in ["ivf.meta", "ivf.cent", "ivf.lists"] {
            let _ = fs::remove_file(self.dir.join(f));
        }
        fs::rename(&tmp, self.path()).map_err(|e| e.to_string())?;
        g.file = OpenOptions::new().append(true).open(self.path()).map_err(|e| e.to_string())?;
        g.count = kept;
        g.ivf = None;
        Ok((before, kept))
    }
}

#[derive(PartialEq)]
struct Rev(f32);
impl Eq for Rev {}
impl PartialOrd for Rev {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Rev {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.partial_cmp(&o.0).unwrap_or(std::cmp::Ordering::Equal)
    }
}
struct Scored(Rev, VecRec);
impl PartialEq for Scored {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl Eq for Scored {}
impl PartialOrd for Scored {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Scored {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.cmp(&o.0)
    }
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn nearest(cent: &[Vec<f32>], v: &[f32]) -> usize {
    let mut best = (f32::MIN, 0);
    for (i, c) in cent.iter().enumerate() {
        let s = dot(c, v);
        if s > best.0 {
            best = (s, i);
        }
    }
    best.1
}

// ---------------------------------------------------------------- embedding jobs

#[derive(Clone, Debug)]
pub struct EmbedPolicy {
    /// Record kinds that get dense embeddings ("selective embeddings": messages are not embedded by default).
    pub kinds: Vec<String>,
    pub min_chars: usize,
    pub max_chars: usize,
}

impl Default for EmbedPolicy {
    fn default() -> Self {
        EmbedPolicy { kinds: ["memory", "chunk", "summary", "decision", "doc"].iter().map(|s| s.to_string()).collect(), min_chars: 12, max_chars: 2000 }
    }
}

impl EmbedPolicy {
    pub fn wants(&self, e: &Entry) -> Option<String> {
        if !self.kinds.contains(&e.kind) {
            return None;
        }
        let t = text_of(e)?;
        (t.trim().chars().count() >= self.min_chars).then(|| t.chars().take(self.max_chars).collect())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatchUp {
    pub embedded: usize,
    pub error: Option<String>,
    /// The previous attempt failed and the retry time has not come; nothing was tried.
    pub waiting: bool,
    pub attempts: u32,
    pub done: bool,
}

fn job_path(idx: &VecIndex) -> PathBuf {
    idx.dir().join("job.json")
}

/// Embeds journal records that this model has not seen yet, in resumable batches. A provider failure records the
/// error and a retry time (exponential backoff, at most 5 minutes) and leaves the checkpoint where it was, so the next
/// call retries exactly the records that failed. `force` ignores the retry time.
pub fn catch_up(idx: &VecIndex, store: &Store, emb: &dyn Embedder, policy: &EmbedPolicy, batch: usize, max_batches: usize, force: bool) -> Result<CatchUp, String> {
    let name = format!("vec-{}", idx.model().replace(['/', '\\', ':'], "_"));
    let jp = job_path(idx);
    let job = fs::read_to_string(&jp).ok().and_then(|t| json::parse(&t).ok());
    let attempts = job.as_ref().and_then(|j| j.get("attempts")).and_then(|x| x.as_i64()).unwrap_or(0) as u32;
    let next_try = job.as_ref().and_then(|j| j.get("next_try")).and_then(|x| x.as_i64()).unwrap_or(0) as u64;
    if !force && attempts > 0 && now_ms() < next_try {
        return Ok(CatchUp { waiting: true, attempts, ..Default::default() });
    }
    let mut result = CatchUp { attempts, ..Default::default() };
    for _ in 0..max_batches.max(1) {
        let from = store.checkpoint_load(&name);
        let mut items: Vec<(Addr, u64, String)> = vec![];
        let (end, _) = store.replay_while(from, &mut |a, e| {
            if let Some(t) = policy.wants(&e) {
                items.push((a, e.seq, t));
            }
            items.len() < batch
        })?;
        if items.is_empty() {
            // Nothing to embed in the rest of the journal: move the checkpoint to its end.
            if from != Some(end) {
                store.checkpoint_save(&name, end)?;
            }
            result.done = true;
            let _ = fs::remove_file(&jp);
            result.attempts = 0;
            return Ok(result);
        }
        let texts: Vec<String> = items.iter().map(|i| i.2.clone()).collect();
        match emb.embed(&texts) {
            Ok(vs) if vs.len() == items.len() => {
                let rows: Vec<(u64, Addr, Vec<f32>)> = items.iter().zip(vs).map(|(i, v)| (i.1, i.0, v)).collect();
                idx.append(&rows)?;
                store.checkpoint_save(&name, end)?;
                result.embedded += rows.len();
            }
            other => {
                let why = match other {
                    Err(e) => e,
                    Ok(v) => format!("provider returned {} vectors for {} texts", v.len(), items.len()),
                };
                let attempts = attempts + 1;
                let wait = (1000u64 << attempts.min(9)).min(300_000);
                let doc = Value::obj().with("attempts", Value::Num(attempts as f64)).with("last_error", Value::str(&why)).with("next_try", Value::Num((now_ms() + wait) as f64));
                atomic_write(&jp, json::to_string(&doc).as_bytes()).map_err(|e| e.to_string())?;
                result.error = Some(why);
                result.attempts = attempts;
                return Ok(result);
            }
        }
    }
    let _ = fs::remove_file(&jp);
    result.attempts = 0;
    Ok(result)
}

/// How much of the journal this model has processed, 0.0 ..= 1.0 (by sequence number).
pub fn coverage(idx: &VecIndex, store: &Store) -> f64 {
    let name = format!("vec-{}", idx.model().replace(['/', '\\', ':'], "_"));
    let head = store.position().seq.max(1) as f64;
    store.checkpoint_load(&name).map(|p| (p.seq as f64 / head).min(1.0)).unwrap_or(0.0)
}
