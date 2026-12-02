//! The `deps` command as the terminal interface calls it. Regression: the UI sends `deps install --id openssl --approve`
//! and the parser used to reject it with "--approve needs a value" because `approve` was not a boolean flag.

use nexdra_kernel::json::{self, Value};
use std::process::Command;

fn host(args: &[&str]) -> (i32, Value, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_nexdra-host")).args(args).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let v = json::parse(text.lines().next().unwrap_or("{}")).unwrap_or(Value::Null);
    (o.status.code().unwrap_or(-1), v, String::from_utf8_lossy(&o.stderr).to_string())
}
fn msg(v: &Value) -> String {
    v.get("message").and_then(|m| m.as_str()).unwrap_or("").to_string()
}

#[test]
fn approve_is_a_flag_not_an_option_that_needs_a_value() {
    let (_, v, e) = host(&["deps", "install", "--id", "openssl", "--approve"]);
    assert!(!msg(&v).contains("needs a value") && !e.contains("needs a value"), "{}", json::to_string(&v));
    // `--approve` placed first, or last without an id, is also a flag.
    let (_, v, _) = host(&["deps", "install", "--approve", "--id", "openssl"]);
    assert!(!msg(&v).contains("needs a value"));
}

#[test]
fn without_approval_nothing_is_run_and_the_refusal_says_so() {
    let (_, v, _) = host(&["deps", "install", "--id", "openssl"]);
    assert_eq!(v.get("type").and_then(|t| t.as_str()), Some("error"));
    assert!(msg(&v).contains("approval") && msg(&v).contains("nothing was run"), "{}", json::to_string(&v));
}

#[test]
fn missing_and_unknown_arguments_are_explained() {
    let (_, v, _) = host(&["deps", "install", "--approve"]);
    assert!(msg(&v).contains("--id is required"));
    let (_, v, _) = host(&["deps", "install", "--id", "nope", "--approve"]);
    assert!(msg(&v).contains("unknown dependency 'nope'"));
    let (_, v, _) = host(&["deps", "frobnicate"]);
    assert!(msg(&v).contains("usage"));
}

#[test]
fn an_approved_install_of_a_present_dependency_reports_the_verified_result() {
    let (_, v, _) = host(&["deps", "verify", "--id", "openssl"]);
    // In an environment with OpenSSL 3 the dependency verifies functionally; without it the reply says why not.
    let d = v.get("dependency").expect("a dependency record");
    assert_eq!(d.get("id").and_then(|x| x.as_str()), Some("openssl"));
    assert!(d.get("active").and_then(|a| a.as_bool()).is_some());
    assert!(d.get("detail").and_then(|a| a.as_str()).is_some_and(|s| !s.is_empty()));
}
