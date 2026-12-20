//! A removed relationship disappears from neighbour queries (both directions), stays gone after the catalog is rebuilt from the journal,
//! and can be added again. Regression: the delete tombstone used to carry no endpoints, so the adjacency index kept the edge.
use nexdra_kernel::json::Value;
use nexdra_memory::engine::{Engine, EngineConfig, NewRecord};
use nexdra_memory::graph::{neighbors, Dir};
use nexdra_memory::util::tmp_dir;

fn rec(id: &str) -> NewRecord {
    NewRecord::new("global", "memory", "s", Value::obj().with("text", Value::str(id))).id(id)
}

#[test]
fn an_unrelated_edge_is_gone_from_both_directions_after_a_rebuild_and_can_return() {
    let dir = tmp_dir("unrelate");
    {
        let e = Engine::open(&dir, EngineConfig::default()).unwrap();
        e.put(rec("a")).unwrap();
        e.put(rec("b")).unwrap();
        e.put(rec("c")).unwrap();
        e.relate("a", "b", "supports", 1.0, "s", "global").unwrap();
        e.relate("a", "c", "supports", 1.0, "s", "global").unwrap();
        let cat = e.catalog();
        assert_eq!(neighbors(&cat, "a", Dir::Out, &[], 0.0, 10).unwrap().len(), 2);
        e.unrelate("a", "b", "supports").unwrap();
        assert_eq!(neighbors(&cat, "a", Dir::Out, &[], 0.0, 10).unwrap().iter().map(|x| x.to.clone()).collect::<Vec<_>>(), vec!["c"], "out edge removed, the other kept");
        assert!(neighbors(&cat, "b", Dir::In, &[], 0.0, 10).unwrap().is_empty(), "in edge removed");
    }
    // a fresh open replays the journal and must give the same answer
    {
        let e = Engine::open(&dir, EngineConfig::default()).unwrap();
        let cat = e.catalog();
        assert_eq!(neighbors(&cat, "a", Dir::Both, &[], 0.0, 10).unwrap().len(), 1);
        assert!(neighbors(&cat, "b", Dir::Both, &[], 0.0, 10).unwrap().is_empty());
        // and the relation can be added again
        e.relate("a", "b", "supports", 0.8, "s", "global").unwrap();
        assert_eq!(neighbors(&cat, "a", Dir::Out, &[], 0.0, 10).unwrap().len(), 2);
        assert!(e.verify().unwrap().orphan_relations == 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_deletion_inside_a_batch_is_atomic_with_its_companions_and_namespaces_page_by_id() {
    let dir = tmp_dir("batchdel");
    let e = Engine::open(&dir, EngineConfig::default()).unwrap();
    for i in 0..7 {
        e.put(NewRecord::new("pg", "memory", "s", Value::obj().with("text", Value::str("x"))).id(&format!("r{}", i))).unwrap();
    }
    e.relate("r0", "r1", "supports", 1.0, "s", "pg").unwrap();
    let rid = nexdra_memory::graph::rel_id("r0", "supports", "r1");
    // the delete and a new record commit together
    e.put_batch(vec![NewRecord::tombstone(&rid), NewRecord::new("pg", "memory", "s", Value::obj().with("text", Value::str("y"))).id("extra")]).unwrap();
    assert!(e.get(&rid).unwrap().map(|r| r.deleted).unwrap_or(true), "the relationship is gone");
    assert!(neighbors(&e.catalog(), "r0", Dir::Out, &[], 0.0, 10).unwrap().is_empty());
    assert!(e.get("extra").unwrap().is_some());
    // a batch that deletes something missing fails as a whole
    let err = e.put_batch(vec![NewRecord::new("pg", "memory", "s", Value::obj()).id("never"), NewRecord::tombstone("no-such-record")]);
    assert!(err.is_err());
    assert!(e.get("never").unwrap().is_none(), "nothing from the failed batch was written");
    // paging by id: 3 at a time, no overlap, nothing missed
    let mut seen = vec![];
    let mut after: Option<String> = None;
    loop {
        let page: Vec<_> = e.page_ns("pg", after.as_deref(), 3).unwrap().into_iter().filter(|r| r.kind == "memory").collect();
        if page.is_empty() {
            break;
        }
        after = page.last().map(|r| r.id.clone());
        seen.extend(page.into_iter().map(|r| r.id));
    }
    let mut want: Vec<String> = (0..7).map(|i| format!("r{}", i)).chain(["extra".to_string()]).collect();
    want.sort();
    assert_eq!(seen, want);
    let _ = std::fs::remove_dir_all(&dir);
}
