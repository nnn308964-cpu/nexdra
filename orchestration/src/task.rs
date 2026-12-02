//! Task Manager: registry and lifecycle of delegated tasks, with limits and cancellation.
//! Events carry ids, states and counts only (never objectives, instructions or results).

use nexdra_kernel::event::Event;
use nexdra_kernel::event_bus::EventBus;
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Principal;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Completed,
    /// The agent ran but failed, ran out of budget, or reported failure.
    Failed,
    /// The agent claimed completion but the result did not pass validation.
    Rejected,
    Cancelled,
    /// Never started because a dependency did not complete.
    Skipped,
    /// The agent asked a question and is waiting for the reply (see `suspend`). Its slot is free; it can be resumed.
    NeedsInput,
}

impl TaskState {
    pub fn label(&self) -> &'static str {
        match self {
            TaskState::Pending => "pending",
            TaskState::Running => "running",
            TaskState::Completed => "completed",
            TaskState::Failed => "failed",
            TaskState::Rejected => "rejected",
            TaskState::Cancelled => "cancelled",
            TaskState::Skipped => "skipped",
            TaskState::NeedsInput => "needs_input",
        }
    }
    pub fn is_terminal(&self) -> bool {
        !matches!(self, TaskState::Pending | TaskState::Running)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    pub id: String,
    pub parent: String,
    pub depth: u32,
    pub state: TaskState,
    pub reason: String,
    /// The Agent Card id this task runs as ("" for an anonymous sub-agent). Identity only; it carries no authority.
    pub agent: String,
}

#[derive(Debug, Clone)]
pub struct TaskLimits {
    pub max_concurrent: usize,
    pub max_total: usize,
}

impl Default for TaskLimits {
    fn default() -> Self {
        TaskLimits { max_concurrent: 4, max_total: 64 }
    }
}

struct Inner {
    tasks: BTreeMap<String, TaskRecord>,
    cancels: HashMap<String, Arc<AtomicBool>>,
    running: usize,
    next: u64,
}

pub struct TaskManager {
    bus: Arc<EventBus>,
    limits: TaskLimits,
    inner: Mutex<Inner>,
    cv: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl TaskManager {
    pub fn new(bus: Arc<EventBus>, limits: TaskLimits) -> TaskManager {
        TaskManager { bus, limits, inner: Mutex::new(Inner { tasks: BTreeMap::new(), cancels: HashMap::new(), running: 0, next: 1 }), cv: Condvar::new() }
    }

    fn emit(&self, t: &str, rec: &TaskRecord) {
        let payload = Value::obj()
            .with("task_id", Value::str(&rec.id))
            .with("parent", Value::str(&rec.parent))
            .with("depth", Value::Num(rec.depth as f64))
            .with("state", Value::str(rec.state.label()))
            .with("agent", Value::str(&rec.agent));
        let _ = self.bus.publish(Event::new(t, "task-manager", payload).with_correlation(&rec.id));
    }

    /// Registers a pending task for a child of `parent`. Fails when the manager-wide limit is reached.
    pub fn create(&self, parent: &Principal) -> Result<(String, Arc<AtomicBool>), String> {
        if parent.depth() + 1 > nexdra_kernel::permissions::MAX_DELEGATION_DEPTH {
            return Err(format!("delegation depth limit {} exceeded", nexdra_kernel::permissions::MAX_DELEGATION_DEPTH));
        }
        let mut g = lock(&self.inner);
        if g.tasks.len() >= self.limits.max_total {
            return Err(format!("task limit reached ({} tasks)", self.limits.max_total));
        }
        let id = format!("task-{}", g.next);
        g.next += 1;
        let rec = TaskRecord { id: id.clone(), parent: parent.id().to_string(), depth: parent.depth() + 1, state: TaskState::Pending, reason: String::new(), agent: String::new() };
        let cancel = Arc::new(AtomicBool::new(false));
        g.tasks.insert(id.clone(), rec.clone());
        g.cancels.insert(id.clone(), cancel.clone());
        drop(g);
        self.emit("task.created", &rec);
        Ok((id, cancel))
    }

    /// Waits for a free concurrency slot and marks the task Running. False when cancelled while waiting.
    pub fn start(&self, id: &str) -> bool {
        let mut g = lock(&self.inner);
        loop {
            let cancelled = g.cancels.get(id).is_some_and(|c| c.load(Ordering::SeqCst));
            if cancelled {
                return false;
            }
            if g.running < self.limits.max_concurrent {
                break;
            }
            let (ng, _) = self.cv.wait_timeout(g, std::time::Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner());
            g = ng;
        }
        g.running += 1;
        let rec = g.tasks.get_mut(id).map(|r| {
            r.state = TaskState::Running;
            r.clone()
        });
        drop(g);
        if let Some(r) = rec {
            self.emit("task.started", &r);
        }
        true
    }

    /// Records the final state. A task that is already terminal keeps its first outcome.
    pub fn finish(&self, id: &str, state: TaskState, reason: &str) {
        debug_assert!(state.is_terminal());
        let mut g = lock(&self.inner);
        let was_running = match g.tasks.get(id) {
            Some(r) if !r.state.is_terminal() => r.state == TaskState::Running,
            _ => return,
        };
        if was_running {
            g.running -= 1;
        }
        let rec = g.tasks.get_mut(id).map(|r| {
            r.state = state;
            r.reason = reason.to_string();
            r.clone()
        });
        drop(g);
        self.cv.notify_all();
        if let Some(r) = rec {
            self.emit("task.finished", &r);
        }
    }

    /// Names the agent a task runs as (before it starts, so every later event carries it).
    pub fn set_agent(&self, id: &str, agent: &str) {
        if let Some(r) = lock(&self.inner).tasks.get_mut(id) {
            r.agent = agent.to_string();
        }
    }

    pub fn cancel(&self, id: &str) {
        if let Some(c) = lock(&self.inner).cancels.get(id) {
            c.store(true, Ordering::SeqCst);
        }
    }

    pub fn cancel_all(&self) {
        for c in lock(&self.inner).cancels.values() {
            c.store(true, Ordering::SeqCst);
        }
    }

    pub fn get(&self, id: &str) -> Option<TaskRecord> {
        lock(&self.inner).tasks.get(id).cloned()
    }

    pub fn list(&self) -> Vec<TaskRecord> {
        lock(&self.inner).tasks.values().cloned().collect()
    }

    pub fn running(&self) -> usize {
        lock(&self.inner).running
    }
}
