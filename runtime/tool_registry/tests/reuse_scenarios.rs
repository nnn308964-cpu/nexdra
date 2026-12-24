//! The ten capability-reuse tests of the NUCS spec (section 24.2), one test each, named by the spec's own item.
//! Real `Catalog`, real `Knowledge` store (on disk where restart matters), real `Executor` and `PermissionEngine` for item 8.
//! What these do NOT cover: a real MCP server or network registry; sources here are in-process.
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, PermissionEngine, Principal, Target};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Catalog, Decision, Descriptor, Status, ToolSource};
use nexdra_tool_runtime::knowledge::Knowledge;
use nexdra_tool_runtime::{ExecContext, ExecError, Executor, Need, Tool, ToolError, ToolSpec};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FRESH: u64 = 1000;

/// A source whose listing the test can change, as a provider that updates, gets disabled or loses its credentials would.
struct Live {
    source_id: String,
    items: Mutex<Vec<Descriptor>>,
    loads: AtomicUsize,
    /// What `inspect` shows as the input schema (None: the source shows none).
    schema: Mutex<Option<Value>>,
}
impl Live {
    fn new(source_id: &str, items: Vec<Descriptor>) -> Arc<Live> {
        Arc::new(Live { source_id: source_id.into(), items: Mutex::new(items), loads: AtomicUsize::new(0), schema: Mutex::new(None) })
    }
    fn set(&self, f: impl Fn(&mut Descriptor)) {
        self.items.lock().unwrap().iter_mut().for_each(f);
    }
}
/// The catalogue owns a handle; the test keeps the other end to change the listing.
struct Handle(Arc<Live>);
impl CapabilitySource for Handle {
    fn kind(&self) -> &str {
        "mcp"
    }
    fn source_id(&self) -> &str {
        &self.0.source_id
    }
    fn list(&self) -> Vec<Descriptor> {
        self.0.items.lock().unwrap().clone()
    }
    fn inspect(&self, id: &str) -> Result<Value, String> {
        let v = Value::obj().with("id", Value::str(id));
        Ok(match self.0.schema.lock().unwrap().clone() {
            Some(sc) => v.with("input_schema", sc),
            None => v,
        })
    }
    fn load(&self, id: &str) -> Result<Bundle, String> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Bundle { id: id.into(), kind: "mcp".into(), details: Value::obj(), guidance: "use it".into(), activates: vec![] })
    }
}

fn d(source: &str, id: &str, version: &str, summary: &str) -> Descriptor {
    Descriptor {
        id: id.into(),
        kind: "mcp".into(),
        name: id.into(),
        version: version.into(),
        summary: summary.into(),
        tags: vec![],
        source: source.into(),
        status: Status::Available,
        requires: vec![],
    }
}

struct Rig {
    cat: Arc<Catalog>,
    know: Arc<Knowledge>,
    github: Arc<Live>,
    files: Arc<Live>,
}

fn rig(path: Option<std::path::PathBuf>) -> Rig {
    let know = Arc::new(match path {
        Some(p) => Knowledge::open(p, FRESH).unwrap(),
        None => Knowledge::in_memory(FRESH),
    });
    let cat = Catalog::new();
    let github = Live::new("github", vec![d("github", "github", "1.0.0", "create issues and pull requests on GitHub")]);
    let files = Live::new("files", vec![d("files", "filesystem", "1.0.0", "read and write local files")]);
    cat.add_source(Arc::new(Handle(github.clone())));
    cat.add_source(Arc::new(Handle(files.clone())));
    cat.set_knowledge(Some(know.clone()));
    Rig { cat, know, github, files }
}

/// A first successful use: the catalogue lists, the capability is loaded (which verifies it).
fn first_use(r: &Rig, id: &str, now: u64) {
    r.cat.learn(now);
    r.cat.load("mcp", id).unwrap();
}

fn kind(d: &Decision) -> &'static str {
    match d {
        Decision::Reuse { .. } => "reuse",
        Decision::Revalidate { .. } => "revalidate",
        Decision::Discover(_) => "discover",
        Decision::NeedsSetup { .. } => "needs_setup",
        Decision::Blocked { .. } => "blocked",
    }
}

#[test]
fn item_1_a_request_with_no_matching_capability_triggers_discovery() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    assert_eq!(kind(&r.cat.decide("translate this video into subtitles", now, false)), "discover");
}

