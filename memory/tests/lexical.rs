//! Phase 3 acceptance: exact, Arabic, English, mixed-language, phrase, prefix and negative-term search; measured
//! ranking quality; incremental updates; corruption detection and full rebuild.
use nexdra_kernel::json::Value;
use nexdra_memory::catalog::{Catalog, CatalogConfig};
use nexdra_memory::eval::{mrr, ndcg_at_k, recall_at_k};
use nexdra_memory::lexical::{parse_query, LexConfig, Lexical};
use nexdra_memory::store::{NewEntry, Op, Profile, Store};
use nexdra_memory::util::tmp_dir;
use std::collections::HashMap;
use std::sync::Arc;

struct Rig {
    s: Store,
    c: Arc<Catalog>,
    l: Lexical,
}

fn rig(name: &str, memtable: usize) -> (Rig, std::path::PathBuf) {
    let d = tmp_dir(name);
    let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
    let (c, _) = Catalog::open(&d.join("c"), &s, CatalogConfig::default()).unwrap();
    let c = Arc::new(c);
    let (l, _) = Lexical::open(&d.join("l"), &s, LexConfig { memtable_docs: memtable, fanout: 3, ..Default::default() }).unwrap();
    let cc = c.clone();
    l.set_liveness(Arc::new(move |d| cc.latest(&d.id).ok().flatten().map(|v| v.seq == d.seq).unwrap_or(false)));
    (Rig { s, c, l }, d)
}

fn add(r: &Rig, id: &str, ns: &str, ver: u64, text: &str) {
    let c = r.s.append(NewEntry { id: id.into(), ns: ns.into(), kind: "note".into(), ver, op: Op::Put, src: String::new(), body: Value::obj().with("text", Value::str(text)) }).unwrap();
    let e = r.s.read(c.addr).unwrap();
    r.c.apply(&e, c.addr).unwrap();
    r.l.apply(&e, c.addr).unwrap();
}

fn remove(r: &Rig, id: &str, ns: &str, ver: u64) {
    let c = r.s.append(NewEntry { id: id.into(), ns: ns.into(), kind: "note".into(), ver, op: Op::Del, src: String::new(), body: Value::Null }).unwrap();
    let e = r.s.read(c.addr).unwrap();
    r.c.apply(&e, c.addr).unwrap();
    r.l.apply(&e, c.addr).unwrap();
}

fn find(r: &Rig, q: &str, k: usize) -> Vec<String> {
    let live = |d: &nexdra_memory::lexical::DocInfo| r.c.latest(&d.id).ok().flatten().map(|v| v.seq == d.seq).unwrap_or(false);
    r.l.search(&parse_query(q), k, &live).unwrap().into_iter().map(|h| h.doc.id).collect()
}

const CORPUS: &[(&str, &str)] = &[
    ("en-deploy", "The deployment pipeline builds the release, runs the test suite and then deploys the service to production."),
    ("en-rollback", "To roll back a failed deployment, redeploy the previous release tag and verify the health checks."),
    ("en-db", "The database migration adds an index to the users table; run migrations before starting the service."),
    ("en-auth", "Authentication uses short-lived tokens; refresh tokens are rotated on every login."),
    ("en-cache", "Cache invalidation happens when a record is updated, deleted or when its time to live expires."),
    ("en-backup", "Nightly backups are written to object storage and restored in a monthly recovery drill."),
    ("ar-deploy", "يقوم خط النشر ببناء الإصدار وتشغيل الاختبارات ثم نشر الخدمة في بيئة الإنتاج."),
    ("ar-rollback", "للتراجع عن نشر فاشل أعد نشر الإصدار السابق وتحقق من فحوصات الصحة."),
    ("ar-db", "ترحيل قاعدة البيانات يضيف فهرسا إلى جدول المستخدمين؛ شغّل عمليات الترحيل قبل بدء الخدمة."),
    ("ar-auth", "تستخدم المصادقة رموزا قصيرة العمر ويتم تدوير رموز التحديث عند كل تسجيل دخول."),
    ("ar-backup", "تُكتب النسخ الاحتياطية ليلا إلى التخزين السحابي وتُستعاد في تمرين شهري للتعافي."),
    ("mixed-1", "قرار المشروع: نستخدم PostgreSQL مع تفعيل replication لقاعدة البيانات الرئيسية."),
    ("mixed-2", "Decision: the mobile app caches تقارير المبيعات locally and syncs when online."),
    ("en-weather", "The picnic is planned for Saturday if the weather stays sunny and warm."),
    ("ar-weather", "الرحلة مقررة يوم السبت إذا بقي الطقس مشمسا ودافئا."),
];

