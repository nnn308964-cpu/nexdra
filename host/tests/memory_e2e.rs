//! Memory end to end: real host binary -> Python intelligence module -> SCRIPTED model (not a real LLM) -> the real
//! `memory` tool -> the real store on disk. Also proves the conversation archive and the permission gate on deletes.
use nexdra_kernel::json::{self, Value};
use nexdra_memory::engine::{Engine, EngineConfig};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

struct Fix {
    base: PathBuf,
    ws: PathBuf,
    state: PathBuf,
    cfg: PathBuf,
    providers: PathBuf,
}

fn fix(tag: &str) -> Fix {
    let base = std::env::temp_dir().join(format!("nexdra-mem-e2e-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let cfg = base.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    let providers = base.join("providers.json");
    Fix { state: ws.join(".nexdra"), base, ws, cfg, providers }
}

fn run(f: &Fix, session: &str, script: &str) -> Vec<Value> {
    run_with(f, session, script, "off")
}

fn run_with(f: &Fix, session: &str, script: &str, curator: &str) -> Vec<Value> {
    run_prompt(f, session, script, curator, "remember my editor preference")
}

/// The curator pass is skipped on purpose for a very short exchange without tools (see `smalltalk::curator_worthwhile`), so the test that
/// needs it passes a real request.
fn run_prompt(f: &Fix, session: &str, script: &str, curator: &str, prompt: &str) -> Vec<Value> {
    std::fs::write(f.base.join("script.json"), script).unwrap();
    std::fs::write(&f.providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, f.base.join("script.json").display())).unwrap();
    let mut c = Command::new(HOST);
    c.args([
        "run",
        "--prompt",
        prompt,
        "--workspace",
        f.ws.to_str().unwrap(),
        "--providers",
        f.providers.to_str().unwrap(),
        "--register",
        "scripted/m",
        "--allow-test-providers",
        "--session",
        session,
        "--no-plan",
        "--all-tools",
        "--state",
        f.state.to_str().unwrap(),
    ])
    .env("NEXDRA_HOME", repo())
    .env("NEXDRA_ACS_AUTO_ACQUIRE", "0")
    .env("NEXDRA_MEMORY_CURATOR", curator)
    .env("NEXDRA_CONFIG_DIR", &f.cfg)
    .env("NEXDRA_AUTO_TITLE", "0")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let lines: Vec<Value> = BufReader::new(out).lines().map_while(Result::ok).filter_map(|l| json::parse(&l).ok()).collect();
    child.wait().unwrap();
    lines
}

fn call(id: &str, args: &str) -> String {
    format!(r#"{{"tool_calls":[{{"id":"{}","name":"memory","arguments":{}}}],"finish_reason":"tool_calls"}}"#, id, args)
}

fn script(steps: &[String]) -> String {
    format!("[{}]", steps.join(","))
}

const FINAL: &str = r#"{"text":"stored it","finish_reason":"stop"}"#;

fn has_event(lines: &[Value], t: &str) -> bool {
    lines.iter().any(|v| json::to_string(v).contains(t))
}

fn memory_ids(f: &Fix) -> Vec<String> {
    let e = Engine::open(&f.state.join("memory2"), EngineConfig::default()).unwrap();
    e.in_namespace("global", None, 100).unwrap().into_iter().filter(|r| r.kind == "memory" && !r.deleted).map(|r| r.id).collect()
}

#[test]
fn the_model_stores_a_memory_the_run_is_archived_and_a_delete_is_refused_without_the_user() {
    let f = fix("a");
    let propose = call("t1", r#"{"action":"propose","text":"The user prefers dark mode in every editor","user_explicit":true,"source_refs":["conv:msg:0000000001"]}"#);
    let lines = run(&f, "s1", &script(&[propose, FINAL.to_string()]));
    assert!(!lines.is_empty());
    let ids = memory_ids(&f);
    assert_eq!(ids.len(), 1, "the memory is durable on disk after the process exited");
    assert!(has_event(&lines, "memory.session.archived"), "the run was archived");
    // the conversation archive holds the user prompt and the assistant answer
    {
        let e = std::sync::Arc::new(Engine::open(&f.state.join("memory2"), EngineConfig::default()).unwrap());
        let cm = nexdra_memory::context::ContextManager::new(e);
        let conv = lines.iter().filter_map(|v| v.get("conversation_id").and_then(|c| c.as_str())).next().unwrap_or("s1").to_string();
        assert!(cm.message_count(&conv).unwrap() >= 2, "conversation {} has {} messages", conv, cm.message_count(&conv).unwrap());
    }
    // a second run: the model, steered by injected text, tries to forget it. No user is present to authorize.
    let forget = call("t2", &format!(r#"{{"action":"forget","id":"{}"}}"#, ids[0]));
    let lines2 = run(&f, "s2", &script(&[forget, FINAL.to_string()]));
    assert!(!lines2.is_empty());
    let blob: String = lines2.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    assert!(
        blob.contains("\"memory\"") && (blob.contains("denied") || blob.contains("not authorized") || blob.contains("missing_capability")),
        "the forget call must have been attempted and refused: {}",
        blob.chars().take(1500).collect::<String>()
    );
    assert_eq!(memory_ids(&f), ids, "without the user's authorization the memory survives");
}

#[test]
fn after_a_run_the_model_curates_memory_on_its_own() {
    let f = fix("curate");
    // step 1: the main run answers. steps 2-3: the curator pass (only the memory tool) stores a memory, then reports.
    let propose = call("c1", r#"{"action":"propose","text":"The user wants every answer to include a short summary line","source_refs":["s9:msg:0000000001"],"importance":0.7,"tags":["style"]}"#);
    let steps = script(&[FINAL.to_string(), propose, r#"{"text":"Stored one preference.","finish_reason":"stop"}"#.to_string()]);
    let lines = run_prompt(&f, "s9", &steps, "on", "Please keep every answer in this project short and end each one with a single summary line");
    assert!(has_event(&lines, "memory.curator.finished"), "the curator pass ran: {}", lines.iter().map(json::to_string).collect::<Vec<_>>().join("\n").chars().take(800).collect::<String>());
    let ids = memory_ids(&f);
    assert_eq!(ids.len(), 1, "the model stored a memory by itself, with nobody asking");
    let e = Engine::open(&f.state.join("memory2"), EngineConfig::default()).unwrap();
    let r = e.get(&ids[0]).unwrap().unwrap();
    assert_eq!(r.body.get("trust").and_then(|x| x.as_str()), Some("model_claim"));
}
