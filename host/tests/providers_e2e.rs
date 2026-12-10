//! End-to-end tests of the provider flow with the real binaries: nexdra-host (Rust) -> intelligence module
//! (Python) -> Gemini adapter -> a LOCAL MOCK HTTP server (host/tests/mock_llm.py). The mock is not a real
//! provider; these tests do not show that the live Gemini API accepts our requests.

use nexdra_kernel::json::{self, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");
const KEY: &str = "test-key-123";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

struct Env {
    base: PathBuf,
    ws: PathBuf,
    state: PathBuf,
    cfg: PathBuf,
    log: PathBuf,
    port: u16,
    server: Child,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn env(tag: &str) -> Env {
    let base = std::env::temp_dir().join(format!("nexdra-prov-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let log = base.join("requests.log");
    let mut server = Command::new("python3").arg(repo().join("host/tests/mock_llm.py")).arg(&log).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let port: u16 = line.trim().parse().expect("mock server port");
    Env { ws: std::fs::canonicalize(&ws).unwrap(), state: base.join("state"), cfg: base.join("cfg"), base, log, port, server }
}

impl Env {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(HOST);
        c.args(args)
            .env("NEXDRA_HOME", repo())
            .env("NEXDRA_CONFIG_DIR", &self.cfg)
            .env("NEXDRA_AUTO_TITLE", "0")
            .env_remove("NEXDRA_PROVIDER")
            .env_remove("NEXDRA_API_KEY")
            .env_remove("NEXDRA_MODEL")
            .env("NEXDRA_MEMORY_CURATOR", "off");
        c
    }
    /// Runs a management command; returns (stdout, stderr, success).
    fn run(&self, args: &[&str], stdin: Option<&str>) -> (String, String, bool) {
        let mut c = self.cmd(args);
        c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        if let Some(s) = stdin {
            ch.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
        }
        let o = ch.wait_with_output().unwrap();
        (String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string(), o.status.success())
    }
    fn requests(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().filter_map(|l| json::parse(l).ok()).collect()
    }
    fn add_gemini(&self, name: &str) {
        let (o, e, ok) = self.run(&["provider", "add", "--name", name, "--kind", "gemini", "--base-url", &self.url(), "--key-stdin"], Some(&format!("{}\n", KEY)));
        assert!(ok, "{} {}", o, e);
    }
    fn session(&self, model: Option<&str>, extra: &[&str], envs: &[(&str, &str)]) -> (Vec<Value>, i32, String) {
        let mut args = vec!["run", "--prompt", "do it", "--workspace", self.ws.to_str().unwrap(), "--state", self.state.to_str().unwrap(), "--allow", "READ,WRITE"];
        args.extend_from_slice(extra);
        plan_flag(&mut args);
        let mut c = self.cmd(&args);
        for (k, v) in envs {
            c.env(k, v);
        }
        let _ = model;
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let o = c.spawn().unwrap().wait_with_output().unwrap();
        let lines = String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| json::parse(l).ok()).collect();
        (lines, o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stderr).to_string())
    }
}

/// Most tests here exercise providers, approvals and modes with a mock model that calls tools without planning, so
/// they run with `--no-plan`. A test that wants the plan gate passes WITH_PLAN, which is stripped before the call.
const WITH_PLAN: &str = "--with-plan";

/// These tests call tools directly with a mock model, so they offer every tool up front (`--all-tools`). Harness-first
/// discovery (the default for real use) is covered in discovery_e2e.rs; a test that wants it passes WITH_DISCOVERY.
const WITH_DISCOVERY: &str = "--with-discovery";

fn plan_flag(args: &mut Vec<&str>) {
    // These tests exercise the traditional permission modes; ACS is the default now, so they choose Traditional explicitly.
    if !args.contains(&"--permission-mode") {
        args.extend_from_slice(&["--permission-mode", "traditional"]);
    }
    if let Some(i) = args.iter().position(|a| *a == WITH_DISCOVERY) {
        args.remove(i);
    } else {
        args.push("--all-tools");
    }
    if let Some(i) = args.iter().position(|a| *a == WITH_PLAN) {
        args.remove(i);
    } else {
        args.push("--no-plan");
    }
}

fn typ(v: &Value) -> String {
    v.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string()
}

fn text_of(lines: &[Value]) -> String {
    lines.iter().filter(|v| typ(v) == "delta").filter_map(|v| v.get("text").and_then(|t| t.as_str())).collect()
}

#[test]
fn provider_add_list_models_select_and_run_with_a_stored_key() {
    let e = env("full");
    e.add_gemini("gem");
    // The key is stored (mode 0600) but never shown by any command.
    let (list, _, ok) = e.run(&["provider", "list"], None);
    assert!(ok && !list.contains(KEY) && list.contains("\"key\":\"stored\""), "{}", list);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(e.cfg.join("credentials.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!std::fs::read_to_string(e.cfg.join("providers.json")).unwrap().contains(KEY), "providers.json must never contain a key");

    // Discovery: the provider's own list, filtered to models that can generate.
    let (o, err, ok) = e.run(&["models", "--provider", "gem"], None);
    assert!(ok, "{} {}", o, err);
    assert!(!o.contains(KEY));
    let v = json::parse(o.trim()).unwrap();
    let ids: Vec<String> = v.get("models").unwrap().as_array().unwrap().iter().filter_map(|m| m.get("model_id").and_then(|x| x.as_str()).map(String::from)).collect();
    assert!(ids.contains(&"agent".to_string()) && ids.contains(&"talk".to_string()), "{:?}", ids);
    assert!(!ids.contains(&"embed".to_string()), "embedding-only models must not be offered");
    assert!(e.requests().iter().any(|r| r.get("method").and_then(|m| m.as_str()) == Some("GET") && r.get("key").and_then(|k| k.as_str()) == Some(KEY)));

    // Select and run: streamed text, a tool call, a real file.
    let (o, _, ok) = e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    assert!(ok, "{}", o);
    let (lines, code, err) = e.session(None, &[], &[]);
    assert_eq!(code, 0, "{}\n{:?}", err, lines.iter().map(typ).collect::<Vec<_>>());
    let result = lines.iter().find(|v| typ(v) == "result").expect("result");
    assert_eq!(result.get("outcome").and_then(|o| o.as_str()), Some("completed"), "{}", json::to_string(result));
    assert_eq!(std::fs::read_to_string(e.ws.join("out.txt")).unwrap(), "from-gemini");
    assert!(text_of(&lines).contains("Wrote out.txt."), "deltas: {:?}", text_of(&lines));
    // The mock received the key in the header, our tools, and the system prompt.
    let posts: Vec<Value> = e.requests().into_iter().filter(|r| r.get("method").and_then(|m| m.as_str()) == Some("POST")).collect();
    assert!(posts.len() >= 2 && posts.iter().all(|r| r.get("model").and_then(|m| m.as_str()) == Some("agent")));
    assert!(posts[0].get("tools").unwrap().as_array().unwrap().iter().any(|t| t.as_str() == Some("write")));

    // The model was given the brain prompt with this session's real facts filled in.
    let sys = posts[0].get("system").and_then(|x| x.as_str()).unwrap_or("").replace("\\n", "\n");
    assert!(sys.contains("Who you are") && sys.contains("What you know, and how to say it") && sys.contains("Standing rules"), "{}", &sys[..sys.len().min(300)]);
    assert!(sys.contains(&format!("Workspace (your working directory; all relative paths start here): {}", e.ws.display())), "workspace fact missing");
    assert!(sys.contains("gem / agent (selected by the user)") && sys.contains("READ, WRITE") && !sys.contains("{{"));

    // The key appears nowhere the host writes: not in its output, not in the durable state.
    let all_out = lines.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    assert!(!all_out.contains(KEY) && !err.contains(KEY));
    fn scan(d: &Path, hits: &mut Vec<PathBuf>) {
        for ent in std::fs::read_dir(d).unwrap().flatten() {
            let p = ent.path();
            if p.is_dir() {
                scan(&p, hits);
            } else if std::fs::read(&p).map(|b| b.windows(KEY.len()).any(|w| w == KEY.as_bytes())).unwrap_or(false) {
                hits.push(p);
            }
        }
    }
    let mut hits = vec![];
    scan(&e.state, &mut hits);
    assert!(hits.is_empty(), "key found in state: {:?}", hits);
}

#[test]
fn environment_variables_configure_a_provider_without_any_saved_config() {
    let e = env("envvars");
    let url = e.url();
    let (lines, code, err) = e.session(None, &["--permission-mode", "traditional"], &[("NEXDRA_PROVIDER", "gemini"), ("NEXDRA_API_KEY", KEY), ("NEXDRA_MODEL", "agent"), ("NEXDRA_BASE_URL", &url)]);
    assert_eq!(code, 0, "{}", err);
    assert_eq!(std::fs::read_to_string(e.ws.join("out.txt")).unwrap(), "from-gemini");
    assert!(!lines.iter().map(json::to_string).collect::<String>().contains(KEY));
}

#[test]
fn a_wrong_key_fails_with_a_clear_authentication_outcome_and_no_key_leak() {
    let e = env("badkey");
    let url = e.url();
    let (lines, _, err) = e.session(None, &[], &[("NEXDRA_PROVIDER", "gemini"), ("NEXDRA_API_KEY", "wrong-key-999"), ("NEXDRA_MODEL", "agent"), ("NEXDRA_BASE_URL", &url)]);
    let r = lines.iter().find(|v| typ(v) == "result").expect("a result line even on failure");
    assert_eq!(r.get("outcome").and_then(|o| o.as_str()), Some("model_failed"), "{}", json::to_string(r));
    let all = lines.iter().map(json::to_string).collect::<String>() + &err;
    assert!(!all.contains("wrong-key-999"));
    assert!(!e.ws.join("out.txt").exists());
}

#[test]
fn groq_ollama_cloud_and_cloudflare_can_be_added_by_name_and_never_print_the_key() {
    let e = env("newkinds");
    let (g, _, ok) = e.run(&["provider", "add", "--name", "groq", "--kind", "groq", "--key-stdin"], Some("gsk-SECRET-1\n"));
    assert!(ok && g.contains("https://api.groq.com/openai/v1") && g.contains("\"kind\":\"groq\""), "{}", g);
    let (o, _, ok) = e.run(&["provider", "add", "--name", "ollama-cloud", "--kind", "ollama-cloud", "--key-env", "OLLAMA_API_KEY"], None);
    assert!(ok && o.contains("https://ollama.com/v1"), "{}", o);
    // Cloudflare: the account id builds the URL; a wrong id or no id is refused before anything is stored
    let (_, _, bad) = e.run(&["provider", "add", "--name", "cf", "--kind", "cloudflare", "--account-id", "nope", "--key-env", "CLOUDFLARE_API_TOKEN"], None);
    assert!(!bad);
    let (_, _, none) = e.run(&["provider", "add", "--name", "cf", "--kind", "cloudflare", "--key-env", "CLOUDFLARE_API_TOKEN"], None);
    assert!(!none);
    let id = "0123456789abcdef0123456789abcdef";
    let (c, _, ok) = e.run(&["provider", "add", "--name", "cf", "--kind", "cloudflare", "--account-id", id, "--key-env", "CLOUDFLARE_API_TOKEN"], None);
    assert!(ok && c.contains(&format!("https://api.cloudflare.com/client/v4/accounts/{}/ai/v1", id)) && c.contains("\"kind\":\"cloudflare\""), "{}", c);
    let (l, _, _) = e.run(&["provider", "list"], None);
    for k in ["\"kind\":\"groq\"", "\"kind\":\"ollama-cloud\"", "\"kind\":\"cloudflare\""] {
        assert!(l.contains(k), "{} missing in {}", k, l);
    }
    assert!(!l.contains("gsk-SECRET") && !g.contains("gsk-SECRET"));
}

#[test]
fn configuration_errors_are_reported_not_hidden() {
    let e = env("cfgerr");
    // Unknown kind, http to a non-local host, bad name: refused before anything is stored.
    for args in [
        vec!["provider", "add", "--name", "x", "--kind", "nope"],
        vec!["provider", "add", "--name", "x", "--kind", "gemini", "--base-url", "http://example.com"],
        vec!["provider", "add", "--name", "Bad Name", "--kind", "gemini"],
    ] {
        let (_, _, ok) = e.run(&args, None);
        assert!(!ok, "{:?} should fail", args);
    }
    assert!(!e.cfg.join("providers.json").exists() || e.run(&["provider", "list"], None).0.contains("\"providers\":[]"));
    // Selecting a provider that does not exist.
    let (_, _, ok) = e.run(&["model", "select", "--provider", "ghost", "--model", "m"], None);
    assert!(!ok);
    // A missing key variable named by the module is explained on the way out.
    let (lines, code, err) = e.session(None, &[], &[("NEXDRA_PROVIDER", "gemini"), ("NEXDRA_MODEL", "agent")]);
    assert_ne!(code, 0);
    let said = lines.iter().map(json::to_string).collect::<String>() + &err;
    assert!(said.contains("NEXDRA_API_KEY"), "the error must name the missing variable: {}", said);
}

#[test]
fn removing_a_provider_removes_its_key_and_selection() {
    let e = env("remove");
    e.add_gemini("gem");
    let (_, _, ok) = e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    assert!(ok);
    let (o, _, ok) = e.run(&["provider", "remove", "--name", "gem"], None);
    assert!(ok && o.contains("\"removed\":true"));
    assert!(!std::fs::read_to_string(e.cfg.join("credentials.json")).unwrap_or_default().contains(KEY));
    let (o, _, _) = e.run(&["model", "show"], None);
    assert!(o.contains("\"provider\":null"), "{}", o);
}

#[test]
fn cancelling_during_a_stream_stops_the_session_promptly() {
    let e = env("cancel");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "slow"], None);
    let mut c = e.cmd(&["run", "--prompt", "talk", "--workspace", e.ws.to_str().unwrap(), "--state", e.state.to_str().unwrap()]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut rd = BufReader::new(child.stdout.take().unwrap());
    let started = Instant::now();
    let mut line = String::new();
    loop {
        line.clear();
        assert!(rd.read_line(&mut line).unwrap() > 0, "host exited before any delta");
        if json::parse(line.trim()).map(|v| typ(&v) == "delta").unwrap_or(false) {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(30));
    }
    writeln!(stdin, r#"{{"type":"cancel"}}"#).unwrap();
    stdin.flush().unwrap();
    let t = Instant::now();
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut rd, &mut rest).unwrap();
    child.wait().unwrap();
    assert!(t.elapsed() < Duration::from_secs(10), "took {:?} to stop (the mock would stream for 30 s)", t.elapsed());
    assert!(rest.contains("cancelled"), "{}", rest.chars().take(400).collect::<String>());
}

#[test]
fn cancelling_while_the_provider_is_silent_still_stops_promptly() {
    let e = env("silent");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "silent"], None);
    let mut c = e.cmd(&["run", "--prompt", "talk", "--workspace", e.ws.to_str().unwrap(), "--state", e.state.to_str().unwrap()]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::sleep(Duration::from_millis(2500)); // the request is now waiting on the silent provider
    writeln!(stdin, r#"{{"type":"cancel"}}"#).unwrap();
    stdin.flush().unwrap();
    let t = Instant::now();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut out).unwrap();
    child.wait().unwrap();
    assert!(t.elapsed() < Duration::from_secs(10), "took {:?}; the provider would stay silent for 30 s", t.elapsed());
    assert!(out.contains("cancelled"), "{}", out.chars().take(400).collect::<String>());
}

/// Runs a session and answers each approval request with `respond(request) -> (approve, scope)`.
fn interactive(e: &Env, extra: &[&str], respond: &dyn Fn(&Value) -> (bool, &'static str)) -> (Vec<Value>, i32) {
    let mut args = vec!["run", "--prompt", "do it", "--workspace", e.ws.to_str().unwrap(), "--state", e.state.to_str().unwrap(), "--allow", "READ"];
    if !extra.contains(&"--mode") {
        args.extend_from_slice(&["--mode", "ask"]);
    }
    args.extend_from_slice(extra);
    plan_flag(&mut args);
    let mut c = e.cmd(&args);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = vec![];
    for l in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        let Ok(v) = json::parse(&l) else { continue };
        if typ(&v) == "approval_request" {
            let (yes, scope) = respond(&v);
            let mut r = Value::obj().with("type", Value::str("approval_response")).with("id", v.get("id").cloned().unwrap()).with("approve", Value::Bool(yes));
            if !scope.is_empty() {
                r = r.with("scope", Value::str(scope));
            }
            writeln!(stdin, "{}", json::to_string(&r)).unwrap();
            stdin.flush().unwrap();
        }
        lines.push(v);
    }
    let code = child.wait().unwrap().code().unwrap_or(-1);
    (lines, code)
}

fn approvals(lines: &[Value]) -> Vec<&Value> {
    lines.iter().filter(|v| typ(v) == "approval_request").collect()
}

#[test]
fn a_read_only_session_asks_before_writing_and_writes_only_when_approved() {
    let e = env("ask-yes");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    let (lines, code) = interactive(&e, &[], &|_| (true, ""));
    assert_eq!(code, 0);
    let a = approvals(&lines);
    assert_eq!(a.len(), 1, "exactly one question to the person");
    assert_eq!(a[0].get("category").and_then(|c| c.as_str()), Some("WRITE"));
    assert!(a[0].get("reason").and_then(|c| c.as_str()).unwrap().contains("not in this session's permissions"));
    assert!(a[0].get("target").and_then(|c| c.as_str()).unwrap().contains("out.txt"), "the person sees what will be written");
    assert_eq!(std::fs::read_to_string(e.ws.join("out.txt")).unwrap(), "from-gemini");
    // The model was told the truth about its permissions.
    let sys = e.requests().iter().filter_map(|r| r.get("system").and_then(|s| s.as_str()).map(String::from)).next().unwrap();
    assert!(sys.contains("Permissions already granted to you: READ.") && sys.contains("Permissions you may ask for: WRITE, EXECUTE."), "{}", &sys[..sys.len().min(600)]);
}

#[test]
fn declining_denies_the_write_and_the_session_still_ends_cleanly() {
    let e = env("ask-no");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    let (lines, _) = interactive(&e, &[], &|_| (false, ""));
    assert_eq!(approvals(&lines).len(), 1);
    assert!(!e.ws.join("out.txt").exists(), "a declined write must not happen");
    assert!(lines.iter().any(|v| typ(v) == "result"));
}

#[test]
fn approving_for_the_session_asks_once_and_covers_later_writes_but_not_other_categories() {
    let e = env("ask-session");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "multi"], None);
    let (lines, code) = interactive(&e, &[], &|_| (true, "session"));
    assert_eq!(code, 0);
    assert_eq!(approvals(&lines).len(), 1, "the second write must not ask again");
    assert_eq!(std::fs::read_to_string(e.ws.join("out1.txt")).unwrap(), "file-1");
    assert_eq!(std::fs::read_to_string(e.ws.join("out2.txt")).unwrap(), "file-2");
}