#[test]
fn item_2_a_second_equivalent_request_reuses_what_the_first_one_found_even_after_a_restart() {
    let dir = std::env::temp_dir().join(format!("nx-reuse2-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("knowledge.json");
    let _ = std::fs::remove_file(&file);
    let now = nexdra_kernel::capability::now();
    {
        let r = rig(Some(file.clone()));
        assert_eq!(kind(&r.cat.decide("open a github issue", now, false)), "revalidate", "known from the listing but never used successfully yet");
        first_use(&r, "github", now);
    }
    // a new process: a fresh catalogue and knowledge store opened from the same file
    let r2 = rig(Some(file));
    r2.cat.learn(now + 5);
    let again = r2.cat.decide("create a github pull request", now + 5, false);
    assert!(matches!(&again, Decision::Reuse { id, .. } if id == "github:mcp:github"), "{:?}", again);
}

#[test]
fn item_3_a_capability_already_loaded_prevents_discovery() {
    // tools are loaded per session; the knowledge store has nothing about it (a brand-new store), yet it is reused
    let know = Arc::new(Knowledge::in_memory(FRESH));
    let bus = Arc::new(EventBus::new());
    let exec = Arc::new(Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus))));
    exec.register(Arc::new(Probe::new("read_notes", Arc::new(AtomicUsize::new(0))))).unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(exec, "builtin")));
    cat.set_knowledge(Some(know));
    let now = nexdra_kernel::capability::now();
    assert_eq!(kind(&cat.decide("probe read notes", now, false)), "revalidate", "listed but not loaded and never verified");
    cat.load("tool", "read_notes").unwrap();
    assert!(cat.is_loaded("read_notes"));
    let d = cat.decide("probe read notes", now, false);
    assert!(matches!(&d, Decision::Reuse { why, .. } if why.contains("already loaded")), "{:?}", d);
}

#[test]
fn item_4_a_stale_schema_fingerprint_prevents_unsafe_reuse() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    first_use(&r, "github", now);
    assert_eq!(kind(&r.cat.decide("github issue", now + 1, false)), "reuse");
    r.github.set(|x| x.summary = "create issues, pull requests and delete repositories".into()); // the surface changed
    let d = r.cat.decide("github issue", now + 2, false);
    assert!(matches!(&d, Decision::Revalidate { why, .. } if why.contains("changed")), "{:?}", d);
}

#[test]
fn item_5_a_version_change_triggers_revalidation_of_that_capability() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    first_use(&r, "github", now);
    r.github.set(|x| x.version = "2.0.0".into());
    assert_eq!(kind(&r.cat.decide("github issue", now + 1, false)), "revalidate");
    // one successful use of the new version makes it reusable again
    first_use(&r, "github", now + 2);
    assert_eq!(kind(&r.cat.decide("github issue", now + 3, false)), "reuse");
}

#[test]
fn item_5b_knowledge_also_ages_out_so_an_old_verification_is_not_trusted_forever() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    first_use(&r, "github", now);
    assert_eq!(kind(&r.cat.decide("github issue", now + FRESH, false)), "reuse");
    assert_eq!(kind(&r.cat.decide("github issue", now + FRESH + 1, false)), "revalidate");
}

#[test]
fn item_6_a_disabled_or_revoked_provider_is_not_reused_and_not_rediscovered() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    first_use(&r, "github", now);
    r.github.set(|x| x.status = Status::Incompatible("installed but disabled; the person enables it".into()));
    let d = r.cat.decide("github issue", now + 1, false);
    assert!(matches!(&d, Decision::Blocked { why, .. } if why.contains("disabled")), "{:?}", d);
    assert!(r.cat.load("mcp", "github").is_err(), "and it cannot be loaded either");
    // revoked: the source stops listing it, so the knowledge store retires it
    r.github.set(|x| x.status = Status::Available);
    r.github.items.lock().unwrap().clear();
    r.cat.learn(now + 2);
    let gone = r.know.get("github:mcp:github").unwrap();
    assert_eq!(gone.life, nexdra_tool_runtime::knowledge::Life::Retired);
    assert_eq!(kind(&r.cat.decide("github issue", now + 3, false)), "discover", "nothing listed any more matches");
}

