//! Streaming tool executor (spec V1.1). Runs a list of tool calls according to the scheduler's
//! plan and yields results in submission order as soon as each is available, without waiting for
//! later calls. Parallel-safe calls overlap; a failing call that declares `aborts_siblings` cancels
//! its running neighbours and skips everything queued behind it.

use crate::classify::{Classification, ToolScheduler};
use crate::executor::{ExecError, Executor};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Principal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub tool_id: String,
    pub input: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    Queued,
    Executing,
    Completed,
    Yielded,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Finished(Result<Value, ExecError>),
    /// Never started, with the reason (earlier failure or cancellation).
    Skipped(String),
}

pub struct StreamingToolExecutor {
    exec: Arc<Executor>,
    principal: Arc<Principal>,
    scheduler: ToolScheduler,
}

pub struct ResultStream {
    rx: Receiver<(String, Outcome)>,
    status: Arc<Mutex<Vec<CallStatus>>>,
    ids: Vec<String>,
    abort: Arc<AtomicBool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ResultStream {
    /// Next result in submission order; None when every call has been yielded.
    pub fn next_result(&self) -> Option<(String, Outcome)> {
        self.rx.recv().ok()
    }

    pub fn next_result_timeout(&self, d: Duration) -> Option<(String, Outcome)> {
        self.rx.recv_timeout(d).ok()
    }

    pub fn status(&self) -> Vec<(String, CallStatus)> {
        self.ids.iter().cloned().zip(lock(&self.status).iter().copied()).collect()
    }

    /// Cancels running calls and skips queued ones.
    pub fn cancel(&self) {
        self.abort.store(true, Ordering::SeqCst);
    }

    /// A handle other threads can use to cancel this stream (the stream itself cannot be shared).
    pub fn canceller(&self) -> Arc<AtomicBool> {
        self.abort.clone()
    }

    pub fn collect_all(&self) -> Vec<(String, Outcome)> {
        std::iter::from_fn(|| self.next_result()).collect()
    }
}

impl StreamingToolExecutor {
    pub fn new(exec: Arc<Executor>, principal: Arc<Principal>) -> StreamingToolExecutor {
        StreamingToolExecutor { exec, principal, scheduler: ToolScheduler::default() }
    }

    pub fn with_scheduler(mut self, s: ToolScheduler) -> StreamingToolExecutor {
        self.scheduler = s;
        self
    }

    fn classify(&self, tool_id: &str) -> Classification {
        match self.exec.spec_of(tool_id) {
            Some(s) if s.classification.is_consistent() => s.classification,
            // Inconsistent declaration: assume the worst.
            Some(_) => Classification::EXECUTE,
            // Unknown tool: nothing will run, so its failure must not cancel its neighbours.
            None => Classification { aborts_siblings: false, ..Classification::EXECUTE },
        }
    }

    pub fn start(&self, calls: Vec<ToolCall>) -> ResultStream {
        let classes: Vec<Classification> = calls.iter().map(|c| self.classify(&c.tool_id)).collect();
        let plan = self.scheduler.plan(&classes);
        let status = Arc::new(Mutex::new(vec![CallStatus::Queued; calls.len()]));
        let abort = Arc::new(AtomicBool::new(false));
        let ids: Vec<String> = calls.iter().map(|c| c.id.clone()).collect();
        let (tx, rx) = mpsc::channel();
        let (exec, principal) = (self.exec.clone(), self.principal.clone());
        let (st, ab) = (status.clone(), abort.clone());
        thread::spawn(move || {
            let mut failed: Option<String> = None;
            for batch in plan {
                // Spawn the whole batch, then yield in order while later members may still run.
                let mut handles = Vec::new();
                for &i in &batch.calls {
                    if let Some(reason) = skip_reason(&failed, &ab) {
                        handles.push((i, None, reason));
                        continue;
                    }
                    lock(&st)[i] = CallStatus::Executing;
                    let (e, p, c, a) = (exec.clone(), principal.clone(), calls[i].clone(), ab.clone());
                    handles.push((i, Some(thread::spawn(move || e.execute(&p, &c.tool_id, &c.input, Some(a)))), String::new()));
                }
                for (i, h, reason) in handles {
                    let outcome = match h {
                        None => Outcome::Skipped(reason),
                        Some(h) => {
                            let r = h.join().unwrap_or_else(|_| Err(ExecError::Failed("tool thread panicked".into())));
                            if r.is_err() && classes[i].aborts_siblings && failed.is_none() {
                                failed = Some(format!("call '{}' failed", calls[i].id));
                                ab.store(true, Ordering::SeqCst);
                            }
                            Outcome::Finished(r)
                        }
                    };
                    lock(&st)[i] = CallStatus::Completed;
                    let _ = tx.send((calls[i].id.clone(), outcome));
                    lock(&st)[i] = CallStatus::Yielded;
                }
            }
        });
        ResultStream { rx, status, ids, abort }
    }
}

fn skip_reason(failed: &Option<String>, abort: &AtomicBool) -> Option<String> {
    if let Some(f) = failed {
        return Some(format!("aborted: {}", f));
    }
    if abort.load(Ordering::SeqCst) {
        return Some("cancelled".to_string());
    }
    None
}
