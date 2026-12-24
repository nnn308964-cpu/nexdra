//! What the AI can do right now, in plain data: the "effective permission" view behind `permissions.inspect` (model, read-only) and the
//! person's `nexdra-host permissions` command. It reads the live engine and the audit file; it changes nothing and shows no secrets.

use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, PermissionEngine, Principal, ALL_CATEGORIES};
use std::path::Path;

/// One line per category: what happens when the AI tries it.
fn effect(p: &Principal, c: Category) -> (&'static str, &'static str) {
    if matches!(c, Category::Administration | Category::AccessSecret) {
        return ("never", "this can never be given to the AI");
    }
    if p.has(c) {
        ("allowed", "the AI may do this inside the folders it was given (rules and Emergency Lockdown still apply)")
    } else if p.requestable().contains(&c) {
        ("asks you", "the AI must ask you first, each time")
    } else {
        ("refused", "the AI cannot do this; it was not granted and cannot ask")
    }
}

/// The last entries of the hash-chained audit file: what was granted, revoked or changed, and when.
pub fn recent_changes(state: &Path, n: usize) -> Vec<Value> {
    std::fs::read_to_string(state.join(nexdra_kernel::acs::AUDIT_FILE))
        .unwrap_or_default()
        .lines()
        .rev()
        .take(n)
        .filter_map(|l| nexdra_kernel::json::parse(l).ok())
        .map(|v| {
            let g = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
            Value::obj().with("at", g("ts")).with("action", g("action")).with("subject", g("subject")).with("reason", g("reason"))
        })
        .collect()
}

pub const PREPARED_FILE: &str = "prepared-actions.json";

/// Prepared actions the person approved that have not been used yet (or are running): what the AI could still do.
pub fn waiting_actions(state: &Path) -> Vec<Value> {
    let Ok(store) = nexdra_kernel::pending::Store::open(state.join(PREPARED_FILE)) else { return vec![] };
    store
        .all()
        .iter()
        .filter(|p| !p.state.is_terminal())
        .map(|p| Value::obj().with("id", Value::str(&p.id)).with("operation", Value::str(&p.operation_id)).with("what", Value::str(&p.question)).with("state", Value::str(p.state.name())))
        .collect()
}

/// Withdraws one waiting prepared action (the person's decision; it can then never be used). Returns whether one was withdrawn.
pub fn cancel_waiting(state: &Path, id: &str, why: &str) -> Result<bool, String> {
    let store = nexdra_kernel::pending::Store::open(state.join(PREPARED_FILE))?;
    match store.get(id) {
        Some(p) if !p.state.is_terminal() => store.cancel(id, why).map(|_| true),
        _ => Ok(false),
    }
}

/// Emergency Lockdown invalidates every waiting prepared action (they would otherwise become usable again when it is lifted).
pub fn cancel_all_waiting(state: &Path, why: &str) -> usize {
    waiting_actions(state).iter().filter_map(|w| w.get("id").and_then(|i| i.as_str()).map(String::from)).filter(|id| cancel_waiting(state, id, why).unwrap_or(false)).count()
}

/// The AI Permissions screen's data: lockdown, profiles, what the AI could still do, and recent changes. Needs no running session.
pub fn screen(state: &Path) -> Value {
    Value::obj()
        .with("type", Value::str("permissions_screen"))
        .with("emergency_lockdown", Value::Bool(state.join(nexdra_kernel::permissions::LOCKDOWN_FILE).exists()))
        .with("profiles", crate::profiles::list().get("profiles").cloned().unwrap_or(Value::Null))
        .with("waiting_actions", Value::Arr(waiting_actions(state)))
        .with("recent_changes", Value::Arr(recent_changes(state, 20)))
        .with("live_grants", Value::str("Temporary grants live in the running chat; ask the AI 'what can you do right now?' to see them."))
}

