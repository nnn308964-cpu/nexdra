//! Capability catalogue: bounded search, filters, paging, atomic tool+skill loading, refusal of tools without a
//! valid skill, no duplicate loads. Fake tools only; the real built-in tools are checked in host/tests/discovery.rs.

use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::catalog::{check_skill, Catalog, DiscoverTool, ToolSkill, ToolSource, MAX_PAGE, MAX_SUMMARY};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
enum SkillKind {
    Good,
    None,
    WrongMajor,
    Empty,
    NeverNamesTool,
}

struct Fake {
    spec: ToolSpec,
    skill: SkillKind,
    runs: Arc<AtomicUsize>,
}

impl Tool for Fake {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn skill(&self) -> Option<ToolSkill> {
        let id = &self.spec.id;
        match self.skill {
            SkillKind::None => None,
            SkillKind::Good => Some(ToolSkill { version: "1.0.0".into(), tool_version: "1.2.0".into(), body: format!("Use {} like this.", id) }),
            SkillKind::WrongMajor => Some(ToolSkill { version: "1.0.0".into(), tool_version: "2.0.0".into(), body: format!("Use {}", id) }),
            SkillKind::Empty => Some(ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: "  ".into() }),
            SkillKind::NeverNamesTool => Some(ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: "generic advice".into() }),
        }
    }
    fn needs(&self, _i: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }
    fn execute(&self, _c: &ExecContext, _g: &[Grant], _i: &Value) -> Result<Value, ToolError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(Value::obj())
    }
}

fn spec(id: &str, desc: &str) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: id.into(),
        description: desc.into(),
        version: "1.2.0".into(),
        input_schema: Value::obj().with("type", Value::str("object")),
        output_schema: Value::obj().with("type", Value::str("object")),
        permissions: vec![Category::Read],
        platforms: ["linux", "android", "macos", "windows"].iter().map(|o| (*o, Support::Supported)).collect(),
        timeout: Duration::from_secs(5),
        classification: Classification::READ_ONLY,
    }
}

fn env(tools: Vec<(&str, &str, SkillKind)>) -> (Arc<Executor>, Arc<Catalog>, Arc<AtomicUsize>) {
    let bus = Arc::new(EventBus::new());
    let exec = Arc::new(Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus))));
    let runs = Arc::new(AtomicUsize::new(0));
    for (id, desc, sk) in tools {
        exec.register(Arc::new(Fake { spec: spec(id, desc), skill: sk, runs: runs.clone() })).unwrap();
    }
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(exec.clone(), "test")));
    exec.register(Arc::new(DiscoverTool::new(cat.clone()))).unwrap();
    (exec, cat, runs)
}

fn ids(v: &Value) -> Vec<String> {
    v.get("results").unwrap().as_array().unwrap().iter().map(|r| r.get("id").unwrap().as_str().unwrap().to_string()).collect()
}

#[test]
fn search_finds_by_words_ranks_by_match_and_never_lists_the_meta_tool() {
    let (_e, cat, runs) = env(vec![("alpha_read", "read a file from disk", SkillKind::Good), ("beta_net", "fetch a web page", SkillKind::Good)]);
    let r = cat.search("read file", None, &[], None, 1, 10);
    assert_eq!(ids(&r)[0], "alpha_read", "the better match ranks first (both match the tag read)");
    assert!(!ids(&cat.search("", None, &[], None, 1, 10)).contains(&"discover_capabilities".to_string()));
    assert_eq!(runs.load(Ordering::SeqCst), 0, "searching never runs a tool");
    assert!(cat.loaded().is_empty(), "searching loads nothing");
}

#[test]
fn results_are_bounded_paginated_and_summaries_are_cut() {
    let long = "x".repeat(500);
    let tools: Vec<(String, String)> = (0..45).map(|i| (format!("t{:02}", i), long.clone())).collect();
    let (_e, cat, _r) = env(tools.iter().map(|(a, b)| (a.as_str(), b.as_str(), SkillKind::Good)).collect());
    let p1 = cat.search("", None, &[], None, 1, 1000); // an absurd limit is clamped
    assert_eq!(ids(&p1).len(), MAX_PAGE);
    assert_eq!(p1.get("total").unwrap().as_i64(), Some(45));
    assert_eq!(p1.get("next_page").unwrap().as_i64(), Some(2));
    let p3 = cat.search("", None, &[], None, 3, MAX_PAGE);
    assert_eq!(ids(&p3).len(), 5);
    assert!(p3.get("next_page").is_none());
    let s = p1.get("results").unwrap().as_array().unwrap()[0].get("summary").unwrap().as_str().unwrap().to_string();
    assert!(s.chars().count() <= MAX_SUMMARY + 1);
    // no schema and no skill text in search results
    let text = format!("{:?}", p1);
    assert!(!text.contains("input_schema") && !text.contains("Use t00"));
}

