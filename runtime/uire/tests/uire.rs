use nexdra_kernel::json::{self, Value};
use nexdra_uire::{Destination, Handler, Intent, Interpreter, Match, Proposal, Resolution, Route, Router};
use std::cell::Cell;

/// A registry of known names. Words in the request that equal a name are candidates (deterministic).
struct Reg(Destination, Vec<(&'static str, &'static str)>);

impl Handler for Reg {
    fn destination(&self) -> Destination {
        self.0
    }
    fn candidates(&self, text: &str) -> Vec<Match> {
        let low = text.to_lowercase();
        self.1
            .iter()
            .filter(|(_, name)| low.split_whitespace().any(|w| w.trim_matches(|c: char| !c.is_alphanumeric()) == *name))
            .map(|(id, name)| Match { kind: "x".into(), id: id.to_string(), name: name.to_string(), action: None, score: 10, why: format!("name `{}` appears in the request", name) })
            .collect()
    }
    fn resolve(&self, intent: &Intent) -> Resolution {
        let Some(c) = &intent.candidate else { return Resolution::NeedInfo { what: vec!["target".into()], proposal: None } };
        match self.1.iter().find(|(id, _)| *id == c.id) {
            Some((id, _)) => {
                Resolution::Resolved(Proposal { destination: self.0, kind: "x".into(), id: id.to_string(), action: intent.action.clone(), arguments: intent.arguments.clone(), summary: "ok".into() })
            }
            None => Resolution::NotMine,
        }
    }
}

struct Fixed(Result<Value, String>, Cell<u32>);
impl Interpreter for Fixed {
    fn interpret(&self, _t: &str, _c: &[(Destination, Vec<Match>)]) -> Result<Value, String> {
        self.1.set(self.1.get() + 1);
        self.0.clone()
    }
}

fn router() -> Router {
    let mut r = Router::new(&["/help", "/memory", "/resource"]);
    r.add_handler(Box::new(Reg(Destination::Ral, vec![("gmail-1", "gmail"), ("gmail-2", "mail"), ("gh-1", "github")])));
    r
}

fn proposal(dest: &str, id: &str) -> Value {
    json::parse(&format!(r#"{{"schema_version":1,"intent_type":"resource_operation","destination":"{}","action":"search","candidate":{{"kind":"resource","id":"{}"}},"arguments":{{}},"missing_information":[],"requires_clarification":false,"reason_summary":"r"}}"#, dest, id)).unwrap()
}

#[test]
fn explicit_commands_never_reach_the_interpreter() {
    let ai = Fixed(Err("must not be called".into()), Cell::new(0));
    let r = router().route("/memory stats", Some(&ai));
    assert_eq!(r.route, Route::Command { name: "memory".into(), args: "stats".into() });
    assert!(r.fast_path && !r.used_interpreter);
    assert_eq!(ai.1.get(), 0, "fast path made no interpretation request");
}

#[test]
fn general_conversation_is_not_routed_anywhere() {
    let r = router().route("What is OAuth?", None);
    assert_eq!(r.route, Route::Conversation);
}

#[test]
fn a_target_the_model_invents_is_refused_by_trusted_resolution() {
    let ai = Fixed(Ok(proposal("ral", "made-up-resource")), Cell::new(0));
    let r = router().route("use something", Some(&ai));
    assert!(matches!(r.route, Route::Unavailable { ref reason } if reason.contains("not registered")), "{:?}", r.route);
    let ok = Fixed(Ok(proposal("ral", "gh-1")), Cell::new(0));
    assert!(matches!(router().route("use something", Some(&ok)).route, Route::Proposal(p) if p.id == "gh-1"));
}

#[test]
fn proposals_are_parsed_strictly() {
    for bad in [
        r#"{"schema_version":2,"destination":"ral"}"#,
        r#"{"destination":"ral"}"#,
        r#"{"schema_version":1,"destination":"launch_missiles"}"#,
        r#"{"schema_version":1,"destination":"ral","candidate":"gmail"}"#,
        r#"{"schema_version":1,"destination":"ral","arguments":[1]}"#,
    ] {
        assert!(Intent::from_json(&json::parse(bad).unwrap()).is_err(), "{}", bad);
    }
    let i = Intent::from_json(&proposal("ral", "gh-1")).unwrap();
    assert_eq!(Intent::from_json(&i.to_json()).unwrap(), i, "round trip");
}

#[test]
fn ambiguity_asks_the_user_with_the_options() {
    let r = router().route("use gmail and mail", None);
    match r.route {
        Route::Clarify { options, .. } => assert_eq!(options.len(), 2),
        o => panic!("{:?}", o),
    }
}

#[test]
fn when_ai_is_unavailable_unambiguous_requests_still_route_and_ambiguous_ones_ask() {
    let down = Fixed(Err("provider unreachable".into()), Cell::new(0));
    let r = router().route("please use github for this", Some(&down));
    assert!(matches!(&r.route, Route::Proposal(p) if p.id == "gh-1"), "{:?}", r.route);
    assert_eq!(r.interpreter_error.as_deref(), Some("provider unreachable"));
    assert!(r.events.iter().any(|(e, _)| e == "intent.interpretation_failed"));
    let amb = router().route("gmail or mail?", Some(&down));
    assert!(matches!(amb.route, Route::Clarify { .. }));
    let none = router().route("tell me a joke", Some(&down));
    assert_eq!(none.route, Route::Conversation, "no route is invented");
}

#[test]
fn missing_information_and_clarification_flags_are_honoured() {
    let mut v = proposal("ral", "gh-1");
    if let Value::Obj(_) = &v {
        v = v.with("missing_information", Value::Arr(vec![Value::str("title")]));
    }
    let r = router().route("create a pull request", Some(&Fixed(Ok(v), Cell::new(0))));
    assert!(matches!(r.route, Route::NeedInfo { ref what, .. } if what == &vec!["title".to_string()]));
}

#[test]
fn unknown_destination_handler_and_oversize_requests_are_refused() {
    let r = router().route("x", Some(&Fixed(Ok(proposal("tool", "t")), Cell::new(0))));
    assert!(matches!(r.route, Route::Unavailable { ref reason } if reason.contains("no handler")));
    let big = "a".repeat(5000);
    assert!(matches!(router().route(&big, None).route, Route::Unavailable { .. }));
}

#[test]
fn events_are_recorded_with_one_correlation_id_and_no_request_text() {
    let d = std::env::temp_dir().join(format!("uire-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let r = router().route("use github with secret-token-abc", None);
    nexdra_uire::record(&d, "conv1", &r);
    let lines = nexdra_uire::log::read(&d, "conv1");
    assert!(lines.len() >= 3);
    assert!(lines.iter().all(|l| l.get("correlation_id").and_then(|c| c.as_str()) == Some(r.correlation_id.as_str())));
    assert!(!std::fs::read_to_string(nexdra_uire::log::file(&d, "conv1")).unwrap().contains("secret-token-abc"));
    let _ = std::fs::remove_dir_all(&d);
}
