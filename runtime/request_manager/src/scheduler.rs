//! Request scheduler: bounded concurrency and queue, priority with aging, and fairness between conversations.
//!
//! * At most `max_running` requests run at once and at most `max_total` (queued + running) are held; a request over
//!   the limit is rejected at once with `Full`, not queued without bound (the host's task limits are 4 and 64).
//! * Order: effective priority first (Low 0, Normal 1, High 2, plus one level for every `aging_ms` spent waiting, so a
//!   low-priority request cannot be starved forever), then the conversation with the fewest running requests (so one
//!   chatty conversation cannot take every slot), then arrival order.
//! * The core is deterministic and takes its time from the injected [`Clock`]. [`Pool`] runs jobs on real threads
//!   under the same rules.

use crate::clock::Clock;
use crate::contracts::Priority;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    Full,
    Duplicate,
}

#[derive(Clone, Debug)]
struct Entry {
    id: String,
    owner: String,
    base: u32,
    enqueued_ms: u64,
    seq: u64,
}

type Job = Box<dyn FnOnce() + Send>;

pub struct Scheduler {
    clock: Arc<dyn Clock>,
    pub max_running: usize,
    pub max_total: usize,
    pub aging_ms: u64,
    queue: Vec<Entry>,
    running: HashMap<String, String>, // id -> owner
    seq: u64,
}

fn rank(p: Priority) -> u32 {
    match p {
        Priority::Low => 0,
        Priority::Normal => 1,
        Priority::High => 2,
    }
}

impl Scheduler {
    pub fn new(clock: Arc<dyn Clock>) -> Scheduler {
        Scheduler { clock, max_running: 4, max_total: 64, aging_ms: 30_000, queue: vec![], running: HashMap::new(), seq: 0 }
    }

    pub fn submit(&mut self, id: &str, owner: &str, priority: Priority) -> Result<usize, Rejected> {
        if self.queue.iter().any(|e| e.id == id) || self.running.contains_key(id) {
            return Err(Rejected::Duplicate);
        }
        if self.queue.len() + self.running.len() >= self.max_total {
            return Err(Rejected::Full);
        }
        self.seq += 1;
        self.queue.push(Entry { id: id.into(), owner: owner.into(), base: rank(priority), enqueued_ms: self.clock.now_ms(), seq: self.seq });
        Ok(self.queue.len())
    }

    fn effective(&self, e: &Entry) -> u32 {
        let waited = self.clock.now_ms().saturating_sub(e.enqueued_ms);
        e.base + (waited / self.aging_ms.max(1)) as u32
    }

    fn owner_running(&self, owner: &str) -> usize {
        self.running.values().filter(|o| o.as_str() == owner).count()
    }

    /// Starts as many queued requests as there are free slots and returns their ids in start order.
    pub fn dispatch(&mut self) -> Vec<String> {
        let mut started = vec![];
        while self.running.len() < self.max_running && !self.queue.is_empty() {
            let mut best = 0;
            for i in 1..self.queue.len() {
                let (a, b) = (&self.queue[i], &self.queue[best]);
                let key = |s: &Scheduler, e: &Entry| (std::cmp::Reverse(s.effective(e)), s.owner_running(&e.owner), e.seq);
                if key(self, a) < key(self, b) {
                    best = i;
                }
            }
            let e = self.queue.remove(best);
            self.running.insert(e.id.clone(), e.owner);
            started.push(e.id);
        }
        started
    }

    /// A running request ended (any way). Frees its slot.
    pub fn finished(&mut self, id: &str) -> bool {
        self.running.remove(id).is_some()
    }

    /// Cancels a request that has not started. Returns false if it is not queued (a running request is cancelled
    /// through its own cancellation token, then `finished`).
    pub fn cancel_queued(&mut self, id: &str) -> bool {
        let n = self.queue.len();
        self.queue.retain(|e| e.id != id);
        self.queue.len() != n
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }
    pub fn running(&self) -> usize {
        self.running.len()
    }
}

/// Runs jobs on real threads under a [`Scheduler`]. Threads are bounded by `max_running`; submission never blocks.
pub struct Pool {
    shared: Arc<(Mutex<Scheduler>, Condvar)>,
    jobs: Arc<Mutex<HashMap<String, Job>>>,
}

impl Pool {
    pub fn new(s: Scheduler) -> Pool {
        Pool { shared: Arc::new((Mutex::new(s), Condvar::new())), jobs: Arc::new(Mutex::new(HashMap::new())) }
    }

    pub fn submit(&self, id: &str, owner: &str, priority: Priority, job: impl FnOnce() + Send + 'static) -> Result<(), Rejected> {
        self.jobs.lock().unwrap().insert(id.to_string(), Box::new(job));
        let r = self.shared.0.lock().unwrap().submit(id, owner, priority);
        if let Err(e) = r {
            self.jobs.lock().unwrap().remove(id);
            return Err(e);
        }
        self.pump();
        Ok(())
    }

    fn pump(&self) {
        let ids = self.shared.0.lock().unwrap().dispatch();
        for id in ids {
            let job = self.jobs.lock().unwrap().remove(&id);
            let (shared, jobs) = (self.shared.clone(), self.jobs.clone());
            let pool = Pool { shared: shared.clone(), jobs };
            std::thread::spawn(move || {
                if let Some(j) = job {
                    // a panicking job must still free its slot
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(j));
                }
                shared.0.lock().unwrap().finished(&id);
                shared.1.notify_all();
                pool.pump();
            });
        }
    }

    /// Removes a request that has not started (its job is dropped, never run). False when it is running or unknown.
    pub fn cancel_queued(&self, id: &str) -> bool {
        let removed = self.shared.0.lock().unwrap().cancel_queued(id);
        if removed {
            self.jobs.lock().unwrap().remove(id);
        }
        removed
    }

    /// Waits until nothing is queued or running.
    pub fn wait_idle(&self) {
        let mut g = self.shared.0.lock().unwrap();
        while g.queued() + g.running() > 0 {
            g = self.shared.1.wait(g).unwrap();
        }
    }
}
