//! Phase 3: lexical search. An incremental inverted index over the journal with BM25 ranking, phrase, prefix,
//! required (`+term`) and negative (`-term`) search, Arabic/English analysis and metadata filtering.
//!
//! New records go to an in-memory table and are flushed to immutable index segments (`lex-N.post/.tidx/.docs/.meta`),
//! published atomically through `LEX.json`; segments are merged in tiers, which also drops postings of records that
//! were replaced or deleted. Updates never rebuild the corpus. Every segment file carries a checksum; `verify` finds
//! damage and `rebuild` recreates the whole index from the journal.
//!
//! Limits: a posting keeps at most 64 positions (phrase matching beyond the 64th occurrence in one record is not
//! possible); a term's posting list is read whole, so extremely common terms cost time proportional to their frequency
//! (they are capped by `max_postings`, newest records kept).

use crate::analysis::{self, Token};
use crate::catalog::{esc, unesc};
use crate::store::{Addr, Entry, Op, Position, Store, HEADER};
use crate::util::{atomic_write, crc32, crc32_update};
use nexdra_kernel::json::{self, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_POS: usize = 64;
const TERM_BLOCK: usize = 32;
const FORMAT: i64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct Posting {
    pub seq: u64,
    pub tf: u32,
    pub len: u32,
    pub pos: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocInfo {
    pub seq: u64,
    pub id: String,
    pub ns: String,
    pub kind: String,
    pub len: u32,
}

#[derive(Clone, Debug)]
pub struct LexConfig {
    pub memtable_docs: usize,
    pub fanout: usize,
    pub max_postings: usize,
    pub k1: f64,
    pub b: f64,
}

impl Default for LexConfig {
    fn default() -> Self {
        LexConfig { memtable_docs: 2000, fanout: 4, max_postings: 500_000, k1: 1.2, b: 0.75 }
    }
}

impl LexConfig {
    pub fn mobile() -> Self {
        LexConfig { memtable_docs: 500, max_postings: 100_000, ..Default::default() }
    }
}

/// The text that is indexed for a journal record (None: not searchable).
pub fn text_of(e: &Entry) -> Option<String> {
    if e.op != Op::Put || matches!(e.kind.as_str(), "rel" | "audit" | "embedding" | "job" | "proposal" | "checkpoint") {
        return None;
    }
    let mut t = String::new();
    for k in ["title", "text", "summary"] {
        if let Some(s) = e.body.get(k).and_then(|x| x.as_str()) {
            t.push_str(s);
            t.push('\n');
        }
    }
    if let Some(a) = e.body.get("tags").and_then(|x| x.as_array()) {
        for s in a.iter().filter_map(|x| x.as_str()) {
            t.push_str(s);
            t.push(' ');
        }
    }
    (!t.trim().is_empty()).then_some(t)
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub terms: Vec<String>,
    pub must: Vec<String>,
    pub not: Vec<String>,
    pub phrases: Vec<Vec<Token>>,
    pub prefixes: Vec<String>,
    /// What the planner did to the text (for explanations).
    pub rewritten: String,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.must.is_empty() && self.phrases.is_empty() && self.prefixes.is_empty()
    }
}

/// `word` scores; `+word` is required; `-word` excludes; `"a phrase"` must appear in order; `pre*` is a prefix.
pub fn parse_query(q: &str) -> Query {
    let mut out = Query::default();
    let chars: Vec<char> = q.chars().collect();
    let mut i = 0;
    let mut shown: Vec<String> = vec![];
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        let mut prefix_op = None;
        if (chars[i] == '+' || chars[i] == '-') && i + 1 < chars.len() && !chars[i + 1].is_whitespace() {
            prefix_op = Some(chars[i]);
            i += 1;
        }
        if chars[i] == '"' {
            let start = i + 1;
            let mut j = start;
            while j < chars.len() && chars[j] != '"' {
                j += 1;
            }
            let phrase: String = chars[start..j].iter().collect();
            i = (j + 1).min(chars.len());
            let toks = analysis::analyze(&phrase);
            if toks.is_empty() {
                continue;
            }
            shown.push(format!("\"{}\"", toks.iter().map(|t| t.term.as_str()).collect::<Vec<_>>().join(" ")));
            if prefix_op == Some('-') {
                out.not.extend(toks.into_iter().map(|t| t.term));
            } else {
                out.phrases.push(toks);
            }
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let word: String = chars[start..i].iter().collect();
        if let Some(stem) = word.strip_suffix('*') {
            let w = analysis::words(stem).into_iter().map(|(w, _)| w).collect::<Vec<_>>().join("");
            if w.chars().count() >= 2 {
                shown.push(format!("{}*", w));
                out.prefixes.push(w);
            }
            continue;
        }
        let toks: Vec<String> = analysis::analyze(&word).into_iter().map(|t| t.term).collect();
        for t in toks {
            match prefix_op {
                Some('-') => {
                    shown.push(format!("-{}", t));
                    out.not.push(t)
                }
                Some('+') => {
                    shown.push(format!("+{}", t));
                    out.must.push(t)
                }
                _ => {
                    shown.push(t.clone());
                    out.terms.push(t)
                }
            }
        }
    }
    out.rewritten = shown.join(" ");
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct LexHit {
    pub doc: DocInfo,
    pub score: f64,
}

struct Seg {
    id: u64,
    level: u32,
    top: Vec<(String, u64)>,
    docs: u64,
    min_seq: u64,
    max_seq: u64,
    dir: PathBuf,
}

impl Seg {
    fn path(&self, ext: &str) -> PathBuf {
        self.dir.join(format!("lex-{:08}.{}", self.id, ext))
    }
    fn seek_term(&self, term: &str) -> Result<u64, String> {
        let at = match self.top.partition_point(|(k, _)| k.as_str() <= term) {
            0 => return Ok(0),
            n => self.top[n - 1].1,
        };
        let mut f = BufReader::new(File::open(self.path("tidx")).map_err(|e| e.to_string())?);
        f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        let (mut best, mut line) = (0u64, String::new());
        for _ in 0..=TERM_BLOCK {
            line.clear();
            if f.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                break;
            }
            let (k, off) = line.trim_end().split_once('\t').ok_or("damaged term index")?;
            if unesc(k).as_str() > term {
                break;
            }
            best = off.parse().map_err(|_| "damaged term index")?;
        }
        Ok(best)
    }
    fn iter_from(&self, term: &str) -> Result<BufReader<File>, String> {
        let mut f = File::open(self.path("post")).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(self.seek_term(term)?)).map_err(|e| e.to_string())?;
        Ok(BufReader::with_capacity(1 << 15, f))
    }
    fn postings(&self, term: &str) -> Result<Vec<Posting>, String> {
        let mut r = self.iter_from(term)?;
        let mut line = String::new();
        loop {
            line.clear();
            if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                return Ok(vec![]);
            }
            let (t, rest) = line.trim_end_matches('\n').split_once('\t').ok_or("damaged postings")?;
            let t = unesc(t);
            if t == term {
                return parse_postings(rest);
            }
            if t.as_str() > term {
                return Ok(vec![]);
            }
        }
    }
    fn terms_with_prefix(&self, prefix: &str, limit: usize) -> Result<Vec<String>, String> {
        let mut r = self.iter_from(prefix)?;
        let (mut out, mut line) = (vec![], String::new());
        loop {
            line.clear();
            if out.len() >= limit || r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                return Ok(out);
            }
            let t = unesc(line.split('\t').next().unwrap_or(""));
            if t.starts_with(prefix) {
                out.push(t);
            } else if t.as_str() > prefix {
                return Ok(out);
            }
        }
    }
    fn doc(&self, seq: u64) -> Result<Option<DocInfo>, String> {
        if seq < self.min_seq || seq > self.max_seq {
            return Ok(None);
        }
        let mut f = File::open(self.path("docs")).map_err(|e| e.to_string())?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        let (mut lo, mut hi) = (0u64, size);
        let mut line = String::new();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut r = BufReader::new(&mut f);
            let start = if mid > lo {
                r.seek(SeekFrom::Start(mid - 1)).map_err(|e| e.to_string())?;
                line.clear();
                let skipped = r.read_line(&mut line).map_err(|e| e.to_string())?;
                mid - 1 + skipped as u64
            } else {
                r.seek(SeekFrom::Start(mid)).map_err(|e| e.to_string())?;
                mid
            };
            if start >= hi {
                hi = mid;
                continue;
            }
            line.clear();
            let n = r.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                hi = mid;
                continue;
            }
            let d = parse_doc(&line).ok_or("damaged document table")?;
            if d.seq == seq {
                return Ok(Some(d));
            }
            if d.seq < seq {
                lo = start + n as u64;
            } else {
                hi = mid;
            }
        }
        Ok(None)
    }
}

