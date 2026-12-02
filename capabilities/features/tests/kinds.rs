//! Discovery of the non-tool kinds through the real catalogue: standalone skills, workflows, MCP servers (started or
//! not), with dependency resolution across kinds. Nothing found here starts, enables or authorizes anything.
use nexdra_extensions::{ExtensionManager, HookRegistry};
use nexdra_features::{McpSource, SkillSource, WorkflowSource};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::registry::ModuleRegistry;
use nexdra_tool_runtime::catalog::{Catalog, ToolSource};
use nexdra_tool_runtime::Executor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn tmp(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("nexdra-kinds-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn row(cat: &Catalog, kind: &str, id: &str) -> Option<(String, String)> {
    let r = cat.search(id, Some(kind), &[], None, 1, 50);
    r.get("results")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x.get("id").and_then(|i| i.as_str()) == Some(id))
        .map(|x| (x.get("status").unwrap().as_str().unwrap().to_string(), x.get("source").unwrap().as_str().unwrap().to_string()))
}

#[test]
fn standalone_skills_and_workflows_are_found_loaded_and_checked_for_dependencies() {
    let b = tmp("sw");
    let (sk, wf) = (b.join("skills"), b.join("workflows"));
    for (n, req) in [("good-skill", ""), ("needy-skill", r#","requires":["tool:nonexistent"]"#), ("bad-skill", r#","permissions":["write"]"#)] {
        std::fs::create_dir_all(sk.join(n)).unwrap();
        std::fs::write(sk.join(n).join("skill.json"), format!(r#"{{"name":"{}","description":"about {}","version":"2.1.0"{}}}"#, n, n, req)).unwrap();
        std::fs::write(sk.join(n).join("SKILL.md"), format!("body of {}", n)).unwrap();
    }
    std::fs::create_dir_all(wf.join("flow")).unwrap();
    std::fs::write(wf.join("flow/workflow.json"), r#"{"id":"flow","name":"Flow","version":"1.0.0","summary":"does things","steps":[{"title":"one","instruction":"do one","uses":"skill:good-skill"},{"title":"two","instruction":"do two","uses":"skill:needy-skill"}]}"#).unwrap();
    std::fs::create_dir_all(wf.join("grant")).unwrap();
    std::fs::write(wf.join("grant/workflow.json"), r#"{"id":"grant","name":"G","version":"1.0.0","summary":"s","permissions":["write"],"steps":[{"title":"t","instruction":"i"}]}"#).unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(SkillSource::fixed(sk)));
    cat.add_source(Arc::new(WorkflowSource::fixed(wf)));
    assert_eq!(row(&cat, "skill", "good-skill").unwrap().0, "available");
    assert!(row(&cat, "skill", "needy-skill").unwrap().0.contains("missing dependency tool:nonexistent"));
    assert!(row(&cat, "skill", "bad-skill").unwrap().0.contains("cannot declare 'permissions'"), "{:?}", row(&cat, "skill", "bad-skill"));
    assert!(row(&cat, "workflow", "grant").unwrap().0.contains("not allowed"));
    // the workflow uses a skill that is itself unusable, so the workflow is reported unusable instead of followed half-way
    assert!(row(&cat, "workflow", "flow").unwrap().0.contains("is not available"), "{:?}", row(&cat, "workflow", "flow"));
    let loaded = cat.load("skill", "good-skill").unwrap();
    assert!(json_text(&loaded).contains("body of good-skill") && json_text(&loaded).contains("grants no permission"));
    assert!(cat.load("workflow", "flow").is_err());
    assert!(cat.load("skill", "bad-skill").is_err());
    assert!(cat.loaded().is_empty(), "loading guidance activates no tool");
}

fn json_text(v: &Value) -> String {
    nexdra_kernel::json::to_string(v)
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap().flatten() {
        let (p, t) = (e.path(), dst.join(e.file_name()));
        if p.is_dir() {
            copy_dir(&p, &t);
        } else {
            std::fs::copy(&p, &t).unwrap();
        }
    }
}

#[test]
fn mcp_servers_are_discoverable_before_they_are_started_and_report_when_running() {
    let b = tmp("mcp");
    let ext = b.join("extensions");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extensions/tests/fixtures/mockmcp");
    copy_dir(&fixture, &ext.join("mockmcp"));
    std::fs::create_dir_all(ext.join("broken")).unwrap();
    std::fs::write(ext.join("broken/extension.json"), "{ nope").unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true)));
    let exec = Arc::new(Executor::new(bus.clone(), engine.clone()));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mcp/mcp_adapter.py");
    let mgr = Arc::new(ExtensionManager::new(exec.clone(), engine, bus.clone(), Arc::new(ModuleRegistry::new(bus.clone())), HookRegistry::new(), Some(adapter)));
    let cat = Catalog::new();
    cat.add_source(Arc::new(ToolSource::new(exec.clone(), "builtin")));
    cat.add_source(Arc::new(McpSource::new(ext.clone(), mgr.clone())));
    // not started: visible, with the reason, and not loadable; its tools do not exist
    let (st, src) = row(&cat, "mcp", "mockmcp").unwrap();
    assert!(st.contains("declared but not started"), "{}", st);
    assert_eq!(src, "extension:mockmcp");
    assert!(row(&cat, "mcp", "broken").unwrap().0.starts_with("invalid"));
    assert!(cat.load("mcp", "mockmcp").unwrap_err().contains("not started"));
    assert!(row(&cat, "tool", "mockmcp.echo").is_none());
    assert!(json_text(&cat.inspect("mcp", "mockmcp").unwrap()).contains("\"running\":false"));
    // started by the user's side (the extension manager with a launcher principal): now it reports running
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocols/sdk/python");
    let main = ext.join("mockmcp/main.py");
    if let Ok(t) = std::fs::read_to_string(&main) {
        let t = t.replacen(
            "sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), \"..\", \"..\", \"..\", \"..\", \"..\", \"protocols\", \"sdk\", \"python\"))",
            &format!("sys.path.insert(0, r\"{}\")", sdk.display()),
            1,
        );
        std::fs::write(&main, t).unwrap();
    }
    let host = Principal::root("host", &[Category::Execute, Category::Read], &[std::fs::canonicalize(&b).unwrap()], &[]).unwrap();
    let m = nexdra_extensions::ExtensionManifest::load(&ext.join("mockmcp")).unwrap();
    mgr.load(&m, &host).unwrap();
    assert_eq!(row(&cat, "mcp", "mockmcp").unwrap().0, "available");
    assert!(row(&cat, "tool", "mockmcp.echo").is_some(), "its tools are now ordinary discoverable tools");
    assert!(json_text(&cat.load("mcp", "mockmcp").unwrap()).contains("is running"));
    mgr.unload_all();
    assert!(row(&cat, "mcp", "mockmcp").unwrap().0.contains("not started"));
}
