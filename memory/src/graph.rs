//! Phase 4: relationships between memories, conversations, projects, decisions and sources.
//!
//! A relationship is an ordinary journal record (`kind = "rel"`) with `from`, `to`, `type`, `confidence` and a
//! provenance source, so its history is kept like any other version. The catalog derives the adjacency lists
//! (`g/o/<from>/<type>/<to>` and `g/i/<to>/<type>/<from>`) from those records, which means a catalog rebuild restores
//! the graph. Traversal is breadth first and always bounded by depth and node count; cycles cannot loop.

use crate::catalog::{key, unesc, Catalog, Val, SEP};
use crate::util::digest;
use std::collections::{HashSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Out,
    In,
    Both,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub rel_type: String,
    pub confidence: f64,
    pub ns: String,
    /// The provenance recorded on the relationship (the source it was derived from).
    pub src: String,
    pub ver: u64,
    pub rel_id: String,
}

pub fn rel_id(from: &str, rel_type: &str, to: &str) -> String {
    format!("rel:{}", &digest(&format!("{}\u{1}{}\u{1}{}", from, rel_type, to))[..16])
}

fn edge_of(k: &str, v: &Val) -> Option<Edge> {
    let p: Vec<String> = k.split(SEP).map(unesc).collect();
    if p.len() != 5 {
        return None;
    }
    let (from, to) = if p[1] == "o" { (p[2].clone(), p[4].clone()) } else { (p[4].clone(), p[2].clone()) };
    Some(Edge { rel_id: rel_id(&from, &p[3], &to), from, to, rel_type: p[3].clone(), confidence: v.aux.parse().unwrap_or(1.0), ns: v.ns.clone(), src: v.src.clone(), ver: v.ver })
}

/// Direct relationships of `id`, filtered by type and minimum confidence, best confidence first.
pub fn neighbors(cat: &Catalog, id: &str, dir: Dir, types: &[String], min_conf: f64, limit: usize) -> Result<Vec<Edge>, String> {
    let mut out = vec![];
    for d in [("o", Dir::Out), ("i", Dir::In)] {
        if dir != Dir::Both && dir != d.1 {
            continue;
        }
        let prefix = format!("{}{}", key(&["g", d.0, id]), SEP);
        let mut after: Option<String> = None;
        loop {
            let page = cat.scan(&prefix, after.as_deref(), 500)?;
            let done = page.len() < 500;
            for (k, v) in &page {
                if let Some(e) = edge_of(k, v) {
                    if e.confidence >= min_conf && (types.is_empty() || types.contains(&e.rel_type)) {
                        out.push(e);
                    }
                }
            }
            after = page.last().map(|(k, _)| k.clone());
            if done || after.is_none() || out.len() >= limit.saturating_mul(4) {
                break;
            }
        }
    }
    out.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal).then(a.rel_type.cmp(&b.rel_type)).then(a.to.cmp(&b.to)));
    out.truncate(limit);
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct TraverseOpts {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub dir: Dir,
    pub types: Vec<String>,
    pub min_conf: f64,
    /// Only follow relationships recorded in this namespace (scope), when set.
    pub ns: Option<String>,
}