fn parse_postings(s: &str) -> Result<Vec<Posting>, String> {
    let mut out = vec![];
    for p in s.split(';').filter(|p| !p.is_empty()) {
        let mut f = p.split(',');
        let bad = || "damaged posting".to_string();
        let seq = f.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let tf = f.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let len = f.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let pos = f.next().unwrap_or("").split('.').filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
        out.push(Posting { seq, tf, len, pos });
    }
    Ok(out)
}

fn fmt_posting(p: &Posting) -> String {
    format!("{},{},{},{}", p.seq, p.tf, p.len, p.pos.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."))
}

fn parse_doc(line: &str) -> Option<DocInfo> {
    let mut f = line.trim_end_matches('\n').split('\t');
    Some(DocInfo { seq: f.next()?.parse().ok()?, id: unesc(f.next()?), ns: unesc(f.next()?), kind: unesc(f.next()?), len: f.next()?.parse().ok()? })
}

fn fmt_doc(d: &DocInfo) -> String {
    format!("{}\t{}\t{}\t{}\t{}\n", d.seq, esc(&d.id), esc(&d.ns), esc(&d.kind), d.len)
}

type Live = Arc<dyn Fn(&DocInfo) -> bool + Send + Sync>;

struct Inner {
    terms: BTreeMap<String, Vec<Posting>>,
    docs: BTreeMap<u64, DocInfo>,
    segs: Vec<Seg>,
    next_id: u64,
    n_docs: u64,
    total_len: u64,
    flushed: Position,
    flushed_stats: (u64, u64),
    applied: Position,
    live: Option<Live>,
}

pub struct Lexical {
    dir: PathBuf,
    cfg: LexConfig,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default, Clone)]
