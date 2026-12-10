//! Request limits through the real `nexdra-host` binary and a SCRIPTED model (deterministic, not a real LLM): the limit is enforced across
//! separate host processes (the terminal client starts one per request), a refusal names the scope and the time to retry, and with no
//! limit set nothing changes and nothing is written. Also the `limits` command.

use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

struct Fix {
    base: PathBuf,
    ws: PathBuf,
    cfg: PathBuf,
    providers: PathBuf,
}

fn fix(tag: &str) -> Fix {
    let base = std::env::temp_dir().join(format!("nexdra-adm-e2e-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    let cfg = base.join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    let ws = std::fs::canonicalize(&ws).unwrap();
    std::fs::write(base.join("script.json"), r#"[{"text":"one","finish_reason":"stop"},{"text":"two","finish_reason":"stop"},{"text":"three","finish_reason":"stop"}]"#).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display())).unwrap();
    Fix { base, ws, cfg, providers }
}

impl Fix {
    fn state(&self) -> PathBuf {
        self.ws.join(".nexdra")
    }
    fn rates_file(&self) -> PathBuf {
        self.state().join("requests").join("admission.json")
    }
    fn set_limits(&self, text: &str) {
        std::fs::write(self.cfg.join("limits.json"), text).unwrap();
    }
    /// One request in a NEW host process. Returns its lines and its `result` line.
    fn request(&self, prompt: &str, session: &str) -> (Vec<Value>, Value) {
        let out = Command::new(HOST)
            .args(["run", "--prompt", prompt, "--workspace", self.ws.to_str().unwrap(), "--providers", self.providers.to_str().unwrap()])
            .args(["--allow", "READ", "--register", "scripted/m", "--allow-test-providers", "--session", session, "--mode", "ask", "--permission-mode", "traditional", "--no-plan", "--all-tools"])
            .args(["--state", self.state().to_str().unwrap()])
            .env("NEXDRA_HOME", repo())
            .env("NEXDRA_CONFIG_DIR", &self.cfg)
            .env("NEXDRA_AUTO_TITLE", "0") // a title is one more model call; this test counts model calls exactly
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| json::parse(l).ok()).collect();
        let result = lines.iter().find(|l| l.get("type").and_then(|t| t.as_str()) == Some("result")).cloned().unwrap_or_else(|| panic!("no result line in {:?}", lines));
        (lines, result)
    }
    fn limits_cmd(&self, args: &[&str]) -> (Value, bool) {
        let out = Command::new(HOST).arg("limits").args(args).env("NEXDRA_HOME", repo()).env("NEXDRA_CONFIG_DIR", &self.cfg).stdin(Stdio::null()).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        (json::parse(text.lines().next().unwrap_or("{}")).unwrap_or_else(|_| panic!("not JSON: {}", text)), out.status.success())
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

#[test]
fn a_rate_limit_is_enforced_across_separate_host_processes_and_a_refusal_says_when_to_retry() {
    let f = fix("rate");
    f.set_limits(r#"{"max_wait_s":0,"global":{"requests_per_minute":1}}"#);
    let (_, first) = f.request("say hi", "s1");
    assert_eq!((s(&first, "outcome"), s(&first, "final_text")), ("completed".to_string(), "one".to_string()));
    assert!(f.rates_file().exists(), "the admission was saved for the next process");

    // A second process, moments later: the minute is not over, so the model is not called and the person is told exactly why.
    let (_, second) = f.request("say hi again", "s2");
    assert_eq!(s(&second, "outcome"), "model_failed");
    let why = s(&second, "detail");
    for needle in ["model request refused", "request rate limit", "all providers together", "next slot is free in", "nexdra limits"] {
        assert!(why.contains(needle), "{needle} in {why}");
    }

    // Raising the limit lets the very next request through. (Each host process starts the scripted model at its first reply, so this is "one" again.)
    f.set_limits(r#"{"max_wait_s":0,"global":{"requests_per_minute":5}}"#);
    let (_, third) = f.request("and again", "s3");
    assert_eq!((s(&third, "outcome"), s(&third, "final_text")), ("completed".to_string(), "one".to_string()));
    let doc = json::parse(&std::fs::read_to_string(f.rates_file()).unwrap()).unwrap();
    let ages = doc.get("rates").and_then(|r| r.as_array()).unwrap()[0].get("ages_ms").and_then(|a| a.as_array()).unwrap().len();
    assert_eq!(ages, 2, "exactly two model calls were admitted in all: the refused request never reached the model");
    let _ = std::fs::remove_dir_all(&f.base);
}

#[test]
fn with_no_limit_nothing_is_wrapped_nothing_is_written_and_requests_run_as_before() {
    let f = fix("none");
    for i in 0..3 {
        let (_, r) = f.request("hello", &format!("s{i}"));
        assert_eq!(s(&r, "outcome"), "completed");
    }
    assert!(!f.rates_file().exists(), "no limit means no admission file");
    // a limit that names no rate (concurrency only) also keeps no rate history
    f.set_limits(r#"{"global":{"max_concurrent":2}}"#);
    let (_, r) = f.request("hello", "sc");
    assert_eq!(s(&r, "outcome"), "completed");
    let doc = json::parse(&std::fs::read_to_string(f.rates_file()).unwrap()).unwrap();
    assert!(doc.get("rates").and_then(|r| r.as_array()).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&f.base);
}

#[test]
fn a_damaged_limits_file_warns_and_the_request_still_runs_without_limits() {
    let f = fix("damaged");
    f.set_limits("{this is not json");
    let (lines, r) = f.request("hello", "s1");
    assert_eq!(s(&r, "outcome"), "completed", "a damaged file never stops a run");
    let warned = lines.iter().any(|l| s(l, "type") == "warning" && s(l, "message").contains("no request limits are applied"));
    assert!(warned, "the person is told the file was not used");
    let _ = std::fs::remove_dir_all(&f.base);
}

#[test]
fn the_limits_command_shows_sets_validates_and_resets() {
    let f = fix("cmd");
    let (v, ok) = f.limits_cmd(&["show"]);
    assert!(ok);
    assert_eq!((s(&v, "type"), v.get("active").and_then(|a| a.as_bool())), ("limits".to_string(), Some(false)));
    assert_eq!(v.get("settings").unwrap().get("max_wait_s").and_then(|n| n.as_i64()), Some(60));

    let (v, ok) = f.limits_cmd(&["set", "--key", "provider.openrouter.requests_per_minute", "--value", "20"]);
    assert!(ok, "{:?}", v);
    let (v, _) = f.limits_cmd(&["set", "--key", "global.max_concurrent", "--value", "3"]);
    let settings = v.get("settings").unwrap();
    assert_eq!(settings.get("global").unwrap().get("max_concurrent").and_then(|n| n.as_i64()), Some(3));
    assert_eq!(settings.get("providers").unwrap().get("openrouter").unwrap().get("requests_per_minute").and_then(|n| n.as_i64()), Some(20));
    assert_eq!(v.get("active").and_then(|a| a.as_bool()), Some(true));

    let before = std::fs::read_to_string(f.cfg.join("limits.json")).unwrap();
    for (k, val) in [("global.requests_per_minute", "0"), ("global.requests_per_minute", "lots"), ("nonsense", "1"), ("max_wait_s", "off")] {
        let (v, ok) = f.limits_cmd(&["set", "--key", k, "--value", val]);
        assert!(!ok && s(&v, "type") == "error", "{k}={val}: {:?}", v);
    }
    assert_eq!(std::fs::read_to_string(f.cfg.join("limits.json")).unwrap(), before, "a refused change leaves the file untouched");
    let (v, ok) = f.limits_cmd(&["frobnicate"]);
    assert!(!ok && s(&v, "message").contains("use show, set or reset"));

    let (v, ok) = f.limits_cmd(&["reset"]);
    assert!(ok);
    assert_eq!(v.get("active").and_then(|a| a.as_bool()), Some(false));
    let _ = std::fs::remove_dir_all(&f.base);
}
