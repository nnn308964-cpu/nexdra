//! The Rust interface client (protocols/sdk/rust) against the real `nexdra-host serve` and a SCRIPTED model: a request streams messages,
//! ends with an honest result, two requests share one connection, and closing the client stops the host.

use nexdra_client::Client;
use std::path::{Path, PathBuf};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn args(base: &Path, ws: &Path, prompt: &str) -> Vec<String> {
    let p = base.join("providers.json");
    [
        "--prompt",
        prompt,
        "--workspace",
        ws.to_str().unwrap(),
        "--providers",
        p.to_str().unwrap(),
        "--register",
        "scripted/m",
        "--allow-test-providers",
        "--permission-mode",
        "traditional",
        "--allow",
        "READ",
        "--no-plan",
        "--all-tools",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[test]
fn the_rust_client_streams_a_request_to_an_honest_result_and_runs_two_on_one_connection() {
    let base = std::env::temp_dir().join(format!("nexdra-rustclient-{}", std::process::id()));
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    std::fs::write(base.join("script.json"), r#"[{"text":"hello from rust","finish_reason":"stop"},{"text":"second","finish_reason":"stop"}]"#).unwrap();
    std::fs::write(
        base.join("providers.json"),
        format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display().to_string().replace(char::from(92), "/")),
    )
    .unwrap();
    // the host reads these from its environment: set before it starts (this test file has a single test, so nothing else races on them)
    std::env::set_var("NEXDRA_HOME", repo());
    std::env::set_var("NEXDRA_CONFIG_DIR", base.join("cfg"));
    std::env::set_var("NEXDRA_AUTO_TITLE", "0");
    let state = ws.join(".nexdra");
    let mut nx = Client::connect(HOST, state.to_str().unwrap(), &[]).unwrap();

    let run = nx.request(&args(&base, &ws, "say hi")).unwrap();
    let mut seen_delta = false;
    let mut types = Vec::new();
    for m in run.messages() {
        let t = m.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string();
        seen_delta |= t == "delta";
        types.push(t);
    }
    assert_eq!(types.last().map(String::as_str), Some("request_done"), "the stream ends with request_done: {:?}", types);
    assert!(types.iter().any(|t| t == "accepted"), "{:?}", types);
    assert!(seen_delta || types.iter().any(|t| t == "result"), "{:?}", types);

    let second = nx.request(&args(&base, &ws, "again")).unwrap();
    let result = second.result().unwrap();
    assert_eq!(result.get("final_text").and_then(|t| t.as_str()), Some("hello from rust"), "each request runs its own scripted model from its first reply");
    assert!(result.get("completion_state").is_some());

    nx.close();
}