pub struct LexReport {
    pub rebuilt: bool,
    pub reason: String,
    pub replayed: u64,
    pub segments: usize,
}

#[derive(Debug, Default, Clone)]
pub struct LexVerify {
    pub bad_files: Vec<String>,
}

impl LexVerify {
    pub fn ok(&self) -> bool {
        self.bad_files.is_empty()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn file_crc(p: &Path) -> Result<u32, String> {
    let mut f = File::open(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    let (mut c, mut b) = (0u32, vec![0u8; 1 << 16]);
    loop {
        let n = f.read(&mut b).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(c);
        }
        c = crc32_update(c, &b[..n]);
    }
}

impl Lexical {
    pub fn open(dir: &Path, store: &Store, cfg: LexConfig) -> Result<(Lexical, LexReport), String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut rep = LexReport::default();
        let zero = Position { seg: 0, off: 0, seq: 0 };
        let mut inner = Inner { terms: BTreeMap::new(), docs: BTreeMap::new(), segs: vec![], next_id: 1, n_docs: 0, total_len: 0, flushed: zero, flushed_stats: (0, 0), applied: zero, live: None };
        let mut start = None;
        match Self::load(dir) {
            Ok(Some((segs, next, ck, stats))) => {
                inner.segs = segs;
                inner.next_id = next;
                inner.flushed = ck;
                inner.applied = ck;
                inner.flushed_stats = stats;
                inner.n_docs = stats.0;
                inner.total_len = stats.1;
                start = (ck.seq > 0).then_some(ck);
            }
            Ok(None) => {
                rep.rebuilt = store.position().seq > 0;
                rep.reason = "no index yet".into();
            }
            Err(e) => {
                rep.rebuilt = true;
                rep.reason = e;
            }
        }
        if rep.rebuilt {
            inner.segs.clear();
            inner.n_docs = 0;
            inner.total_len = 0;
            inner.flushed = zero;
            inner.applied = zero;
            inner.flushed_stats = (0, 0);
            start = None;
        }
        let live_ids: Vec<u64> = inner.segs.iter().map(|s| s.id).collect();
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if let Some(id) = n.strip_prefix("lex-").and_then(|r| r.split('.').next()).and_then(|i| i.parse::<u64>().ok()) {
                    if !live_ids.contains(&id) {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        let lex = Lexical { dir: dir.to_path_buf(), cfg, inner: Mutex::new(inner) };
        let mut n = 0u64;
        let mut err = None;
        store.replay(start, &mut |a, e| {
            if err.is_none() {
                if let Err(x) = lex.apply(&e, a) {
                    err = Some(x);
                }
                n += 1;
            }
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        rep.replayed = n;
        rep.segments = lock(&lex.inner).segs.len();
        Ok((lex, rep))
    }

    #[allow(clippy::type_complexity)]
    fn load(dir: &Path) -> Result<Option<(Vec<Seg>, u64, Position, (u64, u64))>, String> {
        let Ok(text) = fs::read_to_string(dir.join("LEX.json")) else { return Ok(None) };
        let v = json::parse(&text).map_err(|_| "LEX.json is not valid".to_string())?;
        let want = v.get("checksum").and_then(|c| c.as_i64()).ok_or("LEX.json has no checksum")? as u32;
        let mut o = v.as_object().cloned().ok_or("LEX.json is not an object")?;
        o.remove("checksum");
        if crc32(json::to_string(&Value::Obj(o)).as_bytes()) != want {
            return Err("LEX.json failed its checksum".into());
        }
        if v.get("format").and_then(|x| x.as_i64()) != Some(FORMAT) {
            return Err("index format changed".into());
        }
        let g = |o: &Value, k: &str| o.get(k).and_then(|x| x.as_i64()).unwrap_or(0) as u64;
        let ck = v.get("checkpoint").ok_or("no checkpoint")?;
        let pos = Position { seg: g(ck, "seg") as u32, off: g(ck, "off"), seq: g(ck, "seq") };
        let mut segs = vec![];
        for s in v.get("segments").and_then(|s| s.as_array()).ok_or("no segments")? {
            let id = g(s, "id");
            let meta = json::parse(&fs::read_to_string(dir.join(format!("lex-{:08}.meta", id))).map_err(|e| format!("segment {}: {}", id, e))?).map_err(|_| format!("segment {} meta damaged", id))?;
            let top = meta.get("top").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|e| Some((unesc(e.get("k")?.as_str()?), e.get("o")?.as_i64()? as u64))).collect()).unwrap_or_default();
            segs.push(Seg { id, level: g(s, "level") as u32, top, docs: g(s, "docs"), min_seq: g(s, "min_seq"), max_seq: g(s, "max_seq"), dir: dir.to_path_buf() });
        }
        let st = v.get("stats").ok_or("no stats")?;
        Ok(Some((segs, g(&v, "next_id"), pos, (g(st, "docs"), g(st, "len")))))
    }

    fn publish(&self, g: &Inner) -> Result<(), String> {
        let segs: Vec<Value> = g
            .segs
            .iter()
            .map(|s| {
                Value::obj()
                    .with("id", Value::Num(s.id as f64))
                    .with("level", Value::Num(s.level as f64))
                    .with("docs", Value::Num(s.docs as f64))
                    .with("min_seq", Value::Num(s.min_seq as f64))
                    .with("max_seq", Value::Num(s.max_seq as f64))
            })
            .collect();
        let body = Value::obj()
            .with("format", Value::Num(FORMAT as f64))
            .with("next_id", Value::Num(g.next_id as f64))
            .with("segments", Value::Arr(segs))
            .with("checkpoint", Value::obj().with("seg", Value::Num(g.flushed.seg as f64)).with("off", Value::Num(g.flushed.off as f64)).with("seq", Value::Num(g.flushed.seq as f64)))
            .with("stats", Value::obj().with("docs", Value::Num(g.flushed_stats.0 as f64)).with("len", Value::Num(g.flushed_stats.1 as f64)));
        let c = crc32(json::to_string(&body).as_bytes());
        atomic_write(&self.dir.join("LEX.json"), json::to_string(&body.with("checksum", Value::Num(c as f64))).as_bytes()).map_err(|e| e.to_string())
    }

    /// How the index decides whether a record is still the current one (set by the engine; used when merging).
    pub fn set_liveness(&self, f: Live) {
        lock(&self.inner).live = Some(f);
    }

    pub fn apply(&self, e: &Entry, a: Addr) -> Result<(), String> {
        let mut g = lock(&self.inner);
        if e.seq <= g.applied.seq && g.applied.seq > 0 {
            return Ok(());
        }
        g.applied = Position { seg: a.seg, off: a.off + HEADER + a.len as u64, seq: e.seq };
        let Some(text) = text_of(e) else { return Ok(()) };
        let toks = analysis::analyze(&text);
        if toks.is_empty() {
            return Ok(());
        }
        let len = toks.len() as u32;
        let mut by: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for t in toks {
            by.entry(t.term).or_default().push(t.pos);
        }
        for (term, mut pos) in by {
            let tf = pos.len() as u32;
            pos.truncate(MAX_POS);
            g.terms.entry(term).or_default().push(Posting { seq: e.seq, tf, len, pos });
        }
        g.docs.insert(e.seq, DocInfo { seq: e.seq, id: e.id.clone(), ns: e.ns.clone(), kind: e.kind.clone(), len });
        g.n_docs += 1;
        g.total_len += len as u64;
        if g.docs.len() >= self.cfg.memtable_docs {
            self.flush_locked(&mut g)?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), String> {
        let mut g = lock(&self.inner);
        self.flush_locked(&mut g)
    }

    fn flush_locked(&self, g: &mut Inner) -> Result<(), String> {
        if g.docs.is_empty() {
            g.flushed = g.applied;
            g.flushed_stats = (g.n_docs, g.total_len);
            return self.publish(g);
        }
        let id = g.next_id;
        g.next_id += 1;
        let terms = std::mem::take(&mut g.terms);
        let docs: Vec<DocInfo> = std::mem::take(&mut g.docs).into_values().collect();
        let mut term_it = terms.into_iter().map(|(t, mut p)| {
            p.sort_by_key(|x| x.seq);
            Ok((t, p))
        });
        let mut doc_it = docs.into_iter();
        let seg = self.write_seg(id, 0, &mut term_it, &mut doc_it)?;
        g.segs.push(seg);
        g.flushed = g.applied;
        g.flushed_stats = (g.n_docs, g.total_len);
        self.publish(g)?;
        self.compact_locked(g)
    }

    fn write_seg(&self, id: u64, level: u32, terms: &mut dyn Iterator<Item = Result<(String, Vec<Posting>), String>>, docs: &mut dyn Iterator<Item = DocInfo>) -> Result<Seg, String> {
        let base = self.dir.join(format!("lex-{:08}", id));
        let io = |e: std::io::Error| e.to_string();
        let mut post = std::io::BufWriter::new(File::create(base.with_extension("post")).map_err(io)?);
        let mut tidx = std::io::BufWriter::new(File::create(base.with_extension("tidx")).map_err(io)?);
        let (mut off, mut toff, mut n, mut tn) = (0u64, 0u64, 0usize, 0usize);
        let mut top = vec![];
        for item in terms {
            let (t, plist) = item?;
            if plist.is_empty() {
                continue;
            }
            let line = format!("{}\t{}\n", esc(&t), plist.iter().map(fmt_posting).collect::<Vec<_>>().join(";"));
            if n % TERM_BLOCK == 0 {
                let s = format!("{}\t{}\n", esc(&t), off);
                if tn % 64 == 0 {
                    top.push((t.clone(), toff));
                }
                tidx.write_all(s.as_bytes()).map_err(io)?;
                toff += s.len() as u64;
                tn += 1;
            }
            post.write_all(line.as_bytes()).map_err(io)?;
            off += line.len() as u64;
            n += 1;
        }
        post.flush().map_err(io)?;
        post.get_ref().sync_all().map_err(io)?;
        tidx.flush().map_err(io)?;
        tidx.get_ref().sync_all().map_err(io)?;
        let mut d = std::io::BufWriter::new(File::create(base.with_extension("docs")).map_err(io)?);
        let (mut count, mut min, mut max) = (0u64, u64::MAX, 0u64);
        for doc in docs {
            d.write_all(fmt_doc(&doc).as_bytes()).map_err(io)?;
            count += 1;
            min = min.min(doc.seq);
            max = max.max(doc.seq);
        }
        d.flush().map_err(io)?;
        d.get_ref().sync_all().map_err(io)?;
        if count == 0 {
            min = 0;
        }
        let meta = Value::obj()
            .with("post_crc", Value::Num(file_crc(&base.with_extension("post"))? as f64))
            .with("docs_crc", Value::Num(file_crc(&base.with_extension("docs"))? as f64))
            .with("tidx_crc", Value::Num(file_crc(&base.with_extension("tidx"))? as f64))
            .with("top", Value::Arr(top.iter().map(|(k, o)| Value::obj().with("k", Value::str(&esc(k))).with("o", Value::Num(*o as f64))).collect()));
        atomic_write(&base.with_extension("meta"), json::to_string(&meta).as_bytes()).map_err(io)?;
        Ok(Seg { id, level, top, docs: count, min_seq: min, max_seq: max, dir: self.dir.clone() })
    }

    fn compact_locked(&self, g: &mut Inner) -> Result<(), String> {
        loop {
            let Some(l) = (0..32u32).find(|l| g.segs.iter().filter(|s| s.level == *l).count() >= self.cfg.fanout) else { return Ok(()) };
            self.merge_level(g, l)?;
        }
    }

    fn merge_level(&self, g: &mut Inner, level: u32) -> Result<(), String> {
        let idx: Vec<usize> = g.segs.iter().enumerate().filter(|(_, s)| s.level == level).map(|(i, _)| i).collect();
        // Records that were replaced or deleted since they were indexed.
        let mut dead: HashSet<u64> = HashSet::new();
        let mut kept: Vec<DocInfo> = vec![];
        let mut dead_len = 0u64;
        for i in &idx {
            let f = BufReader::new(File::open(g.segs[*i].path("docs")).map_err(|e| e.to_string())?);
            for line in f.lines() {
                let d = parse_doc(&line.map_err(|e| e.to_string())?).ok_or("damaged document table")?;
                if g.live.as_ref().map(|l| l(&d)).unwrap_or(true) {
                    kept.push(d);
                } else {
                    dead_len += d.len as u64;
                    dead.insert(d.seq);
                }
            }
        }
        let id = g.next_id;
        g.next_id += 1;
        let mut readers: Vec<BufReader<File>> = vec![];
        for i in &idx {
            readers.push(BufReader::new(File::open(g.segs[*i].path("post")).map_err(|e| e.to_string())?));
        }
        let mut heads: Vec<Option<(String, String)>> = vec![];
        let next_line = |r: &mut BufReader<File>| -> Result<Option<(String, String)>, String> {
            let mut l = String::new();
            if r.read_line(&mut l).map_err(|e| e.to_string())? == 0 {
                return Ok(None);
            }
            let (t, rest) = l.trim_end_matches('\n').split_once('\t').ok_or("damaged postings")?;
            Ok(Some((unesc(t), rest.to_string())))
        };
        for r in readers.iter_mut() {
            heads.push(next_line(r)?);
        }
        let mut merged = std::iter::from_fn(|| {
            let min = heads.iter().flatten().map(|(t, _)| t.clone()).min()?;
            let mut all: Vec<Posting> = vec![];
            for (i, h) in heads.iter_mut().enumerate() {
                if h.as_ref().map(|(t, _)| *t == min).unwrap_or(false) {
                    let (_, rest) = h.take().unwrap();
                    match parse_postings(&rest) {
                        Ok(mut p) => all.append(&mut p),
                        Err(e) => return Some(Err(e)),
                    }
                    match next_line(&mut readers[i]) {
                        Ok(n) => *h = n,
                        Err(e) => return Some(Err(e)),
                    }
                }
            }
            all.retain(|p| !dead.contains(&p.seq));
            all.sort_by_key(|p| p.seq);
            Some(Ok((min, all)))
        });
        let mut docs_it = kept.into_iter();
        let seg = self.write_seg(id, level + 1, &mut merged, &mut docs_it)?;
        let old: Vec<u64> = idx.iter().map(|i| g.segs[*i].id).collect();
        let pos = *idx.last().unwrap();
        g.segs.insert(pos + 1, seg);
        g.segs.retain(|s| !old.contains(&s.id));
        g.n_docs = g.n_docs.saturating_sub(dead.len() as u64);
        g.total_len = g.total_len.saturating_sub(dead_len);
        g.flushed_stats = (g.flushed_stats.0.saturating_sub(dead.len() as u64), g.flushed_stats.1.saturating_sub(dead_len));
        self.publish(g)?;
        for id in old {
            for ext in ["post", "tidx", "docs", "meta"] {
                let _ = fs::remove_file(self.dir.join(format!("lex-{:08}.{}", id, ext)));
            }
        }
        Ok(())
    }

    /// Merges every segment into one and drops postings of replaced/deleted records.
    pub fn compact_all(&self) -> Result<(), String> {
        let mut g = lock(&self.inner);
        self.flush_locked(&mut g)?;
        while g.segs.len() > 1 {
            let l = g.segs[0].level;
            for s in g.segs.iter_mut() {
                s.level = l;
            }
            self.merge_level(&mut g, l)?;
        }
        if g.segs.len() == 1 {
            // A single segment may still hold dead records: rewrite it through a merge of one.
            let l = g.segs[0].level;
            self.merge_level(&mut g, l)?;
        }
        Ok(())
    }

    fn postings_of(&self, g: &Inner, term: &str) -> Result<Vec<Posting>, String> {
        let mut out: Vec<Posting> = vec![];
        for s in &g.segs {
            out.extend(s.postings(term)?);
        }
        if let Some(m) = g.terms.get(term) {
            out.extend(m.iter().cloned());
        }
        out.sort_by_key(|p| p.seq);
        if out.len() > self.cfg.max_postings {
            out.drain(..out.len() - self.cfg.max_postings);
        }
        Ok(out)
    }

    fn doc_of(&self, g: &Inner, seq: u64) -> Result<Option<DocInfo>, String> {
        if let Some(d) = g.docs.get(&seq) {
            return Ok(Some(d.clone()));
        }
        for s in &g.segs {
            if let Some(d) = s.doc(seq)? {
                return Ok(Some(d));
            }
        }
        Ok(None)
    }

    pub fn doc(&self, seq: u64) -> Result<Option<DocInfo>, String> {
        let g = lock(&self.inner);
        self.doc_of(&g, seq)
    }

    pub fn doc_count(&self) -> u64 {
        lock(&self.inner).n_docs
    }

    pub fn segment_count(&self) -> usize {
        lock(&self.inner).segs.len()
    }

    /// Ranked search. `accept` decides whether a record may be returned (liveness, namespace, kind...).
    pub fn search(&self, q: &Query, k: usize, accept: &dyn Fn(&DocInfo) -> bool) -> Result<Vec<LexHit>, String> {
        if q.is_empty() || k == 0 {
            return Ok(vec![]);
        }
        let g = lock(&self.inner);
        let mut scoring: Vec<String> = q.terms.iter().chain(q.must.iter()).cloned().collect();
        for ph in &q.phrases {
            scoring.extend(ph.iter().map(|t| t.term.clone()));
        }
        for p in &q.prefixes {
            let mut ts: Vec<String> = g.terms.keys().filter(|t| t.starts_with(p.as_str())).take(50).cloned().collect();
            for s in &g.segs {
                ts.extend(s.terms_with_prefix(p, 50)?);
            }
            ts.sort();
            ts.dedup();
            ts.truncate(50);
            scoring.extend(ts);
        }
        scoring.sort();
        scoring.dedup();
        let n = g.n_docs.max(1) as f64;
        let avg = (g.total_len as f64 / n).max(1.0);
        let mut lists: HashMap<String, Vec<Posting>> = HashMap::new();
        let mut scores: HashMap<u64, f64> = HashMap::new();
        for t in &scoring {
            let pl = self.postings_of(&g, t)?;
            let df = pl.len() as f64;
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            for p in &pl {
                let tf = p.tf as f64;
                *scores.entry(p.seq).or_insert(0.0) += idf * tf * (self.cfg.k1 + 1.0) / (tf + self.cfg.k1 * (1.0 - self.cfg.b + self.cfg.b * p.len as f64 / avg));
            }
            lists.insert(t.clone(), pl);
        }
        let docs_with = |t: &str| -> HashSet<u64> { lists.get(t).map(|l| l.iter().map(|p| p.seq).collect()).unwrap_or_default() };
        let mut candidates: HashSet<u64> = scores.keys().copied().collect();
        for m in &q.must {
            let s = docs_with(m);
            candidates.retain(|c| s.contains(c));
        }
        for ph in &q.phrases {
            let maps: Vec<HashMap<u64, &Vec<u32>>> = ph.iter().map(|t| lists.get(&t.term).map(|l| l.iter().map(|p| (p.seq, &p.pos)).collect()).unwrap_or_default()).collect();
            candidates.retain(|c| {
                let Some(first) = maps[0].get(c) else { return false };
                first.iter().any(|p0| ph.iter().enumerate().all(|(i, tok)| maps[i].get(c).map(|ps| ps.contains(&(p0 + tok.pos - ph[0].pos))).unwrap_or(false)))
            });
        }
        for t in &q.not {
            let pl = self.postings_of(&g, t)?;
            let bad: HashSet<u64> = pl.iter().map(|p| p.seq).collect();
            candidates.retain(|c| !bad.contains(c));
        }
        let mut ranked: Vec<(u64, f64)> = candidates.into_iter().map(|c| (c, scores[&c])).collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(b.0.cmp(&a.0)));
        let mut out = vec![];
        for (seq, score) in ranked {
            if let Some(doc) = self.doc_of(&g, seq)? {
                if accept(&doc) {
                    out.push(LexHit { doc, score });
                    if out.len() >= k {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn verify(&self) -> Result<LexVerify, String> {
        let g = lock(&self.inner);
        let mut v = LexVerify::default();
        for s in &g.segs {
            let meta = match fs::read_to_string(s.path("meta")).ok().and_then(|t| json::parse(&t).ok()) {
                Some(m) => m,
                None => {
                    v.bad_files.push(format!("segment {} meta", s.id));
                    continue;
                }
            };
            for (ext, key) in [("post", "post_crc"), ("docs", "docs_crc"), ("tidx", "tidx_crc")] {
                let want = meta.get(key).and_then(|x| x.as_i64()).unwrap_or(-1);
                match file_crc(&s.path(ext)) {
                    Ok(c) if c as i64 == want => {}
                    _ => v.bad_files.push(format!("segment {} {}", s.id, ext)),
                }
            }
        }
        Ok(v)
    }

    pub fn rebuild(dir: &Path, store: &Store, cfg: LexConfig) -> Result<(Lexical, LexReport), String> {
        if dir.exists() {
            fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let (l, mut r) = Lexical::open(dir, store, cfg)?;
        l.flush()?;
        r.rebuilt = true;
        r.reason = "rebuilt from the journal".into();
        Ok((l, r))
    }
}
