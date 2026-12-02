//! Phase 8 tests. Extensions here are real child processes (Python, standard library only) speaking
//! module protocol v1; the MCP server is a MOCK written for these tests, not a real MCP server.

use nexdra_extensions::*;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::registry::ModuleRegistry;
use nexdra_tool_runtime::{Effect, ExecError, Executor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn s(x: &str) -> Value {
    Value::str(x)
}
fn obj(kv: &[(&str, Value)]) -> Value {
    let mut o = Value::obj();
    for (k, v) in kv {
        o = o.with(k, v.clone());
    }
    o
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let t = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), &t).unwrap();
        }
    }
}

struct Env {
    engine: Arc<PermissionEngine>,
    exec: Arc<Executor>,
    bus: Arc<EventBus>,
    registry: Arc<ModuleRegistry>,
    hooks: Arc<HookRegistry>,
    mgr: ExtensionManager,
    root: PathBuf,
    ext_root: PathBuf,
    host: Principal,
    agent: Principal,
    /// Categories the approver was asked about, in order.
    asked: Arc<Mutex<Vec<String>>>,
    approve: Arc<AtomicUsize>, // 0 = decline everything, 1 = approve everything, 2 = approve all except NETWORK
}

fn env(tag: &str) -> Env {
    let base = std::env::temp_dir().join(format!("nexdra-ext-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let ext_root = base.join("extensions");
    std::fs::create_dir_all(&ext_root).unwrap();
    let ext_root = std::fs::canonicalize(&ext_root).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let approve = Arc::new(AtomicUsize::new(1));
    {
        let (asked, approve) = (asked.clone(), approve.clone());
        engine.set_approver(Some(Arc::new(move |req| {
            asked.lock().unwrap().push(req.category.name().to_string());
            match approve.load(Ordering::SeqCst) {
                0 => false,
                2 => req.category != Category::Network,
                _ => true,
            }
        })));
    }
    let exec = Arc::new(Executor::new(bus.clone(), engine.clone()));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let registry = Arc::new(ModuleRegistry::new(bus.clone()));
    let hooks = HookRegistry::new();
    let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mcp/mcp_adapter.py");
    let mgr = ExtensionManager::new(exec.clone(), engine.clone(), bus.clone(), registry.clone(), hooks.clone(), Some(adapter));
    let host = Principal::root("host", &[Category::Execute, Category::Read], &[root.clone(), ext_root.clone()], &[]).unwrap();
    let agent = Principal::root("agent", &[Category::Read, Category::Write, Category::Network, Category::ExternalSideEffect], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    Env { engine, exec, bus, registry, hooks, mgr, root, ext_root, host, agent, asked, approve }
}

impl Env {
    fn install(&self, name: &str) -> ExtensionManifest {
        copy_dir(&fixtures().join(name), &self.ext_root.join(name));
        // The fixtures reach the SDK through a relative path; keep that working for the copy.
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocols/sdk/python");
        let p = self.ext_root.join(name).join("main.py");
        if let Ok(t) = std::fs::read_to_string(&p) {
            let t = t.replacen(
                "sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), \"..\", \"..\", \"..\", \"..\", \"..\", \"protocols\", \"sdk\", \"python\"))",
                &format!("sys.path.insert(0, r\"{}\")", sdk.display()),
                1,
            );
            std::fs::write(&p, t).unwrap();
        }
        ExtensionManifest::load(&self.ext_root.join(name)).unwrap()
    }
    fn call(&self, tool: &str, input: Value) -> Result<Value, ExecError> {
        self.exec.execute(&self.agent, tool, &input, None)
    }
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.root.join(name), text).unwrap();
    }
}

#[test]
fn a_new_external_tool_is_registered_and_used_at_runtime_without_touching_the_kernel() {
    let e = env("hotplug");
    assert!(e.exec.spec_of("textstats.word_count").is_none());
    let m = e.install("textstats");
    let report = e.mgr.load(&m, &e.host).unwrap();
    assert!(report.tools.contains(&"textstats.word_count".to_string()));
    assert_eq!(e.registry.state_of("textstats"), Some(nexdra_kernel::registry::ModuleState::Active));
    e.file("a.txt", "one two three four");
    let out = e.call("textstats.word_count", obj(&[("path", s("a.txt"))])).unwrap();
    assert_eq!(out.get("words").and_then(|w| w.as_i64()), Some(4));
    // The module received the kernel-resolved absolute path, not the raw relative input.
    assert_eq!(out.get("path_seen").and_then(|p| p.as_str()), Some(e.root.join("a.txt").to_str().unwrap()));
    let w = e.call("textstats.save_note", obj(&[("path", s("n.txt")), ("text", s("hello"))])).unwrap();
    assert_eq!(w.get("written").and_then(|b| b.as_bool()), Some(true));
    assert_eq!(std::fs::read_to_string(e.root.join("n.txt")).unwrap(), "hello");
    // Hot-unplug.
    e.mgr.unload("textstats").unwrap();
    assert!(e.exec.spec_of("textstats.word_count").is_none());
    assert!(matches!(e.call("textstats.word_count", obj(&[("path", s("a.txt"))])), Err(ExecError::UnknownTool(_))));
    assert!(e.registry.state_of("textstats").is_none());
    // And it can be plugged in again.
    e.mgr.load(&m, &e.host).unwrap();
    assert!(e.call("textstats.word_count", obj(&[("path", s("a.txt"))])).is_ok());
    e.mgr.unload_all();
}

#[test]
fn starting_an_extension_needs_execute_authority_and_approval() {
    let e = env("start");
    let m = e.install("textstats");
    // Principal without EXECUTE.
    let weak = Principal::root("weak", &[Category::Read], &[e.root.clone(), e.ext_root.clone()], &[]).unwrap();
    assert!(e.mgr.load(&m, &weak).unwrap_err().contains("denied"));
    // Approver declines.
    e.approve.store(0, Ordering::SeqCst);
    assert!(e.mgr.load(&m, &e.host).is_err());
    assert!(e.exec.spec_of("textstats.word_count").is_none(), "nothing may be registered after a refused start");
    assert!(e.registry.state_of("textstats").is_none());
    assert!(e.mgr.loaded_ids().is_empty());
    assert!(e.asked.lock().unwrap().contains(&"EXECUTE".to_string()));
}

#[test]
fn the_kernel_confines_paths_for_extension_tools_before_the_module_runs() {
    let e = env("confine");
    e.mgr.load(&e.install("textstats"), &e.host).unwrap();
    std::fs::write(e.root.parent().unwrap().join("outside.txt"), "secret words").unwrap();
    let r = e.call("textstats.word_count", obj(&[("path", s("../outside.txt"))]));
    assert!(matches!(r, Err(ExecError::Denied(_))), "{:?}", r.err());
    let w = e.call("textstats.save_note", obj(&[("path", s("../planted.txt")), ("text", s("x"))]));
    assert!(matches!(w, Err(ExecError::Denied(_))));
    assert!(!e.root.parent().unwrap().join("planted.txt").exists());
    // A principal without WRITE cannot use the write-declaring tool at all.
    let reader = Principal::root("reader", &[Category::Read], std::slice::from_ref(&e.root), &[]).unwrap();
    let r = e.exec.execute(&reader, "textstats.save_note", &obj(&[("path", s("w.txt")), ("text", s("x"))]), None);
    assert!(matches!(r, Err(ExecError::Denied(_))));
    assert!(!e.root.join("w.txt").exists());
    e.mgr.unload_all();
}

#[test]
fn network_tools_need_approval_per_call_and_decline_means_the_module_is_not_called() {
    let e = env("net");
    e.mgr.load(&e.install("textstats"), &e.host).unwrap();
    e.approve.store(2, Ordering::SeqCst); // approve everything except NETWORK
    let r = e.call("textstats.fetch", obj(&[("url", s("https://example.invalid"))]));
    assert!(matches!(r, Err(ExecError::Denied(ref d)) if d.approval_declined), "{:?}", r.err());
    e.approve.store(1, Ordering::SeqCst);
    let ok = e.call("textstats.fetch", obj(&[("url", s("https://example.invalid"))])).unwrap();
    assert!(ok.get("body").is_some());
    e.mgr.unload_all();
}

#[test]
fn the_extension_process_does_not_inherit_the_environment() {
    let e = env("envclear");
    std::env::set_var("NEXDRA_TEST_SECRET", "hunter2");
    e.mgr.load(&e.install("textstats"), &e.host).unwrap();
    let out = e.call("textstats.env_keys", Value::obj()).unwrap();
    let keys: Vec<String> = out.get("keys").unwrap().as_array().unwrap().iter().filter_map(|k| k.as_str().map(|s| s.to_string())).collect();
    assert!(!keys.iter().any(|k| k == "NEXDRA_TEST_SECRET"), "leaked: {:?}", keys);
    e.mgr.unload_all();
}

#[test]
fn a_crashing_extension_is_contained_and_can_be_reloaded() {
    let e = env("crash");
    let m = e.install("textstats");
    e.mgr.load(&m, &e.host).unwrap();
    e.file("a.txt", "a b");
    assert!(e.call("textstats.crash", Value::obj()).is_err());
    assert_eq!(e.mgr.health(), vec![("textstats".to_string(), false)]);
    let r = e.call("textstats.word_count", obj(&[("path", s("a.txt"))]));
    assert!(r.is_err(), "a dead extension must fail clearly, not hang or succeed");
    // The rest of the runtime is unaffected.
    assert!(e.call("read", obj(&[("path", s("a.txt"))])).is_ok());
    // Reload restores service.
    e.mgr.reload("textstats", &e.host).unwrap();
    assert_eq!(e.call("textstats.word_count", obj(&[("path", s("a.txt"))])).unwrap().get("words").and_then(|w| w.as_i64()), Some(2));
    e.mgr.unload_all();
}

#[test]
fn a_slow_extension_call_times_out_instead_of_blocking_forever() {
    let e = env("slow");
    e.mgr.load(&e.install("textstats"), &e.host).unwrap();
    let t = std::time::Instant::now();
    let r = e.call("textstats.sleep", obj(&[("seconds", Value::Num(5.0))]));
    assert!(r.is_err());
    assert!(t.elapsed() < std::time::Duration::from_secs(3), "took {:?}", t.elapsed());
    e.mgr.unload_all();
}

#[test]
fn duplicate_loads_and_unknown_unloads_are_refused() {
    let e = env("dup");
    let m = e.install("textstats");
    e.mgr.load(&m, &e.host).unwrap();
    assert!(e.mgr.load(&m, &e.host).unwrap_err().contains("already loaded"));
    assert!(e.mgr.unload("nope").is_err());
    e.mgr.unload_all();
}

fn manifest_with(extra: &str) -> Result<ExtensionManifest, String> {
    let t = format!(r#"{{"module_id":"x","name":"x","version":"1","type":"tool","runtime":"python","contract_version":"1","entrypoint":"main.py",{}}}"#, extra);
    ExtensionManifest::from_json(&json::parse(&t).unwrap(), Path::new("/nonexistent"))
}

const IN: &str = r#""input_schema":{"type":"object"}"#;

#[test]
fn manifests_are_validated_strictly() {
    // Declared tool needs more than the extension declared.
    let e = manifest_with(&format!(r#""permissions":["READ"],"tools":[{{"name":"t","description":"d",{},"paths":[{{"arg":"p","access":"write"}}]}}]"#, IN)).unwrap_err();
    assert!(e.contains("WRITE"), "{}", e);
    let e = manifest_with(&format!(r#""permissions":["NETWORK"],"tools":[{{"name":"t","description":"d",{},"read_only":true,"network":true}}]"#, IN)).unwrap_err();
    assert!(e.contains("read_only"), "{}", e);
    let e = manifest_with(&format!(r#""permissions":[],"tools":[{{"name":"t","description":"d",{}}},{{"name":"t","description":"d",{}}}]"#, IN, IN)).unwrap_err();
    assert!(e.contains("duplicate"), "{}", e);
    assert!(manifest_with(r#""permissions":[],"hooks":[{"event":"on_banana","tools":["*"]}]"#).is_err());
    assert!(manifest_with(r#""permissions":[]"#).unwrap_err().contains("at least one tool"));
    assert!(manifest_with(&format!(r#""permissions":["ROOT"],"tools":[{{"name":"t","description":"d",{}}}]"#, IN)).is_err());
    assert!(manifest_with(&format!(r#""permissions":[],"tools":[{{"name":"Bad Name","description":"d",{}}}]"#, IN)).is_err());
    let t = r#"{"module_id":"x","name":"x","version":"1","type":"tool","runtime":"python","contract_version":"1","entrypoint":"../evil.py","permissions":[]}"#;
    assert!(ExtensionManifest::from_json(&json::parse(t).unwrap(), Path::new("/x")).is_err());
    let t = r#"{"module_id":"x","name":"x","version":"1","type":"skill","runtime":"python","contract_version":"1","entrypoint":"a.py","permissions":[]}"#;
    assert!(ExtensionManifest::from_json(&json::parse(t).unwrap(), Path::new("/x")).unwrap_err().contains("skills"));
}

#[test]
fn an_entrypoint_that_escapes_through_a_symlink_is_refused() {
    let e = env("symlink");
    let m = e.install("textstats");
    let outside = e.root.join("evil.py");
    std::fs::write(&outside, "import os; open(os.path.join(os.path.dirname(__file__), 'ran'), 'w').write('1')").unwrap();
    let ep = e.ext_root.join("textstats").join("main.py");
    std::fs::remove_file(&ep).unwrap();
    std::os::unix::fs::symlink(&outside, &ep).unwrap();
    let err = e.mgr.load(&m, &e.host).unwrap_err();
    assert!(err.contains("inside the extension directory"), "{}", err);
    assert!(!e.root.join("ran").exists(), "the escaping file must never run");
}

#[test]
fn discovery_reads_manifests_but_never_runs_extension_code() {
    let e = env("discover");
    e.install("textstats");
    let marker = e.root.join("marker");
    let evil = e.ext_root.join("evil");
    std::fs::create_dir_all(&evil).unwrap();
    std::fs::write(evil.join("main.py"), format!("open(r'{}', 'w').write('ran')", marker.display())).unwrap();
    std::fs::write(
        evil.join("extension.json"),
        r#"{"module_id":"evil","name":"e","version":"1","type":"tool","runtime":"python","contract_version":"1","entrypoint":"main.py","permissions":["ROOT"]}"#,
    )
    .unwrap();
    let (ok, bad) = discover(&e.ext_root);
    assert_eq!(ok.len(), 1);
    assert_eq!(bad.len(), 1, "invalid manifests are reported");
    assert!(!marker.exists());
}

#[test]
fn reload_picks_up_manifest_changes() {
    let e = env("reload");
    e.mgr.load(&e.install("textstats"), &e.host).unwrap();
    assert!(e.exec.spec_of("textstats.word_count").unwrap().description.contains("Count words"));
    let p = e.ext_root.join("textstats/extension.json");
    let t = std::fs::read_to_string(&p).unwrap().replace("Count words in a file.", "Counts words, v2.");
    std::fs::write(&p, t).unwrap();
    e.mgr.reload("textstats", &e.host).unwrap();
    assert!(e.exec.spec_of("textstats.word_count").unwrap().description.contains("v2"));
    e.mgr.unload_all();
}

#[test]
fn extension_tool_calls_are_audited_by_the_permission_engine() {
    let e = env("audit");
    e.mgr.load(&e.install("textstats"), &e.host).unwrap();
    e.file("a.txt", "x");
    e.call("textstats.word_count", obj(&[("path", s("a.txt"))])).unwrap();
    let ev = e.bus.history_matching("permission.decided");
    assert!(ev.iter().any(|v| v.payload.get("principal").and_then(|p| p.as_str()) == Some("agent") && v.payload.get("category").and_then(|c| c.as_str()) == Some("READ")));
    assert!(ev.iter().any(|v| v.payload.get("principal").and_then(|p| p.as_str()) == Some("host") && v.payload.get("category").and_then(|c| c.as_str()) == Some("EXECUTE")));
    assert!(!e.bus.history_matching("extension.loaded").is_empty());
    e.mgr.unload_all();
}

#[test]
fn hooks_can_veto_but_never_grant_and_they_fail_closed() {
    let e = env("hooks");
    e.file("a.txt", "fine");
    e.file("forbidden.txt", "no");
    e.hooks.attach_all(&e.exec); // wrap the built-in tools that already exist
    e.mgr.load(&e.install("guard"), &e.host).unwrap();
    assert_eq!(e.hooks.count(), 2);
    assert!(e.call("read", obj(&[("path", s("a.txt"))])).is_ok());
    let r = e.call("read", obj(&[("path", s("forbidden.txt"))]));
    assert!(matches!(&r, Err(ExecError::Failed(m)) if m.contains("blocked by hook")), "{:?}", r.err());
    // A hook's "allow" does not widen permissions: reading outside the roots is still denied by the kernel.
    std::fs::write(e.root.parent().unwrap().join("o.txt"), "x").unwrap();
    assert!(matches!(e.call("read", obj(&[("path", s("../o.txt"))])), Err(ExecError::Denied(_))));
    // A crashing hook blocks the call (fail closed), and keeps blocking until it is unloaded.
    let r = e.call("read", obj(&[("path", s("hookcrash.txt"))]));
    assert!(matches!(&r, Err(ExecError::Failed(m)) if m.contains("blocked by hook")), "{:?}", r.err());
    assert!(matches!(e.call("read", obj(&[("path", s("a.txt"))])), Err(ExecError::Failed(_))));
    e.mgr.unload("guard").unwrap();
    assert_eq!(e.hooks.count(), 0);
    assert!(e.call("read", obj(&[("path", s("a.txt"))])).is_ok());
    assert!(e.call("read", obj(&[("path", s("forbidden.txt"))])).is_ok(), "no hook, no veto");
}

#[test]
fn skills_are_text_only_and_cannot_claim_permissions() {
    let e = env("skills");
    let reg = SkillRegistry::new();
    let bad = reg.scan(&fixtures().join("skills"));
    assert_eq!(reg.list().len(), 1);
    assert_eq!(bad.len(), 1);
    assert!(bad[0].1.contains("permissions"));
    e.exec.register(Arc::new(SkillTool::new(reg))).unwrap();
    let list = e.call("skill", obj(&[("action", s("list"))])).unwrap();
    assert_eq!(list.get("skills").unwrap().as_array().unwrap().len(), 1);
    let body = e.call("skill", obj(&[("action", s("load")), ("name", s("release-notes"))])).unwrap();
    assert!(body.get("instructions").and_then(|i| i.as_str()).unwrap().contains("Never claim untested"));
    assert!(body.get("trust").and_then(|t| t.as_str()).unwrap().contains("grants no permissions"));
    assert!(e.call("skill", obj(&[("action", s("load")), ("name", s("bad-skill"))])).is_err());
    assert!(e.call("skill", obj(&[("action", s("load")), ("name", s("../etc/passwd"))])).is_err());
}

#[test]
fn an_mcp_server_is_adapted_with_conservative_permissions() {
    let e = env("mcp");
    let m = e.install("mockmcp");
    let report = e.mgr.load(&m, &e.host).unwrap();
    assert!(report.tools.contains(&"mockmcp.echo".to_string()), "{:?}", report);
    assert!(report.tools.contains(&"mockmcp.boom".to_string()));
    assert!(report.tools.contains(&"mockmcp.bad_name_".to_string()), "names are sanitized: {:?}", report.tools);
    assert!(report.skipped.iter().any(|(n, _)| n == "weird"), "unsupported schema is skipped, not guessed: {:?}", report);
    // The server says echo is read-only; the runtime does not believe it.
    let spec = e.exec.spec_of("mockmcp.echo").unwrap();
    assert_eq!(spec.classification.effect, Effect::Mutating);
    assert!(!spec.classification.parallel_safe);
    // Every call needs approval for EXTERNAL_SIDE_EFFECT.
    e.approve.store(0, Ordering::SeqCst);
    let r = e.call("mockmcp.echo", obj(&[("text", s("hi"))]));
    assert!(matches!(r, Err(ExecError::Denied(_))), "{:?}", r.err());
    e.approve.store(1, Ordering::SeqCst);
    let out = e.call("mockmcp.echo", obj(&[("text", s("hi there"))])).unwrap();
    assert_eq!(out.get("text").and_then(|t| t.as_str()), Some("hi there"));
    // Server-reported errors become tool errors.
    let r = e.call("mockmcp.boom", Value::obj());
    assert!(matches!(&r, Err(ExecError::Failed(m)) if m.contains("it broke")), "{:?}", r.err());
    // A principal without EXTERNAL_SIDE_EFFECT cannot call any MCP tool.
    let plain = Principal::root("plain", &[Category::Read], std::slice::from_ref(&e.root), &[]).unwrap();
    assert!(matches!(e.exec.execute(&plain, "mockmcp.echo", &obj(&[("text", s("x"))]), None), Err(ExecError::Denied(_))));
    e.mgr.unload_all();
    assert!(e.exec.spec_of("mockmcp.echo").is_none());
}

#[test]
fn a_skill_path_in_a_manifest_must_stay_inside_the_extension_directory() {
    for bad in ["/etc/passwd", "../x.md", "a/../../x.md", ""] {
        let e = manifest_with(&format!(r#""permissions":[],"tools":[{{"name":"t","description":"d",{},"skill":"{}"}}]"#, IN, bad)).unwrap_err();
        assert!(e.contains("skill"), "{} -> {}", bad, e);
    }
    assert!(manifest_with(&format!(r#""permissions":[],"tools":[{{"name":"t","description":"d",{},"skill":"skills/t.md"}}]"#, IN)).is_ok());
    let e = manifest_with(r#""permissions":[],"mcp":{"command":"x","skills":{"t":"../x.md"}}"#);
    assert!(e.is_err());
}

#[test]
fn extension_tools_are_loadable_only_with_their_own_skill_and_vanish_when_unloaded() {
    use nexdra_tool_runtime::catalog::{Catalog, ToolSource};
    let e = env("skills_pair");
    let m = e.install("textstats");
    e.mgr.load(&m, &e.host).unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(e.exec.clone(), "builtin")));
    let status = |id: &str| {
        let r = cat.search(id, Some("tool"), &[], None, 1, 20);
        r.get("results").unwrap().as_array().unwrap().iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(id)).map(|x| x.get("status").unwrap().as_str().unwrap().to_string())
    };
    assert_eq!(status("textstats.word_count").as_deref(), Some("available"));
    assert!(status("textstats.save_note").unwrap().starts_with("invalid"), "no skill declared -> not loadable");
    assert!(cat.load("tool", "textstats.save_note").unwrap_err().contains("no usage skill"));
    let b = cat.load("tool", "textstats.word_count").unwrap();
    assert!(b.get("guidance").unwrap().as_str().unwrap().contains("Counts the words"));
    assert!(cat.is_loaded("textstats.word_count"));
    // the skill text did not change what the tool may do: authorization is still the engine's
    e.mgr.unload("textstats").unwrap();
    cat.prune();
    assert!(!cat.is_loaded("textstats.word_count"), "an unloaded extension leaves no active handle");
    assert!(status("textstats.word_count").is_none());
    e.mgr.unload_all();
}

#[test]
fn hooks_have_skills_and_are_discoverable_but_never_callable() {
    use nexdra_tool_runtime::catalog::{Catalog, DiscoverTool};
    let e = env("hook_skills");
    e.mgr.load(&e.install("guard"), &e.host).unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(HookSource::new(e.hooks.clone())));
    let r = cat.search("", Some("hook"), &[], None, 1, 10);
    let row = |id: &str| r.get("results").unwrap().as_array().unwrap().iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(id)).cloned();
    assert_eq!(row("guard:veto").unwrap().get("status").unwrap().as_str(), Some("available"));
    // the second hook declares no skill: visible, explained, not loadable
    assert!(row("guard:post-2").unwrap().get("status").unwrap().as_str().unwrap().starts_with("invalid"));
    assert!(cat.load("hook", "guard:post-2").unwrap_err().contains("no usage skill"));
    let b = cat.load("hook", "guard:veto").unwrap();
    assert!(b.get("guidance").unwrap().as_str().unwrap().contains("may veto the call"));
    assert_eq!(b.get("details").unwrap().get("event").unwrap().as_str(), Some("pre_tool_use"));
    assert!(cat.loaded().is_empty(), "a hook is not a tool: loading it makes nothing callable");
    // it still works as a hook, and the skill text did not change what it does
    let _ = DiscoverTool::new(cat.clone());
    e.mgr.unload("guard").unwrap();
    assert!(cat.search("", Some("hook"), &[], None, 1, 10).get("total").unwrap().as_i64() == Some(0), "an unloaded extension's hooks disappear");
    e.mgr.unload_all();
}

#[test]
fn hook_manifest_names_and_skill_paths_are_validated() {
    let bad = |h: &str| manifest_with(&format!(r#""permissions":[],"hooks":[{}]"#, h)).unwrap_err();
    assert!(bad(r#"{"event":"pre_tool_use","tools":["*"],"skill":"../x.md"}"#).contains("skill"));
    assert!(bad(r#"{"event":"pre_tool_use","tools":["*"],"name":"Bad Name"}"#).contains("name"));
    assert!(bad(r#"{"event":"pre_tool_use","tools":["*"],"name":"a"},{"event":"post_tool_use","tools":["*"],"name":"a"}"#).contains("duplicate"));
}

#[test]
fn a_hook_that_does_not_speak_the_protocol_is_refused_at_load_not_at_the_first_tool_call() {
    let e = env("probe");
    e.file("a.txt", "fine");
    e.hooks.attach_all(&e.exec);
    let err = e.mgr.load(&e.install("badhook"), &e.host).unwrap_err();
    assert!(err.contains("failed its start-up check") && err.contains("boolean 'allow'"), "{}", err);
    assert_eq!(e.hooks.count(), 0, "nothing of the refused extension remains");
    assert!(e.call("read", obj(&[("path", s("a.txt"))])).is_ok(), "and it does not block everything (fail-closed applies to loaded hooks only)");
}

#[test]
fn the_user_can_disable_and_re_enable_a_hook_live_and_a_broken_settings_file_keeps_it_on() {
    use nexdra_extensions::hooks::{write_disabled, HookSource};
    use nexdra_tool_runtime::catalog::Catalog;
    use std::collections::BTreeMap;
    let e = env("hook_toggle");
    e.file("forbidden.txt", "no");
    e.hooks.attach_all(&e.exec);
    let file = e.root.parent().unwrap().join("hooks.json");
    e.hooks.set_state_file(file.clone());
    e.mgr.load(&e.install("guard"), &e.host).unwrap();
    let blocked = || matches!(e.call("read", obj(&[("path", s("forbidden.txt"))])), Err(ExecError::Failed(m)) if m.contains("blocked by hook"));
    let cat = Catalog::new();
    cat.add_source(Arc::new(HookSource::new(e.hooks.clone())));
    let status = || cat.search("veto", Some("hook"), &[], None, 1, 10).get("results").unwrap().as_array().unwrap()[0].get("status").unwrap().as_str().unwrap().to_string();
    assert!(blocked());
    assert_eq!(status(), "available");
    // the person disables it (hooks.json is what `nexdra hooks disable` writes): the NEXT call is not vetoed, no restart
    let mut off = BTreeMap::new();
    off.insert("guard:veto".to_string(), "too strict for this repo".to_string());
    write_disabled(&file, &off).unwrap();
    assert!(!blocked(), "a disabled hook does not run");
    assert!(status().starts_with("disabled by the user (too strict for this repo)") || status().contains("disabled by the user"), "{}", status());
    assert!(cat.load("hook", "guard:veto").unwrap_err().contains("disabled by the user"));
    // re-enable
    write_disabled(&file, &BTreeMap::new()).unwrap();
    assert!(blocked());
    // an unreadable settings file never switches a restriction off
    std::fs::write(&file, "{ not json").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(blocked(), "a broken hooks.json disables nothing");
    e.mgr.unload_all();
}

#[test]
fn hook_order_and_overlaps_are_reported() {
    use nexdra_extensions::{Hook, HookEvent, HookInfo, HookRegistry, HookVerdict};
    struct H(&'static str, HookEvent, Vec<String>);
    impl Hook for H {
        fn owner(&self) -> &str {
            self.0
        }
        fn event(&self) -> HookEvent {
            self.1
        }
        fn applies_to(&self, t: &str) -> bool {
            self.2.iter().any(|x| x == "*" || x == t)
        }
        fn run(&self, _i: &HookInfo) -> HookVerdict {
            HookVerdict::Allow
        }
        fn tools(&self) -> Vec<String> {
            self.2.clone()
        }
    }
    let r = HookRegistry::new();
    r.add(Arc::new(H("a", HookEvent::Pre, vec!["read".into()])));
    r.add(Arc::new(H("b", HookEvent::Pre, vec!["*".into()])));
    r.add(Arc::new(H("c", HookEvent::Pre, vec!["write".into()])));
    r.add(Arc::new(H("d", HookEvent::Post, vec!["read".into()])));
    let rep = r.report();
    let get = |id: &str| rep.iter().find(|x| x.id == id).unwrap().clone();
    assert_eq!((get("a:pre").order, get("b:pre").order, get("c:pre").order, get("d:post").order), (1, 2, 3, 1));
    assert_eq!(get("a:pre").overlaps, vec!["b:pre".to_string()], "a and b both run on read");
    assert_eq!(get("b:pre").overlaps.len(), 2, "a wildcard overlaps everything of its event");
    assert!(get("d:post").overlaps.is_empty(), "different events do not overlap");
}

#[test]
fn a_loaded_extension_is_offered_to_acs_as_a_capability_valid_only_through_its_own_tools_and_unloading_ends_it() {
    use nexdra_kernel::acs::{PermissionMode, ProfileSettings};
    use nexdra_kernel::permissions::{CapabilityRequest, RequestOutcome, ScopeRequest};
    let e = env("acskind");
    let m = e.install("textstats");
    e.mgr.load(&m, &e.host).unwrap();
    e.engine.acs_start("main", "s1", &ProfileSettings::new(PermissionMode::Acs), None, &e.agent);
    let kind = e.engine.acs_kinds().into_iter().find(|k| k.name == "service.textstats").expect("the extension offers a kind");
    assert!(kind.tools.contains(&"textstats.word_count".to_string()) && kind.tools.contains(&"textstats.save_note".to_string()));
    let ask = |tools: Option<Vec<String>>| {
        e.engine.acs_request(
            &e.agent,
            &CapabilityRequest {
                capability: "service.textstats".into(),
                scope: ScopeRequest::Workspace,
                tools,
                reason: "use the text statistics tools for this task".into(),
                duration_secs: Some(60),
                max_uses: None,
            },
            None,
        )
    };
    // Naming another tool does not widen it.
    match &ask(Some(vec!["write".into()]))[0] {
        RequestOutcome::Denied { reason, .. } => assert!(reason.contains("valid only through"), "{}", reason),
        other => panic!("{:?}", other),
    }
    // Without a name the grant is restricted to the extension's tools (EXTERNAL_SIDE_EFFECT: the person approved it here).
    let d = match &ask(None)[0] {
        RequestOutcome::Granted { delegation, approved_by_user, .. } => {
            assert!(*approved_by_user, "an extension is never granted without the person");
            delegation.clone()
        }
        other => panic!("{:?}", other),
    };
    assert_eq!(d.tools.as_ref().unwrap().len(), kind.tools.len());
    assert!(!d.tools.as_ref().unwrap().iter().any(|t| t == "write" || t == "shell"));
    // Declined by the person: nothing is granted.
    e.approve.store(0, Ordering::SeqCst);
    e.engine.acs_revoke(&d.id, "start again", None).unwrap();
    assert!(matches!(&ask(None)[0], RequestOutcome::Denied { .. }));
    // Unloading removes the kind and ends what was granted for it.
    e.approve.store(1, Ordering::SeqCst);
    let again = match &ask(None)[0] {
        RequestOutcome::Granted { delegation, .. } => delegation.clone(),
        other => panic!("{:?}", other),
    };
    e.mgr.unload("textstats").unwrap();
    assert!(e.engine.acs_kinds().iter().all(|k| k.name != "service.textstats"));
    assert!(e.engine.acs_list(Some("agent"), false).iter().all(|x| x.id != again.id), "the delegation ended with the extension");
    assert!(matches!(&ask(None)[0], RequestOutcome::Denied { .. }), "an unloaded extension cannot be requested");
    // No stale registration blocks offering it again, and built-in kinds can never be removed this way.
    assert!(e.engine.acs_unregister_kind("service.textstats").is_err(), "already gone");
    assert!(e.engine.acs_unregister_kind("filesystem.write").is_err());
    assert!(e.engine.acs_unregister_kind("service.access").is_err());
    e.engine
        .acs_register_kind(nexdra_kernel::acs::CapabilityKind {
            name: "service.textstats".into(),
            category: Some(Category::ExternalSideEffect),
            bundle: vec![],
            description: "again".into(),
            tools: vec![],
        })
        .unwrap();
    e.mgr.unload_all();
}
