//! The PowerShell tool, exercised with a stand-in `pwsh` script (real PowerShell is not available in the test environment,
//! so what is proven is: discovery, arguments, working directory, environment, classification, errors; not PowerShell itself).
//! Own test binary: it changes PATH for the process.

#![cfg(unix)]

use nexdra_builtin_tools::register_all;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

static PATH_LOCK: Mutex<()> = Mutex::new(());

fn fixture(tag: &str, approver: bool) -> (std::path::PathBuf, Arc<Executor>, Principal, Arc<Mutex<Vec<String>>>) {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-ps-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let asked = Arc::new(Mutex::new(vec![]));
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let a2 = asked.clone();
    engine.set_approver(Some(Arc::new(move |req| {
        a2.lock().unwrap().push(format!("{:?}", req));
        approver
    })));
    let exec = Arc::new(Executor::new(bus, engine));
    register_all(&exec).unwrap();
    let p = Principal::root("agent", &[Category::Execute, Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    (base, exec, p, asked)
}

fn fake_pwsh(dir: &std::path::Path, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let f = dir.join("pwsh");
    std::fs::write(&f, format!("#!/bin/sh\n{}\n", body)).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn with_path<T>(dir: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let _g = PATH_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let old = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![dir.to_path_buf()];
    paths.extend(std::env::split_paths(&old));
    std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
    let r = f();
    std::env::set_var("PATH", old);
    r
}

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

#[test]
fn the_command_reaches_pwsh_with_noprofile_noninteractive_and_runs_in_the_workspace() {
    let (base, exec, p, _asked) = fixture("args", true);
    // the stand-in prints its arguments and its working directory, and echoes a secret variable if it were passed on
    fake_pwsh(&base.join("bin"), "echo \"args: $*\"; pwd; echo \"secret=[$NEXDRA_TEST_SECRET]\"");
    std::env::set_var("NEXDRA_TEST_SECRET", "hunter2");
    let out = with_path(&base.join("bin"), || exec.execute(&p, "powershell", &Value::obj().with("command", Value::str("Get-Date")), None)).unwrap();
    let so = text(&out, "stdout");
    assert!(so.contains("args: -NoLogo -NoProfile -NonInteractive -Command Get-Date"), "{}", so);
    assert!(so.contains(base.join("ws").to_str().unwrap()), "runs in the workspace: {}", so);
    assert!(so.contains("secret=[]"), "credentials in the environment are not passed on: {}", so);
    assert_eq!(out.get("exit_code").and_then(|v| v.as_i64()), Some(0));
}

#[test]
fn a_failing_command_is_a_normal_result_with_its_exit_code_and_stderr() {
    let (base, exec, p, _a) = fixture("fail", true);
    fake_pwsh(&base.join("bin"), "echo 'Get-Nothing : not recognized' >&2; exit 3");
    let out = with_path(&base.join("bin"), || exec.execute(&p, "powershell", &Value::obj().with("command", Value::str("Get-Nothing")), None)).unwrap();
    assert_eq!(out.get("exit_code").and_then(|v| v.as_i64()), Some(3));
    assert!(text(&out, "stderr").contains("not recognized"));
}

#[test]
fn without_powershell_installed_the_call_fails_clearly_and_runs_nothing() {
    let (base, exec, p, _a) = fixture("missing", true);
    let empty = base.join("emptybin");
    std::fs::create_dir_all(&empty).unwrap();
    let _g = PATH_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var("PATH", &empty);
    let r = exec.execute(&p, "powershell", &Value::obj().with("command", Value::str("Get-Date")), None);
    std::env::set_var("PATH", old);
    let e = format!("{:?}", r.unwrap_err());
    assert!(e.contains("PowerShell is not installed"), "{}", e);
}

#[test]
fn powershell_text_is_never_auto_approved_as_read_only() {
    // `ls` is read-only for sh and would run unasked; the same text through powershell must ask.
    let (base, exec, p, asked) = fixture("ask", false);
    fake_pwsh(&base.join("bin"), "echo ran");
    let denied = with_path(&base.join("bin"), || exec.execute(&p, "powershell", &Value::obj().with("command", Value::str("ls")), None));
    assert!(denied.is_err(), "an unanswered/declined question stops the command");
    assert!(!asked.lock().unwrap().is_empty(), "the person was asked");
}
