//! Dispatch by operation id: the one place that runs a registered operation's handler.
//!
//! Nothing else runs an operation because its id was named. The order of the checks is fixed, and every check before the last two
//! leaves the person's approval untouched:
//!   1. the operation exists in the registry and is not forbidden from chat;
//!   2. Emergency Lockdown is off (only a GREEN, no-approval read may run while it is on);
//!   3. the documented handler is not `NOT_IMPLEMENTED`;
//!   4. a handler has actually been registered here for this operation id;
//!   5. unless the operation needs no approval, a prepared action id is given and `Store::redeem` accepts it: the approval is for exactly
//!      this operation and these parameters, and is used once;
//!   6. the handler runs, and the record is finished as verified or failed.
//!
//! Registration is the only way an operation becomes executable, and it refuses what the registry says cannot be: no handler can be
//! registered for a forbidden operation, a `tool.*` approval, or an operation documented as `NOT_IMPLEMENTED`.

use crate::json::Value;
use crate::operations::{self, AuthMode, Handler};
use crate::pending::Store;
use crate::permissions::Principal;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// A handler runs as the principal that asked, never as the principal that registered it: a child agent that holds a prepared id
/// still runs with its own (narrower) authority, and the handler is expected to act through the executor so the permission engine decides.
pub type HandlerFn = Box<dyn Fn(&Principal, &Value) -> Result<Value, String> + Send + Sync>;

#[derive(Debug, PartialEq)]
pub enum Dispatched {
    /// The handler ran and succeeded.
    Done(Value),
    /// The handler ran and failed (the approval was used; the record says Failed).
    Failed(String),
    /// Nothing ran and no approval was consumed.
    Refused(String),
}

pub struct Dispatcher {
    store: Arc<Store>,
    lockdown: Box<dyn Fn() -> bool + Send + Sync>,
    handlers: Mutex<BTreeMap<String, Arc<HandlerFn>>>,
}

impl Dispatcher {
    /// `lockdown` is asked on every call (for example `|| engine.lockdown_on()`), never cached.
    pub fn new(store: Arc<Store>, lockdown: Box<dyn Fn() -> bool + Send + Sync>) -> Dispatcher {
        Dispatcher { store, lockdown, handlers: Mutex::new(BTreeMap::new()) }
    }

    pub fn register(&self, operation_id: &str, f: HandlerFn) -> Result<(), String> {
        let op = operations::lookup(operation_id).ok_or_else(|| format!("'{}' is not in the registry", operation_id))?;
        if op.auth == AuthMode::Forbidden || operation_id.starts_with("tool.") {
            return Err(format!("'{}' cannot be run from chat, so no handler can be registered for it", operation_id));
        }
        match operations::DOCS.iter().find(|d| d.id == operation_id).map(|d| d.handler) {
            Some(Handler::Real { .. }) => {}
            Some(Handler::NotImplemented) => return Err(format!("'{}' is documented NOT_IMPLEMENTED; there is no handler to register", operation_id)),
            None => return Err(format!("'{}' has no registry documentation, so it cannot be dispatched", operation_id)),
        }
        self.handlers.lock().unwrap_or_else(|e| e.into_inner()).insert(operation_id.to_string(), Arc::new(f));
        Ok(())
    }

    pub fn is_registered(&self, operation_id: &str) -> bool {
        self.handlers.lock().unwrap_or_else(|e| e.into_inner()).contains_key(operation_id)
    }

    /// Records the person's yes for exactly this operation, these parameters and this principal, and returns the prepared id. Call it only
    /// after the person said yes (the caller owns that question). The id works once, only for the same principal and parameters.
    pub fn record_approval(&self, operation_id: &str, params: &Value, principal: &Principal, question: &str) -> Result<String, String> {
        use crate::envelope::Envelope;
        use crate::pending::{NewPending, QuestionType};
        let op = operations::lookup(operation_id).ok_or_else(|| format!("'{}' is not in the registry", operation_id))?;
        let env = Envelope::user("person", "chat", "action");
        let conv = format!("act_{}", crate::ossl::random_hex(6).unwrap_or_else(|_| "x".into()));
        let bound = Self::bind(params, principal);
        let p = self
            .store
            .create(
                NewPending {
                    envelope: &env,
                    session: "actions",
                    conversation: &conv,
                    operation_id: op.id,
                    operation_version: op.version,
                    params: bound,
                    target: op.title,
                    scope: "once",
                    capability: op.capability,
                    risk: op.risk,
                    qtype: if op.auth == AuthMode::FreshEachTime { QuestionType::FreshConfirmation } else { QuestionType::Permission },
                    question,
                    asked_turn: 0,
                    ttl_secs: 0,
                    task_id: None,
                    attempt_id: None,
                },
                op.hard_denied().as_deref(),
            )
            .map_err(|e| e.to_string())?;
        self.store.reply_to_exact(&env, "actions", &conv, 1, &p.id, "yes");
        self.store.authorize(&p.id, Ok(())).map_err(|e| e.to_string())?;
        Ok(p.id)
    }