pub fn view(engine: &PermissionEngine, principal: &Principal, state: &Path) -> Value {
    let now = engine.acs_now();
    let mode = engine.acs_mode();
    let rows: Vec<Value> = ALL_CATEGORIES
        .iter()
        .map(|c| {
            let (e, why) = effect(principal, *c);
            Value::obj().with("category", Value::str(c.name())).with("effect", Value::str(e)).with("meaning", Value::str(why))
        })
        .collect();
    let grants: Vec<Value> = engine.acs_list(Some(principal.id()), false).iter().map(|d| d.to_json(now)).collect();
    let audit = recent_changes(state, 10);
    Value::obj()
        .with("principal", Value::str(principal.id()))
        .with("registry_version", Value::str(&nexdra_kernel::operations::registry_version()))
        .with("permission_mode", Value::str(mode.name()))
        .with("mode_label", Value::str(mode.label()))
        .with("emergency_lockdown", Value::Bool(engine.lockdown_on()))
        .with("categories", Value::Arr(rows))
        .with("folders", Value::Arr(principal.roots().iter().map(|r| Value::str(&r.display().to_string())).collect()))
        .with("temporary_grants", Value::Arr(grants))
        .with("recent_changes", Value::Arr(audit))
        .with(
            "how_to_change",
            Value::str("Ask for a bounded grant with request_capability (ACS or Hybrid mode only; you approve each one, with scope and duration). Release one with request_capability action=revoke. Lockdown is turned on or off by you with `nexdra-host lockdown`, never from chat."),
        )
}

/// Makes `permissions.inspect` runnable by id (read-only: no approval is asked, and it works under Emergency Lockdown).
pub fn register(d: &nexdra_kernel::dispatch::Dispatcher, engine: std::sync::Arc<PermissionEngine>, state: &Path) -> Result<(), String> {
    let st = state.to_path_buf();
    d.register("permissions.inspect", Box::new(move |principal, _| Ok(view(&engine, principal, &st))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexdra_kernel::dispatch::{Dispatched, Dispatcher};
    use nexdra_kernel::event_bus::EventBus;
    use nexdra_kernel::pending::Store;
    use std::sync::Arc;

    #[test]
    fn the_screen_lists_waiting_actions_and_a_withdrawn_one_can_never_be_used() {
        let dir = std::env::temp_dir().join(format!("nx-pscreen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(Store::open(dir.join(PREPARED_FILE)).unwrap());
        let d = Dispatcher::new(store, Box::new(|| false));
        d.register("harness.compression", Box::new(|_, _| Ok(Value::obj()))).unwrap();
        let p = Principal::root("agent", &[], &[], &[]).unwrap();
        let params = Value::obj().with("level", Value::str("on"));
        let id = d.record_approval("harness.compression", &params, &p, "Turn compression on?").unwrap();
        let v = screen(&dir);
        assert_eq!(v.get("waiting_actions").unwrap().as_array().unwrap().len(), 1);
        assert_eq!(v.get("emergency_lockdown").and_then(|x| x.as_bool()), Some(false));
        assert_eq!(v.get("profiles").unwrap().as_array().unwrap().len(), 4);
        assert_eq!(cancel_all_waiting(&dir, "emergency lockdown"), 1);
        assert!(screen(&dir).get("waiting_actions").unwrap().as_array().unwrap().is_empty());
        assert!(matches!(d.execute("harness.compression", Some(&id), &params, &p), Dispatched::Refused(_)), "a withdrawn approval is refused");
        assert!(!cancel_waiting(&dir, &id, "again").unwrap(), "withdrawing twice does nothing");
    }

    #[test]
    fn the_view_tells_the_truth_about_each_category_and_works_by_id_even_under_lockdown() {
        let dir = std::env::temp_dir().join(format!("nx-pview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bus = Arc::new(EventBus::new());
        let engine = Arc::new(PermissionEngine::new(bus));
        let p = Principal::root("agent", &[Category::Read, Category::Write], std::slice::from_ref(&dir), std::slice::from_ref(&dir)).unwrap().with_requestable(&[Category::Delete]);
        let eng = engine.clone();
        let d = Dispatcher::new(Arc::new(Store::in_memory()), Box::new(move || eng.lockdown_on()));
        register(&d, engine.clone(), &dir).unwrap();
        engine.set_lockdown(true);
        let Dispatched::Done(v) = d.execute("permissions.inspect", None, &Value::obj(), &p) else { panic!("a read needs no approval, even under lockdown") };
        assert_eq!(v.get("emergency_lockdown").and_then(|x| x.as_bool()), Some(true));
        let effect = |name: &str| {
            v.get("categories")
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r.get("category").and_then(|c| c.as_str()) == Some(name))
                .and_then(|r| r.get("effect").and_then(|e| e.as_str()))
                .unwrap()
                .to_string()
        };
        assert_eq!(effect("READ"), "allowed");
        assert_eq!(effect("WRITE"), "allowed");
        assert_eq!(effect("DELETE"), "asks you");
        assert_eq!(effect("NETWORK"), "refused");
        assert_eq!(effect("ADMINISTRATION"), "never");
        assert_eq!(effect("ACCESS_SECRET"), "never");
        assert!(v.get("folders").unwrap().as_array().unwrap().len() == 1);
    }
}
