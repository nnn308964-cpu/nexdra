//! A long command result is shortened with every error kept, the whole original stays retrievable through `retrieve_output` byte for byte,
//! and anything that is not command output is only cut and referenced. Own test binary: the store is process-wide.

use nexdra_builtin_tools::register_retrieve_output;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::nacl;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal};
use nexdra_tool_runtime::Executor;
use std::sync::Arc;

fn cut(s: &str, max: usize) -> String {
    let mut e = max.min(s.len());
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    format!("{}...[truncated, {} more bytes]", &s[..e], s.len() - e)
}

#[test]
fn shortened_output_keeps_the_errors_and_the_original_can_be_fetched_exactly() {
    let mut lines = vec!["   Compiling app v0.1.0".to_string()];
    for i in 0..600 {
        lines.push(format!("   Downloaded crate-{} v1.{}.0", i, i));
    }
    lines.push("warning: unused import: `std::fmt` (src/lib.rs:3)".into());
    lines.push("error[E0425]: cannot find value `total` in this scope".into());
    lines.push("  --> src/main.rs:17:20".into());
    for _ in 0..80 {
        lines.push("test result: running...".into());
    }
    lines.push("error: could not compile `app` due to 1 previous error".into());
    let stdout = lines.join("\n");
    let result = Value::obj().with("status", Value::str("ok")).with("exit_code", Value::Num(101.0)).with("stdout", Value::str(&stdout)).with("stderr", Value::str(""));
    assert!(json::to_string(&result).len() > 8 * 1024);

    let shaped = nacl::shape_json_result(&result, 8 * 1024, true, true, cut);
    assert!(shaped.len() <= 8 * 1024, "fits: {}", shaped.len());
    let parsed = json::parse(&shaped).expect("still valid JSON the model can read");
    let out = parsed.get("stdout").and_then(|s| s.as_str()).unwrap();
    for must in ["warning: unused import", "error[E0425]: cannot find value `total`", "--> src/main.rs:17:20", "error: could not compile `app` due to 1 previous error", "Compiling app v0.1.0"] {
        assert!(out.contains(must), "the model must still see: {}", must);
    }
    assert_eq!(parsed.get("exit_code").and_then(|e| e.as_i64()), Some(101), "other fields are untouched");
    let id = out.split("kept as ").nth(1).unwrap().split(':').next().unwrap().to_string();

    // the model asks for what was omitted: exact original text, numbered
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("nexdra-ro-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let bus = Arc::new(EventBus::new());
    let exec = Executor::new(bus.clone(), Arc::new(PermissionEngine::new(bus)));
    register_retrieve_output(&exec).unwrap();
    let p = Principal::root("agent", &[Category::Read], std::slice::from_ref(&base), std::slice::from_ref(&base)).unwrap();
    let call = |input: Value| exec.execute(&p, "retrieve_output", &input, None).unwrap();
    let v = call(Value::obj().with("id", Value::str(&id)).with("from_line", Value::Num(100.0)).with("to_line", Value::Num(102.0)));
    let text = v.get("text").and_then(|t| t.as_str()).unwrap();
    assert!(text.contains(&format!("{:>6}  {}", 100, lines[99])) && text.contains(&lines[101]), "{}", text);
    let hit = call(Value::obj().with("id", Value::str(&id)).with("contains", Value::str("E0425")));
    assert!(hit.get("text").and_then(|t| t.as_str()).unwrap().contains("cannot find value `total`"));
    assert_eq!(v.get("total_lines").and_then(|n| n.as_i64()), Some(lines.len() as i64));
    // everything, in pieces, equals the original
    let mut all = Vec::new();
    let mut from = 1;
    loop {
        let r = call(Value::obj().with("id", Value::str(&id)).with("from_line", Value::Num(from as f64)).with("max_lines", Value::Num(500.0)));
        for l in r.get("text").and_then(|t| t.as_str()).unwrap().split('\n') {
            all.push(l.get(8..).unwrap_or("").to_string()); // the line number takes 6 columns and 2 spaces
        }
        if r.get("more").and_then(|m| m.as_bool()) != Some(true) {
            break;
        }
        from += 500;
    }
    assert_eq!(all.join("\n"), stdout, "the original comes back exactly");
    // an id that does not exist lists what does
    assert_eq!(call(Value::obj().with("id", Value::str("out-9999"))).get("status").and_then(|s| s.as_str()), Some("unknown_id"));

    // not command output: cut at the old limit, never rewritten, with the reference
    let file = Value::obj().with("status", Value::str("ok")).with("content", Value::str(&"let x = 1;\n".repeat(2000)));
    let shaped = nacl::shape_json_result(&file, 8 * 1024, false, true, cut);
    assert!(shaped.contains("retrieve_output") && shaped.contains("...[truncated"), "{}", &shaped[shaped.len().saturating_sub(300)..]);
    // compression off: exactly the old behaviour, no note
    let off = nacl::shape_json_result(&file, 8 * 1024, false, false, cut);
    assert!(!off.contains("retrieve_output") && off.contains("...[truncated"));
}
