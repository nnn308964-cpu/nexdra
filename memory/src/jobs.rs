//! Background job scheduler for maintenance work (embedding catch-up, compaction, summarisation, migration).
//! Jobs are records in the engine (ns `jobs`), so they survive crashes: a job found `running` at open is put back to
//! `queued` (its attempt already counted) and resumed. States: queued, running, succeeded, failed, cancelled.
//! Failed attempts back off exponentially until `max_attempts`; priority is higher-first, then oldest-first.
use crate::engine::{Engine, EngineError, NewRecord};
use crate::util::now_ms;
use nexdra_kernel::json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub priority: i64,
    pub attempts: u64,
    pub max_attempts: u64,
    pub not_before: u64,
    pub payload: String,
    pub last_error: String,
    pub ver: u64,
}

pub struct Scheduler {
    engine: Arc<Engine>,
}

fn s(b: &Value, k: &str) -> String {
    b.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn n(b: &Value, k: &str) -> i64 {
    b.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
}

fn to_job(r: &crate::engine::Record) -> Job {
    Job {
        id: r.id.clone(),
        kind: s(&r.body, "kind"),
        state: s(&r.body, "state"),
        priority: n(&r.body, "priority"),
        attempts: n(&r.body, "attempts") as u64,
        max_attempts: n(&r.body, "max_attempts") as u64,
        not_before: n(&r.body, "not_before") as u64,
        payload: s(&r.body, "payload"),
        last_error: s(&r.body, "last_error"),
        ver: r.ver,
    }
}

impl Scheduler {
    /// Opens the scheduler and recovers jobs interrupted by a crash. Returns how many were resumed.
    pub fn open(engine: Arc<Engine>) -> Result<(Scheduler, usize), EngineError> {
        let sc = Scheduler { engine };
        let mut resumed = 0;
        for j in sc.list()? {
            if j.state == "running" {
                sc.write(&Job { state: "queued".into(), last_error: "interrupted by a crash; resumed".into(), ..j })?;
                resumed += 1;
            }
        }
        Ok((sc, resumed))
    }

    fn write(&self, j: &Job) -> Result<(), EngineError> {
        let body = Value::obj()
            .with("kind", Value::str(&j.kind))
            .with("state", Value::str(&j.state))
            .with("priority", Value::Num(j.priority as f64))
            .with("attempts", Value::Num(j.attempts as f64))
            .with("max_attempts", Value::Num(j.max_attempts as f64))
            .with("not_before", Value::Num(j.not_before as f64))
            .with("payload", Value::str(&j.payload))
            .with("last_error", Value::str(&j.last_error));
        let mut nr = NewRecord::new("jobs", "job", "scheduler", body).id(&j.id);
        if j.ver > 0 {
            nr = nr.expect(j.ver);
        }
        self.engine.put(nr)?;
        Ok(())
    }

    pub fn submit(&self, kind: &str, payload: &str, priority: i64, max_attempts: u64) -> Result<String, EngineError> {
        let id = format!("job:{:013}:{:04}", now_ms(), crate::util::fnv64(payload.as_bytes(), 3) % 10000);
        self.write(&Job {
            id: id.clone(),
            kind: kind.into(),
            state: "queued".into(),
            priority,
            attempts: 0,
            max_attempts: max_attempts.max(1),
            not_before: 0,
            payload: payload.into(),
            last_error: String::new(),
            ver: 0,
        })?;
        Ok(id)
    }

    pub fn list(&self) -> Result<Vec<Job>, EngineError> {
        let mut out = vec![];
        let mut after: Option<String> = None;
        loop {
            let page = self.engine.in_namespace("jobs", after.as_deref(), 500)?;
            if page.is_empty() {
                return Ok(out);
            }
            after = Some(crate::catalog::key(&["n", "jobs", &page.last().map(|r| r.id.clone()).unwrap_or_default()]));
            let full = page.len() == 500;
            out.extend(page.iter().filter(|r| r.kind == "job").map(to_job));
            if !full {
                return Ok(out);
            }
        }
    }

    pub fn get(&self, id: &str) -> Result<Option<Job>, EngineError> {
        Ok(self.engine.get(id)?.filter(|r| r.kind == "job").map(|r| to_job(&r)))
    }

    pub fn cancel(&self, id: &str) -> Result<bool, EngineError> {
        match self.get(id)? {
            Some(j) if j.state == "queued" => {
                self.write(&Job { state: "cancelled".into(), ..j })?;
                Ok(true)
            }
            _ => Ok(false), // unknown, running or finished jobs are not cancelled here
        }
    }

    /// Runs the best due job with `handler`. Returns the job id and final state, or None when nothing is due.
    pub fn run_next(&self, handler: &dyn Fn(&Job) -> Result<(), String>) -> Result<Option<(String, String)>, EngineError> {
        let now = now_ms();
        let mut due: Vec<Job> = self.list()?.into_iter().filter(|j| j.state == "queued" && j.not_before <= now).collect();
        due.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.id.cmp(&b.id)));
        let Some(j) = due.into_iter().next() else { return Ok(None) };
        let running = Job { state: "running".into(), attempts: j.attempts + 1, ..j.clone() };
        self.write(&running)?;
        let running = self.get(&j.id)?.ok_or_else(|| EngineError::NotFound(j.id.clone()))?;
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(&running))).unwrap_or_else(|_| Err("the job handler panicked".into()));
        let fin = match res {
            Ok(()) => Job { state: "succeeded".into(), last_error: String::new(), ..running },
            Err(e) if running.attempts >= running.max_attempts => Job { state: "failed".into(), last_error: e, ..running },
            Err(e) => {
                let back = 100u64.saturating_mul(1 << running.attempts.min(16));
                Job { state: "queued".into(), last_error: e, not_before: now_ms() + back, ..running }
            }
        };
        let state = fin.state.clone();
        self.write(&fin)?;
        Ok(Some((j.id, state)))
    }
}
