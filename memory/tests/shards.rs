use nexdra_kernel::json::Value;
use nexdra_memory::engine::{EngineConfig, NewRecord};
use nexdra_memory::shards::ShardRouter;
use nexdra_memory::util::tmp_dir;

fn rec(ns: &str, id: &str, text: &str) -> NewRecord {
    NewRecord::new(ns, "memory", "s", Value::obj().with("text", Value::str(text))).id(id)
}

#[test]
fn scopes_are_physically_separate_persist_and_search_across_with_bounds() {
    let root = tmp_dir("sh1");
    {
        let r = ShardRouter::open(&root, EngineConfig::default(), 2, 2).unwrap();
        r.put("global", rec("global", "g1", "The shared style guide uses four spaces")).unwrap();
        r.put("project:a", rec("project:a", "a1", "Project A deploys on friday with the style checklist")).unwrap();
        r.put("project:b", rec("project:b", "b1", "Project B secret roadmap mentions the style rewrite")).unwrap();
        assert!(r.open_count() <= 2, "open engines are bounded");
        // isolation: another scope's record is invisible
        assert!(r.get("project:a", "b1").unwrap().is_none());
        let (hits, skipped) = r.search("style", &["global".into(), "project:a".into(), "project:b".into()], 10).unwrap();
        assert_eq!(skipped, vec!["project:b"], "fan-out is bounded and the rest is reported");
        assert!(hits.iter().any(|h| h.id == "g1") && hits.iter().any(|h| h.id == "a1") && !hits.iter().any(|h| h.id == "b1"));
    }
    let r = ShardRouter::open(&root, EngineConfig::default(), 2, 3).unwrap();
    assert_eq!(r.scopes().len(), 3, "manifest survives a restart");
    assert!(r.get("project:b", "b1").unwrap().is_some());
    assert!(r.drop_scope("project:b").unwrap());
    assert!(r.get("project:b", "b1").unwrap().is_none());
    assert_eq!(ShardRouter::open(&root, EngineConfig::default(), 2, 3).unwrap().scopes().len(), 2);
    assert!(!r.drop_scope("project:nope").unwrap());
}
