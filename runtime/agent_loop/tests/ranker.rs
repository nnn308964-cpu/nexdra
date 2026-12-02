//! Model-assisted capability ranking through the production `Catalog::search` path, with a scripted model.
//! The model can only reorder; everything else must stay deterministic. (Scripted model: this does NOT show that a real
//! model ranks well.)
use nexdra_agent_loop::ranker::{model_ranker, parse_order, RankerConfig};
use nexdra_agent_loop::{ModelClient, ModelError, ModelReply};
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_tool_runtime::catalog::{Bundle, CapabilitySource, Catalog, Descriptor, Status};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct Fake(Vec<Descriptor>);
impl CapabilitySource for Fake {
    fn kind(&self) -> &str {
        "skill"
    }
    fn list(&self) -> Vec<Descriptor> {
        self.0.clone()
    }
    fn inspect(&self, id: &str) -> Result<Value, String> {
        Ok(Value::obj().with("id", Value::str(id)))
    }
    fn load(&self, id: &str) -> Result<Bundle, String> {
        Ok(Bundle { id: id.into(), kind: "skill".into(), details: Value::obj(), guidance: String::new(), activates: vec![] })
    }
}

fn d(id: &str, summary: &str, status: Status) -> Descriptor {
    Descriptor { id: id.into(), kind: "skill".into(), name: id.into(), version: "1.0.0".into(), summary: summary.into(), tags: vec![], source: "t".into(), status, requires: vec![] }
}

struct Answer {
    reply: Mutex<Result<String, ()>>,
    calls: AtomicUsize,
    seen: Mutex<Vec<String>>,
}
impl ModelClient for Answer {
    fn generate(&self, _r: &Value, request: &Value, _c: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(nexdra_kernel::json::to_string(request));
        match self.reply.lock().unwrap().clone() {
            Ok(t) => Ok(ModelReply {
                text: t,
                tool_calls: vec![],
                finish_reason: "stop".into(),
                input_tokens: None,
                output_tokens: None,
                model: "m".into(),
                model_changed: false,
                cached_tokens: None,
                reasoning_summary: None,
            }),
            Err(()) => Err(ModelError { message: "down".into(), retryable: false }),
        }
    }
}

fn setup(reply: Result<&str, ()>, max_calls: usize) -> (Arc<Catalog>, Arc<Answer>, Arc<EventBus>) {
    let c = Catalog::new();
    c.add_source(Arc::new(Fake(vec![
        d("deploy-aws", "deploy a service to aws", Status::Available),
        d("deploy-gcp", "deploy a service to gcp", Status::Available),
        d("deploy-old", "deploy a service the old way", Status::Invalid("broken".into())),
    ])));
    let m = Arc::new(Answer { reply: Mutex::new(reply.map(String::from)), calls: AtomicUsize::new(0), seen: Mutex::new(vec![]) });
    let bus = Arc::new(EventBus::new());
    c.set_ranker(Some(model_ranker(m.clone(), Arc::downgrade(&c), bus.clone(), RankerConfig { max_calls, timeout_secs: 5 })));
    (c, m, bus)
}

fn ids(c: &Catalog, q: &str) -> Vec<String> {
    c.search(q, None, &[], None, 1, 20).get("results").unwrap().as_array().unwrap().iter().map(|r| r.get("id").unwrap().as_str().unwrap().to_string()).collect()
}

#[test]
fn parse_order_accepts_plain_fenced_and_chatty_answers_and_nothing_else() {
    assert_eq!(parse_order(r#"["a","b"]"#), Some(vec!["a".into(), "b".into()]));
    assert_eq!(parse_order("```json\n[\"a\"]\n```"), Some(vec!["a".into()]));
    assert_eq!(parse_order("Sure! [\"x\",\"y\"] hope it helps"), Some(vec!["x".into(), "y".into()]));
    assert_eq!(parse_order("no list here"), None);
    assert_eq!(parse_order("[1,2]"), None);
    assert_eq!(parse_order("[]"), None);
}

#[test]
fn a_model_order_reorders_hits_but_invented_ids_and_unavailable_status_are_not_affected() {
    let (c, m, bus) = setup(Ok(r#"["skill:deploy-gcp","skill:does-not-exist","skill:deploy-old","skill:deploy-aws"]"#), 5);
    let got = ids(&c, "deploy a service");
    // The model asked for the invalid one before the available one; availability still comes first. Invented id ignored.
    assert_eq!(got, vec!["deploy-gcp", "deploy-aws", "deploy-old"]);
    assert_eq!(m.calls.load(Ordering::SeqCst), 1);
    // Summaries reach the model as data, and the query is not in the event.
    assert!(m.seen.lock().unwrap()[0].contains("deploy a service to aws"));
    let ev = bus.history_matching("catalog.ranker");
    assert_eq!(ev.len(), 1);
    assert!(!nexdra_kernel::json::to_string(&ev[0].payload).contains("deploy a service"));
}

#[test]
fn any_failure_keeps_the_deterministic_order() {
    let (plain, _, _) = setup(Err(()), 5);
    let baseline = {
        let c = Catalog::new();
        c.add_source(Arc::new(Fake(vec![
            d("deploy-aws", "deploy a service to aws", Status::Available),
            d("deploy-gcp", "deploy a service to gcp", Status::Available),
            d("deploy-old", "deploy a service the old way", Status::Invalid("broken".into())),
        ])));
        ids(&c, "deploy a service")
    };
    assert_eq!(ids(&plain, "deploy a service"), baseline);
    let (garbled, _, _) = setup(Ok("I cannot decide"), 5);
    assert_eq!(ids(&garbled, "deploy a service"), baseline);
}

#[test]
fn results_are_cached_failures_are_retried_and_the_call_budget_is_enforced() {
    let (c, m, _) = setup(Ok(r#"["skill:deploy-gcp"]"#), 2);
    ids(&c, "deploy a service");
    ids(&c, "deploy a service");
    assert_eq!(m.calls.load(Ordering::SeqCst), 1, "same search is answered from the cache");
    ids(&c, "deploy gcp");
    ids(&c, "deploy aws");
    assert_eq!(m.calls.load(Ordering::SeqCst), 2, "no more than max_calls model calls");
    let (c2, m2, _) = setup(Err(()), 5);
    ids(&c2, "deploy a service");
    ids(&c2, "deploy a service");
    assert_eq!(m2.calls.load(Ordering::SeqCst), 2, "a failure is not cached");
}