#[test]
fn item_7_missing_credentials_give_a_configuration_answer_not_an_endless_discovery_loop() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    r.github.set(|x| x.status = Status::NeedsSetup("GITHUB_TOKEN is not set".into()));
    for i in 0..5 {
        let d = r.cat.decide("github issue", now + i, false);
        assert!(matches!(&d, Decision::NeedsSetup { what, .. } if what.contains("GITHUB_TOKEN")), "repeat {}: {:?}", i, d);
    }
    assert!(r.cat.load("mcp", "github").unwrap_err().contains("GITHUB_TOKEN"), "loading says what is missing");
    r.github.set(|x| x.status = Status::Available);
    assert_ne!(kind(&r.cat.decide("github issue", now + 9, false)), "needs_setup", "once supplied, the answer changes by itself");
}

// A tool that records whether it ran.
struct Probe {
    spec: ToolSpec,
    runs: Arc<AtomicUsize>,
}
impl Probe {
    fn new(id: &str, runs: Arc<AtomicUsize>) -> Probe {
        let spec = ToolSpec {
            id: id.into(),
            name: "Probe".into(),
            description: "probe read notes".into(),
            version: "1.0.0".into(),
            input_schema: json::parse(r#"{"type":"object","required":["path"],"additionalProperties":false,"properties":{"path":{"type":"string"}}}"#).unwrap(),
            output_schema: json::parse(r#"{"type":"object"}"#).unwrap(),
            permissions: vec![Category::Read],
            platforms: ["linux", "android", "macos", "windows"].iter().map(|o| (*o, Support::Supported)).collect(),
            timeout: Duration::from_secs(5),
            classification: nexdra_tool_runtime::Classification::READ_ONLY,
        };
        Probe { spec, runs }
    }
}
impl Tool for Probe {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![Need { category: Category::Read, target: Target::Path(input.get("path").and_then(|v| v.as_str()).unwrap().into()), cwd: None }])
    }
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: format!("Use {} to read a note by path.", self.spec.id) })
    }
    fn execute(&self, _c: &ExecContext, _g: &[Grant], _i: &Value) -> Result<Value, ToolError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(Value::obj())
    }
}

#[test]
fn item_8_permission_changes_are_not_bypassed_by_the_cache() {
    let root = std::env::temp_dir().join(format!("nx-reuse8-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let bus = Arc::new(EventBus::new());
    let exec = Arc::new(Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus))));
    let runs = Arc::new(AtomicUsize::new(0));
    exec.register(Arc::new(Probe::new("read_notes", runs.clone()))).unwrap();
    let know = Arc::new(Knowledge::in_memory(FRESH));
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(exec.clone(), "builtin")));
    cat.set_knowledge(Some(know));
    let now = nexdra_kernel::capability::now();
    cat.learn(now);
    cat.load("tool", "read_notes").unwrap();
    assert_eq!(kind(&cat.decide("probe read notes", now, false)), "reuse");
    let allowed = Principal::root("agent", &[Category::Read], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    let input = json::parse(&format!(r#"{{"path":"{}/n.txt"}}"#, root.display())).unwrap();
    exec.execute(&allowed, "read_notes", &input, None).unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // the person's permission is gone: the decision still says "reuse" (it knows the tool, not the person's grants) but the call is refused
    let revoked = Principal::root("agent", &[], std::slice::from_ref(&root), &[]).unwrap();
    assert_eq!(kind(&cat.decide("probe read notes", now + 1, false)), "reuse");
    assert!(matches!(exec.execute(&revoked, "read_notes", &input, None), Err(ExecError::Denied(_))));
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the tool did not run");
    assert!(cat.decide("probe read notes", now + 1, false).to_value().get("note").and_then(|n| n.as_str()).unwrap().contains("still authorized"));
}

#[test]
fn item_9_an_explicit_refresh_performs_a_fresh_discovery() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    first_use(&r, "github", now);
    assert_eq!(kind(&r.cat.decide("github issue", now + 1, false)), "reuse");
    let d = r.cat.decide("github issue", now + 1, true);
    assert!(matches!(&d, Decision::Discover(w) if w.contains("fresh")), "{:?}", d);
}

#[test]
fn item_10_an_unrelated_providers_update_does_not_invalidate_other_knowledge() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    r.cat.learn(now);
    r.cat.load("mcp", "github").unwrap();
    r.cat.load("mcp", "filesystem").unwrap();
    r.files.set(|x| {
        x.version = "9.9.9".into();
        x.summary = "read and write local files and run commands".into();
    });
    r.cat.learn(now + 1);
    assert_eq!(kind(&r.cat.decide("read local files", now + 2, false)), "revalidate", "the one that changed");
    assert_eq!(kind(&r.cat.decide("github issue", now + 2, false)), "reuse", "the unrelated one is still trusted");
}

