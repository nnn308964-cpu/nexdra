//! `verify_service` against real local servers: a working one, wrong status, wrong content, a closed port, a server that accepts but never
//! answers, a non-HTTP listener, a refused external address, and a process that is or is not alive.

use nexdra_builtin_tools::register_verify_service;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

fn serve(response: &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten().take(8) {
            let mut s = s;
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(response.as_bytes());
        }
    });
    port
}

fn silent() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in l.incoming().flatten().take(4) {
            held.push(s); // accepted, never answered
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(5));
    });
    port
}

#[test]
fn the_agent_can_verify_its_own_local_service_and_failures_are_reported_exactly() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-vs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bus = Arc::new(EventBus::new());
    let exec = Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus)));
    register_verify_service(&exec).unwrap();
    let p = Principal::root("agent", &[Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    let call = |input: Value| exec.execute(&p, "verify_service", &input, None).unwrap();
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let n = |p: u16| Value::obj().with("port", Value::Num(p as f64));
    let failed = |v: &Value| v.get("failed").and_then(|f| f.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default();

    // 1-2. a working server: process not given, port listening, HTTP 200, expected text present
    let ok = serve("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 14\r\n\r\n<h1>Hello</h1>");
    let v = call(n(ok).with("expect_status", Value::Num(200.0)).with("expect_body_contains", Value::str("Hello")));
    assert_eq!((s(&v, "result"), s(&v, "port_state"), v.get("http_status").and_then(|x| x.as_i64())), ("VERIFIED".into(), "listening".into(), Some(200)), "{:?}", v);
    assert!(s(&v, "headers").contains("Content-Type: text/html") && s(&v, "body_preview").contains("Hello"));
    // IPv4 by name too
    assert_eq!(s(&call(n(ok).with("host", Value::str("localhost"))), "port_state"), "listening");

    // 6. an invalid endpoint answers 404: unverified when 200 is expected, and a non-success status is unverified even without expectation
    let nf = serve("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
    let v = call(n(nf).with("expect_status", Value::Num(200.0)));
    assert_eq!(s(&v, "result"), "UNVERIFIED");
    assert!(failed(&v)[0].contains("expected HTTP 200 but got 404"), "{:?}", v);
    assert_eq!(s(&call(n(nf)), "result"), "UNVERIFIED");
    assert_eq!(s(&call(n(nf).with("expect_status", Value::Num(404.0))), "result"), "VERIFIED", "an expected 404 is a verified 404");

    // wrong content
    let v = call(n(ok).with("expect_body_contains", Value::str("Goodbye")));
    assert_eq!(s(&v, "result"), "UNVERIFIED");
    assert!(failed(&v)[0].contains("does not contain"));

    // 3. nothing listening (a port that was bound and released)
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let v = call(n(closed));
    assert_eq!((s(&v, "result"), s(&v, "port_state")), ("UNVERIFIED".into(), "not listening".into()));
    assert!(failed(&v)[0].contains("nothing is listening"));

    // 5/7. a server that starts but does not respond: bounded by the timeout, reported as such
    let quiet = silent();
    let t0 = std::time::Instant::now();
    let v = call(n(quiet).with("timeout_ms", Value::Num(700.0)));
    assert!(t0.elapsed() < Duration::from_secs(4), "the wait is bounded: {:?}", t0.elapsed());
    assert_eq!((s(&v, "result"), s(&v, "port_state")), ("UNVERIFIED".into(), "listening".into()));
    assert!(failed(&v)[0].contains("did not answer HTTP"), "{:?}", v);
    // a listener that is not HTTP
    let raw = serve("hello there\r\n\r\n");
    assert!(failed(&call(n(raw)))[0].contains("not an HTTP response"));
    // port-only check
    assert_eq!(s(&call(n(quiet).with("http", Value::Bool(false))), "result"), "VERIFIED");

    // 8/11. loopback does not open the outside: external, private and look-alike names are refused without any connection
    for host in ["8.8.8.8", "example.com", "192.168.0.1", "127.0.0.1.evil.com", "169.254.169.254"] {
        let v = call(n(ok).with("host", Value::str(host)));
        assert_eq!((s(&v, "status"), s(&v, "result")), ("refused".into(), "UNVERIFIED".into()), "{}", host);
    }
    // a path that tries to leave, or contains control characters, is an error
    assert!(exec.execute(&p, "verify_service", &n(ok).with("path", Value::str("/../x")), None).map(|v| v.get("result").is_none()).unwrap_or(true));

    // 4. a process that is gone: the exact reason, even though the port answers
    let mut child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--list").stdout(std::process::Stdio::null()).spawn().unwrap();
    let pid = child.id();
    let _ = child.wait();
    let v = call(n(ok).with("pid", Value::Num(pid as f64)));
    if s(&v, "process") != "unknown on this system" {
        assert_eq!(s(&v, "process"), "not running");
        assert_eq!(s(&v, "result"), "UNVERIFIED");
        assert!(failed(&v)[0].contains("process is not running"));
    }
}
