//! The Resource Broker: the trusted execution boundary for RAL. Authorization has ALREADY happened in the Executor
//! (Rules Engine + ACS) before a capability tool reaches the broker; the broker still re-checks everything that can have
//! changed since (revocation, status, specification, adapter) so a stale loaded handle can never run.

use crate::adapter::{AdapterError, AdapterRegistry};
use crate::model::{clean, Status};
use crate::registry::Registry;
use crate::secrets::{redact, SecretStore};
use nexdra_kernel::json::{self, Value};
use nexdra_tool_runtime::schema;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing was started (a gate refused it).
    Refused,
    /// The adapter reported a failure.
    Failed,
    /// The adapter reported completion and its output passed validation. NOT proof the external effect is real.
    Completed,
    /// Started, but no definite answer (timeout): the effect may or may not have happened. Never retried.
    Unknown,
    Cancelled,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Refused => "refused",
            Outcome::Failed => "failed",
            Outcome::Completed => "completed",
            Outcome::Unknown => "unknown",
            Outcome::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpResult {
    pub outcome: Outcome,
    pub stage: String,
    pub output: Option<Value>,
    pub error: Option<String>,
    pub started: bool,
    pub idempotent: Option<bool>,
    /// Always false unless a verification step independently confirmed the external result (none exists yet).
    pub verified: bool,
    pub correlation_id: String,
}

impl OpResult {
    pub fn to_json(&self) -> Value {
        Value::obj()
            .with("outcome", Value::str(self.outcome.name()))
            .with("stage", Value::str(&self.stage))
            .with("started", Value::Bool(self.started))
            .with("external_result_verified", Value::Bool(self.verified))
            .with("correlation_id", Value::str(&self.correlation_id))
            .with("idempotent", self.idempotent.map(Value::Bool).unwrap_or(Value::Null))
            .with("output", self.output.clone().unwrap_or(Value::Null))
            .with("error", self.error.as_ref().map(|e| Value::str(e)).unwrap_or(Value::Null))
    }
}