#[test]
fn ask_none_turns_the_request_flow_off_and_the_write_is_refused_without_a_question() {
    let e = env("ask-none");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    let (lines, _) = interactive(&e, &["--ask", "none"], &|_| (true, ""));
    assert!(approvals(&lines).is_empty());
    assert!(!e.ws.join("out.txt").exists());
}

fn run_prompt(e: &Env, prompt: &str, extra: &[&str]) -> Vec<Value> {
    let mut args = vec!["run", "--prompt", prompt, "--workspace", e.ws.to_str().unwrap(), "--state", e.state.to_str().unwrap(), "--allow", "READ"];
    args.extend_from_slice(extra);
    plan_flag(&mut args);
    let o = e.cmd(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap().wait_with_output().unwrap();
    String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| json::parse(l).ok()).collect()
}

fn result_of(lines: &[Value]) -> &Value {
    lines.iter().find(|v| typ(v) == "result").expect("a result line")
}

#[test]
fn a_resumed_session_sends_the_earlier_conversation_to_the_model() {
    let e = env("resume");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "talk"], None);
    let first = run_prompt(&e, "Remember this name: Alex.", &[]);
    let id1 = result_of(&first).get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    let conv1 = result_of(&first).get("conversation_id").and_then(|s| s.as_str()).unwrap().to_string();
    assert_eq!(conv1, id1, "the first session starts the conversation");

    let second = run_prompt(&e, "What name did I ask you to remember?", &["--resume", &id1]);
    let r2 = result_of(&second);
    assert_eq!(r2.get("outcome").and_then(|o| o.as_str()), Some("completed"));
    assert_eq!(r2.get("conversation_id").and_then(|s| s.as_str()), Some(conv1.as_str()));
    let id2 = r2.get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    assert_ne!(id1, id2, "each request is its own execution session");

    let posts: Vec<Value> = e.requests().into_iter().filter(|r| r.get("method").and_then(|m| m.as_str()) == Some("POST")).collect();
    let last = posts.last().unwrap().get("contents").unwrap().as_array().unwrap().clone();
    let texts: Vec<String> = last.iter().map(|c| c.as_array().unwrap()[1].as_str().unwrap().to_string()).collect();
    assert_eq!(texts.len(), 3, "{:?}", texts);
    assert!(texts[0].contains("Alex") && texts[2].contains("What name"), "{:?}", texts);

    // A third turn continues the same conversation from the second session.
    let third = run_prompt(&e, "thanks", &["--resume", &id2]);
    assert_eq!(result_of(&third).get("conversation_id").and_then(|s| s.as_str()), Some(conv1.as_str()));
    let posts: Vec<Value> = e.requests().into_iter().filter(|r| r.get("method").and_then(|m| m.as_str()) == Some("POST")).collect();
    assert_eq!(posts.last().unwrap().get("contents").unwrap().as_array().unwrap().len(), 5);
}