    fn bind(params: &Value, principal: &Principal) -> Value {
        params.clone().with("_principal", Value::str(principal.id()))
    }

    pub fn execute(&self, operation_id: &str, prepared_id: Option<&str>, params: &Value, principal: &Principal) -> Dispatched {
        let Some(op) = operations::lookup(operation_id) else { return Dispatched::Refused(format!("'{}' is not in the registry", operation_id)) };
        if op.auth == AuthMode::Forbidden || operation_id.starts_with("tool.") {
            return Dispatched::Refused(format!("'{}' cannot be run from chat", operation_id));
        }
        let read_only = op.auth == AuthMode::None && op.risk == "GREEN";
        if !read_only && (self.lockdown)() {
            return Dispatched::Refused("Emergency Lockdown is on: only reading is allowed, and no approval can be used until the person turns it off".into());
        }
        if !matches!(operations::DOCS.iter().find(|d| d.id == operation_id).map(|d| d.handler), Some(Handler::Real { .. })) {
            return Dispatched::Refused(format!("'{}' has no execution handler (NOT_IMPLEMENTED)", operation_id));
        }
        let Some(h) = self.handlers.lock().unwrap_or_else(|e| e.into_inner()).get(operation_id).cloned() else {
            return Dispatched::Refused(format!("no handler is registered for '{}'", operation_id));
        };
        let approved = op.auth != AuthMode::None;
        if approved {
            let Some(pid) = prepared_id else { return Dispatched::Refused("this operation needs a prepared action the person approved; none was given".into()) };
            // An approval was given for one definition of the operation; if the registry changed since (an upgrade), it is void.
            if let Some(rec) = self.store.get(pid) {
                if rec.operation_id == operation_id && rec.operation_version != op.version && !rec.state.is_terminal() {
                    let _ = self.store.cancel(pid, "the operation's definition changed after approval");
                    return Dispatched::Refused(format!(
                        "the approval was for version {} of '{}', which is now version {}; it is void and the person must approve again",
                        rec.operation_version, operation_id, op.version
                    ));
                }
            }
            if let Err(e) = self.store.redeem(pid, operation_id, &Self::bind(params, principal)) {
                return Dispatched::Refused(e);
            }
        }
        let result = h(principal, params);
        if approved {
            let pid = prepared_id.unwrap_or_default();
            let _ = self.store.finish(
                pid,
                result.is_ok(),
                &match &result {
                    Ok(_) => "the handler reported success".to_string(),
                    Err(e) => e.chars().take(200).collect(),
                },
            );
        }
        match result {
            Ok(v) => Dispatched::Done(v),
            Err(e) => Dispatched::Failed(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct T {
        d: Dispatcher,
        store: Arc<Store>,
        locked: Arc<AtomicBool>,
        ran: Arc<AtomicUsize>,
        who: Principal,
    }
    fn setup() -> T {
        let store = Arc::new(Store::in_memory());
        let locked = Arc::new(AtomicBool::new(false));
        let l = locked.clone();
        let d = Dispatcher::new(store.clone(), Box::new(move || l.load(Ordering::SeqCst)));
        let ran = Arc::new(AtomicUsize::new(0));
        let r = ran.clone();
        d.register(
            "harness.compression",
            Box::new(move |_, _| {
                r.fetch_add(1, Ordering::SeqCst);
                Ok(Value::obj().with("done", Value::Bool(true)))
            }),
        )
        .unwrap();
        T { d, store, locked, ran, who: Principal::root("agent", &[], &[], &[]).unwrap() }
    }
    fn params(on: bool) -> Value {
        Value::obj().with("enabled", Value::Bool(on))
    }
    /// An approved, authorized prepared action for harness.compression with these parameters.
    fn approved(t: &T, p: Value) -> String {
        t.d.record_approval("harness.compression", &p, &t.who, "Turn compression on?").unwrap()
    }
    fn state(t: &T, id: &str) -> String {
        t.store.get(id).unwrap().state.name().to_string()
    }

    #[test]
    fn an_approved_prepared_action_runs_its_handler_once_and_is_finished_as_verified() {
        let t = setup();
        let id = approved(&t, params(true));
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Done(_)));
        assert_eq!(t.ran.load(Ordering::SeqCst), 1);
        assert_eq!(state(&t, &id), "VERIFIED");
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Refused(m) if m.contains("already used") || m.contains("not authorized")), "single use");
        assert_eq!(t.ran.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn an_approval_for_an_older_definition_of_the_operation_is_void() {
        let t = setup();
        let id = approved(&t, params(true));
        // Simulate an upgrade that bumped the operation's version after the person said yes: rewrite the stored record's version.
        t.store.set_operation_version_for_test(&id, 0);
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Refused(m) if m.contains("now version")));
        assert_eq!(t.ran.load(Ordering::SeqCst), 0, "no handler ran");
        assert_eq!(state(&t, &id), "CANCELLED", "the stale approval is dead, not merely refused");
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Refused(_)));
    }
    #[test]
    fn mismatched_parameters_a_wrong_operation_or_no_prepared_id_run_nothing_and_leave_the_approval_intact() {
        let t = setup();
        let id = approved(&t, params(true));
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(false), &t.who), Dispatched::Refused(m) if m.contains("differ")));
        assert!(matches!(t.d.execute("harness.compression", None, &params(true), &t.who), Dispatched::Refused(m) if m.contains("prepared action")));
        t.d.register("harness.select_model", Box::new(|_, _| Ok(Value::Null))).unwrap();
        assert!(matches!(t.d.execute("harness.select_model", Some(&id), &params(true), &t.who), Dispatched::Refused(m) if m.contains("approval is for")));
        assert_eq!(t.ran.load(Ordering::SeqCst), 0, "no handler ran");
        assert_eq!(state(&t, &id), "AUTHORIZED", "the approval is still usable");
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Done(_)), "and the exact request still works");
    }
    #[test]
    fn another_principal_cannot_use_a_prepared_id_and_the_approval_stays_usable_for_its_own() {
        let t = setup();
        let id = approved(&t, params(true));
        let child = Principal::root("child", &[], &[], &[]).unwrap();
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &child), Dispatched::Refused(m) if m.contains("differ")));
        assert_eq!(t.ran.load(Ordering::SeqCst), 0);
        assert_eq!(state(&t, &id), "AUTHORIZED");
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Done(_)));
    }
    #[test]
    fn emergency_lockdown_refuses_before_any_approval_is_used() {
        let t = setup();
        let id = approved(&t, params(true));
        t.locked.store(true, Ordering::SeqCst);
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Refused(m) if m.contains("Lockdown")));
        assert_eq!(t.ran.load(Ordering::SeqCst), 0);
        assert_eq!(state(&t, &id), "AUTHORIZED", "untouched");
        t.locked.store(false, Ordering::SeqCst);
        assert!(matches!(t.d.execute("harness.compression", Some(&id), &params(true), &t.who), Dispatched::Done(_)), "usable again once lifted");
    }
    #[test]
    fn not_implemented_forbidden_unknown_and_unregistered_operations_cannot_be_registered_or_run() {
        let t = setup();
        for id in ["agents.manage", "updates.apply"] {
            assert!(t.d.register(id, Box::new(|_, _| Ok(Value::Null))).unwrap_err().contains("NOT_IMPLEMENTED"), "{}", id);
            assert!(matches!(t.d.execute(id, Some("x"), &Value::obj(), &t.who), Dispatched::Refused(m) if m.contains("NOT_IMPLEMENTED")), "{}", id);
            assert!(!t.d.is_registered(id));
        }
        assert!(t.d.register("audit.clear", Box::new(|_, _| Ok(Value::Null))).is_err());
        assert!(t.d.register("no.such.operation", Box::new(|_, _| Ok(Value::Null))).is_err());
        assert!(matches!(t.d.execute("no.such.operation", None, &Value::obj(), &t.who), Dispatched::Refused(_)));
        assert!(
            matches!(t.d.execute("memory.erase", Some("x"), &Value::obj(), &t.who), Dispatched::Refused(m) if m.contains("no handler is registered")),
            "real handler exists in the code but none is registered here"
        );
    }
    #[test]
    fn a_handler_that_fails_uses_the_approval_and_records_failed_and_a_read_needs_no_approval_even_in_lockdown() {
        let t = setup();
        t.d.register("harness.select_model", Box::new(|_, _| Err("provider unreachable".into()))).unwrap();
        let id = t.d.record_approval("harness.select_model", &Value::obj(), &t.who, "Use model m?").unwrap();
        assert!(matches!(t.d.execute("harness.select_model", Some(&id), &Value::obj(), &t.who), Dispatched::Failed(m) if m.contains("unreachable")));
        assert_eq!(state(&t, &id), "FAILED");
        t.d.register("memory.list", Box::new(|_, _| Ok(Value::obj().with("items", Value::Arr(vec![]))))).unwrap();
        t.locked.store(true, Ordering::SeqCst);
        assert!(matches!(t.d.execute("memory.list", None, &Value::obj(), &t.who), Dispatched::Done(_)), "reading still works under lockdown");
    }
}
