//! Enforcement State Machine (ESM): the life of one security control from "requested" to "proven".
//!
//!   authorization is not enforcement · application is not verification · unknown is not verified ·
//!   partial is not complete · nothing is downgraded silently · evidence applies only to what it names.
//!
//! A control moves through the states below only along the listed edges; anything else is refused and recorded nowhere.
//! Every accepted move is published as an `enforcement.state_changed` event (ids and reasons only, never secrets) and kept in
//! a bounded history. `VERIFIED` and `PARTIALLY_APPLIED` cannot be reached without evidence text that names its scope.

use crate::event::Event;
use crate::json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

pub const HISTORY_CAP: usize = 256;
pub const SOURCE: &str = "enforcement";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Requested,
    Authorized,
    Applying,
    Verified,
    PartiallyApplied,
    Unsupported,
    Failed,
    PendingRestart,
    Unknown,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Requested => "REQUESTED",
            State::Authorized => "AUTHORIZED",
            State::Applying => "APPLYING",
            State::Verified => "VERIFIED",
            State::PartiallyApplied => "PARTIALLY_APPLIED",
            State::Unsupported => "UNSUPPORTED",
            State::Failed => "FAILED",
            State::PendingRestart => "PENDING_RESTART",
            State::Unknown => "UNKNOWN",
        }
    }
    /// Whether the control may be relied on as fully enforced. Only VERIFIED is.
    pub fn is_enforced(self) -> bool {
        self == State::Verified
    }
    pub fn can_go(self, to: State) -> bool {
        use State::*;
        matches!(
            (self, to),
            (Requested, Authorized | Unsupported | Failed)
                | (Authorized, Applying | Unsupported | Failed)
                | (Applying, Verified | PartiallyApplied | PendingRestart | Failed | Unknown | Unsupported)
                | (PendingRestart, Applying | Verified | Failed | Unknown)
                | (Unknown, Applying | Verified | PartiallyApplied | Failed)
                | (PartiallyApplied, Applying | Verified | Failed | Unknown)
                | (Verified, Applying | Unknown)
                | (Failed, Requested)
                | (Unsupported, Requested)
        )
    }
}

#[derive(Debug, Clone)]
pub struct Transition {
    pub from: State,
    pub to: State,
    pub at: u64,
    pub reason: String,
    pub evidence_scope: String,
}

#[derive(Debug, Clone)]
pub struct Control {
    pub id: String,
    pub control: String,
    pub state: State,
    pub history: Vec<Transition>,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Default)]
pub struct Machine {
    controls: Mutex<BTreeMap<String, Control>>,
    sink: Mutex<Option<Sink>>,
}

impl Machine {
    pub fn new() -> Machine {
        Machine::default()
    }
    /// Where accepted transitions are published (the host attaches the event bus).
    pub fn set_sink(&self, s: Sink) {
        *self.sink.lock().unwrap_or_else(|p| p.into_inner()) = Some(s);
    }
    /// Starts (or restarts, from FAILED or UNSUPPORTED) a control in REQUESTED.
    pub fn request(&self, id: &str, control: &str, reason: &str) -> Result<State, String> {
        let existing = self.state(id);
        match existing {
            None => {
                let c = Control { id: id.to_string(), control: control.to_string(), state: State::Requested, history: vec![] };
                self.controls.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), c);
                self.publish(id, control, None, State::Requested, reason, "");
                Ok(State::Requested)
            }
            Some(_) => self.to(id, State::Requested, reason, ""),
        }
    }
    /// Moves `id` to `to`. `scope` is what the evidence covers; it is required for VERIFIED and PARTIALLY_APPLIED.
    pub fn to(&self, id: &str, to: State, reason: &str, scope: &str) -> Result<State, String> {
        if matches!(to, State::Verified | State::PartiallyApplied) && (scope.trim().is_empty() || reason.trim().is_empty()) {
            return Err(format!("{} needs evidence and the scope it covers", to.name()));
        }
        let (from, control) = {
            let mut m = self.controls.lock().unwrap_or_else(|p| p.into_inner());
            let c = m.get_mut(id).ok_or_else(|| format!("no control '{}' was requested", id))?;
            if !c.state.can_go(to) {
                return Err(format!("{}: {} -> {} is not allowed", id, c.state.name(), to.name()));
            }
            let from = c.state;
            c.state = to;
            c.history.push(Transition { from, to, at: crate::capability::now(), reason: reason.to_string(), evidence_scope: scope.to_string() });
            if c.history.len() > HISTORY_CAP {
                let cut = c.history.len() - HISTORY_CAP;
                c.history.drain(..cut);
            }
            (from, c.control.clone())
        };
        self.publish(id, &control, Some(from), to, reason, scope);
        Ok(to)
    }
    fn publish(&self, id: &str, control: &str, from: Option<State>, to: State, reason: &str, scope: &str) {
        let sink = self.sink.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(s) = sink {
            let p = Value::obj()
                .with("id", Value::str(id))
                .with("control", Value::str(control))
                .with("from", from.map(|f| Value::str(f.name())).unwrap_or(Value::Null))
                .with("to", Value::str(to.name()))
                .with("reason", Value::str(reason))
                .with("evidence_scope", Value::str(scope));
            s(Event::new("enforcement.state_changed", SOURCE, p));
        }
    }
    pub fn state(&self, id: &str) -> Option<State> {
        self.controls.lock().unwrap_or_else(|p| p.into_inner()).get(id).map(|c| c.state)
    }
    pub fn get(&self, id: &str) -> Option<Control> {
        self.controls.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned()
    }
    pub fn list(&self) -> Vec<Control> {
        self.controls.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect()
    }
    pub fn to_value(&self) -> Value {
        Value::Arr(
            self.list()
                .iter()
                .map(|c| {
                    let last = c.history.last();
                    Value::obj()
                        .with("id", Value::str(&c.id))
                        .with("control", Value::str(&c.control))
                        .with("state", Value::str(c.state.name()))
                        .with("enforced", Value::Bool(c.state.is_enforced()))
                        .with("transitions", Value::Num(c.history.len() as f64))
                        .with("last_reason", last.map(|t| Value::str(&t.reason)).unwrap_or(Value::Null))
                        .with("evidence_scope", last.map(|t| Value::str(&t.evidence_scope)).unwrap_or(Value::Null))
                })
                .collect(),
        )
    }
}

