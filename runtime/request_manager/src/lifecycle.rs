//! Central state-transition tables and compare-and-transition storage (appendix C).
//! A transition succeeds only if the record is still in the state the caller saw; otherwise nothing changes. That is what
//! stops duplicate worker claims, stale completions and cancel/execute races. The sequence number returned by each
//! successful transition is the authoritative order (the durable layer substitutes the event-log sequence).
use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub trait State: Copy + Eq + Hash + Debug + 'static {
    fn allowed_next(self) -> &'static [Self];
    fn is_terminal(self) -> bool {
        self.allowed_next().is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestState {
    Received,
    Validating,
    Accepted,
    Understanding,
    Planning,
    AwaitingApproval,
    Ready,
    Queued,
    Running,
    WaitingResource,
    WaitingUser,
    Paused,
    Cancelling,
    Reconciliation,
    Completed,
    Failed,
    Cancelled,
    Expired,
}
use RequestState::*;

impl RequestState {
    pub fn name(self) -> &'static str {
        match self {
            Received => "received",
            Validating => "validating",
            Accepted => "accepted",
            Understanding => "understanding",
            Planning => "planning",
            AwaitingApproval => "awaiting_approval",
            Ready => "ready",
            Queued => "queued",
            Running => "running",
            WaitingResource => "waiting_resource",
            WaitingUser => "waiting_user",
            Paused => "paused",
            Cancelling => "cancelling",
            Reconciliation => "reconciliation",
            Completed => "completed",
            Failed => "failed",
            Cancelled => "cancelled",
            Expired => "expired",
        }
    }
    pub fn from_name(s: &str) -> Option<RequestState> {
        [
            Received,
            Validating,
            Accepted,
            Understanding,
            Planning,
            AwaitingApproval,
            Ready,
            Queued,
            Running,
            WaitingResource,
            WaitingUser,
            Paused,
            Cancelling,
            Reconciliation,
            Completed,
            Failed,
            Cancelled,
            Expired,
        ]
        .into_iter()
        .find(|x| x.name() == s)
    }
}

impl State for RequestState {
    fn allowed_next(self) -> &'static [RequestState] {
        match self {
            Received => &[Validating],
            Validating => &[Accepted, Failed],
            Accepted => &[Understanding, Failed, Cancelled],
            Understanding => &[Planning, WaitingUser, Failed, Cancelled],
            Planning => &[AwaitingApproval, Ready, WaitingUser, Failed, Cancelled],
            AwaitingApproval => &[Ready, Cancelled, Failed],
            Ready => &[Queued, Running, Cancelled],
            Queued => &[Running, Paused, Cancelled, Expired],
            Running => &[WaitingResource, WaitingUser, Paused, Reconciliation, Completed, Failed, Cancelling],
            WaitingResource => &[Queued, Running, Cancelled, Failed, Expired],
            WaitingUser => &[Ready, Cancelled, Expired],
            Paused => &[Ready, Cancelled, Expired],
            Cancelling => &[Cancelled, Reconciliation],
            Reconciliation => &[Completed, Failed, WaitingUser],
            Completed | Failed | Cancelled | Expired => &[],
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TransitionError<S> {
    NotFound,
    AlreadyExists,
    /// The record is no longer in the expected state; it was NOT modified.
    StateMismatch {
        actual: S,
    },
    /// The table does not allow expected -> new.
    Illegal {
        from: S,
        to: S,
    },
}

struct Rec<S> {
    state: S,
    last_seq: u64,
}

pub struct StateStore<S: State> {
    recs: Mutex<HashMap<String, Rec<S>>>,
    seq: AtomicU64,
}

impl<S: State> StateStore<S> {
    pub fn new() -> StateStore<S> {
        StateStore { recs: Mutex::new(HashMap::new()), seq: AtomicU64::new(0) }
    }
    /// Starts the sequence after a recovered position (the event-log sequence).
    pub fn with_sequence(start: u64) -> StateStore<S> {
        StateStore { recs: Mutex::new(HashMap::new()), seq: AtomicU64::new(start) }
    }
    pub fn insert(&self, id: &str, initial: S) -> Result<u64, TransitionError<S>> {
        let mut g = self.recs.lock().unwrap();
        if g.contains_key(id) {
            return Err(TransitionError::AlreadyExists);
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        g.insert(id.to_string(), Rec { state: initial, last_seq: n });
        Ok(n)
    }
    pub fn remove(&self, id: &str) {
        self.recs.lock().unwrap().remove(id);
    }
    pub fn get(&self, id: &str) -> Option<S> {
        self.recs.lock().unwrap().get(id).map(|r| r.state)
    }
    pub fn last_seq(&self, id: &str) -> Option<u64> {
        self.recs.lock().unwrap().get(id).map(|r| r.last_seq)
    }
    /// transition_request(id, expected_state, new_state): all-or-nothing.
    pub fn transition(&self, id: &str, expected: S, new: S) -> Result<u64, TransitionError<S>> {
        let mut g = self.recs.lock().unwrap();
        let r = g.get_mut(id).ok_or(TransitionError::NotFound)?;
        if r.state != expected {
            return Err(TransitionError::StateMismatch { actual: r.state });
        }
        if !expected.allowed_next().contains(&new) {
            return Err(TransitionError::Illegal { from: expected, to: new });
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        r.state = new;
        r.last_seq = n;
        Ok(n)
    }
}
impl<S: State> Default for StateStore<S> {
    fn default() -> Self {
        Self::new()
    }
}
