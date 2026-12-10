//! `nexdra-host compact --summarize` end to end: the real host binary -> the Python intelligence module -> a SCRIPTED model (not a real LLM).
//! Proves that the summary is asked of the model in one separate request, that the conversation the next request resumes is the compacted one,
//! and that the summarising request leaves nothing else behind.
use nexdra_kernel::json::{self, Value};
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
    let base = std::env::temp_dir().join(format!("nexdra-compact-e2e-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    let cfg = base.join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    Fix { state: ws.join(".nexdra"), providers: base.join("providers.json"), base, ws, cfg }
}

/// Runs one host command with the scripted model replaying `reply` as its only answer.
fn host(f: &Fix, args: &[&str], reply: &str) -> Vec<Value> {
    let script = format!(r#"[{{"text":{},"finish_reason":"stop"}}]"#, json::to_string(&Value::str(reply)));
    std::fs::write(f.base.join("script.json"), script).unwrap();
    std::fs::write(&f.providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, f.base.join("script.json").display())).unwrap();
    let mut c = Command::new(HOST);
    c.args(args)
        .args(["--workspace", f.ws.to_str().unwrap(), "--providers", f.providers.to_str().unwrap(), "--register", "scripted/m", "--allow-test-providers", "--state", f.state.to_str().unwrap()])
        .env("NEXDRA_HOME", repo())
        .env("NEXDRA_ACS_AUTO_ACQUIRE", "0")
        .env("NEXDRA_MEMORY_CURATOR", "off")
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

fn transcript(f: &Fix, session: &str) -> Vec<Value> {
    let sd = nexdra_state::recovery::StateDir::open(&f.state, 8 << 20).unwrap();
    let loaded = sd.snapshots.load_latest(&format!("session-{}", session)).unwrap().expect("a saved conversation");
    loaded.data.get("transcript").and_then(|t| t.as_array()).cloned().unwrap_or_default()
}

fn text_of(m: &Value) -> String {
    m.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string()
}

#[test]
fn the_model_writes_the_summary_in_a_separate_request_and_the_conversation_continues_from_it() {
    let f = fix("model");
    let long_answer = format!("an answer that is long enough to be worth summarising {}", "y".repeat(2500));
    // three exchanges, each continuing the previous one
    host(&f, &["run", "--prompt", "first question about the build", "--session", "c1", "--no-plan", "--all-tools"], &long_answer);
    host(&f, &["run", "--prompt", "second question about the tests", "--session", "c2", "--resume", "c1", "--no-plan", "--all-tools"], &long_answer);
    host(&f, &["run", "--prompt", "third question about the release", "--session", "c3", "--resume", "c2", "--no-plan", "--all-tools"], &long_answer);
    let before = transcript(&f, "c3");
    assert!(before.len() >= 6, "three exchanges were saved ({} messages)", before.len());

    let summary = "SUMMARY: the person asked about the build, the tests and the release, and got an answer to each.";
    let lines = host(&f, &["compact", "--resume", "c3", "--keep", "1", "--summarize"], summary);
    let reply = lines.iter().find(|l| l.get("type").and_then(|t| t.as_str()) == Some("compact")).expect("a compact reply");
    assert_eq!(reply.get("compacted").and_then(|c| c.as_bool()), Some(true), "{}", json::to_string(reply));
    assert_eq!(reply.get("method").and_then(|c| c.as_str()), Some("model"), "{}", json::to_string(reply));
    let sid = reply.get("session_id").and_then(|s| s.as_str()).expect("the session to continue from").to_string();
    assert_ne!(sid, "c3");

    let after = transcript(&f, &sid);
    assert!(text_of(&after[0]).starts_with(nexdra_host::compact::MARKER));
    assert!(text_of(&after[0]).contains("SUMMARY: the person asked about the build"), "the model's own words are in the summary");
    assert!(after.iter().all(|m| text_of(m) != nexdra_host::compact::SUMMARIZE_PROMPT), "the summarising request itself is not kept");
    assert!(after.len() < before.len(), "{} -> {} messages", before.len(), after.len());
    // the latest exchange is kept word for word
    assert_eq!(text_of(&after[after.len() - 2]), "third question about the release");
}

#[test]
fn a_conversation_below_the_limit_makes_no_model_request_at_all() {
    let f = fix("skip");
    host(&f, &["run", "--prompt", "one small question", "--session", "d1", "--no-plan", "--all-tools"], "a short answer");
    let lines = host(&f, &["compact", "--resume", "d1", "--keep", "1", "--summarize", "--if-over", "100000"], "SUMMARY: this must never be asked for");
    let reply = lines.iter().find(|l| l.get("type").and_then(|t| t.as_str()) == Some("compact")).expect("a compact reply");
    assert_eq!(reply.get("compacted").and_then(|c| c.as_bool()), Some(false));
    assert_eq!(reply.get("reason").and_then(|c| c.as_str()), Some("below the limit"));
    assert!(reply.get("method").is_none(), "no method: nothing was done");
}
