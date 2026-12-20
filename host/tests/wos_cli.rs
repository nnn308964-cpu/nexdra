//! The Workspace OS through the REAL host binary: the person's `wos` command, `wos-serve` and `wos-join` as separate processes.
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_nexdra-host")
}
fn run(args: &[&str], stdin: &str, env: Option<(&str, &str)>) -> String {
    let mut c = Command::new(bin());
    c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some((k, v)) = env {
        c.env(k, v);
    }
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    String::from_utf8_lossy(&o.stdout).to_string()
}
fn tmp(tag: &str) -> String {
    let p = std::env::temp_dir().join(format!("nexdra-woscli-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p.to_string_lossy().to_string()
}
fn field(json: &str, path: &[&str]) -> String {
    let mut v = nexdra_kernel::json::parse(json.lines().next().unwrap_or("{}")).unwrap();
    for k in path {
        v = v.get(k).cloned().unwrap_or(nexdra_kernel::json::Value::Null);
    }
    v.as_str().map(String::from).unwrap_or_else(|| nexdra_kernel::json::to_string(&v))
}

// Covers: `wos --state DIR` parses (it is not a command with a subcommand), a second process serving the workspace encrypts, and a third
// state folder joins with the secret from stdin and sees the project; joining over a used folder is refused; the secret is never an argument.
#[test]
fn two_real_processes_pair_and_sync_through_serve_and_join() {
    let (a, b) = (tmp("a"), tmp("b"));
    let sec = field(&run(&["wos", "--state", &a], r#"{"action":"sync_secret_create"}"#, None), &["output", "secret"]);
    assert_eq!(sec.len(), 64, "a secret was created");
    let made = run(&["wos", "--state", &a], r#"{"action":"create_project","name":"Atlas","purpose":"p","explicit_new_project":true}"#, None);
    let pid = field(&made, &["output", "project_id"]);
    assert!(pid.starts_with("prj_"), "{}", made);
    let mut srv = Command::new(bin()).args(["wos-serve", "--state", &a, "--bind", "127.0.0.1:0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(srv.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let addr = field(&line, &["address"]);
    assert!(addr.starts_with("127.0.0.1:"), "{}", line);
    assert_eq!(field(&line, &["encrypted"]), "true");
    let joined = run(&["wos-join", "--state", &b, "--address", &addr], "", Some(("NEXDRA_SYNC_SECRET", &sec)));
    assert!(field(&joined, &["sync", "pulled", "applied"]).parse::<i64>().unwrap_or(0) > 0, "{}", joined);
    let seen = run(&["wos", "--state", &b], r#"{"action":"get","id":"PID"}"#.replace("PID", &pid).as_str(), None);
    assert_eq!(field(&seen, &["output", "fields", "name"]), "Atlas", "{}", seen);
    let again = run(&["wos-join", "--state", &b, "--address", &addr], &format!("{}\n", sec), None);
    assert!(again.contains("already has a workspace"), "{}", again);
    let wrong = run(&["wos-join", "--state", &tmp("c"), "--address", &addr], &format!("{}\n", "ab".repeat(32)), None);
    assert!(wrong.contains("error"), "{}", wrong);
    let _ = srv.kill();
    let _ = srv.wait();
}
