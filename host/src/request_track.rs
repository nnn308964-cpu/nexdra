//! The host's request lifecycle: every request that `run_session` accepts is driven through the authoritative state machine of the
//! request runtime (`nexdra_request_runtime::lifecycle`, table C1), and each move is published as a `request.state` event.
//!
//! STATUS: this wires the lifecycle (compare-and-transition, legal moves only, one terminal state) into the host. The admission
//! controller, the scheduler and the durable journal of the same crate are still NOT used by the host: the host runs one request at a
//! time and talks to one model account at a time, so there is nothing to admit or queue yet (see docs/architecture/REQUEST_RUNTIME.md).
//! A move the state machine refuses is reported as a warning event and never stops the request: tracking observes, it does not decide.

use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_request_runtime::lifecycle::{RequestState, State, StateStore};
use std::sync::Arc;

pub struct RequestTracker {
    id: String,
    store: StateStore<RequestState>,
    bus: Arc<EventBus>,
}

impl RequestTracker {
    /// Registers the request as `received`.
    pub fn begin(id: &str, bus: Arc<EventBus>) -> RequestTracker {
        let store = StateStore::new();
        let _ = store.insert(id, RequestState::Received);
        let t = RequestTracker { id: id.to_string(), store, bus };
        t.publish("request.state", RequestState::Received.name(), RequestState::Received.name());
        t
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
                self.publish("request.state", cur.name(), next.name());
                true
            }
            Err(_) => {
                self.publish("request.state_refused", cur.name(), next.name());
                false
            }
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