pub fn global() -> &'static Machine {
    static G: OnceLock<Machine> = OnceLock::new();
    G.get_or_init(Machine::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use State::*;

    const ALL: [State; 9] = [Requested, Authorized, Applying, Verified, PartiallyApplied, Unsupported, Failed, PendingRestart, Unknown];

    #[test]
    fn authorization_is_not_enforcement_and_application_is_not_verification() {
        let m = Machine::new();
        m.request("c", "sandbox.shell", "user asked").unwrap();
        assert!(m.to("c", Verified, "ok", "shell").is_err(), "REQUESTED cannot jump to VERIFIED");
        m.to("c", Authorized, "permission engine allowed", "").unwrap();
        assert!(!m.state("c").unwrap().is_enforced(), "authorized is not enforced");
        assert!(m.to("c", Verified, "ok", "shell").is_err(), "AUTHORIZED cannot jump to VERIFIED");
        m.to("c", Applying, "starting", "").unwrap();
        assert!(!m.state("c").unwrap().is_enforced(), "applying is not enforced");
        m.to("c", Verified, "write outside the workspace was refused", "sh tool, this command").unwrap();
        assert!(m.state("c").unwrap().is_enforced());
    }

    #[test]
    fn verified_and_partial_need_evidence_and_the_scope_it_covers() {
        let m = Machine::new();
        m.request("c", "x", "r").unwrap();
        m.to("c", Authorized, "r", "").unwrap();
        m.to("c", Applying, "r", "").unwrap();
        assert!(m.to("c", Verified, "", "scope").is_err());
        assert!(m.to("c", Verified, "evidence", "").is_err());
        assert!(m.to("c", PartiallyApplied, "evidence", " ").is_err());
        assert_eq!(m.to("c", PartiallyApplied, "filesystem confined, network not", "shell tool").unwrap(), PartiallyApplied);
        assert!(!m.state("c").unwrap().is_enforced(), "partial is not complete");
    }

    #[test]
    fn unknown_is_not_verified_and_a_verified_control_cannot_be_silently_downgraded() {
        let m = Machine::new();
        m.request("c", "x", "r").unwrap();
        m.to("c", Authorized, "r", "").unwrap();
        m.to("c", Applying, "r", "").unwrap();
        m.to("c", Unknown, "could not check", "").unwrap();
        assert!(!m.state("c").unwrap().is_enforced());
        m.to("c", Verified, "checked later", "scope").unwrap();
        assert!(m.to("c", Failed, "r", "").is_err(), "VERIFIED only goes to UNKNOWN or APPLYING, each recorded with a reason");
        assert!(m.to("c", Partial_or_unsupported(), "r", "").is_err());
        m.to("c", Unknown, "evidence expired", "").unwrap();
        assert_eq!(m.get("c").unwrap().history.last().unwrap().reason, "evidence expired");
    }
    #[allow(non_snake_case)]
    fn Partial_or_unsupported() -> State {
        Unsupported
    }

    #[test]
    fn the_transition_table_has_no_edge_into_a_proven_state_from_a_state_that_was_never_applied() {
        for from in [Requested, Authorized, Unsupported, Failed] {
            for to in [Verified, PartiallyApplied] {
                assert!(!from.can_go(to), "{:?} -> {:?}", from, to);
            }
        }
        for s in ALL {
            assert!(!s.can_go(s), "{:?} -> itself is not a move", s);
        }
    }

    #[test]
    fn a_failed_or_unsupported_control_can_be_asked_for_again_and_history_is_bounded() {
        let m = Machine::new();
        m.request("c", "x", "r").unwrap();
        m.to("c", Unsupported, "no backend on this platform", "").unwrap();
        assert!(m.to("c", Applying, "r", "").is_err());
        m.request("c", "x", "asked again").unwrap();
        for i in 0..(HISTORY_CAP + 50) {
            m.to("c", Authorized, &format!("a{}", i), "").unwrap();
            m.to("c", Failed, "f", "").unwrap();
            m.request("c", "x", "again").unwrap();
        }
        assert!(m.get("c").unwrap().history.len() <= HISTORY_CAP);
    }

    #[test]
    fn every_accepted_move_is_published_once_and_a_refused_one_is_not() {
        let m = Machine::new();
        let seen: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(vec![]));
        let s2 = seen.clone();
        m.set_sink(Arc::new(move |e| s2.lock().unwrap().push(e)));
        m.request("c", "sandbox.shell", "r").unwrap();
        let _ = m.to("c", Verified, "x", "y"); // refused
        m.to("c", Authorized, "allowed", "").unwrap();
        let ev = seen.lock().unwrap();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[1].event_type, "enforcement.state_changed");
        assert_eq!(ev[1].payload.get("to").and_then(|v| v.as_str()), Some("AUTHORIZED"));
        assert!(crate::event::valid_event_type(&ev[1].event_type));
    }
}