#[test]
fn resuming_something_that_does_not_exist_is_an_error_not_a_silent_new_conversation() {
    let e = env("resume-bad");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "talk"], None);
    let lines = run_prompt(&e, "hello", &["--resume", "s-does-not-exist"]);
    assert!(
        lines.iter().any(|v| typ(v) == "error" && v.get("message").and_then(|m| m.as_str()).unwrap_or("").contains("no saved conversation")),
        "{:?}",
        lines.iter().map(json::to_string).collect::<Vec<_>>()
    );
    assert!(lines.iter().all(|v| typ(v) != "result"));
    let lines = run_prompt(&e, "hello", &["--resume", "../etc"]);
    assert!(lines.iter().any(|v| typ(v) == "error"));
}

#[test]
fn dynamic_mode_is_the_default_and_writes_without_asking_but_leaves_an_audit_record() {
    let e = env("dyn-write");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    let (lines, code) = interactive(&e, &["--mode", "dynamic"], &|_| (false, ""));
    assert_eq!(code, 0);
    assert!(approvals(&lines).is_empty(), "no question: the write is inside the workspace");
    assert_eq!(std::fs::read_to_string(e.ws.join("out.txt")).unwrap(), "from-gemini");
    let auto: Vec<&Value> = lines.iter().filter(|v| v.get("event_type").and_then(|t| t.as_str()) == Some("permission.auto_granted")).collect();
    assert_eq!(auto.len(), 1, "the automatic grant is recorded");
    assert!(json::to_string(auto[0]).contains("out.txt"));
    // The model is told about it.
    let sys = e.requests().iter().filter_map(|r| r.get("system").and_then(|s| s.as_str()).map(String::from)).next().unwrap();
    assert!(sys.contains("Dynamic Mode"), "{}", &sys[..sys.len().min(800)]);
}

