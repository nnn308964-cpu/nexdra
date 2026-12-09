//! `read_attachment` through the real executor: list, read in pieces, exact text (Arabic included), refuse paths and foreign names.
//! Own test binary: the store is process-wide.

use nexdra_builtin_tools::{attachment, register_attachments};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::sync::Arc;

#[test]
fn the_agent_reads_an_attachment_exactly_and_in_pieces_and_nothing_else() {
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-att-tool-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("attachments");
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!("{}\r\nمرحبا بالعالم — línea 2\n{}", "a".repeat(10), "z".repeat(25));
    std::fs::write(dir.join("pasted-content-001.txt"), &text).unwrap();
    std::fs::write(dir.join("other.txt"), "NOT-LINKED").unwrap();
    std::fs::write(dir.join("binary.bin"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    attachment::set_store(Some((dir.clone(), vec!["pasted-content-001.txt".into(), "binary.bin".into()])));
    let bus = Arc::new(EventBus::new());
    let exec = Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus)));
    register_attachments(&exec).unwrap();
    let ws = base.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let p = Principal::root("agent", &[Category::Read], std::slice::from_ref(&ws), std::slice::from_ref(&ws)).unwrap();
    let call = |input: Value| exec.execute(&p, "read_attachment", &input, None).unwrap();
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let n = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(-1);

    // the list
    let v = call(Value::obj());
    assert_eq!(s(&v, "status"), "ok");
    assert_eq!(v.get("attachments").and_then(|a| a.as_array()).unwrap().len(), 2);

    // reading in pieces reproduces the text exactly, with no loss at the character boundaries (Arabic, CRLF)
    let total = text.chars().count() as i64;
    let mut got = String::new();
    let mut offset = 0i64;
    loop {
        let v = call(Value::obj().with("name", Value::str("pasted-content-001.txt")).with("offset", Value::Num(offset as f64)).with("limit", Value::Num(7.0)));
        assert_eq!(s(&v, "status"), "ok", "{:?}", v);
        assert_eq!(n(&v, "total_chars"), total);
        got.push_str(&s(&v, "text"));
        if v.get("eof").and_then(|e| e.as_bool()) == Some(true) {
            assert!(matches!(v.get("next_offset"), Some(Value::Null)));
            break;
        }
        offset = n(&v, "next_offset");
    }
    assert_eq!(got, text, "the pieces add up to the pasted text, byte for byte");

    // default piece, past the end, and a limit above the maximum are all safe
    let v = call(Value::obj().with("name", Value::str("pasted-content-001.txt")));
    assert_eq!(s(&v, "text"), text);
    let v = call(Value::obj().with("name", Value::str("pasted-content-001.txt")).with("offset", Value::Num(1e6)));
    assert_eq!((s(&v, "text"), v.get("eof").and_then(|e| e.as_bool())), (String::new(), Some(true)));

    // nothing else is served: a file that is not linked, paths, and links.json
    for sneaky in ["other.txt", "../secret", "links.json", "a/b", ".x"] {
        let v = call(Value::obj().with("name", Value::str(sneaky)));
        assert_eq!(s(&v, "status"), "unknown_attachment", "{}: {:?}", sneaky, v);
        assert!(!s(&v, "text").contains("NOT-LINKED"));
    }
    // a file that is not text is refused, not converted
    assert_eq!(s(&call(Value::obj().with("name", Value::str("binary.bin"))), "status"), "not_text");

    attachment::set_store(None);
    assert_eq!(s(&call(Value::obj()), "status"), "unavailable");
}
