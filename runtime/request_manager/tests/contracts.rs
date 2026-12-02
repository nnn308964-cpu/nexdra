use nexdra_kernel::json::{parse, to_string, Value};
use nexdra_request_runtime::contracts::*;

fn fx(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    parse(std::fs::read_to_string(p).unwrap().trim()).unwrap()
}

// Golden fixtures: the on-disk/wire form is frozen. Rust must read each and write it back identically; the Python and
// TypeScript implementations must pass the same files (not yet written: see docs/FEATURES.md).
#[test]
fn golden_user_request() {
    let v = fx("user_request.v1.json");
    assert_eq!(UserRequest::from_json(&v).unwrap().to_json(), v);
}
#[test]
fn golden_task() {
    let v = fx("internal_task.v1.json");
    assert_eq!(InternalTask::from_json(&v).unwrap().to_json(), v);
}
#[test]
fn golden_api_request() {
    let v = fx("api_request.v1.json");
    assert_eq!(ApiRequest::from_json(&v).unwrap().to_json(), v);
}
#[test]
fn golden_api_attempt() {
    let v = fx("api_attempt.v1.json");
    assert_eq!(ApiAttempt::from_json(&v).unwrap().to_json(), v);
}
#[test]
fn golden_tool_invocation() {
    let v = fx("tool_invocation.v1.json");
    assert_eq!(ToolInvocation::from_json(&v).unwrap().to_json(), v);
}
#[test]
fn serialization_is_stable_text() {
    let v = fx("api_attempt.v1.json");
    assert_eq!(to_string(&v), to_string(&ApiAttempt::from_json(&v).unwrap().to_json()));
}

fn without(v: &Value, k: &str) -> Value {
    let mut v = v.clone();
    if let Value::Obj(m) = &mut v {
        m.remove(k);
    }
    v
}
#[test]
fn missing_required_fields_are_refused() {
    for (f, k) in [
        ("user_request.v1.json", "content_ref"),
        ("user_request.v1.json", "user_request_id"),
        ("internal_task.v1.json", "user_request_id"),
        ("api_request.v1.json", "idempotency_key"),
        ("api_attempt.v1.json", "admission_id"),
        ("tool_invocation.v1.json", "call_id"),
    ] {
        let v = without(&fx(f), k);
        let r = match f {
            "user_request.v1.json" => UserRequest::from_json(&v).map(|_| ()),
            "internal_task.v1.json" => InternalTask::from_json(&v).map(|_| ()),
            "api_request.v1.json" => ApiRequest::from_json(&v).map(|_| ()),
            "api_attempt.v1.json" => ApiAttempt::from_json(&v).map(|_| ()),
            _ => ToolInvocation::from_json(&v).map(|_| ()),
        };
        assert!(r.is_err(), "{f} without {k} must be refused");
    }
}
#[test]
fn unknown_schema_version_is_refused() {
    let v = fx("user_request.v1.json").with("schema_version", Value::Num(2.0));
    assert!(UserRequest::from_json(&v).unwrap_err().contains("unsupported schema_version"));
}
#[test]
fn bad_values_are_refused() {
    let v = fx("user_request.v1.json");
    assert!(UserRequest::from_json(&v.clone().with("priority", Value::str("urgent"))).is_err());
    assert!(UserRequest::from_json(&v.clone().with("status", Value::str("nonsense"))).is_err());
    assert!(UserRequest::from_json(&v.clone().with("sequence_number", Value::Num(0.0))).is_err());
    assert!(UserRequest::from_json(&v.clone().with("user_request_id", Value::str("task_000001"))).is_err());
    assert!(UserRequest::from_json(&v.with("user_request_id", Value::str("ureq_../../x"))).is_err());
}
#[test]
fn execution_cannot_outrun_authorization() {
    let v = fx("tool_invocation.v1.json");
    assert!(ToolInvocation::from_json(&v.clone().with("execution_status", Value::str("running"))).is_err());
    assert!(ToolInvocation::from_json(&v.clone().with("authorization_status", Value::str("denied")).with("execution_status", Value::str("succeeded"))).is_err());
    assert!(ToolInvocation::from_json(&v.with("authorization_status", Value::str("allowed")).with("execution_status", Value::str("running"))).is_ok());
}
#[test]
fn records_hold_no_content_fields() {
    // the contracts carry references and metadata only (D-037): no field may be named like content
    for f in ["user_request.v1.json", "internal_task.v1.json", "api_request.v1.json", "api_attempt.v1.json", "tool_invocation.v1.json"] {
        if let Value::Obj(m) = fx(f) {
            for k in m.keys() {
                assert!(!matches!(k.as_str(), "content" | "text" | "prompt" | "arguments" | "api_key" | "secret"), "{f} has content-like field {k}");
            }
        }
    }
}

fn task(id: &str, req: &str, deps: &[&str]) -> InternalTask {
    InternalTask::from_json(&fx("internal_task.v1.json"))
        .map(|mut t| {
            t.task_id = id.into();
            t.user_request_id = req.into();
            t.depends_on = deps.iter().map(|s| s.to_string()).collect();
            t
        })
        .unwrap()
}
#[test]
fn task_graph_rules() {
    assert!(validate_task_graph(&[task("task_a", "ureq_1", &[]), task("task_b", "ureq_1", &["task_a"]), task("task_c", "ureq_1", &["task_a", "task_b"])]).is_ok());
    assert!(validate_task_graph(&[task("task_a", "ureq_1", &["task_b"]), task("task_b", "ureq_1", &["task_a"])]).unwrap_err().contains("cyclic"));
    assert!(validate_task_graph(&[task("task_a", "ureq_1", &["task_a"])]).is_err());
    assert!(validate_task_graph(&[task("task_a", "ureq_1", &["task_x"])]).unwrap_err().contains("unknown"));
    assert!(validate_task_graph(&[task("task_a", "ureq_1", &[]), task("task_b", "ureq_2", &["task_a"])]).unwrap_err().contains("another user request"));
    assert!(validate_task_graph(&[task("task_a", "ureq_1", &[]), task("task_a", "ureq_1", &[])]).unwrap_err().contains("duplicate"));
}