#[test]
fn omitting_the_mode_means_dynamic() {
    let e = env("dyn-default");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    let (lines, _) = interactive(&e, &["--mode", "dynamic"], &|_| (false, ""));
    let lines2 = run_prompt(&e, "do it", &[]);
    assert!(approvals(&lines).is_empty());
    assert!(lines2.iter().any(|v| v.get("event_type").and_then(|t| t.as_str()) == Some("permission.auto_granted")), "a run with no --mode behaves as dynamic");
}

#[test]
fn read_mode_cannot_write_and_asks_nothing() {
    let e = env("read-mode");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "agent"], None);
    let (lines, _) = interactive(&e, &["--mode", "read"], &|_| (true, ""));
    assert!(approvals(&lines).is_empty());
    assert!(!e.ws.join("out.txt").exists());
}

#[test]
fn an_unknown_mode_is_an_error() {
    let e = env("bad-mode");
    let o = e.cmd(&["run", "--prompt", "x", "--workspace", e.ws.to_str().unwrap(), "--mode", "yolo"]).stdin(Stdio::null()).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("unknown mode") || String::from_utf8_lossy(&o.stderr).contains("unknown mode"));
}

#[test]
fn conversations_are_listed_grouped_and_can_be_opened_as_readable_messages() {
    let e = env("convs");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "talk"], None);
    let a1 = run_prompt(&e, "Remember this name: Alex.", &[]);
    let id1 = result_of(&a1).get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    let a2 = run_prompt(&e, "What name did I ask you to remember?", &["--resume", &id1]);
    let id2 = result_of(&a2).get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    let b = run_prompt(&e, "A different topic entirely", &[]);
    let id3 = result_of(&b).get("session_id").and_then(|s| s.as_str()).unwrap().to_string();

    let list = json::parse(e.run(&["conversations", "--state", e.state.to_str().unwrap()], None).0.trim()).unwrap();
    let convs = list.get("conversations").and_then(|c| c.as_array()).expect("conversations");
    assert_eq!(convs.len(), 2, "three requests, two conversations");
    assert_eq!(convs[0].get("title").and_then(|t| t.as_str()), Some("A different topic entirely"), "newest first");
    assert_eq!(convs[1].get("requests").and_then(|n| n.as_i64()), Some(2));
    assert_eq!(convs[1].get("last_session_id").and_then(|t| t.as_str()), Some(id2.as_str()));
    assert_eq!(convs[0].get("last_session_id").and_then(|t| t.as_str()), Some(id3.as_str()));

    let open = json::parse(e.run(&["conversations", "--state", e.state.to_str().unwrap(), "--open", &id1], None).0.trim()).unwrap();
    assert_eq!(open.get("last_session_id").and_then(|t| t.as_str()), Some(id2.as_str()), "opening resolves to the newest session to resume");
    let msgs = open.get("messages").and_then(|m| m.as_array()).unwrap();
    let texts: Vec<String> = msgs.iter().map(|m| format!("{}:{}", m.get("role").and_then(|r| r.as_str()).unwrap(), m.get("text").and_then(|r| r.as_str()).unwrap())).collect();
    assert_eq!(texts.len(), 4, "{:?}", texts);
    assert!(texts[0].starts_with("user:Remember this name"));
    assert!(texts[2].starts_with("user:What name"));

    let (out, err, ok) = e.run(&["conversations", "--state", e.state.to_str().unwrap(), "--open", "nope"], None);
    assert!(!ok && (out + &err).contains("no conversation"));
}