impl Default for TraverseOpts {
    fn default() -> Self {
        TraverseOpts { max_depth: 2, max_nodes: 100, dir: Dir::Both, types: vec![], min_conf: 0.0, ns: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Traversal {
    /// (node id, depth from the nearest start node)
    pub nodes: Vec<(String, usize)>,
    pub edges: Vec<Edge>,
    pub truncated: bool,
    pub cycles_skipped: usize,
}

pub const HARD_MAX_DEPTH: usize = 6;
pub const HARD_MAX_NODES: usize = 1000;

pub fn traverse(cat: &Catalog, start: &[String], o: &TraverseOpts) -> Result<Traversal, String> {
    let max_depth = o.max_depth.min(HARD_MAX_DEPTH);
    let max_nodes = o.max_nodes.clamp(1, HARD_MAX_NODES);
    let mut t = Traversal::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut q: VecDeque<(String, usize)> = VecDeque::new();
    for s in start {
        if seen.insert(s.clone()) {
            t.nodes.push((s.clone(), 0));
            q.push_back((s.clone(), 0));
        }
    }
    let mut edge_seen: HashSet<String> = HashSet::new();
    while let Some((id, depth)) = q.pop_front() {
        if depth >= max_depth {
            continue;
        }
        for e in neighbors(cat, &id, o.dir, &o.types, o.min_conf, 200)? {
            if o.ns.as_ref().map(|n| *n != e.ns).unwrap_or(false) {
                continue;
            }
            let other = if e.from == id { e.to.clone() } else { e.from.clone() };
            if edge_seen.insert(e.rel_id.clone()) {
                t.edges.push(e);
            }
            if seen.contains(&other) {
                t.cycles_skipped += 1;
                continue;
            }
            if t.nodes.len() >= max_nodes {
                t.truncated = true;
                return Ok(t);
            }
            seen.insert(other.clone());
            t.nodes.push((other.clone(), depth + 1));
            q.push_back((other, depth + 1));
        }
    }
    Ok(t)
}

/// Relationships whose `from` or `to` is not a live record. Reported, never repaired silently.
pub fn orphans(cat: &Catalog, limit: usize) -> Result<Vec<Edge>, String> {
    let prefix = format!("{}{}", key(&["g", "o"]), SEP);
    let mut out = vec![];
    let mut after: Option<String> = None;
    loop {
        let page = cat.scan(&prefix, after.as_deref(), 500)?;
        let done = page.len() < 500;
        for (k, v) in &page {
            if let Some(e) = edge_of(k, v) {
                if cat.latest(&e.from)?.is_none() || cat.latest(&e.to)?.is_none() {
                    out.push(e);
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
        }
        after = page.last().map(|(k, _)| k.clone());
        if done || after.is_none() {
            return Ok(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CatalogConfig;
    use crate::store::{NewEntry, Op, Profile, Store};
    use crate::util::tmp_dir;
    use nexdra_kernel::json::Value;

    fn node(s: &Store, c: &Catalog, id: &str) {
        let r = s.append(NewEntry { id: id.into(), ns: "g".into(), kind: "note".into(), ver: 1, op: Op::Put, src: String::new(), body: Value::obj().with("text", Value::str(id)) }).unwrap();
        c.apply(&s.read(r.addr).unwrap(), r.addr).unwrap();
    }
    #[allow(clippy::too_many_arguments)]
    fn rel(s: &Store, c: &Catalog, f: &str, t: &str, ty: &str, conf: f64, ver: u64, op: Op) {
        let body = Value::obj().with("from", Value::str(f)).with("to", Value::str(t)).with("type", Value::str(ty)).with("confidence", Value::Num(conf));
        let r = s.append(NewEntry { id: rel_id(f, ty, t), ns: "g".into(), kind: "rel".into(), ver, op, src: format!("src:{}", f), body }).unwrap();
        c.apply(&s.read(r.addr).unwrap(), r.addr).unwrap();
    }

    #[test]
    fn lookup_filters_bounded_traversal_cycles_orphans_history_and_rebuild() {
        let d = tmp_dir("graph");
        let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
        let cfg = CatalogConfig { memtable_entries: 20, fanout: 3, bloom_in_memory_up_to: 1000 };
        let (c, _) = Catalog::open(&d.join("c"), &s, cfg.clone()).unwrap();
        for id in ["A", "B", "C", "D", "E", "F"] {
            node(&s, &c, id);
        }
        rel(&s, &c, "A", "B", "decided_in", 0.9, 1, Op::Put);
        rel(&s, &c, "B", "C", "derived_from", 0.8, 1, Op::Put);
        rel(&s, &c, "C", "A", "refers_to", 0.7, 1, Op::Put); // cycle A-B-C-A
        rel(&s, &c, "C", "D", "derived_from", 0.2, 1, Op::Put);
        rel(&s, &c, "D", "E", "derived_from", 0.9, 1, Op::Put);
        rel(&s, &c, "E", "GHOST", "refers_to", 0.9, 1, Op::Put); // GHOST has no record: orphan
        let n = neighbors(&c, "A", Dir::Both, &[], 0.0, 10).unwrap();
        assert_eq!(n.len(), 2, "A->B and C->A");
        assert_eq!(neighbors(&c, "A", Dir::Out, &[], 0.0, 10).unwrap()[0].to, "B");
        assert_eq!(neighbors(&c, "A", Dir::In, &[], 0.0, 10).unwrap()[0].from, "C");
        assert_eq!(neighbors(&c, "C", Dir::Out, &["derived_from".to_string()], 0.5, 10).unwrap().len(), 0, "C->D is below 0.5");
        assert_eq!(neighbors(&c, "C", Dir::Out, &["derived_from".to_string()], 0.1, 10).unwrap().len(), 1);
        // Traversal terminates on the cycle and respects depth.
        let t = traverse(&c, &["A".to_string()], &TraverseOpts { max_depth: 6, ..Default::default() }).unwrap();
        let ids: Vec<&str> = t.nodes.iter().map(|(i, _)| i.as_str()).collect();
        assert_eq!(ids.iter().filter(|i| **i == "A").count(), 1, "no node visited twice");
        assert!(t.cycles_skipped > 0 && ids.contains(&"E") && ids.contains(&"GHOST"));
        let shallow = traverse(&c, &["A".to_string()], &TraverseOpts { max_depth: 1, ..Default::default() }).unwrap();
        assert_eq!(shallow.nodes.iter().map(|(i, _)| i.as_str()).collect::<std::collections::BTreeSet<_>>(), ["A", "B", "C"].into_iter().collect());
        let capped = traverse(&c, &["A".to_string()], &TraverseOpts { max_depth: 6, max_nodes: 3, ..Default::default() }).unwrap();
        assert!(capped.truncated && capped.nodes.len() == 3);
        let hi = traverse(&c, &["A".to_string()], &TraverseOpts { max_depth: 6, min_conf: 0.5, ..Default::default() }).unwrap();
        assert!(!hi.nodes.iter().any(|(i, _)| i == "D"), "the 0.2 edge is not followed");
        // Orphans are reported.
        let o = orphans(&c, 10).unwrap();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].to, "GHOST");
        // Update keeps history; delete removes the edge from adjacency but not from history.
        rel(&s, &c, "A", "B", "decided_in", 0.5, 2, Op::Put);
        assert_eq!(neighbors(&c, "A", Dir::Out, &[], 0.0, 10).unwrap()[0].confidence, 0.5);
        assert_eq!(c.versions(&rel_id("A", "decided_in", "B")).unwrap().len(), 2);
        assert_eq!(c.versions(&rel_id("A", "decided_in", "B")).unwrap()[0].ver, 1);
        rel(&s, &c, "C", "D", "derived_from", 0.2, 2, Op::Del);
        assert!(neighbors(&c, "D", Dir::In, &[], 0.0, 10).unwrap().is_empty());
        // The graph survives a rebuild of the catalog from the journal.
        drop(c);
        let (c2, rep) = Catalog::rebuild(&d.join("c"), &s, cfg).unwrap();
        assert!(rep.rebuilt);
        assert_eq!(neighbors(&c2, "A", Dir::Out, &[], 0.0, 10).unwrap()[0].confidence, 0.5);
        assert_eq!(traverse(&c2, &["A".to_string()], &TraverseOpts { max_depth: 6, ..Default::default() }).unwrap().nodes.len(), 3, "after C->D was deleted only A, B, C remain connected");
    }
}
