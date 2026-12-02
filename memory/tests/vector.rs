//! Phase 5 acceptance: chunk provenance, embedding versions and migration, approximate search quality against exact
//! search, retryable jobs with provider failure, and different-wording retrieval through a stand-in concept model.
use nexdra_kernel::json::Value;
use nexdra_memory::store::{Addr, NewEntry, Op, Profile, Store};
use nexdra_memory::util::{tmp_dir, Rng};
use nexdra_memory::vector::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn put(s: &Store, id: &str, kind: &str, text: &str) -> (u64, Addr) {
    let c = s.append(NewEntry { id: id.into(), ns: "g".into(), kind: kind.into(), ver: 1, op: Op::Put, src: String::new(), body: Value::obj().with("text", Value::str(text)) }).unwrap();
    (c.seq, c.addr)
}

#[test]
fn chunks_respect_the_limit_keep_provenance_ranges_and_cover_the_text() {
    let text = "First paragraph about deployment. It has two sentences.\n\nSecond paragraph, in Arabic: هذه فقرة عن النشر والإصدار. وهذه جملة ثانية.\n\nThird paragraph is short.";
    let cs = chunk(text, 70, 10);
    assert!(cs.len() >= 3);
    for c in &cs {
        assert!(c.text.chars().count() <= 70, "{}", c.text.chars().count());
        assert!(text[c.start..c.end].contains(c.text.as_str()), "range reproduces the chunk");
    }
    assert_eq!(cs[0].start, 0);
    assert_eq!(cs.last().unwrap().end, text.len());
    // Every part of the text is inside some chunk.
    let mut covered = vec![false; text.len()];
    for c in &cs {
        covered[c.start..c.end].iter_mut().for_each(|x| *x = true);
    }
    assert!(covered.iter().all(|x| *x));
    assert!(chunk("", 100, 10).is_empty());
    assert_eq!(chunk("short", 100, 10).len(), 1);
}

#[test]
fn the_offline_embedder_sees_shared_word_parts_but_is_not_semantic() {
    let e = HashingEmbedder::new(256);
    let v = e.embed(&["deployment pipeline".into(), "deploying the pipeline".into(), "tomato garden soil".into(), "خط النشر والإصدار".into(), "خطوط النشر".into()]).unwrap();
    let sim = |a: usize, b: usize| dot(&v[a], &v[b]);
    assert!(sim(0, 1) > 0.5 && sim(0, 1) > sim(0, 2) + 0.3);
    assert!(sim(3, 4) > sim(3, 2) + 0.2, "Arabic variants cluster");
    assert!((dot(&v[0], &v[0]) - 1.0).abs() < 1e-4, "vectors are unit length");
    let s = e.embed(&["buy a car".into(), "purchase an automobile".into()]).unwrap();
    assert!(dot(&s[0], &s[1]) < 0.3, "no meaning model: synonyms are not close (documented limitation)");
}

#[test]
fn vectors_persist_search_exactly_reject_wrong_sizes_and_drop_a_torn_record() {
    let d = tmp_dir("vec1");
    let e = HashingEmbedder::new(64);
    let idx = VecIndex::open(&d, e.model(), 64).unwrap();
    let texts: Vec<String> = ["alpha beta gamma", "deployment of the service", "garden tomatoes soil", "database migration index"].iter().map(|s| s.to_string()).collect();
    let vs = e.embed(&texts).unwrap();
    let rows: Vec<(u64, Addr, Vec<f32>)> = vs.into_iter().enumerate().map(|(i, v)| (i as u64 + 1, Addr { seg: 1, off: i as u64 * 100, len: 50 }, v)).collect();
    idx.append(&rows).unwrap();
    assert!(idx.append(&[(9, Addr { seg: 1, off: 0, len: 1 }, vec![0.0; 3])]).is_err());
    let q = e.embed(&["deploying services".into()]).unwrap();
    let hits = idx.search(&q[0], 2, 4, &|_| true).unwrap();
    assert_eq!(hits[0].rec.seq, 2);
    assert_eq!(hits[0].rec.addr, Addr { seg: 1, off: 100, len: 50 }, "provenance: the journal address travels with the vector");
    let only_odd = idx.search(&q[0], 4, 4, &|r| r.seq % 2 == 1).unwrap();
    assert!(only_odd.iter().all(|h| h.rec.seq % 2 == 1));
    drop(idx);
    // A half-written record at the end is removed at open.
    let f = d.join("vec").join(e.model().replace(['/', ':'], "_")).join("vectors.bin");
    let mut data = std::fs::read(&f).unwrap();
    data.extend_from_slice(&[1, 2, 3, 4, 5]);
    std::fs::write(&f, data).unwrap();
    let idx = VecIndex::open(&d, e.model(), 64).unwrap();
    assert_eq!(idx.count(), 4);
    assert_eq!(idx.verify().unwrap(), 4);
    assert!(VecIndex::open(&d, e.model(), 32).is_err(), "dimension mismatch is refused");
}