// ---------------------------------------------------------------- plan before acting, policy rules

fn event_types(lines: &[Value]) -> Vec<String> {
    lines.iter().filter(|v| typ(v) == "event").filter_map(|v| v.get("event_type").and_then(|t| t.as_str()).map(String::from)).collect()
}

fn select(e: &Env, model: &str) {
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", model], None);
}

#[test]
fn by_default_a_model_that_acts_without_a_plan_is_refused_and_nothing_changes() {
    let e = env("plan-default");
    select(&e, "agent");
    let (lines, code) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (true, ""));
    assert_eq!(code, 0);
    assert!(!e.ws.join("out.txt").exists(), "the write must not happen without a plan");
    assert!(event_types(&lines).contains(&"agent.plan.required".to_string()));
    assert!(lines.iter().all(|v| typ(v) != "plan"));
    let r = result_of(&lines);
    assert!(matches!(r.get("plan"), Some(Value::Null)), "{}", json::to_string(r));
    // the model was told the plan tool exists and that a plan is required
    let reqs = e.requests();
    assert!(reqs[0].get("tools").and_then(|t| t.as_array()).unwrap().iter().any(|t| t.as_str() == Some("plan")));
    assert!(reqs[0].get("system").and_then(|s| s.as_str()).unwrap().contains("No plan yet"));
}

