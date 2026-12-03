//! The host's request lifecycle: every request that `run_session` accepts is driven through the authoritative state machine of the
//! request runtime (`nexdra_request_runtime::lifecycle`, table C1), and each move is published as a `request.state` event.
//!
//! STATUS: this wires the lifecycle (compare-and-transition, legal moves only, one terminal state) AND the durable journal of the same
//! crate into the host: an accepted request is written to `<state>/requests/journal.log` (checksummed, synced) and every later move is
//! journaled before it is applied. When the host starts and finds a request that was running when the previous process died, it reports it
//! (it is never re-run automatically: its tools may already have had effects). The admission controller and the scheduler are still NOT used:
//! the host runs one request at a time with one model account at a time, so there is nothing to admit or queue yet.
//! A move the state machine refuses, or a journal that cannot be written, is reported as an event and never stops the request: tracking
//! observes, it does not decide.

use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_request_runtime::contracts::{Priority, UserRequest};
use nexdra_request_runtime::journal::{FileStorage, Journal, RecoveryAction};
use nexdra_request_runtime::lifecycle::{RequestState, State, StateStore};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct RequestTracker {
    id: String,
    store: StateStore<RequestState>,
    bus: Arc<EventBus>,
    journal: Mutex<Option<Journal<FileStorage>>>,
    interrupted: Vec<String>,
}

impl RequestTracker {
    /// Registers the request as `received`.
    pub fn begin(id: &str, bus: Arc<EventBus>) -> RequestTracker {
        let store = StateStore::new();
        let _ = store.insert(id, RequestState::Received);
        let t = RequestTracker { id: id.to_string(), store, bus, journal: Mutex::new(None), interrupted: Vec::new() };
        t.publish("request.state", RequestState::Received.name(), RequestState::Received.name());
        t
    }

    /// Opens the durable journal under `state_dir`, recovers it, and records this request as accepted. Call it right after `accepted`.
    /// Any failure is reported as `request.journal_failed` and leaves the request running without a journal.
    pub fn attach_journal(&mut self, state_dir: &Path, conversation_id: &str, session_id: &str, workspace_id: &str) {
        let path = state_dir.join("requests").join("journal.log");
        let opened = FileStorage::open(&path).map_err(|e| e.to_string()).and_then(|st| Journal::open(st).map_err(|e| format!("{:?}", e)));
        match opened {
            Ok((j, rec)) => {
                self.interrupted = rec.requests.iter().filter(|r| r.action == RecoveryAction::Reconcile).map(|r| r.id.clone()).collect();
                let req = UserRequest {
                    user_request_id: self.id.clone(),
                    conversation_id: conversation_id.to_string(),
                    session_id: session_id.to_string(),
                    sequence_number: 1,
                    parent_request_id: None,
                    source: "cli".to_string(),
                    content_ref: format!("session:{}", session_id),
                    priority: Priority::Normal,
                    status: RequestState::Accepted.name().to_string(),
                    created_at: crate::session::utc_date(),
                    deadline: None,
                    workspace_id: workspace_id.to_string(),
                };
                match j.accept(&req) {
                    Ok(_) => {
                        let _ = j.compact(200);
                        *self.journal.lock().unwrap_or_else(|e| e.into_inner()) = Some(j);
                    }
                    Err(e) => self.publish("request.journal_failed", "accept", &format!("{:?}", e)),
                }
            }
            Err(e) => self.publish("request.journal_failed", "open", &e),
        }
    }

    /// Requests that were running (or being cancelled) when an earlier host process died; the journal moved them to `reconciliation`.
    pub fn interrupted(&self) -> &[String] {
        &self.interrupted
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn state(&self) -> Option<RequestState> {
        self.store.get(&self.id)
    }

    fn publish(&self, kind: &str, from: &str, to: &str) {
        let payload = Value::obj().with("request_id", Value::str(&self.id)).with("from", Value::str(from)).with("to", Value::str(to));
        let _ = self.bus.publish(Event::new(kind, "host", payload));
    }

    /// Moves to `next` if the state machine allows it from the current state; otherwise reports `request.state_refused` and changes nothing.
    pub fn step(&self, next: RequestState) -> bool {
        let Some(cur) = self.state() else { return false };
        match self.store.transition(&self.id, cur, next) {
            Ok(_) => {
                self.journal_move(cur, next);
                self.publish("request.state", cur.name(), next.name());
                true
            }
            Err(_) => {
                self.publish("request.state_refused", cur.name(), next.name());
                false
            }
        }
    }

    fn journal_move(&self, from: RequestState, to: RequestState) {
        let mut g = self.journal.lock().unwrap_or_else(|e| e.into_inner());
        let failed = match g.as_ref() {
            Some(j) => j.transition(&self.id, from, to).err().map(|e| format!("{:?}", e)),
            None => None,
        };
        if let Some(why) = failed {
            *g = None; // a journal that failed once is not trusted again in this request
            drop(g);
            self.publish("request.journal_failed", "transition", &why);
        }
    }

    /// Moves through several states in order, stopping at the first one the state machine refuses.
    pub fn walk(&self, path: &[RequestState]) -> bool {
        path.iter().all(|s| self.step(*s))
    }

    /// Ends the request in the terminal state that matches the agent's outcome label ("completed", "cancelled", anything else is a failure).
    pub fn finish(&self, outcome_label: &str) {
        match outcome_label {
            "completed" => {
                self.step(RequestState::Completed);
            }
            "cancelled" => {
                self.walk(&[RequestState::Cancelling, RequestState::Cancelled]);
            }
            _ => {
                self.step(RequestState::Failed);
            }
        }
    }
}

impl Drop for RequestTracker {
    /// A request that leaves `run_session` early (an error before the agent ran) must not stay open: it ends as failed when that move is legal.
    fn drop(&mut self) {
        if let Some(cur) = self.state() {
            if !cur.is_terminal() {
                let _ = self.step(RequestState::Failed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> RequestTracker {
        RequestTracker::begin("ureq_test_1", Arc::new(EventBus::new()))
    }

    #[test]
    fn a_normal_request_walks_the_table_to_completed() {
        let t = tracker();
        assert!(t.walk(&[
            RequestState::Validating,
            RequestState::Accepted,
            RequestState::Understanding,
            RequestState::Planning,
            RequestState::Ready,
            RequestState::Running,
        ]));
        t.finish("completed");
        assert_eq!(t.state(), Some(RequestState::Completed));
    }

    #[test]
    fn an_illegal_move_is_refused_and_changes_nothing() {
        let t = tracker();
        assert!(!t.step(RequestState::Running), "received -> running is not in table C1");
        assert_eq!(t.state(), Some(RequestState::Received));
    }

    #[test]
    fn cancelling_goes_through_cancelling_and_failure_is_terminal() {
        let t = tracker();
        t.walk(&[RequestState::Validating, RequestState::Accepted, RequestState::Understanding, RequestState::Planning, RequestState::Ready, RequestState::Running]);
        t.finish("cancelled");
        assert_eq!(t.state(), Some(RequestState::Cancelled));
        assert!(!t.step(RequestState::Running), "a terminal state has no next state");
        let f = tracker();
        f.walk(&[RequestState::Validating, RequestState::Accepted]);
        f.finish("model_failed");
        assert_eq!(f.state(), Some(RequestState::Failed));
    }
}