#[test]
fn the_ivf_index_is_close_to_exact_search_and_includes_records_added_after_it_was_built() {
    let d = tmp_dir("vec2");
    let dim = 32;
    let idx = VecIndex::open(&d, "synthetic@1", dim).unwrap();
    let mut rng = Rng(42);
    // 40 clusters of 100 vectors each.
    let centers: Vec<Vec<f32>> = (0..40).map(|_| (0..dim).map(|_| (rng.next() % 2000) as f32 / 1000.0 - 1.0).collect()).collect();
    let mut rows = vec![];
    let mut all: Vec<Vec<f32>> = vec![];
    for i in 0..4000u64 {
        let c = &centers[(i % 40) as usize];
        let v: Vec<f32> = c.iter().map(|x| x + ((rng.next() % 1000) as f32 / 1000.0 - 0.5) * 0.4).collect();
        all.push(v.clone());
        rows.push((i + 1, Addr { seg: 1, off: i, len: 1 }, v));
    }
    idx.append(&rows).unwrap();
    let k = idx.build_ivf(7).unwrap();
    assert!(k >= 8, "{} lists", k);
    let (mut hit, mut total) = (0, 0);
    let mut exact_idx_time = std::time::Duration::ZERO;
    let mut ivf_time = std::time::Duration::ZERO;
    let exact_dir = tmp_dir("vec2e");
    let exact = VecIndex::open(&exact_dir, "synthetic@1", dim).unwrap();
    exact.append(&rows).unwrap();
    for qi in 0..40 {
        let q = &all[qi * 97 % 4000];
        let t = std::time::Instant::now();
        let truth = exact.search(q, 10, 1, &|_| true).unwrap();
        exact_idx_time += t.elapsed();
        let t = std::time::Instant::now();
        let got = idx.search(q, 10, 6, &|_| true).unwrap();
        ivf_time += t.elapsed();
        total += truth.len();
        hit += truth.iter().filter(|t| got.iter().any(|g| g.rec.seq == t.rec.seq)).count();
    }
    let recall = hit as f64 / total as f64;
    eprintln!("IVF recall@10={:.3} lists={} exact_ms={:.1} ivf_ms={:.1} (debug build, 4000x{})", recall, k, exact_idx_time.as_secs_f64() * 1000.0, ivf_time.as_secs_f64() * 1000.0, dim);
    assert!(recall >= 0.9, "recall {}", recall);
    // A record added after the build is found without rebuilding.
    let newv: Vec<f32> = (0..dim).map(|i| if i == 0 { 5.0 } else { 0.0 }).collect();
    idx.append(&[(9999, Addr { seg: 2, off: 0, len: 1 }, newv.clone())]).unwrap();
    assert_eq!(idx.search(&newv, 1, 1, &|_| true).unwrap()[0].rec.seq, 9999);
    drop(idx);
    let idx = VecIndex::open(&d, "synthetic@1", dim).unwrap();
    assert!(idx.has_ivf(), "the IVF index is reloaded");
    assert_eq!(idx.search(&newv, 1, 1, &|_| true).unwrap()[0].rec.seq, 9999);
    // Compaction removes dead records and invalidates the IVF index.
    let (before, after) = idx.compact(&|r| r.seq % 2 == 0).unwrap();
    assert_eq!((before, after), (4001, 2000));
    assert!(!idx.has_ivf());
}

