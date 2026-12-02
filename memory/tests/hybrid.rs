//! Phase 6 acceptance: one interface over all methods, fusion measured against single methods, MMR/dedup/source
//! diversity, isolation of failures and timeouts, scope isolation, confidence and empty results.
use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use nexdra_memory::eval::ndcg_at_k;
use nexdra_memory::hybrid::{search, Confidence, Method, SearchRequest};
use nexdra_memory::util::tmp_dir;
use nexdra_memory::vector::{Embedder, FnEmbedder};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const GROUPS: &[&[&str]] = &[
    &["car", "automobile", "vehicle", "سيارة", "مركبة"],
    &["buy", "purchase", "acquire", "شراء", "اشترى"],
    &["sick", "ill", "unwell", "مريض"],
    &["doctor", "physician", "طبيب"],
    &["cheap", "inexpensive", "affordable", "رخيص"],
    &["database", "datastore", "قاعدة"],
];

fn concepts(fail: Arc<AtomicBool>, delay_ms: u64) -> Arc<dyn Embedder> {
    Arc::new(FnEmbedder {
        name: "concepts-test@1".into(),
        dim: GROUPS.len(),
        f: move |texts: &[String]| {
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            if fail.load(Ordering::SeqCst) {
                return Err("embedding provider is down".to_string());
            }
            Ok(texts
                .iter()
                .map(|t| {
                    let mut v = vec![0f32; GROUPS.len()];
                    for (w, _) in nexdra_memory::analysis::words(t) {
                        for (g, ws) in GROUPS.iter().enumerate() {
                            if ws.iter().any(|x| nexdra_memory::analysis::normalize(x) == w) {
                                v[g] += 1.0;
                            }
                        }
                    }
                    v
                })
                .collect())
        },
    })
}

fn engine(name: &str) -> (Arc<Engine>, Arc<AtomicBool>) {
    let e = Arc::new(Engine::open(&tmp_dir(name), EngineConfig::default()).unwrap());
    let fail = Arc::new(AtomicBool::new(false));
    e.add_model(concepts(fail.clone(), 0)).unwrap();
    (e, fail)
}

fn mem(e: &Engine, ns: &str, id: &str, src: &str, text: &str) {
    e.put(NewRecord::new(ns, "memory", src, Value::obj().with("text", Value::str(text))).id(id)).unwrap();
}

fn ids(r: &nexdra_memory::hybrid::Response) -> Vec<String> {
    r.hits.iter().map(|h| h.id.clone()).collect()
}

fn corpus(e: &Engine) {
    mem(e, "global", "car-en", "s1", "She wants to purchase an automobile that is inexpensive");
    mem(e, "global", "car-ar", "s2", "تريد شراء مركبة رخيصة");
    mem(e, "global", "med", "s3", "The physician said the patient is unwell");
    mem(e, "global", "pg", "s4", "Decision: PostgreSQL is the main datastore, with replication enabled");
    mem(e, "global", "garden", "s5", "The garden needs water twice a week in summer");
    mem(e, "global", "deploy", "s6", "The deployment pipeline builds the release and deploys the service");
    mem(e, "global", "rollback", "s7", "To roll back a failed deployment redeploy the previous release");
    e.embed_pending("concepts-test@1", 16, 10, true).unwrap();
}