#[test]
fn a_planning_model_shows_its_plan_first_then_acts_and_the_rule_that_allowed_it_is_logged() {
    let e = env("plan-ok");
    select(&e, "planner");
    let (lines, code) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (false, ""));
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(e.ws.join("out.txt")).unwrap(), "from-planner");
    let plan_at = lines.iter().position(|v| typ(v) == "plan").expect("a plan line");
    let write_at = lines.iter().position(|v| v.get("event_type").and_then(|t| t.as_str()) == Some("permission.auto_granted")).expect("the write was approved by a rule");
    assert!(plan_at < write_at, "the person sees the plan before the first change");
    let plan = lines[plan_at].get("plan").unwrap();
    assert_eq!(plan.get("steps").and_then(|s| s.as_array()).map(|a| a.len()), Some(1));
    assert!(json::to_string(plan).contains("the task asks for the file"), "every step carries its reason");
    let granted = lines[write_at].get("payload").unwrap();
    assert_eq!(granted.get("rule_id").and_then(|v| v.as_str()), Some("default-write-workspace"));
    assert!(granted.get("reason").and_then(|v| v.as_str()).unwrap().len() > 30);
    let r = result_of(&lines);
    assert!(r.get("plan").and_then(|p| p.get("objective")).is_some());
    // the plan is also kept in the saved conversation
    let (conv, _, ok) = e.run(&["conversations", "--open", r.get("session_id").and_then(|s| s.as_str()).unwrap(), "--state", e.state.to_str().unwrap()], None);
    assert!(ok && conv.contains("write out.txt"), "{}", conv);
}

fn write_rules(e: &Env, body: &str) {
    std::fs::create_dir_all(&e.cfg).unwrap();
    std::fs::write(e.cfg.join("rules.json"), body).unwrap();
}

#[test]
fn a_deny_rule_in_rules_json_refuses_the_write_and_the_model_gets_the_reason() {
    let e = env("rule-deny");
    select(&e, "planner");
    write_rules(
        &e,
        r#"{"version":1,"rules":[
        {"id":"no-out","action":"DENY","category":"WRITE","pattern":"*/out.txt","priority":50,"reason":"The release notes file is generated and must not be edited by hand."},
        {"id":"allow-w","action":"ALLOW","category":"WRITE","pattern":"*","priority":0,"reason":"Editing workspace files is the normal work of this project."}]}"#,
    );
    let (lines, _) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (true, ""));
    assert!(!e.ws.join("out.txt").exists());
    let decided: Vec<&Value> =
        lines.iter().filter(|v| v.get("event_type").and_then(|t| t.as_str()) == Some("permission.decided")).filter_map(|v| v.get("payload")).filter(|p| p.get("rule_id").is_some()).collect();
    assert_eq!(decided.len(), 1);
    assert_eq!(decided[0].get("rule_id").and_then(|v| v.as_str()), Some("no-out"));
    assert!(decided[0].get("reason").and_then(|v| v.as_str()).unwrap().contains("generated and must not be edited"));
    assert!(approvals(&lines).is_empty(), "a denied call is never put to the person");
}

#[test]
fn a_prompt_rule_asks_the_person_with_the_rule_reason_and_the_risk() {
    let e = env("rule-prompt");
    select(&e, "planner");
    write_rules(
        &e,
        r#"{"version":1,"rules":[
        {"id":"confirm-out","action":"PROMPT","category":"WRITE","pattern":"*/out.txt","priority":50,"reason":"Changes to this file are published, so a person confirms each one."},
        {"id":"allow-w","action":"ALLOW","category":"WRITE","pattern":"*","priority":0,"reason":"Editing workspace files is the normal work of this project."}]}"#,
    );
    let (lines, _) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (false, ""));
    let asks = approvals(&lines);
    assert_eq!(asks.len(), 1);
    let reason = asks[0].get("reason").and_then(|v| v.as_str()).unwrap();
    assert!(reason.contains("confirm-out") && reason.contains("published"), "{}", reason);
    assert_eq!(asks[0].get("risk").and_then(|v| v.as_str()), Some("YELLOW"));
    assert!(!e.ws.join("out.txt").exists(), "declined");
}

#[test]
fn ask_mode_ignores_allow_rules_and_still_asks() {
    let e = env("rule-ask");
    select(&e, "planner");
    let (lines, _) = interactive(&e, &["--mode", "ask", WITH_PLAN], &|_| (true, ""));
    assert_eq!(approvals(&lines).len(), 1, "ask mode asks every time, whatever the rules say");
    assert!(!event_types(&lines).contains(&"permission.auto_granted".to_string()));
}

#[test]
fn a_broken_rules_file_is_reported_and_never_leaves_the_engine_without_rules() {
    let e = env("rule-broken");
    select(&e, "planner");
    write_rules(&e, r#"{"version":1,"rules":[{"id":"x","action":"ALLOW","category":"WRITE","pattern":"*","reason":"x"}]}"#);
    let (lines, _) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (false, ""));
    let warned = lines.iter().any(|v| typ(v) == "warning" && v.get("message").and_then(|m| m.as_str()).unwrap_or("").contains("rules:"));
    assert!(warned, "the problem is shown");
    // built-in defaults applied: the write is still approved by the default rule, with its reason
    assert!(event_types(&lines).contains(&"permission.auto_granted".to_string()));
}