#[test]
fn a_failing_provider_is_retried_exactly_where_it_stopped_and_other_models_are_unaffected() {
    let d = tmp_dir("vec3");
    let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
    for i in 0..10 {
        put(&s, &format!("m{}", i), "memory", &format!("memory record number {} about deployment", i));
    }
    put(&s, "msg", "message", "this message is not embedded by the default policy");
    let healthy = HashingEmbedder::new(64);
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let flaky = FnEmbedder {
        name: "flaky@1".into(),
        dim: 8,
        f: move |t: &[String]| {
            let n = c2.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                Err("provider unavailable (503)".to_string())
            } else {
                Ok(t.iter().map(|_| vec![1.0; 8]).collect())
            }
        },
    };
    let ih = VecIndex::open(&d, healthy.model(), 64).unwrap();
    let r = catch_up(&ih, &s, &healthy, &EmbedPolicy::default(), 4, 100, false).unwrap();
    assert!(r.done && r.embedded == 10 && r.error.is_none(), "{:?}", r);
    assert_eq!(ih.count(), 10, "the message was not embedded (selective embeddings)");
    // Second model: fails on its second batch.
    let ifl = VecIndex::open(&d, "flaky@1", 8).unwrap();
    let r = catch_up(&ifl, &s, &flaky, &EmbedPolicy::default(), 4, 100, false).unwrap();
    assert_eq!(r.embedded, 4, "first batch stored");
    assert!(r.error.as_deref().unwrap().contains("503") && r.attempts == 1);
    assert_eq!(ifl.count(), 4);
    assert!(coverage(&ifl, &s) < coverage(&ih, &s), "the failed model is only partly covered");
    // Within the back-off window nothing is tried; the healthy model keeps working.
    let w = catch_up(&ifl, &s, &flaky, &EmbedPolicy::default(), 4, 100, false).unwrap();
    assert!(w.waiting && w.embedded == 0);
    let q = healthy.embed(&["deployment".into()]).unwrap();
    assert!(!ih.search(&q[0], 3, 4, &|_| true).unwrap().is_empty());
    // Forced retry resumes at the failed records, with no duplicates.
    let r = catch_up(&ifl, &s, &flaky, &EmbedPolicy::default(), 4, 100, true).unwrap();
    assert!(r.done && r.error.is_none() && r.embedded == 6, "{:?}", r);
    assert_eq!(ifl.count(), 10);
    assert_eq!(coverage(&ifl, &s), coverage(&ih, &s));
    // Later records are picked up incrementally, and a new model version starts from zero (migration).
    put(&s, "m10", "memory", "a later memory record about migration");
    assert_eq!(catch_up(&ih, &s, &healthy, &EmbedPolicy::default(), 4, 100, false).unwrap().embedded, 1);
    let v2 = HashingEmbedder::new(32);
    let i2 = VecIndex::open(&d, v2.model(), 32).unwrap();
    assert_eq!(coverage(&i2, &s), 0.0);
    assert_eq!(catch_up(&i2, &s, &v2, &EmbedPolicy::default(), 50, 100, false).unwrap().embedded, 11);
    assert_eq!(ih.count(), 11);
}

struct Concepts;
const GROUPS: &[&[&str]] = &[
    &["car", "automobile", "vehicle", "سيارة", "مركبة"],
    &["buy", "purchase", "acquire", "شراء", "اشترى"],
    &["sick", "ill", "unwell", "مريض"],
    &["doctor", "physician", "طبيب"],
    &["cheap", "inexpensive", "affordable", "رخيص"],
];
impl Embedder for Concepts {
    fn model(&self) -> &str {
        "concepts-test@1"
    }
    fn dim(&self) -> usize {
        GROUPS.len()
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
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
    }
}

#[test]
fn different_wording_is_found_through_a_model_and_provenance_leads_back_to_the_source() {
    let d = tmp_dir("vec4");
    let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
    put(&s, "a", "memory", "She wants to purchase an automobile that is inexpensive");
    put(&s, "b", "memory", "The physician said the patient is unwell");
    put(&s, "c", "memory", "تريد شراء مركبة رخيصة");
    put(&s, "d", "memory", "The garden needs water twice a week");
    let m = Concepts;
    let idx = VecIndex::open(&d, m.model(), m.dim()).unwrap();
    catch_up(&idx, &s, &m, &EmbedPolicy { min_chars: 5, ..Default::default() }, 10, 10, false).unwrap();
    let q = m.embed(&["buy a cheap car".into()]).unwrap();
    let hits = idx.search(&q[0], 2, 1, &|_| true).unwrap();
    let ids: Vec<String> = hits.iter().map(|h| s.read(h.rec.addr).unwrap().id).collect();
    assert_eq!(ids.iter().map(|s| s.as_str()).collect::<std::collections::BTreeSet<_>>(), ["a", "c"].into_iter().collect(), "English and Arabic phrasings share no words with the query");
    let q2 = m.embed(&["a sick person visits a doctor".into()]).unwrap();
    assert_eq!(s.read(idx.search(&q2[0], 1, 1, &|_| true).unwrap()[0].rec.addr).unwrap().id, "b");
    let lex = nexdra_memory::lexical::parse_query("buy a cheap car");
    assert!(!lex.is_empty(), "the lexical query is valid but, having no shared words, would match nothing here");
}

#[test]
fn sparse_interface_scores_by_shared_weighted_terms() {
    let e = LexicalSparse;
    let a = e.encode("deploy deploy the service");
    let b = e.encode("service deployment");
    let c = e.encode("tomato garden");
    assert!(sparse_dot(&a, &b) > 0.0 && sparse_dot(&a, &c) == 0.0);
}