#[test]
fn fusion_is_measured_against_each_method_alone_and_finds_what_either_misses() {
    let (e, _) = engine("h1");
    corpus(&e);
    let judged: Vec<(&str, Vec<(&str, u32)>)> = vec![
        ("buy a cheap car", vec![("car-en", 2), ("car-ar", 2)]),
        ("a sick person sees a doctor", vec![("med", 2)]),
        ("PostgreSQL replication", vec![("pg", 2)]),
        ("deployment release", vec![("deploy", 2), ("rollback", 2)]),
        ("roll back deployment", vec![("rollback", 2), ("deploy", 1)]),
        ("water the garden", vec![("garden", 2)]),
        ("اشترى سيارة", vec![("car-ar", 2), ("car-en", 2)]),
    ];
    let score = |methods: Option<Vec<Method>>| -> f64 {
        let mut t = 0.0;
        for (q, rel) in &judged {
            let mut req = SearchRequest::new(q, &["global"]);
            req.methods = methods.clone();
            req.mmr_lambda = 1.0;
            let r = search(&e, &req).unwrap();
            let rj: HashMap<String, u32> = rel.iter().map(|(k, g)| (k.to_string(), *g)).collect();
            t += ndcg_at_k(&ids(&r), &rj, 5);
        }
        t / judged.len() as f64
    };
    let (lex, dense, hybrid) = (score(Some(vec![Method::Lexical])), score(Some(vec![Method::Dense])), score(None));
    eprintln!("HYBRID-QUALITY ndcg@5 lexical={:.3} dense={:.3} hybrid={:.3} ({} queries)", lex, dense, hybrid, judged.len());
    assert!(hybrid > lex + 0.1 && hybrid > dense + 0.1, "fusion must beat both single methods here");
    assert!(hybrid >= 0.95, "{}", hybrid);
    let r = search(&e, &SearchRequest::new("buy a cheap car", &["global"])).unwrap();
    assert_eq!(r.hits.iter().take(2).map(|h| h.id.as_str()).collect::<std::collections::BTreeSet<_>>(), ["car-ar", "car-en"].into_iter().collect());
    assert!(r.hits[0].explanation.contains("dense"), "{}", r.hits[0].explanation);
    assert!(r.plan.contains(&Method::Lexical) && r.plan.contains(&Method::Dense));
}

#[test]
fn an_exact_identifier_wins_and_confidence_reflects_agreement() {
    let (e, _) = engine("h2");
    corpus(&e);
    let r = search(&e, &SearchRequest::new("pg", &["global"])).unwrap();
    assert_eq!(r.hits[0].id, "pg");
    assert_eq!(r.confidence, Confidence::High, "{}", r.confidence_reason);
    let r = search(&e, &SearchRequest::new("deployment pipeline release", &["global"])).unwrap();
    assert_eq!(r.hits[0].id, "deploy");
    assert!(r.confidence >= Confidence::Medium, "{} / {}", r.confidence.label(), r.confidence_reason);
    let r = search(&e, &SearchRequest::new("garden deployment tomato zebra quantum", &["global"])).unwrap();
    assert!(r.confidence <= Confidence::Low, "partial overlap only: {}", r.confidence_reason);
}

#[test]
fn near_duplicates_are_collapsed_mmr_adds_diversity_and_one_source_cannot_flood_the_results() {
    let (e, _) = engine("h3");
    mem(&e, "global", "d1", "src-a", "Deploy the service with the pipeline and verify the release health");
    mem(&e, "global", "d1-copy", "src-b", "Deploy the service with the pipeline and verify the release health");
    mem(&e, "global", "d2", "src-c", "Deploy the service with the pipeline then verify the release health checks");
    mem(&e, "global", "d3", "src-d", "Deploy the service with the pipeline and verify the release health status");
    mem(&e, "global", "div", "src-e", "Release notes: the mobile app now deploys faster on slow networks");
    let mut req = SearchRequest::new("deploy service pipeline verify release health", &["global"]);
    req.mmr_lambda = 1.0;
    let plain = search(&e, &req).unwrap();
    assert_eq!(plain.hits.iter().filter(|h| h.id == "d1" || h.id == "d1-copy").count(), 1, "identical content is one hit");
    let kept = plain.hits.iter().find(|h| h.id == "d1" || h.id == "d1-copy").unwrap();
    assert_eq!(kept.duplicates.len(), 1);
    let pos_plain = plain.hits.iter().position(|h| h.id == "div").unwrap();
    req.mmr_lambda = 0.4;
    let diverse = search(&e, &req).unwrap();
    let pos_div = diverse.hits.iter().position(|h| h.id == "div").unwrap();
    assert!(pos_div < pos_plain, "MMR moves the different record up: {} -> {}", pos_plain, pos_div);
    // Source diversity.
    for i in 0..6 {
        mem(&e, "global", &format!("flood{}", i), "same-source", &format!("unique flood record {} about deploy release", i));
    }
    let mut req = SearchRequest::new("flood deploy release", &["global"]);
    req.per_source = 2;
    req.limit = 10;
    let r = search(&e, &req).unwrap();
    assert!(r.hits.iter().filter(|h| h.src == "same-source").count() <= 2);
}