#[test]
fn exact_english_arabic_mixed_phrase_prefix_and_negative_search() {
    let (r, _) = rig("lex1", 4);
    for (id, t) in CORPUS {
        add(&r, id, "global", 1, t);
    }
    assert!(r.l.segment_count() >= 1, "segments were flushed and merged during indexing");
    assert_eq!(find(&r, "deployment", 3)[0], "en-deploy");
    assert_eq!(find(&r, "database migrations", 2)[0], "en-db");
    let a = find(&r, "النشر", 3);
    assert!(a.contains(&"ar-deploy".to_string()) && a.contains(&"ar-rollback".to_string()), "the article is stripped, so both texts match: {:?}", a);
    assert!(find(&r, "نشر", 4).contains(&"ar-rollback".to_string()));
    assert_eq!(find(&r, "المصادقة", 2)[0], "ar-auth");
    assert_eq!(find(&r, "الأختبار", 5), vec!["ar-deploy"], "hamza variant and plural ending still match");
    assert_eq!(find(&r, "PostgreSQL replication", 2)[0], "mixed-1");
    assert_eq!(find(&r, "تقارير sync", 2)[0], "mixed-2");
    assert_eq!(find(&r, "\"roll back\"", 3), vec!["en-rollback"]);
    assert!(find(&r, "\"back roll\"", 3).is_empty(), "phrase order matters");
    assert_eq!(find(&r, "\"قاعدة البيانات\"", 5), vec!["ar-db"], "the phrase appears once; 'لقاعدة' carries a clitic that this light stemmer does not remove");
    assert_eq!(find(&r, "deploy*", 5)[0], "en-deploy", "prefix expands to deploy/deployment/deploys");
    assert!(find(&r, "deploy*", 5).contains(&"en-rollback".to_string()));
    let with = find(&r, "release", 5);
    assert!(with.contains(&"en-deploy".to_string()) && with.contains(&"en-rollback".to_string()));
    assert_eq!(find(&r, "release -failed", 5), vec!["en-deploy"], "negative term");
    assert_eq!(find(&r, "release -\"roll back\"", 5), vec!["en-deploy"], "negative phrase terms");
    assert_eq!(find(&r, "+tokens login", 5), vec!["en-auth"], "required term");
    assert!(find(&r, "the of and", 5).is_empty(), "only stop words: nothing to search");
    assert!(find(&r, "zzzunknown", 5).is_empty());
}

#[test]
fn ranking_quality_is_measured_on_a_labelled_set() {
    let (r, _) = rig("lex2", 5);
    for (id, t) in CORPUS {
        add(&r, id, "global", 1, t);
    }
    // (query, graded relevance)
    let judged: Vec<(&str, Vec<(&str, u32)>)> = vec![
        ("deploy release to production", vec![("en-deploy", 2), ("en-rollback", 1)]),
        ("roll back failed deployment", vec![("en-rollback", 2), ("en-deploy", 1)]),
        ("database index migration", vec![("en-db", 2)]),
        ("refresh tokens login", vec![("en-auth", 2)]),
        ("backups restore drill", vec![("en-backup", 2)]),
        ("نشر الخدمة الانتاج", vec![("ar-deploy", 2), ("ar-rollback", 1)]),
        ("التراجع عن النشر", vec![("ar-rollback", 2), ("ar-deploy", 1)]),
        ("فهرس جدول المستخدمين", vec![("ar-db", 2)]),
        ("رموز التحديث تسجيل الدخول", vec![("ar-auth", 2)]),
        ("النسخ الاحتياطية", vec![("ar-backup", 2)]),
        ("PostgreSQL قاعدة البيانات", vec![("mixed-1", 2)]),
        ("mobile app تقارير", vec![("mixed-2", 2)]),
        ("weather Saturday", vec![("en-weather", 2)]),
        ("الطقس السبت", vec![("ar-weather", 2)]),
    ];
    let (mut rec, mut ndcg, mut rr) = (0.0, 0.0, 0.0);
    for (q, rel) in &judged {
        let rj: HashMap<String, u32> = rel.iter().map(|(k, g)| (k.to_string(), *g)).collect();
        let got = find(&r, q, 10);
        rec += recall_at_k(&got, &rj, 5);
        ndcg += ndcg_at_k(&got, &rj, 5);
        rr += mrr(&got, &rj);
    }
    let n = judged.len() as f64;
    let (rec, ndcg, rr) = (rec / n, ndcg / n, rr / n);
    eprintln!("LEXICAL-QUALITY queries={} recall@5={:.3} ndcg@5={:.3} mrr={:.3}", judged.len(), rec, ndcg, rr);
    assert!(rec >= 0.95, "recall@5 {}", rec);
    assert!(ndcg >= 0.90, "ndcg@5 {}", ndcg);
    assert!(rr >= 0.90, "mrr {}", rr);
}