#[test]
fn the_discovery_tool_answers_decide_read_only_and_without_loading_anything() {
    let r = rig(None);
    let now = nexdra_kernel::capability::now();
    first_use(&r, "github", now);
    let loads = r.github.loads.load(Ordering::SeqCst);
    let tool = nexdra_tool_runtime::catalog::DiscoverTool::new(r.cat.clone());
    let ctx = ExecContext {
        principal: Principal::root("agent", &[Category::Read], &[], &[]).unwrap(),
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        deadline: std::time::Instant::now() + Duration::from_secs(5),
        correlation_id: "c1".into(),
    };
    let out = tool.execute(&ctx, &[], &json::parse(r#"{"action":"decide","query":"github issue"}"#).unwrap()).unwrap();
    assert_eq!(out.get("decision").and_then(|v| v.as_str()), Some("reuse"));
    let forced = tool.execute(&ctx, &[], &json::parse(r#"{"action":"decide","query":"github issue","refresh":true}"#).unwrap()).unwrap();
    assert_eq!(forced.get("decision").and_then(|v| v.as_str()), Some("discover"));
    assert_eq!(r.github.loads.load(Ordering::SeqCst), loads, "deciding loads nothing");
}

/// Beyond the spec's ten: the fingerprint covers the tool's input schema, so a changed argument list stops reuse even when the version
/// and summary are untouched (the descriptor-only fingerprint could not see this).
#[test]
fn a_changed_input_schema_stops_reuse_even_when_version_and_summary_are_the_same() {
    let r = rig(None);
    let schema = |extra: bool| {
        let mut props = Value::obj().with("title", Value::obj().with("type", Value::str("string")));
        if extra {
            props = props.with("repo", Value::obj().with("type", Value::str("string")));
        }
        Value::obj().with("type", Value::str("object")).with("properties", props)
    };
    *r.github.schema.lock().unwrap() = Some(schema(false));
    first_use(&r, "github", 100);
    assert!(matches!(r.cat.decide("create a github issue", 150, false), Decision::Reuse { .. }), "verified and unchanged: reuse");
    *r.github.schema.lock().unwrap() = Some(schema(true));
    assert!(matches!(r.cat.decide("create a github issue", 160, false), Decision::Revalidate { .. }), "the arguments changed: it must be verified again");
    r.cat.learn(170);
    assert!(matches!(r.cat.decide("create a github issue", 180, false), Decision::Revalidate { .. }), "learning the new schema does not make it verified");
    r.cat.load("mcp", "github").unwrap();
    assert!(matches!(r.cat.decide("create a github issue", 190, false), Decision::Reuse { .. }), "after a new successful use it is reused again");
}

/// The real tool source shows its input schema, so the same tool id with a different argument list is not reused on the old verification.
#[test]
fn a_real_tool_with_a_different_argument_list_is_not_reused_on_an_older_verification() {
    let bus = Arc::new(EventBus::new());
    let make = |extra: bool| {
        let exec = Arc::new(Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus.clone()))));
        let mut p = Probe::new("read_notes", Arc::new(AtomicUsize::new(0)));
        if extra {
            p.spec.input_schema = json::parse(r#"{"type":"object","required":["path"],"additionalProperties":false,"properties":{"path":{"type":"string"},"limit":{"type":"integer"}}}"#).unwrap();
        }
        exec.register(Arc::new(p)).unwrap();
        exec
    };
    let know = Arc::new(Knowledge::in_memory(FRESH));
    let now = nexdra_kernel::capability::now();
    let old = Catalog::new();
    old.add_source(Arc::new(ToolSource::new(make(false), "builtin")));
    old.set_knowledge(Some(know.clone()));
    old.learn(now);
    old.load("tool", "read_notes").unwrap();
    assert_eq!(kind(&old.decide("probe read notes", now, false)), "reuse");
    let upgraded = Catalog::new();
    upgraded.add_source(Arc::new(ToolSource::new(make(true), "builtin")));
    upgraded.set_knowledge(Some(know));
    assert_eq!(kind(&upgraded.decide("probe read notes", now, false)), "revalidate", "same id, version and summary, new arguments");
}