#[test]
fn a_failing_or_slow_method_never_fails_the_search() {
    let (e, fail) = engine("h4");
    corpus(&e);
    fail.store(true, Ordering::SeqCst);
    let r = search(&e, &SearchRequest::new("PostgreSQL replication", &["global"])).unwrap();
    assert_eq!(r.hits[0].id, "pg", "lexical still answers");
    assert!(r.failures.iter().any(|f| f.0 == Method::Dense && f.1.contains("down")), "{:?}", r.failures);
    // A slow provider is abandoned at the deadline.
    let e2 = Arc::new(Engine::open(&tmp_dir("h4b"), EngineConfig::default()).unwrap());
    let slow_on = Arc::new(AtomicBool::new(false));
    let flag = slow_on.clone();
    e2.add_model(Arc::new(FnEmbedder {
        name: "slow@1".into(),
        dim: 2,
        f: move |t: &[String]| {
            if flag.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            Ok(t.iter().map(|_| vec![1.0, 0.0]).collect())
        },
    }))
    .unwrap();
    mem(&e2, "global", "x", "s", "lexical answer about deployment");
    e2.embed_pending("slow@1", 8, 4, true).unwrap();
    slow_on.store(true, Ordering::SeqCst);
    let mut req = SearchRequest::new("deployment", &["global"]);
    req.timeout_ms = 100;
    let t = std::time::Instant::now();
    let r = search(&e2, &req).unwrap();
    assert!(t.elapsed().as_millis() < 450, "returned at the deadline, not after the slow provider: {:?}", t.elapsed());
    assert!(r.failures.iter().any(|f| f.0 == Method::Dense && f.1.contains("timed out")), "{:?}", r.failures);
    assert_eq!(ids(&r), vec!["x"]);
    // With only the failed method requested, the reason is explained.
    fail.store(true, Ordering::SeqCst);
    let mut req = SearchRequest::new("anything", &["global"]);
    req.methods = Some(vec![Method::Dense]);
    let r = search(&e, &req).unwrap();
    assert!(r.hits.is_empty() && r.empty_reason.as_deref().unwrap().contains("failed"), "{:?}", r.empty_reason);
}

#[test]
fn scopes_never_leak_and_a_search_without_a_scope_is_refused() {
    let (e, _) = engine("h5");
    mem(&e, "project:a", "a1", "s", "secret roadmap for project alpha deployment");
    mem(&e, "project:b", "b1", "s", "secret roadmap for project beta deployment");
    mem(&e, "conversation:c1", "c1", "s", "secret roadmap mentioned in a conversation");
    let only_a = search(&e, &SearchRequest::new("secret roadmap", &["project:a"])).unwrap();
    assert_eq!(ids(&only_a), vec!["a1"]);
    let both = search(&e, &SearchRequest::new("secret roadmap", &["project:*"])).unwrap();
    assert_eq!(both.hits.len(), 2);
    assert!(!ids(&both).contains(&"c1".to_string()));
    let exact_other = search(&e, &SearchRequest::new("b1", &["project:a"])).unwrap();
    assert!(exact_other.hits.is_empty(), "an exact id of another scope is not revealed");
    assert!(search(&e, &SearchRequest::new("secret", &[])).is_err());
}

