//! Routing end to end with a SCRIPTED model: a request that names a registered but unusable resource is explained to the
//! person by trusted code (not left to the model), the decision is logged as metadata only, and an ordinary request is
//! routed as a plain conversation. No model-backed interpreter exists; routing here is deterministic.
use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn run(base: &Path, ws: &Path, state: &Path, session: &str, prompt: &str) -> Vec<Value> {
    let script = base.join(format!("s-{}.json", session));
    std::fs::write(&script, r#"[{"text":"ok","finish_reason":"stop","usage":{"input_tokens":10,"output_tokens":2}}]"#).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, script.display())).unwrap();
    let mut child = Command::new(HOST)
        .args([
            "run",
            "--prompt",
            prompt,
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
        .env("NEXDRA_CONFIG_DIR", base.join("cfg"))
        .env("NEXDRA_AUTO_TITLE", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let v: Vec<Value> = BufReader::new(out).lines().map_while(Result::ok).filter_map(|l| json::parse(&l).ok()).collect();
    child.wait().unwrap();
    v
}

fn cli(state: &Path, args: &[&str]) -> String {
    let o = Command::new(HOST).args(args).args(["--state", state.to_str().unwrap()]).env("NEXDRA_HOME", "/nonexistent").output().unwrap();
    String::from_utf8_lossy(&o.stdout).to_string()
}

#[test]
fn named_unusable_resource_is_explained_and_routing_is_logged_without_request_text() {
    let base = std::env::temp_dir().join(format!("nexdra-uire-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(base.join("cfg")).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let state = ws.join(".nexdra");
    std::fs::create_dir_all(&state).unwrap();
    cli(&state, &["resource", "register", "Work", "Mail", "--type", "mailbox", "--auth", "none"]);

    let ev = run(&base, &ws, &state, "ra1", "please check Work Mail for the invoice from SECRETWORD");
    let warned = ev
        .iter()
        .filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("warning"))
        .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
        .any(|m| m.contains("work-mail") && m.contains("SPECIFICATION_REQUIRED"));
    assert!(warned, "{:?}", ev.iter().map(json::to_string).collect::<Vec<_>>());

    run(&base, &ws, &state, "rb1", "tell me a joke");
    let log_a = cli(&state, &["intent", "--conversation", "ra1"]);
    let log_b = cli(&state, &["intent", "--conversation", "rb1"]);
    assert!(log_a.contains("intent.") && log_a.to_lowercase().contains("unavailable"), "{}", log_a);
    assert!(log_b.to_lowercase().contains("conversation"), "{}", log_b);
    // metadata only: neither the request text nor its words are stored
    let raw = std::fs::read_to_string(nexdra_uire::log::file(&state, "ra1")).unwrap();
    assert!(!raw.contains("SECRETWORD") && !raw.contains("invoice"), "{}", raw);
}

#[test]
fn a_settings_request_gets_a_hint_naming_the_command_and_changes_nothing() {
    let base = std::env::temp_dir().join(format!("nexdra-uire-admin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(base.join("cfg")).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let state = ws.join(".nexdra");
    std::fs::create_dir_all(&state).unwrap();
    let lines = run(&base, &ws, &state, "adm1", "show my rules");
    let notice = lines.iter().filter(|l| l.get("type").and_then(|t| t.as_str()) == Some("notice")).filter_map(|l| l.get("text").and_then(|t| t.as_str())).find(|t| t.contains("/rules"));
    assert!(notice.is_some_and(|t| t.contains("nothing was changed")), "{:?}", lines.iter().map(json::to_string).collect::<Vec<_>>());
    // the request still went to the model and finished
    assert!(lines.iter().any(|l| l.get("type").and_then(|t| t.as_str()) == Some("result")));
    // an ordinary request gets no hint
    let lines = run(&base, &ws, &state, "adm2", "write a short poem about rain");
    assert!(!lines.iter().any(|l| l.get("text").and_then(|t| t.as_str()).is_some_and(|t| t.contains("settings request"))));
}
