//! End-to-end tests of the kernel binary, including failure cases.

use nexdra_kernel::event::Event;
use nexdra_kernel::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_config() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("config")
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nexdra-kernel")).args(args).env_remove("NEXDRA_FEATURE_MULTI_AGENT").output().expect("failed to run kernel binary")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-cli-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn events(out: &Output) -> Vec<Event> {
    String::from_utf8_lossy(&out.stdout).lines().map(|l| Event::from_json(&json::parse(l).expect("stdout line is JSON")).expect("valid envelope")).collect()
}

#[test]
fn boots_with_repo_config_and_emits_valid_events() {
    let out = run(&["--config", repo_config().to_str().unwrap()]);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let evs = events(&out);
    let types: Vec<&str> = evs.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(types, vec!["system.started", "system.stopping", "system.stopped"]);
    assert_eq!(evs[0].payload.get("system_id").and_then(|v| v.as_str()), Some("nexdra"));
}

#[test]
fn missing_config_exits_nonzero_without_events() {
    let out = run(&["--config", "/definitely/not/here"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
}

#[test]
fn bad_arguments_exit_with_usage_code() {
    assert_eq!(run(&["--bogus"]).status.code(), Some(2));
    assert_eq!(run(&["--config"]).status.code(), Some(2));
}

#[test]
fn invalid_manifest_is_rejected_and_reported() {
    let d = tmpdir("badmanifest");
    let m = d.join("m.json");
    std::fs::write(&m, r#"{"module_id":"x","name":"X","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":["GOD_MODE"],"entrypoint":"main.py"}"#).unwrap();
    let out = run(&["--config", repo_config().to_str().unwrap(), "--manifest", m.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let types: Vec<String> = events(&out).into_iter().map(|e| e.event_type).collect();
    assert!(types.contains(&"module.failed".to_string()));
    assert_eq!(types.last().map(|s| s.as_str()), Some("system.stopped"));
}

#[test]
fn valid_manifest_is_registered() {
    let d = tmpdir("goodmanifest");
    let m = d.join("m.json");
    std::fs::write(&m, r#"{"module_id":"x","name":"X","version":"1","type":"tool","runtime":"python","contract_version":"1","permissions":["READ"],"entrypoint":"main.py"}"#).unwrap();
    let out = run(&["--config", repo_config().to_str().unwrap(), "--manifest", m.to_str().unwrap()]);
    assert!(out.status.success());
    let types: Vec<String> = events(&out).into_iter().map(|e| e.event_type).collect();
    assert!(types.contains(&"module.registered".to_string()));
}

#[test]
fn environment_override_reaches_start_event() {
    let out = Command::new(env!("CARGO_BIN_EXE_nexdra-kernel")).args(["--config", repo_config().to_str().unwrap()]).env("NEXDRA_FEATURE_MULTI_AGENT", "true").output().unwrap();
    assert!(out.status.success());
    let started = &events(&out)[0];
    let f = started.payload.get("features").unwrap();
    assert_eq!(f.get("multi_agent").and_then(|v| v.as_bool()), Some(true));
}

#[test]
fn invalid_environment_override_prevents_boot() {
    let out = Command::new(env!("CARGO_BIN_EXE_nexdra-kernel")).args(["--config", repo_config().to_str().unwrap()]).env("NEXDRA_FEATURE_MULTI_AGENT", "perhaps").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
}
