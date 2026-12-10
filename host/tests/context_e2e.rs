//! Context telemetry end to end: a real host run with a SCRIPTED model records what it assembled; `nexdra-host context`
//! then reports it WITHOUT starting a model, without network, and without writing anything.
use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn tree(p: &Path, out: &mut Vec<(String, u64)>) {
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                tree(&e.path(), out);
            } else {
                out.push((e.path().display().to_string(), m.len()));
            }
        }
    }
}

fn setup(tag: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("nexdra-ctx-e2e-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let cfg = base.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    let state = ws.join(".nexdra");
    (base, ws, cfg, state)
}

fn host_run(base: &Path, ws: &Path, cfg: &Path, state: &Path, session: &str, script: &str) {
    std::fs::write(base.join("script.json"), script).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display())).unwrap();
    let mut child = Command::new(HOST)
        .args([
            "run",
            "--prompt",
            "read the notes file and answer",
            "--workspace",
            ws.to_str().unwrap(),
            "--providers",
            providers.to_str().unwrap(),
            "--register",
            "scripted/m",
            "--allow-test-providers",
            "--session",
            session,
            "--no-plan",
            "--all-tools",
            "--state",
            state.to_str().unwrap(),
        ])
        .env("NEXDRA_HOME", repo())
        .env("NEXDRA_ACS_AUTO_ACQUIRE", "0")
        .env("NEXDRA_MEMORY_CURATOR", "off")
        .env("NEXDRA_CONFIG_DIR", cfg)
        .env("NEXDRA_AUTO_TITLE", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let _: Vec<Value> = BufReader::new(out).lines().map_while(Result::ok).filter_map(|l| json::parse(&l).ok()).collect();
    child.wait().unwrap();
}

fn context(state: &Path, extra: &[&str]) -> Value {
    // NEXDRA_HOME points nowhere: if `context` tried to start the model module it would fail.
    let o = Command::new(HOST)
        .arg("context")
        .args(["--state", state.to_str().unwrap()])
        .args(extra)
        .env("NEXDRA_HOME", "/nonexistent-nexdra-home")
        .env("NEXDRA_CONFIG_DIR", state.join("nocfg"))
        .env("NEXDRA_AUTO_TITLE", "0")
        .output()
        .unwrap();
    assert!(o.status.success(), "context failed: {}", String::from_utf8_lossy(&o.stderr));
    json::parse(String::from_utf8_lossy(&o.stdout).lines().last().unwrap()).unwrap()
}

#[test]
fn context_reports_the_assembled_request_by_category_and_is_read_only() {
    let (base, ws, cfg, state) = setup("a");
    std::fs::write(ws.join("notes.txt"), "alpha beta gamma ".repeat(400)).unwrap();
    let read = r#"{"tool_calls":[{"id":"c1","name":"read","arguments":{"path":"notes.txt"}}],"finish_reason":"tool_calls","usage":{"input_tokens":1000,"output_tokens":20,"cached_input_tokens":400}}"#;
    let fin = r#"{"text":"done","finish_reason":"stop","usage":{"input_tokens":1800,"output_tokens":5}}"#;
    host_run(&base, &ws, &cfg, &state, "ctx1", &format!("[{},{}]", read, fin));

    let mut before = Vec::new();
    tree(&state, &mut before);
    before.sort();

    let v = context(&state, &["--width", "50"]);
    assert_eq!(v.get("measured").and_then(|m| m.as_bool()), Some(true));
    let text = v.get("text").and_then(|t| t.as_str()).unwrap().to_string();
    assert!(text.contains("NEXDRA CONTEXT"), "{}", text);
    assert!(text.contains("System Prompt") && text.contains("Tools & MCP") && text.contains("Conversation"), "{}", text);
    assert!(text.contains("Unclassified"), "reconciliation line missing: {}", text);
    // the file read is its own category, the provider count is kept apart from the estimate
    assert!(text.contains("Files & Search"), "{}", text);
    assert_eq!(v.get("provider_input_tokens").and_then(|n| n.as_i64()), Some(1800));
    // unknown window: no percentage is invented
    assert!(v.get("context_window").map(|w| matches!(w, Value::Null)).unwrap_or(true));
    assert!(text.contains("unknown"), "{}", text);

    let all = context(&state, &["--view", "all", "--width", "50"]);
    assert!(all.get("text").and_then(|t| t.as_str()).unwrap().contains("read notes.txt"));
    let usage = context(&state, &["--view", "usage"]);
    let ut = usage.get("text").and_then(|t| t.as_str()).unwrap().to_string();
    assert!(ut.contains("of which cached") && ut.contains("provider-reported"), "{}", ut);
    let hist = context(&state, &["--view", "history"]);
    assert!(hist.get("text").and_then(|t| t.as_str()).unwrap().contains("CONTEXT HISTORY"));
    for view in ["breakdown", "driver", "limits", "cloud", "optimize"] {
        let r = context(&state, &["--view", view]);
        assert!(!r.get("text").and_then(|t| t.as_str()).unwrap().is_empty(), "{}", view);
    }

    let mut after = Vec::new();
    tree(&state, &mut after);
    after.sort();
    assert_eq!(before, after, "`context` must not write anything");
    let _ = std::fs::remove_dir_all(&base);
}
