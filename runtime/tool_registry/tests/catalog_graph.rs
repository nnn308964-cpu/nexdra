//! Catalogue rules that apply to every kind: dependency resolution (missing, unavailable, cyclic), duplicate ids,
//! ambiguous ids across kinds, deterministic relevance ranking, and the optional model-assisted ranker that may only
//! reorder. Fake sources only.
use nexdra_kernel::json::Value;
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Catalog, Descriptor, Status};
use std::sync::Arc;

struct Fake {
    kind: &'static str,
    items: Vec<Descriptor>,
}
impl CapabilitySource for Fake {
    fn kind(&self) -> &str {
        self.kind
    }
    fn list(&self) -> Vec<Descriptor> {
        self.items.clone()
    }
    fn inspect(&self, id: &str) -> Result<Value, String> {
        Ok(Value::obj().with("id", Value::str(id)))
    }
    fn load(&self, id: &str) -> Result<Bundle, String> {
        Ok(Bundle { id: id.into(), kind: self.kind.into(), details: Value::obj(), guidance: format!("guidance for {}", id), activates: vec![] })
    }
}

fn d(kind: &str, id: &str, summary: &str, tags: &[&str], requires: &[&str]) -> Descriptor {
    Descriptor {
        id: id.into(),
        kind: kind.into(),
        name: id.into(),
        version: "1.0.0".into(),
        summary: summary.into(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        source: "test".into(),
        status: Status::Available,
        requires: requires.iter().map(|r| r.to_string()).collect(),
    }
}

fn cat(kinds: Vec<(&'static str, Vec<Descriptor>)>) -> Arc<Catalog> {
    let c = Catalog::new();
    for (kind, items) in kinds {
        c.add_source(Arc::new(Fake { kind, items }));
    }
    c
}

fn rows(v: &Value) -> Vec<Value> {
    v.get("results").unwrap().as_array().unwrap().to_vec()
}
fn status_of(c: &Catalog, id: &str) -> String {
    let r = c.search(id, None, &[], None, 1, 20);
    rows(&r).iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(id)).and_then(|x| x.get("status").and_then(|s| s.as_str()).map(String::from)).unwrap_or_default()
}

#[test]
fn missing_unavailable_and_cyclic_dependencies_make_a_capability_invalid_and_unloadable() {
    let c = cat(vec![
        (
            "skill",
            vec![d("skill", "base", "a base skill", &[], &[]), d("skill", "needs-ghost", "needs something absent", &[], &["tool:ghost"]), d("skill", "needs-base", "fine", &[], &["skill:base"])],
        ),
        (
            "workflow",
            vec![
                d("workflow", "a", "cycle a", &[], &["workflow:b"]),
                d("workflow", "b", "cycle b", &[], &["workflow:c"]),
                d("workflow", "c", "cycle c", &[], &["workflow:a"]),
                d("workflow", "chain", "depends on a broken skill", &[], &["skill:needs-ghost"]),
            ],
        ),
    ]);
    assert_eq!(status_of(&c, "base"), "available");
    assert_eq!(status_of(&c, "needs-base"), "available");
    assert!(status_of(&c, "needs-ghost").contains("missing dependency tool:ghost"), "{}", status_of(&c, "needs-ghost"));
    for id in ["a", "b", "c"] {
        assert!(status_of(&c, id).contains("dependency cycle"), "{}: {}", id, status_of(&c, id));
    }
    assert!(status_of(&c, "chain").contains("is not available"), "{}", status_of(&c, "chain"));
    let err = c.load("skill", "needs-ghost").unwrap_err();
    assert!(err.contains("not loaded") && err.contains("missing dependency"), "{}", err);
    assert!(c.load("skill", "needs-base").is_ok());
}

#[test]
fn a_duplicate_id_inside_a_kind_is_reported_not_merged() {
    let c = cat(vec![("skill", vec![d("skill", "same", "first", &[], &[]), d("skill", "same", "second", &[], &[])])]);
    let r = c.search("same", None, &[], None, 1, 10);
    let st: Vec<String> = rows(&r).iter().map(|x| x.get("status").and_then(|s| s.as_str()).unwrap().to_string()).collect();
    assert_eq!(st.iter().filter(|s| *s == "available").count(), 1, "{:?}", st);
    assert!(st.iter().any(|s| s.contains("duplicate skill id")), "{:?}", st);
}

#[test]
fn an_id_shared_by_two_kinds_must_be_disambiguated() {
    let c = cat(vec![("skill", vec![d("skill", "review", "skill", &[], &[])]), ("agent", vec![d("agent", "review", "agent", &[], &[])])]);
    let e = c.resolve_kind("review").unwrap_err();
    assert!(e.contains("several kinds") && e.contains("agent") && e.contains("skill"), "{}", e);
    assert!(c.resolve_kind("nothing").unwrap_err().contains("nothing named"));
    let r = c.search("review", None, &[], None, 1, 10);
    assert!(rows(&r).iter().all(|x| x.get("same_id_in_other_kind").and_then(|b| b.as_bool()) == Some(true)));
}

#[test]
fn ranking_is_weighted_stemmed_deterministic_and_puts_available_first() {
    let mut broken = d("skill", "review-code", "reviews code carefully", &["review"], &["tool:ghost"]);
    broken.status = Status::Available;
    let c = cat(vec![(
        "skill",
        vec![
            d("skill", "notes", "a place where reviewing of files is mentioned once", &[], &[]),
            d("skill", "file-review", "review files for defects", &["review"], &[]),
            d("skill", "reviewer", "unrelated words", &[], &[]),
            broken,
        ],
    )]);
    let order = |q: &str| -> Vec<String> { rows(&c.search(q, None, &[], None, 1, 20)).iter().map(|x| x.get("id").and_then(|i| i.as_str()).unwrap().to_string()).collect() };
    let first = order("reviewing files");
    assert_eq!(first[0], "file-review", "id + tag + summary match outranks a passing mention: {:?}", first);
    assert_eq!(*first.last().unwrap(), "review-code", "an invalid capability is listed after the available ones: {:?}", first);
    for _ in 0..5 {
        assert_eq!(order("reviewing files"), first, "same query, same order");
    }
}

#[test]
fn a_model_assisted_ranker_can_only_reorder_and_failure_keeps_the_deterministic_order() {
    let c = cat(vec![("skill", vec![d("skill", "alpha", "alpha thing", &[], &[]), d("skill", "beta", "alpha thing too", &[], &[]), d("skill", "gamma", "alpha thing three", &[], &[])])]);
    let ids = |c: &Catalog| -> Vec<String> { rows(&c.search("alpha", None, &[], None, 1, 20)).iter().map(|x| x.get("id").and_then(|i| i.as_str()).unwrap().to_string()).collect() };
    let base = ids(&c);
    c.set_ranker(Some(Arc::new(|_q, cands| Some(vec!["skill:gamma".to_string(), "skill:invented".to_string(), cands[0].clone()]))));
    let ranked = ids(&c);
    assert_eq!(ranked[0], "gamma");
    assert_eq!(ranked.len(), base.len(), "nothing added, nothing hidden");
    assert!(!ranked.contains(&"invented".to_string()));
    c.set_ranker(Some(Arc::new(|_q, _c| None)));
    assert_eq!(ids(&c), base, "a ranker that fails changes nothing");
    // the ranker does not touch availability or loading rules
    let c2 = cat(vec![("skill", vec![d("skill", "x", "word", &[], &["tool:none"]), d("skill", "y", "word", &[], &[])])]);
    c2.set_ranker(Some(Arc::new(|_q, _c| Some(vec!["skill:x".into()]))));
    assert!(c2.load("skill", "x").is_err());
}