#[test]
fn the_rules_commands_validate_persist_and_audit_every_change_and_demand_a_reason() {
    let e = env("rules-cli");
    let cfg = e.cfg.to_str().unwrap().to_string();
    let rules = |args: &[&str]| {
        let mut a = vec!["rules"];
        a.extend_from_slice(args);
        a.extend_from_slice(&["--config", &cfg]);
        e.run(&a, None)
    };
    let (list, _, ok) = rules(&["list"]);
    assert!(ok && list.contains("\"source\":\"defaults\"") && list.contains("default-write-workspace"), "{}", list);
    // a rule without a reason is refused and nothing is written
    let (o, _, ok) = rules(&["add", "--action", "deny", "--category", "write", "--pattern", "*/x"]);
    assert!(!ok && o.contains("reason"), "{}", o);
    assert!(!e.cfg.join("rules.json").exists());
    let (o, _, ok) = rules(&["add", "--action", "deny", "--category", "write", "--pattern", "*/x", "--reason", "short"]);
    assert!(!ok && o.contains("real reason"), "{}", o);
    let (o, _, ok) =
        rules(&["add", "--id", "keep-x", "--action", "deny", "--category", "write", "--pattern", "*/x", "--priority", "40", "--reason", "File x is generated by the build and edits would be lost."]);
    assert!(ok && o.contains("rules_changed"), "{}", o);
    // administration and secrets cannot be the subject of a rule
    let (o, _, ok) = rules(&["add", "--action", "allow", "--category", "administration", "--pattern", "*", "--reason", "I would like to administer everything please."]);
    assert!(!ok && o.contains("invariant"), "{}", o);
    // edit keeps it valid
    let (o, _, ok) = rules(&["edit", "--id", "keep-x", "--reason", "x"]);
    assert!(!ok, "{}", o);
    let (_, _, ok) = rules(&["edit", "--id", "keep-x", "--priority", "60"]);
    assert!(ok);
    // removing or disabling needs a reason too
    let (o, _, ok) = rules(&["disable", "--id", "keep-x"]);
    assert!(!ok && o.contains("reason"), "{}", o);
    let (_, _, ok) = rules(&["disable", "--id", "keep-x", "--reason", "The build no longer generates file x."]);
    assert!(ok);
    let (_, _, ok) = rules(&["enable", "--id", "keep-x"]);
    assert!(ok);
    let (v, _, ok) = rules(&["validate"]);
    assert!(ok && v.contains("\"valid\":true"), "{}", v);
    let (_, _, ok) = rules(&["delete", "--id", "keep-x", "--reason", "File x is no longer special in this project."]);
    assert!(ok);
    let (audit, _, _) = rules(&["audit"]);
    for what in ["\"action\":\"add\"", "\"action\":\"edit\"", "\"action\":\"disable\"", "\"action\":\"enable\"", "\"action\":\"delete\""] {
        assert!(audit.contains(what), "{} missing in {}", what, audit);
    }
    assert!(audit.contains("no longer special"));
    // a hand-broken file is detected by validate, and list falls back to the last valid rules with a warning
    std::fs::write(e.cfg.join("rules.json"), "{ nope").unwrap();
    let (v, _, _) = rules(&["validate"]);
    assert!(v.contains("\"valid\":false"), "{}", v);
    let (l, _, _) = rules(&["list"]);
    assert!(l.contains("last_valid") && l.contains("using the last valid rules"), "{}", l);
    let (r, _, _) = rules(&["reload"]);
    assert!(r.contains("next request"), "{}", r);
}

#[test]
fn rollback_undoes_the_agents_file_changes_previews_first_and_never_overwrites_later_work() {
    let e = env("rollback");
    select(&e, "planner");
    let (lines, _) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (false, ""));
    let r = result_of(&lines);
    assert_eq!(r.get("journal_entries").and_then(|v| v.as_i64()), Some(1));
    let sid = r.get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    assert!(e.ws.join("out.txt").exists());
    let state = e.state.to_str().unwrap();
    let (prev, _, ok) = e.run(&["rollback", "--session", &sid, "--dry-run", "--state", state], None);
    assert!(ok && prev.contains("\"dry_run\":true") && prev.contains("out.txt"), "{}", prev);
    assert!(e.ws.join("out.txt").exists(), "a preview changes nothing");
    // the change viewer: the file the agent created is shown as additions while it is exactly as written
    let (dv, _, ok) = e.run(&["diff", "--session", &sid, "--state", state], None);
    assert!(ok && dv.contains("\"type\":\"diff\"") && dv.contains("\"created\":true") && dv.contains("\"state\":\"as_written\"") && dv.contains("+from-planner"), "{}", dv);
    // the person edits the file afterwards: rollback must not destroy that work
    std::fs::write(e.ws.join("out.txt"), "my own later edit").unwrap();
    let (dv2, _, ok) = e.run(&["diff", "--session", &sid, "--state", state], None);
    assert!(ok && dv2.contains("changed_since") && !dv2.contains("+my own later edit"), "a diff is never shown for text the agent did not write: {}", dv2);
    let (c, _, ok) = e.run(&["rollback", "--session", &sid, "--state", state], None);
    assert!(ok && c.contains("\"conflicts\":[") && !c.contains("\"conflicts\":[]"), "{}", c);
    assert_eq!(std::fs::read_to_string(e.ws.join("out.txt")).unwrap(), "my own later edit");
    // restore the agent's version: now the rollback removes the file it created
    std::fs::write(e.ws.join("out.txt"), "from-planner").unwrap();
    // naming a different file touches nothing
    let other = e.ws.join("other.txt");
    let (n, _, ok) = e.run(&["rollback", "--session", &sid, "--path", other.to_str().unwrap(), "--state", state], None);
    assert!(ok && n.contains("\"entries\":0"), "{}", n);
    assert!(e.ws.join("out.txt").exists());
    // naming the file undoes just that file
    let (d, _, ok) = e.run(&["rollback", "--session", &sid, "--path", e.ws.join("out.txt").to_str().unwrap(), "--state", state], None);
    assert!(ok && d.contains("\"removed\":["), "{}", d);
    assert!(!e.ws.join("out.txt").exists());
    let (bad, _, ok) = e.run(&["rollback", "--session", "../x", "--state", state], None);
    assert!(!ok && bad.contains("invalid session id"));
}

