//! Phase 6: one retrieval interface over exact, lexical, dense and graph methods.
//!
//! Pipeline: plan -> run the methods in parallel (each isolated: a failure or timeout of one never fails the search)
//! -> fuse by RANK with reciprocal rank fusion (raw scores of different methods are never added or compared) ->
//! heuristic rerank (query-term coverage, trust, recency) -> de-duplicate by content -> MMR for diversity ->
//! per-source cap -> explain. Resource limits: at most 50 results, 200 candidates per method, a deadline per search.

use crate::analysis;
use crate::engine::{Engine, EngineError, Record};
use crate::graph::{self, Dir};
use crate::lexical::parse_query;
use crate::util::{digest, now_ms};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const RRF_K: f64 = 60.0;
pub const MAX_LIMIT: usize = 50;
pub const MAX_CANDIDATES: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Method {
    Exact,
    Lexical,
    Dense,
    Graph,
}

impl Method {
    pub fn label(&self) -> &'static str {
        match self {
            Method::Exact => "exact",
            Method::Lexical => "lexical",
            Method::Dense => "dense",
            Method::Graph => "graph",
        }
    }
    pub fn parse(s: &str) -> Option<Method> {
        Some(match s {
            "exact" => Method::Exact,
            "lexical" => Method::Lexical,
            "dense" => Method::Dense,
            "graph" => Method::Graph,
            _ => return None,
        })
    }
    fn weight(&self) -> f64 {
        match self {
            Method::Exact => 3.0,
            Method::Lexical => 1.0,
            Method::Dense => 1.0,
            Method::Graph => 0.5,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub query: String,
    /// Namespaces the caller may see: exact names or prefixes ending in `*`. Must not be empty.
    pub scopes: Vec<String>,
    pub kinds: Vec<String>,
    pub limit: usize,
    pub methods: Option<Vec<Method>>,
    pub per_source: usize,
    /// MMR trade-off: 1.0 = relevance only, lower = more diversity.
    pub mmr_lambda: f64,
    pub timeout_ms: u64,
    pub model: Option<String>,
}

impl SearchRequest {
    pub fn new(query: &str, scopes: &[&str]) -> SearchRequest {
        SearchRequest {
            query: query.into(),
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            kinds: vec![],
            limit: 10,
            methods: None,
            per_source: 3,
            mmr_lambda: 0.75,
            timeout_ms: 2000,
            model: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MethodRank {
    pub method: Method,
    pub rank: usize,
    /// The method's own score. Informational only: scores of different methods are not comparable.
    pub raw: f64,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub id: String,
    pub ns: String,
    pub kind: String,
    pub ver: u64,
    pub seq: u64,
    pub src: String,
    pub preview: String,
    pub rrf: f64,
    /// 0..1 after reranking; comparable between hits of this response only.
    pub score: f64,
    pub via: Vec<MethodRank>,
    pub coverage: f64,
    pub explanation: String,
    pub duplicates: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    None,
    Low,
    Medium,
    High,
}

impl Confidence {
    pub fn label(&self) -> &'static str {
        match self {
            Confidence::None => "none",
            Confidence::Low => "low",
            Confidence::Medium => "medium",
            Confidence::High => "high",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub hits: Vec<Hit>,
    pub confidence: Confidence,
    pub confidence_reason: String,
    pub plan: Vec<Method>,
    pub rewritten_query: String,
    pub failures: Vec<(Method, String)>,
    pub empty_reason: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug)]
struct Cand {
    id: String,
    rank: usize,
    raw: f64,
}

pub fn scope_allows(scopes: &[String], ns: &str) -> bool {
    scopes.iter().any(|p| p == ns || p.strip_suffix('*').map(|pre| ns.starts_with(pre)).unwrap_or(false))
}

fn kind_ok(kinds: &[String], kind: &str) -> bool {
    if kinds.is_empty() {
        !matches!(kind, "rel" | "audit" | "job" | "embedding" | "proposal" | "checkpoint" | "memory_archived")
    } else {
        kinds.iter().any(|k| k == kind)
    }
}

type MethodOut = (Method, Result<Vec<Cand>, String>);

fn run_lexical(e: &Engine, req: &SearchRequest, cap: usize) -> Result<Vec<Cand>, String> {
    let q = parse_query(&req.query);
    let (scopes, kinds) = (req.scopes.clone(), req.kinds.clone());
    let live = |d: &crate::lexical::DocInfo| scope_allows(&scopes, &d.ns) && kind_ok(&kinds, &d.kind) && e.catalog().latest(&d.id).ok().flatten().map(|v| v.seq == d.seq).unwrap_or(false);
    let hits = e.lex().search(&q, cap, &live)?;
    Ok(hits.into_iter().enumerate().map(|(i, h)| Cand { id: h.doc.id, rank: i + 1, raw: h.score }).collect())
}

fn run_dense(e: &Engine, req: &SearchRequest, cap: usize) -> Result<Vec<Cand>, String> {
    let (emb, idx) = match &req.model {
        Some(m) => e.model(m).ok_or_else(|| format!("embedding model {} is not registered", m))?,
        None => e.best_model(0.3).map(|(a, b, _)| (a, b)).ok_or("no embedding model has enough coverage of the stored records")?,
    };
    let q = emb.embed(std::slice::from_ref(&req.query))?;
    let q = q.into_iter().next().ok_or("provider returned no vector")?;
    if q.iter().all(|x| *x == 0.0) {
        return Ok(vec![]);
    }
    let (scopes, kinds) = (req.scopes.clone(), req.kinds.clone());
    let accept = |r: &crate::vector::VecRec| match e.store.read(r.addr) {
        Ok(en) => scope_allows(&scopes, &en.ns) && kind_ok(&kinds, &en.kind) && e.catalog().latest(&en.id).ok().flatten().map(|v| v.seq == r.seq).unwrap_or(false),
        Err(_) => false,
    };
    let hits = idx.search(&q, cap, 8, &accept)?;
    let mut out = vec![];
    for (i, h) in hits.into_iter().enumerate() {
        if h.score <= 0.0 {
            continue;
        }
        let en = e.store.read(h.rec.addr)?;
        out.push(Cand { id: en.id, rank: i + 1, raw: h.score as f64 });
    }
    Ok(out)
}

fn text_terms(r: &Record) -> BTreeSet<String> {
    analysis::term_set(&r.text())
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

fn trust_of(r: &Record) -> f64 {
    match r.body.get("trust").and_then(|t| t.as_str()).unwrap_or("") {
        "user" | "user_stated" | "verified" => 1.0,
        "tool" => 0.8,
        "model_claim" | "inferred" => 0.5,
        "uncertain" => 0.3,
        _ => 0.7,
    }
}

struct Work {
    rec: Record,
    terms: BTreeSet<String>,
    via: Vec<MethodRank>,
    rrf: f64,
    rerank: f64,
    coverage: f64,
}

pub fn search(engine: &Arc<Engine>, req: &SearchRequest) -> Result<Response, EngineError> {
    use std::sync::atomic::Ordering::Relaxed;
    let t0 = Instant::now();
    let res = search_inner(engine, req);
    let us = t0.elapsed().as_micros() as u64;
    let m = &engine.metrics;
    m.searches.fetch_add(1, Relaxed);
    m.search_micros_total.fetch_add(us, Relaxed);
    m.search_micros_max.fetch_max(us, Relaxed);
    match &res {
        Ok(r) => {
            m.search_method_failures.fetch_add(r.failures.len() as u64, Relaxed);
        }
        Err(_) => {
            m.search_errors.fetch_add(1, Relaxed);
        }
    }
    res
}

fn search_inner(engine: &Arc<Engine>, req: &SearchRequest) -> Result<Response, EngineError> {
    let started = Instant::now();
    if req.scopes.is_empty() {
        return Err(EngineError::Invalid("at least one scope is required: a search never spans scopes implicitly".into()));
    }
    if req.query.trim().is_empty() || req.query.len() > 4000 {
        return Err(EngineError::Invalid("query must be 1-4000 bytes".into()));
    }
    let limit = req.limit.clamp(1, MAX_LIMIT);
    let cap = (limit * 5).clamp(20, MAX_CANDIDATES);
    let lex_query = parse_query(&req.query);
    let q_terms = analysis::term_set(&req.query);

    // ---- plan
    let mut plan: Vec<Method> = match &req.methods {
        Some(m) => m.clone(),
        None => {
            let mut p = vec![Method::Exact];
            if !lex_query.is_empty() {
                p.push(Method::Lexical);
            }
            if engine.best_model(0.3).is_some() {
                p.push(Method::Dense);
            }
            p.push(Method::Graph);
            p
        }
    };
    plan.sort();
    plan.dedup();

    // ---- run
    let mut lists: HashMap<Method, Vec<Cand>> = HashMap::new();
    let mut failures: Vec<(Method, String)> = vec![];
    let deadline = Instant::now() + Duration::from_millis(req.timeout_ms.clamp(10, 30_000));
    let (tx, rx) = mpsc::channel::<MethodOut>();
    let mut pending = 0;
    for m in plan.iter().copied().filter(|m| matches!(m, Method::Lexical | Method::Dense)) {
        let (e, r, tx) = (engine.clone(), req.clone(), tx.clone());
        pending += 1;
        std::thread::spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| if m == Method::Lexical { run_lexical(&e, &r, cap) } else { run_dense(&e, &r, cap) }))
                .unwrap_or_else(|_| Err("method panicked".into()));
            let _ = tx.send((m, out));
        });
    }
    drop(tx);
    if plan.contains(&Method::Exact) {
        let q = req.query.trim();
        let mut c: Vec<Cand> = vec![];
        if let Ok(Some(rec)) = engine.get(q) {
            if scope_allows(&req.scopes, &rec.ns) && kind_ok(&req.kinds, &rec.kind) {
                c.push(Cand { id: rec.id, rank: 1, raw: 1.0 });
            }
        }
        if let Ok(by) = engine.by_source(q, 10) {
            for rec in by.into_iter().filter(|r| scope_allows(&req.scopes, &r.ns) && kind_ok(&req.kinds, &r.kind)) {
                if !c.iter().any(|x| x.id == rec.id) {
                    let rank = c.len() + 1;
                    c.push(Cand { id: rec.id, rank, raw: 1.0 });
                }
            }
        }
        lists.insert(Method::Exact, c);
    }
    let mut got = 0;
    while got < pending {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((m, Ok(c))) => {
                lists.insert(m, c);
                got += 1;
            }
            Ok((m, Err(e))) => {
                failures.push((m, e));
                got += 1;
            }
            Err(_) => {
                for m in plan.iter().filter(|m| matches!(m, Method::Lexical | Method::Dense)) {
                    if !lists.contains_key(m) && !failures.iter().any(|f| f.0 == *m) {
                        failures.push((*m, format!("timed out after {} ms", req.timeout_ms)));
                    }
                }
                break;
            }
        }
    }
    if plan.contains(&Method::Graph) {
        let mut seeds: Vec<(String, usize)> = vec![];
        for m in [Method::Exact, Method::Lexical, Method::Dense] {
            for c in lists.get(&m).into_iter().flatten().take(5) {
                if !seeds.iter().any(|s| s.0 == c.id) {
                    seeds.push((c.id.clone(), c.rank));
                }
            }
        }
        let mut gc: Vec<Cand> = vec![];
        let known: HashSet<String> = lists.values().flatten().map(|c| c.id.clone()).collect();
        for (sid, srank) in seeds.iter().take(5) {
            match graph::neighbors(&engine.catalog(), sid, Dir::Both, &[], 0.5, 10) {
                Ok(edges) => {
                    for e in edges {
                        let other = if e.from == *sid { e.to } else { e.from };
                        if !known.contains(&other) && !gc.iter().any(|c| c.id == other) {
                            if let Ok(Some(rec)) = engine.get(&other) {
                                if scope_allows(&req.scopes, &rec.ns) && kind_ok(&req.kinds, &rec.kind) {
                                    gc.push(Cand { id: other, rank: 0, raw: e.confidence / *srank as f64 });
                                }
                            }
                        }
                    }
                }
                Err(e) => failures.push((Method::Graph, e)),
            }
        }
        gc.sort_by(|a, b| b.raw.partial_cmp(&a.raw).unwrap_or(std::cmp::Ordering::Equal));
        gc.iter_mut().enumerate().for_each(|(i, c)| c.rank = i + 1);
        gc.truncate(cap);
        lists.insert(Method::Graph, gc);
    }

    // ---- fuse by rank
    let mut fused: HashMap<String, (f64, Vec<MethodRank>)> = HashMap::new();
    for (m, list) in &lists {
        for c in list {
            let e = fused.entry(c.id.clone()).or_insert((0.0, vec![]));
            e.0 += m.weight() / (RRF_K + c.rank as f64);
            e.1.push(MethodRank { method: *m, rank: c.rank, raw: c.raw });
        }
    }
    let mut order: Vec<(String, f64, Vec<MethodRank>)> = fused.into_iter().map(|(k, v)| (k, v.0, v.1)).collect();
    order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    order.truncate(limit * 4);
    let top_rrf = order.first().map(|o| o.1).unwrap_or(1.0).max(1e-9);

    // ---- rerank
    let mut works: Vec<Work> = vec![];
    for (id, rrf, mut via) in order {
        let Ok(Some(rec)) = engine.get(&id) else { continue };
        via.sort_by_key(|v| v.method);
        let terms = text_terms(&rec);
        let coverage = if q_terms.is_empty() { 0.0 } else { q_terms.iter().filter(|t| terms.contains(*t)).count() as f64 / q_terms.len() as f64 };
        works.push(Work { rec, terms, via, rrf, rerank: 0.0, coverage });
    }
    let (min_ts, max_ts) = (works.iter().map(|w| w.rec.ts).min().unwrap_or(0), works.iter().map(|w| w.rec.ts).max().unwrap_or(0));
    for w in works.iter_mut() {
        let recency = if max_ts > min_ts { (w.rec.ts - min_ts) as f64 / (max_ts - min_ts) as f64 } else { 0.5 };
        w.rerank = 0.60 * (w.rrf / top_rrf) + 0.25 * w.coverage + 0.10 * trust_of(&w.rec) + 0.05 * recency;
    }
    works.sort_by(|a, b| b.rerank.partial_cmp(&a.rerank).unwrap_or(std::cmp::Ordering::Equal).then(a.rec.id.cmp(&b.rec.id)));

    // ---- de-duplicate by normalised content
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut dups: HashMap<usize, Vec<String>> = HashMap::new();
    let mut unique: Vec<Work> = vec![];
    for w in works {
        let d = digest(&analysis::words(&w.rec.text()).into_iter().map(|x| x.0).collect::<Vec<_>>().join(" "));
        match seen.get(&d) {
            Some(i) => dups.entry(*i).or_default().push(w.rec.id.clone()),
            None => {
                seen.insert(d, unique.len());
                unique.push(w);
            }
        }
    }

    // ---- MMR with a per-source cap
    let mut picked: Vec<usize> = vec![];
    let mut src_count: HashMap<String, usize> = HashMap::new();
    let mut remaining: Vec<usize> = (0..unique.len()).collect();
    let top_rerank = unique.first().map(|u| u.rerank).unwrap_or(1.0).max(1e-9);
    while picked.len() < limit && !remaining.is_empty() {
        let mut best: Option<(usize, f64)> = None;
        for (pos, &i) in remaining.iter().enumerate() {
            let rel = unique[i].rerank / top_rerank;
            let sim = picked.iter().map(|&p| jaccard(&unique[i].terms, &unique[p].terms)).fold(0.0, f64::max);
            let mmr = req.mmr_lambda * rel - (1.0 - req.mmr_lambda) * sim;
            if best.map(|b| mmr > b.1).unwrap_or(true) {
                best = Some((pos, mmr));
            }
        }
        let (pos, _) = best.unwrap();
        let i = remaining.remove(pos);
        let src = unique[i].rec.src.clone();
        if !src.is_empty() {
            let c = src_count.entry(src).or_insert(0);
            if *c >= req.per_source.max(1) {
                continue;
            }
            *c += 1;
        }
        picked.push(i);
    }

    // ---- build hits with explanations
    let mut hits: Vec<Hit> = vec![];
    for &i in &picked {
        let w = &unique[i];
        let via = w.via.iter().map(|v| format!("{} #{}", v.method.label(), v.rank)).collect::<Vec<_>>().join(", ");
        let text = w.rec.text();
        let preview: String = text.chars().take(240).collect();
        hits.push(Hit {
            id: w.rec.id.clone(),
            ns: w.rec.ns.clone(),
            kind: w.rec.kind.clone(),
            ver: w.rec.ver,
            seq: w.rec.seq,
            src: w.rec.src.clone(),
            preview,
            rrf: w.rrf,
            score: w.rerank.clamp(0.0, 1.0),
            explanation: format!("found by {}; covers {}/{} query terms", via, (w.coverage * q_terms.len() as f64).round() as usize, q_terms.len()),
            coverage: w.coverage,
            via: w.via.clone(),
            duplicates: dups.get(&i).cloned().unwrap_or_default(),
        });
    }

    // ---- confidence and empty handling
    let (confidence, reason) = match hits.first() {
        None => (Confidence::None, "no result".to_string()),
        Some(h) => {
            let methods: BTreeSet<Method> = h.via.iter().map(|v| v.method).filter(|m| *m != Method::Graph).collect();
            let exact = methods.contains(&Method::Exact);
            let dense = h.via.iter().find(|v| v.method == Method::Dense).map(|v| v.raw).unwrap_or(0.0);
            if exact || (methods.len() >= 2 && h.coverage >= 0.5) || h.coverage >= 0.9 {
                (
                    Confidence::High,
                    format!(
                        "top result is confirmed by {} and covers {:.0}% of the query terms",
                        if exact { "an exact identifier match".to_string() } else { format!("{} independent methods", methods.len()) },
                        h.coverage * 100.0
                    ),
                )
            } else if h.coverage >= 0.5 || dense >= 0.6 || methods.len() >= 2 {
                (Confidence::Medium, format!("top result matches {:.0}% of the query terms (dense similarity {:.2})", h.coverage * 100.0, dense))
            } else {
                (Confidence::Low, format!("top result is supported by one method only and covers {:.0}% of the query terms; treat it as a lead, not as an answer", h.coverage * 100.0))
            }
        }
    };
    let empty_reason = hits.is_empty().then(|| {
        if lex_query.is_empty() && !plan.contains(&Method::Dense) {
            "the query has no searchable terms (only stop words or symbols) and no embedding model is available".to_string()
        } else if !failures.is_empty() {
            format!("nothing found; {} method(s) failed: {}", failures.len(), failures.iter().map(|f| format!("{}: {}", f.0.label(), f.1)).collect::<Vec<_>>().join("; "))
        } else {
            format!("no record in the allowed scopes ({}) matches", req.scopes.join(", "))
        }
    });
    let _ = now_ms();
    Ok(Response { hits, confidence, confidence_reason: reason, plan, rewritten_query: lex_query.rewritten, failures, empty_reason, elapsed_ms: started.elapsed().as_millis() as u64 })
}
