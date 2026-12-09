//! `{{secret:NAME}}` through the real Shell tool, executor and permission engine: the person is asked about the command WITH the
//! placeholder, the value reaches the command only as an environment variable, and it never comes back in the output.
//! Own test binary (the secret source is process-wide). Unix only: it runs `sh`.

#![cfg(unix)]

use nexdra_builtin_tools::{register_all, secrets_bridge};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct Fake(BTreeMap<String, String>);
impl secrets_bridge::SecretSource for Fake {
    fn get(&self, a: &str) -> Option<String> {
        self.0.get(a).cloned()
    }
    fn values(&self) -> Vec<String> {
        self.0.values().cloned().collect()
    }
}

#[test]
fn a_secret_reaches_the_command_only_through_the_environment_and_never_comes_back() {
    let value = "tok_abc123XYZ-very-secret";
    secrets_bridge::set_source(Some(Arc::new(Fake([("TOK".to_string(), value.to_string())].into()))));
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-shsec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let asked = Arc::new(AtomicUsize::new(0));
    let shown = Arc::new(Mutex::new(Vec::new()));
    let (a, s) = (asked.clone(), shown.clone());
    engine.set_approver(Some(Arc::new(move |req| {
        a.fetch_add(1, Ordering::SeqCst);
        s.lock().unwrap().push(req.target.clone());
        true
    })));
    let exec = Executor::new(bus, engine);
    register_all(&exec).unwrap();
    let p = Principal::root("agent", &[Category::Execute, Category::Write], std::slice::from_ref(&base), std::slice::from_ref(&base)).unwrap();
    let run = |cmd: &str| exec.execute(&p, "shell", &Value::obj().with("command", Value::str(cmd)), None).unwrap();
    let text = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();

    // the value is available to the command as a variable, and the output never shows it
    let v = run("test \"{{secret:TOK}}\" = \"$NEXDRA_SECRET_TOK\" && echo \"token is {{secret:TOK}}\"");
    let out = text(&v, "stdout");
    assert!(out.contains("token is [redacted]"), "{:?}", v);
    assert!(!out.contains(value) && !text(&v, "stderr").contains(value));
    assert_eq!(asked.load(Ordering::SeqCst), 1, "a command that uses a secret is never auto-approved");
    {
        let shown = shown.lock().unwrap();
        assert!(shown[0].contains("{{secret:TOK}}") && !shown[0].contains(value), "the person sees the placeholder, never the value: {}", shown[0]);
    }

    // a value printed WITHOUT a placeholder (the command found it some other way) is hidden too
    let v = run(&format!("echo {}", value));
    assert!(text(&v, "stdout").contains("[redacted]") && !text(&v, "stdout").contains(value), "{:?}", v);

    // an unknown name stops the command before it runs
    let v = exec.execute(&p, "shell", &Value::obj().with("command", Value::str("touch ran.txt; echo {{secret:NOPE}}")), None);
    assert!(v.is_err(), "{:?}", v);
    assert!(!base.join("ran.txt").exists(), "the command was not run");
    let _ = std::fs::remove_dir_all(&base);
}