#[test]
fn updates_and_deletes_take_effect_without_rebuilding_and_filters_apply() {
    let (r, d) = rig("lex3", 3);
    for i in 0..30 {
        add(&r, &format!("n{}", i), if i % 2 == 0 { "project:a" } else { "project:b" }, 1, &format!("note number {} about gardening and tomatoes", i));
    }
    add(&r, "n3", "project:b", 2, "note about astronomy only");
    remove(&r, "n4", "project:a", 2);
    let tom = find(&r, "tomatoes", 50);
    assert_eq!(tom.len(), 28, "29 minus the replaced n3, minus the deleted n4 gives 28: {:?}", tom.len());
    assert!(!tom.contains(&"n3".to_string()) && !tom.contains(&"n4".to_string()));
    assert_eq!(find(&r, "astronomy", 5), vec!["n3"]);
    let only_a = |dd: &nexdra_memory::lexical::DocInfo| dd.ns == "project:a" && r.c.latest(&dd.id).ok().flatten().map(|v| v.seq == dd.seq).unwrap_or(false);
    let hits = r.l.search(&parse_query("tomatoes"), 100, &only_a).unwrap();
    assert_eq!(hits.len(), 14, "project:a has 15 even notes, one deleted");
    assert!(hits.iter().all(|h| h.doc.ns == "project:a"));
    // Merging drops the postings of replaced and deleted records.
    let before = r.l.doc_count();
    r.l.compact_all().unwrap();
    assert!(r.l.doc_count() < before, "{} -> {}", before, r.l.doc_count());
    assert_eq!(find(&r, "tomatoes", 50).len(), 28);
    assert_eq!(r.l.segment_count(), 1);
    assert!(r.l.verify().unwrap().ok());
    drop(r);
    assert!(d.exists());
}

#[test]
fn reopening_replays_only_the_unflushed_tail_and_a_damaged_index_is_detected_and_rebuilt() {
    let d = tmp_dir("lex4");
    let s = Store::open(&d.join("s"), Profile::standard()).unwrap();
    {
        let (l, _) = Lexical::open(&d.join("l"), &s, LexConfig { memtable_docs: 10, fanout: 4, ..Default::default() }).unwrap();
        for i in 0..25 {
            let c = s
                .append(NewEntry {
                    id: format!("d{}", i),
                    ns: "g".into(),
                    kind: "note".into(),
                    ver: 1,
                    op: Op::Put,
                    src: String::new(),
                    body: Value::obj().with("text", Value::str(&format!("alpha beta gamma record {}", i))),
                })
                .unwrap();
            l.apply(&s.read(c.addr).unwrap(), c.addr).unwrap();
        }
    }
    let (l, rep) = Lexical::open(&d.join("l"), &s, LexConfig { memtable_docs: 10, fanout: 4, ..Default::default() }).unwrap();
    assert!(!rep.rebuilt);
    assert_eq!(rep.replayed, 5, "20 records are in segments; only the last 5 are replayed");
    assert_eq!(l.search(&parse_query("alpha"), 100, &|_| true).unwrap().len(), 25);
    drop(l);
    // Flip a byte in a posting file: verify() notices.
    let post = std::fs::read_dir(d.join("l")).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().map(|e| e == "post").unwrap_or(false)).unwrap();
    let mut data = std::fs::read(&post).unwrap();
    data[3] ^= 0x20;
    std::fs::write(&post, data).unwrap();
    let (l, _) = Lexical::open(&d.join("l"), &s, LexConfig { memtable_docs: 10, fanout: 4, ..Default::default() }).unwrap();
    assert!(!l.verify().unwrap().ok());
    drop(l);
    let (l, rep) = Lexical::rebuild(&d.join("l"), &s, LexConfig { memtable_docs: 10, fanout: 4, ..Default::default() }).unwrap();
    assert!(rep.rebuilt && l.verify().unwrap().ok());
    assert_eq!(l.search(&parse_query("gamma"), 100, &|_| true).unwrap().len(), 25);
    // A destroyed manifest is rebuilt on open.
    drop(l);
    std::fs::write(d.join("l").join("LEX.json"), "{").unwrap();
    let (l, rep) = Lexical::open(&d.join("l"), &s, LexConfig::default()).unwrap();
    assert!(rep.rebuilt);
    assert_eq!(l.search(&parse_query("beta"), 100, &|_| true).unwrap().len(), 25);
}
