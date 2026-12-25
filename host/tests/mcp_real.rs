//! A REAL MCP server (the reference filesystem server from npm, started by `npx`) driven through the real lifecycle, inventory and policy.
//! Ignored by default because it needs network access to the npm registry, `npx`, and a few seconds: run with
//!   cargo test -p nexdra-host --test mcp_real -- --ignored
//! This server needs no sign-in, so authentication is NOT exercised here.
use nexdra_extensions::mcp_policy::McpGovernance;
use nexdra_extensions::{ExtensionManager, HookRegistry};
use nexdra_host::mcp_ops::McpControl;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::registry::ModuleRegistry;
use nexdra_tool_runtime::{ExecError, Executor};
use std::path::PathBuf;
use std::sync::Arc;

fn s(x: &str) -> Value {
    Value::str(x)
}
fn names(v: &[&str]) -> Value {
    Value::Arr(v.iter().map(|x| Value::str(x)).collect())
}
fn obj(kv: &[(&str, Value)]) -> Value {
    kv.iter().fold(Value::obj(), |o, (k, v)| o.with(k, v.clone()))
}
fn repo() -> PathBuf {
    std::fs::canonicalize(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap()
}

#[test]
#[ignore = "needs npx and the npm registry"]
fn a_real_mcp_server_is_discovered_listed_in_full_called_stopped_killed_and_restored() {
    let base = std::env::temp_dir().join(format!("nexdra-mcpreal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (cfg, state) = (base.join("config"), base.join("state"));
    let work = base.join(format!("realwork{}", std::process::id()));
    for d in [&cfg, &state, &work, &cfg.join("extensions")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let work = std::fs::canonicalize(&work).unwrap();
    std::fs::write(work.join("hello.txt"), "real server says hi").unwrap();
    let gov = Arc::new(McpGovernance::new(&state, &work.display().to_string(), "sess-1"));
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    {
        let g = gov.clone();
        engine.set_approver(Some(Arc::new(move |req| {
            (req.category == Category::Execute && g.start_open(&req.principal_id).is_some())
                || g.approval_answer(&req.target, &req.principal_id, nexdra_kernel::permissions::is_relaxable(&req.reason)).unwrap_or(false)
        })));
    }
    let exec = Arc::new(Executor::new(bus.clone(), engine.clone()));
    let mgr = Arc::new(ExtensionManager::new(exec.clone(), engine.clone(), bus.clone(), Arc::new(ModuleRegistry::new(bus)), HookRegistry::new(), Some(repo().join("capabilities/mcp/mcp_adapter.py"))));
    mgr.set_governance(gov.clone());
    let ctl = McpControl::new(gov.clone(), &cfg, &repo(), &nexdra_kernel::pyfind::find_python(None));
    let ext = std::fs::canonicalize(cfg.join("extensions")).unwrap();
    ctl.attach(mgr.clone(), Principal::root("host", &[Category::Execute, Category::Read], &[repo(), ext, work.clone()], &[]).unwrap());
    let agent = Principal::root("agent", &[Category::Read, Category::Network, Category::ExternalSideEffect], std::slice::from_ref(&work), &[]).unwrap();

    // Discovery and install from the catalogue entry (a real npm package), then a real start.
    let found = ctl.discover(&obj(&[("query", s("filesystem")), ("first_wave", Value::Bool(true))])).unwrap();
    assert!(found.get("results").unwrap().as_array().unwrap().iter().any(|r| r.get("installable").and_then(|b| b.as_bool()) == Some(true)));
    ctl.install(&obj(&[("server", s("filesystem")), ("params", obj(&[("dir", s(&work.display().to_string()))]))])).unwrap();
    // Behind a proxy (as this sandbox is) npx cannot even reach the registry without the proxy variables. They are passed only because
    // the manifest names them: the person's own choice, never a default (a proxy address can carry a password).
    {
        let path = cfg.join("extensions/filesystem/extension.json");
        let mut m = nexdra_kernel::json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let wanted: Vec<Value> = ["HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY", "NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE"].iter().filter(|n| std::env::var(n).is_ok()).map(|n| Value::str(n)).collect();
        if let Value::Obj(top) = &mut m {
            if let Some(Value::Obj(mcp)) = top.get_mut("mcp") {
                mcp.insert("env".into(), Value::Arr(wanted));
            }
        }
        std::fs::write(&path, nexdra_kernel::json::to_string(&m)).unwrap();
    }
    let a = ctl.activate(&obj(&[("servers", names(&["filesystem"]))])).expect("the real server starts");
    println!("ACTIVATE: {}", nexdra_kernel::json::to_string(&a));
    assert_eq!(a.get("activated").and_then(|n| n.as_i64()), Some(1));
    // Complete inventory of what the real server offers.
    let inv = gov.inventory.load("filesystem").unwrap();
    println!("REAL TOOLS ({}): {:?}", inv.tools.len(), inv.tools.iter().map(|t| format!("{}[{}]", t.name, t.effect_hint)).collect::<Vec<_>>());
    assert!(inv.complete && inv.tools.len() >= 10, "complete listing: {}", inv.tools.len());
    assert!(inv.tools.iter().any(|t| t.name == "write_file") && inv.tools.iter().any(|t| t.name == "list_directory"));
    assert!(inv.tools.iter().all(|t| t.input_schema.get("type").is_some()));
    // Nothing is allowed by starting it.
    let call = |t: &str, args: Value| exec.execute(&agent, &format!("filesystem.{}", t), &args, None);
    let p = obj(&[("path", s(&work.display().to_string()))]);
    let first = call("list_directory", p.clone());
    assert!(matches!(first, Err(ExecError::Denied(_))), "{:?}", first.map(|v| nexdra_kernel::json::to_string(&v)));
    // Allow exactly one read tool; it runs for real, its sibling write tool does not.
    ctl.tool_allow(&agent, &obj(&[("server", s("filesystem")), ("tools", names(&["list_directory"])), ("scope", s("global"))])).unwrap();
    let out = call("list_directory", p.clone()).expect("the real tool ran");
    assert!(nexdra_kernel::json::to_string(&out).contains("hello.txt"), "{:?}", out);
    assert!(matches!(call("write_file", obj(&[("path", s(&format!("{}/x.txt", work.display()))), ("content", s("no"))])), Err(ExecError::Denied(_))));
    assert!(!work.join("x.txt").exists());
    // Interruption: the server process dies underneath us.
    let _ = std::process::Command::new("pkill").args(["-f", &format!("server-filesystem {}", work.display())]).status();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let dead = call("list_directory", p.clone());
    assert!(dead.is_err(), "a call to a dead server fails clearly: {:?}", dead.ok());
    assert!(mgr.health().iter().any(|(i, h)| i == "filesystem" && !*h), "health shows it is down: {:?}", mgr.health());
    // Restoration: stop (the dead one) and start again; the earlier decision still applies.
    ctl.deactivate(&obj(&[("servers", names(&["filesystem"]))])).unwrap();
    assert!(mgr.loaded_ids().is_empty());
    ctl.activate(&obj(&[("servers", names(&["filesystem"]))])).unwrap();
    assert!(call("list_directory", p).is_ok(), "restored, and the standing allow for that tool still holds");
    // End of session: stopping leaves no server process behind.
    ctl.deactivate(&obj(&[("servers", names(&["filesystem"]))])).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let left = std::process::Command::new("pgrep").args(["-f", &format!("server-filesystem {}", work.display())]).output().unwrap();
    assert!(String::from_utf8_lossy(&left.stdout).trim().is_empty(), "a server process was left running: {}", String::from_utf8_lossy(&left.stdout));
}