#[test]
fn a_broken_config_file_is_explained_and_config_repair_gets_the_person_going_again() {
    let e = env("repairflow");
    let (_, _, ok) = e.run(&["provider", "add", "--name", "g1", "--kind", "groq", "--key-env", "GROQ_API_KEY"], None);
    assert!(ok);
    let (_, _, ok) = e.run(&["provider", "add", "--name", "g2", "--kind", "groq", "--key-env", "GROQ_API_KEY"], None);
    assert!(ok);
    std::fs::write(e.cfg.join("providers.json"), "{ half-written").unwrap();
    let (l, _, ok) = e.run(&["provider", "list"], None);
    assert!(!ok && l.contains("nexdra config repair"), "the error says how to recover: {}", l);
    let (r, _, ok) = e.run(&["config", "repair"], None);
    assert!(ok && r.contains("restored the last good copy"), "{}", r);
    let (l, _, ok) = e.run(&["provider", "list"], None);
    assert!(ok && l.contains("\"name\":\"g1\""), "{}", l);
    let broken = std::fs::read_dir(&e.cfg).unwrap().filter_map(|x| x.ok()).any(|x| x.file_name().to_string_lossy().starts_with("providers.json.broken-"));
    assert!(broken, "the damaged file is kept");
    let (r, _, ok) = e.run(&["config", "repair"], None);
    assert!(ok && r.contains("nothing was damaged"));
}

#[test]
fn a_model_that_never_plans_ends_the_run_with_an_offer_for_the_interface_and_changes_nothing() {
    let e = env("plan-stubborn");
    select(&e, "stubborn");
    let (lines, _) = interactive(&e, &["--mode", "dynamic", WITH_PLAN], &|_| (true, ""));
    let r = result_of(&lines);
    assert_eq!(r.get("outcome").and_then(|o| o.as_str()), Some("model_failed"), "{}", json::to_string(r));
    assert_eq!(r.get("offer").and_then(|o| o.as_str()), Some("no_plan"));
    assert!(r.get("detail").and_then(|d| d.as_str()).unwrap().contains("did not submit a plan"));
    assert!(!e.ws.join("out.txt").exists());
}

#[test]
fn a_stream_that_dies_half_way_is_retried_then_answered_by_an_ordinary_request_without_ending_the_session() {
    let e = env("stream-drops");
    select(&e, "dropper");
    let (lines, code) = interactive(&e, &["--mode", "dynamic"], &|_| (true, ""));
    assert_eq!(code, 0);
    let r = result_of(&lines);
    assert_eq!(r.get("outcome").and_then(|o| o.as_str()), Some("completed"), "{}", json::to_string(r));
    assert_eq!(r.get("final_text").and_then(|t| t.as_str()), Some("Hello from the mock"), "the half answer is never kept");
    assert!(r.get("offer").map(|o| matches!(o, Value::Null)).unwrap_or(true));
}

#[test]
fn a_provider_that_returns_wrong_types_fails_the_turn_cleanly_and_the_conversation_survives() {
    let e = env("hostile");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "hostile"], None);
    let first = run_prompt(&e, "Remember the word: pelican.", &[]);
    let r1 = result_of(&first);
    assert_ne!(r1.get("outcome").and_then(|o| o.as_str()), Some("completed"), "malformed provider data must not look like success");
    let raw = first.iter().map(json::to_string).collect::<Vec<_>>().join("\n");
    assert!(!raw.contains("Traceback") && !raw.contains("TypeError") && !raw.contains("AttributeError"), "no traceback on the protocol stream: {}", raw);
    let id1 = r1.get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    // the person switches to a working model and continues the SAME conversation; nothing was lost or corrupted
    e.run(&["model", "select", "--provider", "gem", "--model", "talk"], None);
    let second = run_prompt(&e, "What word did I give you?", &["--resume", &id1]);
    assert_eq!(result_of(&second).get("outcome").and_then(|o| o.as_str()), Some("completed"));
    let posts: Vec<Value> = e.requests().into_iter().filter(|r| r.get("method").and_then(|m| m.as_str()) == Some("POST")).collect();
    let body = json::to_string(posts.last().unwrap().get("contents").unwrap());
    assert!(body.contains("pelican"), "the earlier request is still in the conversation: {}", body);
}

#[test]
fn a_new_conversation_never_receives_another_conversations_messages_and_resuming_one_never_mixes_in_the_other() {
    let e = env("isolation");
    e.add_gemini("gem");
    e.run(&["model", "select", "--provider", "gem", "--model", "talk"], None);
    let a = run_prompt(&e, "Alpha secret word: PINEAPPLE", &[]);
    let id_a = result_of(&a).get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    let b = run_prompt(&e, "Beta topic: tides", &[]);
    let id_b = result_of(&b).get("session_id").and_then(|s| s.as_str()).unwrap().to_string();
    let posts = |e: &Env| -> Vec<Value> { e.requests().into_iter().filter(|r| r.get("method").and_then(|m| m.as_str()) == Some("POST")).collect() };
    let all_text = |v: &Value| json::to_string(v);
    let p = posts(&e);
    assert!(!all_text(p.last().unwrap()).contains("PINEAPPLE"), "conversation B's request holds nothing of A");
    // continue A after B exists: A's history is there, B's is not
    run_prompt(&e, "what was my word?", &["--resume", &id_a]);
    let p = posts(&e);
    let last = all_text(p.last().unwrap());
    assert!(last.contains("PINEAPPLE") && !last.contains("tides"), "A resumed without B's messages");
    // and the other way round
    run_prompt(&e, "continue", &["--resume", &id_b]);
    let last = all_text(posts(&e).last().unwrap());
    assert!(last.contains("tides") && !last.contains("PINEAPPLE"), "B resumed without A's messages");
}
