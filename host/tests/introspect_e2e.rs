//! `/memory` and `/thinking` end to end with SCRIPTED models: one provider that reports usage and a reasoning summary, one
//! that reports neither. Reports are local and read-only (no model, no network); unavailable data is stated, never invented.
use nexdra_kernel::json::{self, Value};
use nexdra_memory::lifecycle::{Category, Proposal};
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
    let base = std::env::temp_dir().join(format!("nexdra-intro-e2e-{}-{}", tag, std::process::id()));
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
    std::fs::write(base.join(format!("script-{}.json", session)), script).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join(format!("script-{}.json", session)).display())).unwrap();
    let mut child = Command::new(HOST)
        .args([
            "run",
            "--prompt",
            "what do you know about the deploy process",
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

fn report(cmd: &str, state: &Path, extra: &[&str]) -> String {
    // NEXDRA_HOME points nowhere: if a report tried to start the model module it would fail.
    let o = Command::new(HOST)
        .arg(cmd)
        .args(extra)
        .args(["--state", state.to_str().unwrap()])
        .env("NEXDRA_HOME", "/nonexistent-nexdra-home")
        .env("NEXDRA_CONFIG_DIR", state.join("nocfg"))
        .env("NEXDRA_AUTO_TITLE", "0")
        .output()
        .unwrap();
    assert!(o.status.success(), "{} {:?} failed: {}{}", cmd, extra, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let v = json::parse(String::from_utf8_lossy(&o.stdout).lines().last().unwrap()).unwrap();
    v.get("text").and_then(|t| t.as_str()).unwrap().to_string()
}

fn seed_memory(state: &Path) -> String {
    let scopes = nexdra_memory_tools::Scopes { project: "default".into(), conversation: "seed".into(), user: "local".into() };
    let mt = nexdra_memory_tools::MemoryTool::with_autonomy(&state.join("memory2"), scopes, 24_000, true).unwrap();
    let p = Proposal::new("The deploy process uses blue green releases with a manual approval gate", Category::parse("global").unwrap(), "global", &["user:test-seed"]).user_explicit();
    let r = mt.life.propose(p).unwrap();
    r.memory_id.expect("memory stored")
}

#[test]
fn empty_states_are_explicit_and_arabic_is_supported() {
    let (base, _ws, _cfg, state) = setup("empty");
    std::fs::create_dir_all(&state).unwrap();
    let m = report("memory", &state, &[]);
    assert!(m.contains("No memory yet"), "{}", m);
    let t = report("thinking", &state, &[]);
    assert!(t.contains("Nothing to show yet"), "{}", t);
    let ar = report("thinking", &state, &["--lang", "ar"]);
    assert!(ar.contains("لا شيء"), "{}", ar);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn memory_and_thinking_reports_are_real_and_honest() {
    let (base, ws, cfg, state) = setup("full");
    std::fs::create_dir_all(&state).unwrap();
    let mem_id = seed_memory(&state);

    // Provider A: reports usage AND a reasoning summary; the model searches memory, then answers.
    let search = r#"{"tool_calls":[{"id":"c1","name":"memory","arguments":{"action":"search","query":"deploy process"}}],"finish_reason":"tool_calls","reasoning_summary":"Checking stored memory about the deploy process before answering.","usage":{"input_tokens":900,"output_tokens":30,"cached_input_tokens":300}}"#;
    let fin = r#"{"text":"Blue green with a manual gate.","finish_reason":"stop","usage":{"input_tokens":1500,"output_tokens":12}}"#;
    host_run(&base, &ws, &cfg, &state, "tha1", &format!("[{},{}]", search, fin));

    let mut before = Vec::new();
    tree(&state, &mut before);
    before.sort();

    let ov = report("thinking", &state, &["--conversation", "tha1"]);
    assert!(ov.contains("Model steps: 2") && ov.contains("Tool calls: 1"), "{}", ov);
    assert!(ov.contains("in 2400 / out 42"), "provider-reported totals: {}", ov);
    assert!(ov.contains("no model request was made"), "{}", ov);
    let sm = report("thinking", &state, &["summary", "--conversation", "tha1"]);
    assert!(sm.contains("Checking stored memory about the deploy process"), "{}", sm);
    assert!(sm.contains("not raw reasoning"), "{}", sm);
    let tools = report("thinking", &state, &["tools", "--conversation", "tha1"]);
    assert!(tools.contains("memory"), "{}", tools);
    let steps = report("thinking", &state, &["steps", "--conversation", "tha1"]);
    assert!(steps.contains("Step 1") && steps.contains("asked for: memory"), "{}", steps);
    let toks = report("thinking", &state, &["tokens", "--conversation", "tha1"]);
    assert!(toks.contains("900") && toks.contains("1500") && toks.contains("300") && toks.contains("n/a = not reported"), "{}", toks);
    let ctx = report("thinking", &state, &["context", "--conversation", "tha1"]);
    assert!(ctx.contains("CONTEXT USED") && ctx.contains("1 returned to the model"), "{}", ctx);
    let plan = report("thinking", &state, &["plan", "--conversation", "tha1"]);
    assert!(plan.contains("No plan was recorded"), "no plan must not be invented: {}", plan);
    let hist = report("thinking", &state, &["history", "--conversation", "tha1"]);
    assert!(hist.contains("REQUEST HISTORY") && hist.contains("tok 2400/42"), "{}", hist);
    let ar = report("thinking", &state, &["--conversation", "tha1", "--lang", "ar"]);
    assert!(ar.contains("خطوات النموذج"), "{}", ar);

    // Provider B: no usage and no reasoning summary -> stated as unavailable, nothing made up.
    let nosum = r#"{"text":"I do not know.","finish_reason":"stop"}"#;
    host_run(&base, &ws, &cfg, &state, "thb1", &format!("[{}]", nosum));
    let ob = report("thinking", &state, &["--conversation", "thb1"]);
    assert!(ob.contains("unavailable (the provider reported no usage)"), "{}", ob);
    assert!(ob.contains("not provided by this provider"), "{}", ob);
    let sb = report("thinking", &state, &["summary", "--conversation", "thb1"]);
    assert!(sb.contains("did not supply a reasoning summary") && sb.contains("answered directly"), "{}", sb);
    let tb = report("thinking", &state, &["tokens", "--conversation", "thb1"]);
    assert!(tb.contains("No provider usage was reported"), "{}", tb);

    // the thinking reports wrote nothing (before was taken after run A, before run B; compare A-only views)
    let mut after = Vec::new();
    tree(&state, &mut after);
    after.sort();
    let _ = (before, after); // run B legitimately adds files; read-only is asserted below on a quiet state

    // /thinking is read-only on a quiet state
    let mut q1 = Vec::new();
    tree(&state.join("trace"), &mut q1);
    let _ = report("thinking", &state, &["steps", "--conversation", "tha1"]);
    let _ = report("thinking", &state, &["tokens", "--conversation", "thb1"]);
    let mut q2 = Vec::new();
    tree(&state.join("trace"), &mut q2);
    q1.sort();
    q2.sort();
    assert_eq!(q1, q2, "/thinking must not write");

    // /memory: retrieved shows what the model got, from the real tool call
    let rt = report("memory", &state, &["retrieved", "--conversation", "tha1"]);
    assert!(rt.contains(&mem_id) && rt.contains("returned to the model") && rt.contains("not observable"), "{}", rt);
    let none = report("memory", &state, &["retrieved", "--conversation", "thb1"]);
    assert!(none.contains("No memory was retrieved"), "{}", none);
    let ov = report("memory", &state, &["--conversation", "tha1"]);
    assert!(ov.contains("Active memories: 1") && ov.contains("Retrievals recorded for this conversation: 1"), "{}", ov);
    let st = report("memory", &state, &["stats"]);
    assert!(st.contains("MEMORY STATS") && st.contains("lexical search only"), "{}", st);
    let se = report("memory", &state, &["search", "deploy", "process"]);
    assert!(se.contains(&mem_id), "{}", se);
    let se0 = report("memory", &state, &["search", "zzzzqqqq"]);
    assert!(se0.contains("No matching memory"), "{}", se0);
    let rc = report("memory", &state, &["recent"]);
    assert!(rc.contains(&mem_id), "{}", rc);
    let ins = report("memory", &state, &["inspect", &mem_id]);
    assert!(ins.contains("blue green") && ins.contains("user:test-seed"), "{}", ins);
    let src = report("memory", &state, &["sources"]);
    assert!(src.contains("user:test-seed"), "{}", src);
    let h = report("memory", &state, &["health"]);
    assert!(h.contains("Integrity check: OK"), "{}", h);
    let arm = report("memory", &state, &["stats", "--lang", "ar"]);
    assert!(arm.contains("إحصاءات الذاكرة"), "{}", arm);
    let _ = std::fs::remove_dir_all(&base);
}
