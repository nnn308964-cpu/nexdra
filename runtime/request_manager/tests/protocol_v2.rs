use nexdra_kernel::json::{self, Value};
use nexdra_request_runtime::protocol_v2::*;
use std::sync::atomic::Ordering;

fn expected_json(i: &Inbound) -> Value {
    match i {
        Inbound::Request { id, args } => Value::obj().with("type", Value::str("request")).with("id", Value::str(id)).with("args", Value::Arr(args.iter().map(|a| Value::str(a)).collect())),
        Inbound::Cancel { target_id } => Value::obj().with("type", Value::str("cancel")).with("target_id", Value::str(target_id)),
        Inbound::Approval { request_id, approval_id, approve, session } => Value::obj()
            .with("type", Value::str("approval"))
            .with("request_id", Value::str(request_id))
            .with("approval_id", Value::Num(*approval_id as f64))
            .with("approve", Value::Bool(*approve))
            .with("session", Value::Bool(*session)),
        Inbound::Question { request_id, question_id, answers } => Value::obj()
            .with("type", Value::str("question"))
            .with("request_id", Value::str(request_id))
            .with("question_id", Value::Num(*question_id as f64))
            .with("answers", Value::Arr(answers.iter().map(|a| Value::str(a)).collect())),
        Inbound::Reply { request_id, approval_id, text } => Value::obj()
            .with("type", Value::str("reply"))
            .with("request_id", Value::str(request_id))
            .with("approval_id", approval_id.map(|i| Value::Num(i as f64)).unwrap_or(Value::Null))
            .with("text", Value::str(text)),
        Inbound::Shutdown => Value::obj().with("type", Value::str("shutdown")),
        Inbound::Ping => Value::obj().with("type", Value::str("ping")),
    }
}

#[test]
fn golden_cases() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/protocol_v2.golden.json")).unwrap();
    let doc = json::parse(&text).unwrap();
    let cases = doc.get("cases").unwrap().as_array().unwrap();
    assert!(cases.len() >= 15);
    for c in cases {
        let line = c.get("line").unwrap().as_str().unwrap();
        let got = parse_inbound(line);
        if c.get("error").is_some() {
            assert!(got.is_err(), "should be refused: {line}");
        } else {
            let want = json::to_string(c.get("ok").unwrap());
            assert_eq!(json::to_string(&expected_json(&got.unwrap_or_else(|e| panic!("{line}: {e}")))), want, "{line}");
        }
    }
}

#[test]
fn oversized_input_is_refused() {
    let big = format!("{{\"v\":2,\"type\":\"request\",\"id\":\"ureq_1\",\"args\":[\"{}\"]}}", "x".repeat(MAX_ARG_LEN + 1));
    assert!(parse_inbound(&big).is_err());
    let many = format!("{{\"v\":2,\"type\":\"request\",\"id\":\"ureq_1\",\"args\":[{}]}}", vec!["\"a\""; MAX_ARGS + 1].join(","));
    assert!(parse_inbound(&many).is_err());
}

#[test]
fn window_gives_backpressure_ids_are_not_reused_and_stale_messages_are_dropped() {
    let m = Mux::new(2);
    m.begin("ureq_1").unwrap();
    m.begin("ureq_2").unwrap();
    assert_eq!(m.begin("ureq_3"), Err(Reject::Busy));
    assert_eq!(m.begin("ureq_1"), Err(Reject::Duplicate));
    assert_eq!(m.check("ureq_1"), Delivery::Deliver);
    m.end("ureq_1");
    assert_eq!(m.check("ureq_1"), Delivery::Stale, "a late answer for a finished request is dropped");
    assert_eq!(m.begin("ureq_1"), Err(Reject::Duplicate), "a finished id is not reused, so a late answer cannot reach a new request");
    m.begin("ureq_3").unwrap();
    assert_eq!(m.check("ureq_9"), Delivery::Stale);
    assert_eq!(m.in_flight(), 2);
}

#[test]
fn cancel_targets_one_request_only() {
    let r = CancelRegistry::new();
    let (a, b) = (r.register("ureq_1"), r.register("ureq_2"));
    assert_eq!(r.cancel("ureq_1"), CancelOutcome::Requested);
    assert!(a.load(Ordering::SeqCst) && !b.load(Ordering::SeqCst));
    r.finish("ureq_1");
    assert_eq!(r.cancel("ureq_1"), CancelOutcome::Finished);
    assert_eq!(r.cancel("ureq_77"), CancelOutcome::Unknown);
    r.cancel_all();
    assert!(b.load(Ordering::SeqCst));
}

#[test]
fn outbound_lines_are_tagged() {
    let v = tag(Value::obj().with("type", Value::str("delta")), "ureq_4");
    assert_eq!(v.get("request_id").and_then(|x| x.as_str()), Some("ureq_4"));
    assert_eq!(v.get("v").and_then(|x| x.as_i64()), Some(2));
}