pub struct Broker {
    pub registry: Arc<Mutex<Registry>>,
    pub adapters: Arc<Mutex<AdapterRegistry>>,
    pub secrets: Arc<dyn SecretStore>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Broker {
    pub fn new(registry: Arc<Mutex<Registry>>, adapters: Arc<Mutex<AdapterRegistry>>, secrets: Arc<dyn SecretStore>) -> Broker {
        Broker { registry, adapters, secrets }
    }

    fn refuse(&self, rid: &str, cor: &str, stage: &str, why: &str) -> OpResult {
        lock(&self.registry).audit("resource.operation.failed", rid, &format!("{} refused at {}: {}", cor, stage, why));
        OpResult { outcome: Outcome::Refused, stage: stage.into(), output: None, error: Some(clean(why, 300)), started: false, idempotent: None, verified: false, correlation_id: cor.into() }
    }

    pub fn execute(&self, rid: &str, capability: &str, input: &Value, correlation_id: &str, cancel: Arc<AtomicBool>, deadline: Option<Duration>) -> OpResult {
        let cor = correlation_id;
        // 2-4: resource, activation, specification
        let (res, spec) = {
            let reg = lock(&self.registry);
            let Some(r) = reg.get(rid).cloned() else {
                drop(reg);
                return self.refuse(rid, cor, "resolve", "the resource no longer exists");
            };
            let s = reg.spec(rid).cloned();
            (r, s)
        };
        if res.status != Status::Active {
            return self.refuse(rid, cor, "status", &format!("the resource is {} ({}); no call is allowed", res.status.name(), res.status_reason));
        }
        let Some(spec) = spec else { return self.refuse(rid, cor, "specification", "no usage specification") };
        if spec.validation != "validated" || !spec.user_reviewed {
            return self.refuse(rid, cor, "specification", "the usage specification is not validated and reviewed");
        }
        let Some(cap) = spec.cap(capability) else { return self.refuse(rid, cor, "capability", &format!("`{}` is not a capability of this resource's specification", clean(capability, 40))) };
        // 5: adapter
        let Some(aid) = res.adapter.clone() else { return self.refuse(rid, cor, "adapter", "no adapter is resolved") };
        let (adapter, manifest) = {
            let a = lock(&self.adapters);
            match (a.get(&aid), a.manifest(&aid)) {
                (Some(ad), Some(m)) => (ad, m),
                _ => {
                    drop(a);
                    return self.refuse(rid, cor, "adapter", &format!("adapter `{}` is not loaded or is disabled", aid));
                }
            }
        };
        let Some(op) = manifest.op(capability).cloned() else { return self.refuse(rid, cor, "adapter", "the adapter has no such operation") };
        // 6: inputs (the specification's schema AND the adapter's schema)
        if let Err(e) = schema::validate(&cap.input_schema, input).and_then(|_| schema::validate(&op.input_schema, input)) {
            return self.refuse(rid, cor, "input", &format!("input rejected: {}", e));
        }
        // 10: secret, acquired internally; only the adapter ever receives it
        let secret = match &res.secret_alias {
            Some(a) => match self.secrets.get(a) {
                Some(s) => Some(s),
                None => return self.refuse(rid, cor, "credential", &format!("credential `{}` is missing or was revoked", a)),
            },
            None if res.auth_method != "none" => return self.refuse(rid, cor, "credential", "this resource needs a credential and none is attached"),
            None => None,
        };
        lock(&self.registry).audit("resource.operation.started", rid, &format!("{} {}", cor, capability));
        let limit = Duration::from_millis(manifest.timeout_ms).min(deadline.unwrap_or(Duration::from_secs(3600)));
        let until = Instant::now() + limit;
        // 11: execute on a worker so the broker can enforce the deadline even if the adapter ignores it
        let (tx, rx) = mpsc::channel();
        let (input_c, cancel_c, sec_c, op_id) = (input.clone(), cancel.clone(), secret.clone(), capability.to_string());
        std::thread::spawn(move || {
            let _ = tx.send(adapter.execute(&op_id, &input_c, sec_c.as_ref(), until, &cancel_c));
        });
        let secs: Vec<&crate::secrets::Secret> = secret.iter().collect();
        let mk = |outcome: Outcome, stage: &str, output: Option<Value>, error: Option<String>| OpResult {
            outcome,
            stage: stage.into(),
            output,
            error: error.map(|e| clean(&redact(&e, &secs), 300)),
            started: true,
            idempotent: Some(op.idempotent),
            verified: false,
            correlation_id: cor.into(),
        };
        let result = match rx.recv_timeout(limit) {
            Err(_) => {
                cancel.store(true, Ordering::SeqCst);
                mk(Outcome::Unknown, "execute", None, Some(format!("no answer within {} ms: the operation may or may not have taken effect, and it was NOT retried", limit.as_millis())))
            }
            Ok(Err(AdapterError::Timeout)) => {
                mk(Outcome::Unknown, "execute", None, Some("the adapter reported a timeout: the operation may or may not have taken effect, and it was NOT retried".into()))
            }
            Ok(Err(AdapterError::Cancelled)) => mk(Outcome::Cancelled, "execute", None, Some("cancelled".into())),
            Ok(Err(AdapterError::Failed(m))) => mk(Outcome::Failed, "execute", None, Some(m)),
            Ok(Ok(out)) => {
                // 12-13: output validation, size bound, secret redaction
                let text = json::to_string(&out);
                if text.len() > MAX_OUTPUT_BYTES {
                    mk(Outcome::Failed, "output", None, Some(format!("the adapter returned more than {} bytes; the output was discarded", MAX_OUTPUT_BYTES)))
                } else if let Err(e) = schema::validate(&op.output_schema, &out).and_then(|_| schema::validate(&cap.output_schema, &out)) {
                    mk(Outcome::Failed, "output", None, Some(format!("the adapter returned an invalid response ({}); it is not reported as a success", e)))
                } else {
                    let clean_text = redact(&text, &secs);
                    let value = if clean_text == text { out } else { json::parse(&clean_text).unwrap_or_else(|_| Value::str(&clean_text)) };
                    mk(Outcome::Completed, "done", Some(value), None)
                }
            }
        };
        let ev = match result.outcome {
            Outcome::Completed => "resource.operation.completed",
            _ => "resource.operation.failed",
        };
        lock(&self.registry).audit(ev, rid, &format!("{} {} -> {}", cor, capability, result.outcome.name()));
        result
    }
}