#[test]
fn updates_deletes_graph_expansion_and_empty_results() {
    let (e, _) = engine("h6");
    mem(&e, "global", "old", "s", "the launch date is in March");
    mem(&e, "global", "rel1", "s", "completely different words about budgets");
    mem(&e, "global", "island", "s", "unrelated island record");
    let s = e.put(NewRecord::new("global", "memory", "s", Value::obj().with("text", Value::str("the launch date is in June"))).id("old")).unwrap();
    assert_eq!(s.ver, 2);
    assert_eq!(
        search(&e, &SearchRequest::new("March launch", &["global"])).unwrap().hits.iter().filter(|h| h.id == "old" && h.preview.contains("March")).count(),
        0,
        "the replaced version is not returned"
    );
    e.relate("old", "rel1", "depends_on", 0.9, "s", "global").unwrap();
    let r = search(&e, &SearchRequest::new("launch date", &["global"])).unwrap();
    assert_eq!(r.hits[0].id, "old");
    let g = r.hits.iter().find(|h| h.id == "rel1").expect("related record is pulled in by the graph");
    assert!(g.via.iter().all(|v| v.method == Method::Graph));
    e.delete("rel1", None).unwrap();
    assert!(!ids(&search(&e, &SearchRequest::new("budgets", &["global"])).unwrap()).contains(&"rel1".to_string()));
    let r = search(&e, &SearchRequest::new("the of and", &["global"])).unwrap();
    assert!(r.hits.is_empty() && r.confidence == Confidence::None);
    assert!(r.empty_reason.is_some() || r.plan.contains(&Method::Dense));
    let r = search(&e, &SearchRequest::new("zzzz unknownterm", &["global"])).unwrap();
    assert!(r.hits.is_empty() && r.empty_reason.as_deref().unwrap().contains("global"));
    let mut req = SearchRequest::new("launch", &["global"]);
    req.limit = 1000;
    assert!(search(&e, &req).unwrap().hits.len() <= 50, "result count is bounded");
}

#[test]
fn metrics_count_operations_and_failures() {
    use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
    use nexdra_memory::hybrid::{search, SearchRequest};
    let e = std::sync::Arc::new(Engine::open(&nexdra_memory::util::tmp_dir("met"), EngineConfig::default()).unwrap());
    for i in 0..3 {
        e.put(NewRecord::new("global", "memory", "s", nexdra_kernel::json::Value::obj().with("text", nexdra_kernel::json::Value::str("metric probe text"))).id(&format!("m{}", i))).unwrap();
    }
    assert!(search(&e, &SearchRequest::new("metric probe", &["global"])).is_ok());
    assert!(search(&e, &SearchRequest::new("", &["global"])).is_err());
    let s = e.stats();
    let m = s.get("metrics").unwrap();
    assert_eq!(m.get("puts").unwrap().as_i64(), Some(3));
    assert_eq!(m.get("searches").unwrap().as_i64(), Some(2));
    assert_eq!(m.get("search_errors").unwrap().as_i64(), Some(1));
}

#[test]
fn batch_write_is_atomic_versioned_and_searchable() {
    use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
    let dir = nexdra_memory::util::tmp_dir("batch");
    let e = std::sync::Arc::new(Engine::open(&dir, EngineConfig::default()).unwrap());
    let mk = |id: &str, t: &str| NewRecord::new("global", "memory", "s", nexdra_kernel::json::Value::obj().with("text", nexdra_kernel::json::Value::str(t))).id(id);
    let r = e.put_batch(vec![mk("a", "alpha first"), mk("b", "beta"), mk("a", "alpha second version")]).unwrap();
    assert_eq!((r[0].ver, r[2].ver), (1, 2));
    assert_eq!(e.get("a").unwrap().unwrap().body.get("text").unwrap().as_str(), Some("alpha second version"));
    // a conflict anywhere in the batch writes nothing
    assert!(e.put_batch(vec![mk("c", "gamma"), mk("b", "beta again").expect(9)]).is_err());
    assert!(e.get("c").unwrap().is_none());
    assert!(!nexdra_memory::hybrid::search(&e, &nexdra_memory::hybrid::SearchRequest::new("beta", &["global"])).unwrap().hits.is_empty());
    drop(e);
    // A search may still hold a clone on a worker thread for a moment after the last handle here is dropped (seen under load):
    // wait for the lock to be released instead of failing on that race.
    let mut reopened = None;
    for _ in 0..100 {
        match Engine::open(&dir, EngineConfig::default()) {
            Ok(x) => {
                reopened = Some(x);
                break;
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    assert!(reopened.expect("store reopens once the previous handle is gone").get("b").unwrap().is_some());
}
