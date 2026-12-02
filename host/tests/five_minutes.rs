//! The five-minute ordinary-user test. Someone installs Nexdra, never touches a setting, starts it from some folder, asks
//! for a file to be written and asks a follow-up. Real binaries, real files, a SCRIPTED model (not a real LLM), no
//! `--state`, no `--no-plan`, no permission flags: only what an ordinary person would get by default.
//! What it proves: the defaults work end to end, nothing is written into the folder the person started in, data lands in the
//! per-user location, a conversation can be continued, and the whole session finishes well inside five minutes.

use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const HOST: &str = env!("CARGO_BIN_EXE_nexdra-host");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn typ(v: &Value) -> String {
    v.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string()
}

struct User {
    home: PathBuf,
    start_dir: PathBuf,
    workspace: PathBuf,
    providers: PathBuf,
}

fn user(tag: &str, script: &str) -> User {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-5min-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (home, start_dir, workspace) = (base.join("home"), base.join("somewhere-else"), base.join("my-project"));
    for d in [&home, &start_dir, &workspace] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(base.join("script.json"), script).unwrap();
    let providers = base.join("providers.json");
    std::fs::write(&providers, format!(r#"[{{"name":"scripted","type":"scripted","script_file":"{}"}}]"#, base.join("script.json").display())).unwrap();
    User { home, start_dir, workspace, providers }
}

impl User {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(HOST);
        c.args(args).current_dir(&self.start_dir).env_clear().env("HOME", &self.home).env("PATH", std::env::var("PATH").unwrap_or_default()).env("NEXDRA_HOME", repo()).stdin(Stdio::null());
        c
    }
    fn lines(&self, args: &[&str]) -> Vec<Value> {
        let o = self.cmd(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| json::parse(l).ok()).collect()
    }
    fn ask(&self, prompt: &str, extra: &[&str]) -> Vec<Value> {
        let mut a =
            vec!["run", "--prompt", prompt, "--workspace", self.workspace.to_str().unwrap(), "--providers", self.providers.to_str().unwrap(), "--register", "scripted/m", "--allow-test-providers"];
        a.extend_from_slice(extra);
        self.lines(&a)
    }
}

fn result(lines: &[Value]) -> &Value {
    lines.iter().find(|v| typ(v) == "result").expect("a result line")
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

const PLAN: &str = r#"{"objective":"Create the notes file","completion_criteria":"notes.txt exists with the text","steps":[{"id":"s1","action":"write notes.txt","why":"the person asked for a notes file","expected_result":"notes.txt on disk","tool":"write"}]}"#;

fn call(id: &str, name: &str, args: &str) -> String {
    format!(r#"{{"tool_calls":[{{"id":"{}","name":"{}","arguments":{}}}],"finish_reason":"tool_calls"}}"#, id, name, args)
}

#[test]
fn an_ordinary_user_gets_a_working_agent_with_defaults_inside_five_minutes() {
    let started = Instant::now();
    let script = format!(
        "[{},{},{},{},{}]",
        call("d", "discover_capabilities", r#"{"action":"load","id":"write"}"#),
        call("p", "plan", PLAN),
        call("w", "write", r#"{"path":"notes.txt","operation":"create","content":"hello from nexdra"}"#),
        r#"{"text":"I wrote notes.txt.","finish_reason":"stop"}"#,
        r#"{"text":"Anything else?","finish_reason":"stop"}"#
    );
    let u = user("main", &script);

    // 1. where would my data go? (central, inside my home, not where I happen to be standing)
    let paths = u.lines(&["paths"]);
    let p = paths.first().expect("paths output");
    assert!(s(p, "root").starts_with(u.home.to_str().unwrap()), "{}", s(p, "root"));
    assert_eq!(s(p, "source"), "platform-default");

    // 2. ask for the file, with every default
    let first = u.ask("Please create notes.txt with a greeting.", &[]);
    let r = result(&first);
    assert_eq!(s(r, "outcome"), "completed", "{}", json::to_string(r));
    assert_eq!(
        std::fs::read_to_string(u.workspace.join("notes.txt")).unwrap_or_default(),
        "hello from nexdra",
        "the write worked with no setting changed: {}",
        first.iter().map(json::to_string).collect::<Vec<_>>().join("\n")
    );
    assert!(first.iter().any(|v| typ(v) == "plan"), "the person could read the plan");

    // 3. nothing was dropped into the folder the person started in or into the project as hidden state
    assert_eq!(std::fs::read_dir(&u.start_dir).unwrap().count(), 0, "the starting folder is untouched");
    assert!(!u.workspace.join(".nexdra").exists(), "no state directory inside the project");
    assert!(Path::new(s(p, "root")).exists(), "state went to the per-user location");

    // 4. the conversation is there and can be continued
    let convs = u.lines(&["conversations"]);
    let list = convs.first().and_then(|c| c.get("conversations")).and_then(|c| c.as_array()).expect("conversations");
    assert_eq!(list.len(), 1);
    let id = s(r, "session_id").to_string();
    let second = u.ask("thanks", &["--resume", &id]);
    assert_eq!(s(result(&second), "outcome"), "completed");
    assert_eq!(s(result(&second), "conversation_id"), s(r, "conversation_id"), "the follow-up continues the same conversation");

    assert!(started.elapsed().as_secs() < 300, "took {:?}", started.elapsed());
}

#[test]
fn starting_from_a_different_folder_finds_the_same_conversations() {
    let script = format!("[{}]", r#"{"text":"hi","finish_reason":"stop"}"#);
    let mut u = user("cwd", &script);
    let first = u.ask("hello there", &[]);
    assert_eq!(s(result(&first), "outcome"), "completed");
    let other = u.start_dir.parent().unwrap().join("a-third-folder");
    std::fs::create_dir_all(&other).unwrap();
    u.start_dir = other;
    let convs = u.lines(&["conversations"]);
    let list = convs.first().and_then(|c| c.get("conversations")).and_then(|c| c.as_array()).expect("conversations");
    assert_eq!(list.len(), 1, "the same data, whichever folder Nexdra was started from");
}

#[test]
fn a_conversation_cut_off_mid_plan_resumes_automatically_and_a_finished_one_leaves_nothing_behind() {
    let two = r#"{"objective":"Create two files","completion_criteria":"a.txt and b.txt exist","steps":[{"id":"s1","action":"write a.txt","why":"first file","expected_result":"a.txt","tool":"write"},{"id":"s2","action":"write b.txt","why":"second file","expected_result":"b.txt","tool":"write"}]}"#;
    // run 1: the model plans and writes a.txt, then the run is cut off (step limit; a crash or a kill leaves the same file)
    let first_script = format!(
        "[{},{},{}]",
        call("d", "discover_capabilities", r#"{"action":"load","id":"write"}"#),
        call("p", "plan", two),
        call("w1", "write", r#"{"path":"a.txt","operation":"create","content":"A"}"#)
    );
    let u = user("resume", &first_script);
    let one = u.ask("create a.txt and b.txt", &["--plan-enforcement", "strict", "--max-steps", "3"]);
    let r1 = result(&one);
    assert_ne!(s(r1, "outcome"), "completed", "run 1 was cut off: {}", json::to_string(r1));
    assert_eq!(std::fs::read_to_string(u.workspace.join("a.txt")).unwrap(), "A");
    let conv = s(r1, "conversation_id").to_string();
    let ck = u.home.join(".local/share/nexdra/checkpoints").join(format!("{}.json", conv));
    assert!(ck.is_file(), "the contract was saved when the run stopped: {}", ck.display());

    // run 2: the same conversation; the model never plans again and just does the remaining step
    let base = u.providers.parent().unwrap().to_path_buf();
    let second = format!(
        "[{},{},{}]",
        call("d", "discover_capabilities", r#"{"action":"load","id":"write"}"#),
        call("w2", "write", r#"{"path":"b.txt","operation":"create","content":"B"}"#),
        r#"{"text":"Both files are written.","finish_reason":"stop"}"#
    );
    std::fs::write(base.join("script.json"), second).unwrap();
    let two_run = u.ask("continue", &["--plan-enforcement", "strict", "--resume", s(r1, "session_id")]);
    let r2 = result(&two_run);
    assert_eq!(s(r2, "outcome"), "completed", "{}", json::to_string(r2));
    assert_eq!(s(r2, "completion"), "verified", "{}", json::to_string(r2));
    assert_eq!(std::fs::read_to_string(u.workspace.join("b.txt")).unwrap(), "B", "the second step ran under the resumed contract without a new plan");
    assert!(two_run.iter().any(|v| json::to_string(v).contains("resumed_automatically")), "the resume is visible");
    assert!(!ck.exists(), "a completed run leaves no checkpoint behind");
}
