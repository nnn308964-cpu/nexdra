//! `request_access` through the real executor and permission engine: the agent can ask, but only the person's yes creates a grant.
//! Own test binary: the grant store and the sandbox setting are process-wide.

use nexdra_builtin_tools::{access, register_access};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct Fixture {
    exec: Executor,
    engine: Arc<PermissionEngine>,
    principal: Principal,
    asked: Arc<AtomicUsize>,
    shown: Arc<Mutex<Vec<String>>>,
    store: PathBuf,
    base: PathBuf,
}

fn fixture(tag: &str, answer: bool) -> Fixture {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-reqacc-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (ws, state) = (base.join("ws"), base.join("state"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let bus = Arc::new(EventBus::new());
    let engine = Arc::new(PermissionEngine::new(bus.clone()));
    let asked = Arc::new(AtomicUsize::new(0));
    let shown = Arc::new(Mutex::new(Vec::new()));
    let (a, sh) = (asked.clone(), shown.clone());
    engine.set_approver(Some(Arc::new(move |req| {
        a.fetch_add(1, Ordering::SeqCst);
        sh.lock().unwrap().push(format!("{} | {} | {}", req.target, req.reason, req.risk.name()));
        answer
    })));
    let exec = Executor::new(bus, engine.clone());
    register_access(&exec, engine.clone(), vec![state.clone()]).unwrap();
    let principal = Principal::root("agent", &[Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    let store = state.join(access::FILE);
    access::set_store(Some(store.clone()));
    Fixture { exec, engine, principal, asked, shown, store, base }
}

fn ask(f: &Fixture, path: &std::path::Path, mode: &str) -> Value {
    let input = Value::obj().with("path", Value::str(&path.display().to_string())).with("mode", Value::str(mode)).with("reason", Value::str("the person asked me to look at their photos"));
    f.exec.execute(&f.principal, "request_access", &input, None).unwrap()
}

fn status(v: &Value) -> String {
    v.get("status").and_then(|s| s.as_str()).unwrap_or("").to_string()
}

#[test]
fn only_the_persons_yes_creates_a_grant_and_the_person_is_shown_exactly_what_is_asked() {
    // One test function: the sandbox setting and the store are process-wide.
    std::env::set_var("NEXDRA_SANDBOX", "auto");

    // yes
    let f = fixture("yes", true);
    let pics = f.base.join("Pictures");
    std::fs::create_dir_all(&pics).unwrap();
    let v = ask(&f, &pics, "read");
    assert_eq!(status(&v), "granted", "{:?}", v);
    assert_eq!(f.asked.load(Ordering::SeqCst), 1);
    {
        let shown = f.shown.lock().unwrap();
        assert!(shown[0].contains("Pictures") && shown[0].contains("read") && shown[0].contains("photos"), "the person sees the path, the mode and the agent's reason: {}", shown[0]);
    }
    let grants = access::load(&f.store, access::now_secs());
    assert_eq!(grants.len(), 1);
    assert!(!grants[0].write && grants[0].by == "approved-request");
    let left = grants[0].expires.unwrap() - access::now_secs();
    assert!(left <= access::MAX_AGENT_SECS, "an agent's grant ends within a day");
    // asking again for the same thing does not bother the person again
    assert_eq!(status(&ask(&f, &pics, "read")), "already_granted");
    assert_eq!(f.asked.load(Ordering::SeqCst), 1);
    // widening to write is a new question, shown as such, with the highest risk
    assert_eq!(status(&ask(&f, &pics, "write")), "granted");
    assert_eq!(f.asked.load(Ordering::SeqCst), 2);
    assert!(f.shown.lock().unwrap()[1].contains("READ AND CHANGE") && f.shown.lock().unwrap()[1].contains("RED"));
    assert!(access::load(&f.store, access::now_secs())[0].write);

    // no
    let f = fixture("no", false);
    let docs = f.base.join("Documents");
    std::fs::create_dir_all(&docs).unwrap();
    let v = ask(&f, &docs, "read");
    assert_eq!(status(&v), "denied", "{:?}", v);
    assert_eq!(f.asked.load(Ordering::SeqCst), 1);
    assert!(access::load(&f.store, access::now_secs()).is_empty(), "a refusal creates nothing");

    // paths that are never granted are refused WITHOUT bothering the person, whoever asks
    let f = fixture("never", true);
    let state = f.base.join("state");
    let ssh = f.base.join("home").join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    for bad in [state, ssh, f.base.join("missing")] {
        let v = ask(&f, &bad, "read");
        assert_eq!(status(&v), "denied", "{} {:?}", bad.display(), v);
    }
    assert_eq!(f.asked.load(Ordering::SeqCst), 0, "the person is never asked about a path that cannot be granted");
    assert!(access::load(&f.store, access::now_secs()).is_empty());

    // nobody to ask
    let f = fixture("nobody", true);
    f.engine.set_approver(None);
    let v = ask(&f, &f.base.join("ws"), "read");
    assert_eq!(status(&v), "queued", "{:?}", v);
    assert!(access::load(&f.store, access::now_secs()).is_empty(), "a queued request grants nothing");
    let waiting = nexdra_builtin_tools::pending::load(&f.store.with_file_name(nexdra_builtin_tools::pending::FILE), access::now_secs());
    assert_eq!(waiting.len(), 1, "it waits for the person");
    assert_eq!(v.get("pending_id").and_then(|i| i.as_str()), Some(waiting[0].id.as_str()));
    // asking again for the same thing does not queue a second copy
    ask(&f, &f.base.join("ws"), "read");
    assert_eq!(nexdra_builtin_tools::pending::load(&f.store.with_file_name(nexdra_builtin_tools::pending::FILE), access::now_secs()).len(), 1);

    // sandbox off: nothing to ask for
    std::env::remove_var("NEXDRA_SANDBOX");
    let f = fixture("off", true);
    let v = ask(&f, &f.base.join("ws"), "read");
    assert_eq!(status(&v), "not_needed");
    assert_eq!(f.asked.load(Ordering::SeqCst), 0);

    for d in ["yes", "no", "never", "nobody", "off"] {
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("nexdra-reqacc-{}-{}", d, std::process::id())));
    }
}
