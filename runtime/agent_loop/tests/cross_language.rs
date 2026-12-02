//! The real stack: Rust agent loop -> protocol v1 -> Python intelligence module -> (scripted model)
//! -> tool calls -> Rust executor -> real files. The model is a deterministic script, NOT a real LLM.

use nexdra_agent_loop::{Agent, AgentConfig, ModuleModelClient, Outcome};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_kernel::process::{ModuleProcess, SpawnSpec};
use nexdra_tool_runtime::Executor;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap()
}

fn python() -> Option<String> {
    std::process::Command::new("python3").arg("--version").output().ok().map(|_| "python3".to_string())
}

#[test]
fn rust_loop_drives_the_python_module_and_real_tools() {
    let Some(py) = python() else {
        eprintln!("python3 not available: skipping");
        return;
    };
    let root = repo_root();
    let base = std::env::temp_dir().join(format!("nexdra-xlang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    std::fs::write(ws.join("data.txt"), "forty-two").unwrap();

    // scripted "model": read the file, write a derived file, answer
    let script = base.join("script.json");
    std::fs::write(
        &script,
        r#"[
      {"tool_calls":[{"id":"t1","name":"read","arguments":{"path":"data.txt"}}],"finish_reason":"tool_calls"},
      {"tool_calls":[{"id":"t2","name":"write","arguments":{"path":"answer.txt","operation":"create","content":"derived from forty-two"}}],"finish_reason":"tool_calls"},
      {"text":"I read data.txt and wrote answer.txt.","finish_reason":"stop"}
    ]"#,
    )
    .unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, script.display())).unwrap();

    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    engine.set_approver(Some(Arc::new(|_| true))); // starting python is an unknown program: approval required
    let host = Principal::root("host", &[Category::Execute, Category::Read], std::slice::from_ref(&root), std::slice::from_ref(&root)).unwrap();
    let spec = SpawnSpec {
        program: py,
        args: vec![root.join("intelligence").join("main.py").display().to_string()],
        cwd: Some(root.clone()),
        env: vec![
            ("NEXDRA_PROVIDERS_FILE".into(), providers.display().to_string()),
            ("NEXDRA_REGISTRY_FILE".into(), base.join("registry.json").display().to_string()),
            ("NEXDRA_PROMPTS_DIR".into(), root.join("prompts").display().to_string()),
            ("NEXDRA_ALLOW_TEST_PROVIDERS".into(), "1".into()),
        ],
    };
    let mut proc = ModuleProcess::spawn_authorized(&engine, &host, &spec, None).expect("module starts");
    let info = proc.handshake(Some("intelligence"), Duration::from_secs(10)).expect("handshake");
    assert!(info.methods.iter().any(|m| m == "generate"));
    let reg = Value::obj()
        .with("provider", Value::str("scripted"))
        .with("model_id", Value::str("m"))
        .with("fields", Value::obj().with("availability", Value::str("available")).with("tools", Value::Bool(true)));
    proc.request("models.register", reg, Duration::from_secs(5)).unwrap();
    let model = Arc::new(ModuleModelClient::new(proc, Duration::from_secs(20)));

    let exec = Arc::new(Executor::new(bus.clone(), engine));
    nexdra_builtin_tools::register_all(&exec).unwrap();
    let agent_principal = Arc::new(Principal::root("agent", &[Category::Read, Category::Write], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap());
    let config = AgentConfig { requirements: Value::obj().with("needs_tools", Value::Bool(true)), system_prompt: "test".into(), ..AgentConfig::default() };
    let agent = Agent { exec, principal: agent_principal, model: model.clone(), bus: bus.clone(), config };

    let run = agent.run("Read data.txt and write answer.txt", Arc::new(AtomicBool::new(false)));
    assert_eq!(run.outcome, Outcome::Completed, "{:?}", run.outcome);
    assert_eq!(run.final_text, "I read data.txt and wrote answer.txt.");
    assert_eq!(run.steps.len(), 3);
    assert_eq!(std::fs::read_to_string(ws.join("answer.txt")).unwrap(), "derived from forty-two");
    assert!(run.steps.iter().all(|s| s.model == "scripted/m"), "{:?}", run.steps.iter().map(|s| s.model.clone()).collect::<Vec<_>>());

    // the permission engine audited everything the agent did
    let decided = bus.history_matching("permission.decided");
    assert!(decided.len() >= 3);
    // and shut the module down cleanly
    drop(agent);
    let client = Arc::try_unwrap(model).ok().expect("sole owner");
    client.into_process().shutdown();
}

#[test]
fn scripted_providers_are_refused_without_the_test_flag() {
    let Some(py) = python() else { return };
    let root = repo_root();
    let base = std::env::temp_dir().join(format!("nexdra-xlang2-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, r#"[{"name":"s","type":"scripted","script_file":"/nonexistent"}]"#).unwrap();
    let out = std::process::Command::new(py)
        .arg(root.join("intelligence").join("main.py"))
        .env("NEXDRA_PROVIDERS_FILE", &providers)
        .env("NEXDRA_REGISTRY_FILE", base.join("r.json"))
        .env_remove("NEXDRA_ALLOW_TEST_PROVIDERS")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("disabled"));
}