#[test]
fn filters_by_kind_tag_and_status() {
    let (_e, cat, _r) = env(vec![("good", "a tool", SkillKind::Good), ("noskill", "a tool", SkillKind::None)]);
    assert_eq!(ids(&cat.search("", Some("agent"), &[], None, 1, 10)).len(), 0);
    assert_eq!(ids(&cat.search("", Some("tool"), &["read".to_string()], None, 1, 10)).len(), 2);
    assert_eq!(ids(&cat.search("", None, &["mutating".to_string()], None, 1, 10)).len(), 0);
    assert_eq!(ids(&cat.search("", None, &[], Some("available"), 1, 10)), vec!["good"]);
    assert_eq!(ids(&cat.search("", None, &[], Some("unavailable"), 1, 10)), vec!["noskill"]);
}

#[test]
fn loading_a_tool_returns_schema_and_skill_together_once() {
    let (_e, cat, _r) = env(vec![("good", "a tool", SkillKind::Good)]);
    let r = cat.load("tool", "good").unwrap();
    assert_eq!(r.get("guidance").unwrap().as_str(), Some("Use good like this."));
    assert!(r.get("details").unwrap().get("input_schema").is_some());
    assert_eq!(r.get("details").unwrap().get("skill_version").unwrap().as_str(), Some("1.0.0"));
    assert!(cat.is_loaded("good"));
    // a second load does not repeat the schema or the skill
    let again = cat.load("tool", "good").unwrap();
    assert_eq!(again.get("already_loaded").and_then(|b| b.as_bool()), Some(true));
    assert!(again.get("guidance").is_none() && again.get("details").is_none());
    assert!(cat.unload("good") && !cat.is_loaded("good"));
}

#[test]
fn a_tool_without_a_valid_compatible_skill_is_refused_and_not_exposed() {
    for (sk, why) in [(SkillKind::None, "no usage skill"), (SkillKind::WrongMajor, "tool version"), (SkillKind::Empty, "empty"), (SkillKind::NeverNamesTool, "never names")] {
        let (_e, cat, _r) = env(vec![("t", "a tool", sk)]);
        let err = cat.load("tool", "t").unwrap_err();
        assert!(err.contains(why), "{} in {}", why, err);
        assert!(!cat.is_loaded("t"), "a refused tool must not become callable");
        let found = cat.search("", None, &[], None, 1, 10);
        assert!(format!("{:?}", found).contains("invalid"), "search says why");
    }
}

#[test]
fn unknown_kind_and_unknown_tool_are_clear_errors() {
    let (_e, cat, _r) = env(vec![("good", "a tool", SkillKind::Good)]);
    assert!(cat.load("agent", "x").unwrap_err().contains("no capability source of kind 'agent'"));
    assert!(cat.load("tool", "nope").unwrap_err().contains("unknown tool"));
    assert!(cat.inspect("tool", "nope").is_err());
}

#[test]
fn a_source_for_a_kind_is_replaced_not_duplicated() {
    let (exec, cat, _r) = env(vec![("good", "a tool", SkillKind::Good)]);
    cat.add_source(Arc::new(ToolSource::new(exec.clone(), "again")));
    assert_eq!(ids(&cat.search("", None, &[], None, 1, 10)), vec!["good"]);
    cat.remove_source("tool");
    assert!(ids(&cat.search("", None, &[], None, 1, 10)).is_empty());
}

#[test]
fn the_meta_tool_runs_through_the_executor_and_needs_no_grants() {
    let (exec, cat, runs) = env(vec![("good", "a tool", SkillKind::Good)]);
    assert!(exec.get_tool("discover_capabilities").unwrap().skill().is_some(), "the meta-tool has its own skill too");
    let t = exec.get_tool("discover_capabilities").unwrap();
    assert!(t.needs(&Value::obj()).unwrap().is_empty());
    let ctx = ExecContext {
        principal: nexdra_kernel::permissions::Principal::root("t", &[], &[], &[]).unwrap(),
        cancel: Arc::new(Default::default()),
        deadline: std::time::Instant::now() + Duration::from_secs(5),
        correlation_id: "c".into(),
    };
    let out = t.execute(&ctx, &[], &Value::obj().with("action", Value::str("load")).with("id", Value::str("good"))).unwrap();
    assert!(out.get("guidance").is_some());
    assert!(cat.is_loaded("good"));
    assert_eq!(runs.load(Ordering::SeqCst), 0, "loading is not running");
    assert!(t.execute(&ctx, &[], &Value::obj().with("action", Value::str("explode"))).is_err());
    assert!(t.execute(&ctx, &[], &Value::obj().with("action", Value::str("load"))).is_err(), "id is required");
}

#[test]
fn check_skill_rules() {
    let s = spec("x", "d");
    let ok = ToolSkill { version: "1".into(), tool_version: "1.9.9".into(), body: "x does things".into() };
    assert!(check_skill(&s, &ok).is_ok());
    assert!(check_skill(&s, &ToolSkill { version: "".into(), ..ok.clone() }).is_err());
    assert!(check_skill(&s, &ToolSkill { body: "x ".repeat(40_000), ..ok.clone() }).unwrap_err().contains("too large"));
    assert!(check_skill(&s, &ToolSkill { tool_version: "".into(), ..ok }).is_err());
}
