//! The loop's view of a model: JSON in, JSON out, same shape as the Python intelligence module's
//! `generate` method. The loop knows nothing about providers.

use nexdra_kernel::json::Value;
use nexdra_kernel::process::{CallError, ModuleProcess};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Opaque continuation data the provider adapter needs echoed back with this call (for Gemini, the thought signature).
    /// The harness never reads or alters it: it is stored with the call in the transcript and returned as it came.
    pub provider_meta: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelReply {
    pub text: String,
    pub tool_calls: Vec<ToolCallRequest>,
    pub finish_reason: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// The part of `input_tokens` the provider served from its prompt cache (a classification of input, not extra tokens).
    pub cached_tokens: Option<u64>,
    /// A short summary of the model's reasoning, only when the provider supplied one. Never the raw chain of thought.
    pub reasoning_summary: Option<String>,
    pub model: String,
    pub model_changed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelError {
    pub message: String,
    /// True when trying the same request again may succeed.
    pub retryable: bool,
}

pub trait ModelClient: Send + Sync {
    fn generate(&self, requirements: &Value, request: &Value, cancel: &Arc<AtomicBool>) -> Result<ModelReply, ModelError>;

    /// Tokens used by host-internal calls (for example model-assisted capability ranking) since the last call of this
    /// method, as `(input, output)`. The agent loop adds them to the run's totals so they count against
    /// `max_total_tokens` and appear in the run summary. Default: none.
    fn take_side_usage(&self) -> (u64, u64) {
        (0, 0)
    }
}

pub fn parse_reply(v: &Value) -> Result<ModelReply, String> {
    let mut calls = Vec::new();
    for t in v.get("tool_calls").and_then(|c| c.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
        let name = t.get("name").and_then(|n| n.as_str()).ok_or("tool call without name")?;
        let args = t.get("arguments").cloned().unwrap_or_else(Value::obj);
        calls.push(ToolCallRequest {
            id: t.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string(),
            name: name.to_string(),
            arguments: args,
            provider_meta: t.get("provider_meta").filter(|m| m.as_object().is_some()).cloned(),
        });
    }
    let usage = v.get("usage");
    let tok = |k: &str| usage.and_then(|u| u.get(k)).and_then(|n| n.as_i64()).map(|n| n.max(0) as u64);
    Ok(ModelReply {
        text: v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        tool_calls: calls,
        finish_reason: v.get("finish_reason").and_then(|f| f.as_str()).unwrap_or("stop").to_string(),
        input_tokens: tok("input_tokens"),
        output_tokens: tok("output_tokens"),
        cached_tokens: tok("cached_input_tokens"),
        reasoning_summary: v.get("reasoning_summary").and_then(|t| t.as_str()).map(|t| t.trim().chars().take(600).collect::<String>()).filter(|t| !t.is_empty()),
        model: v.get("model").and_then(|m| m.as_str()).unwrap_or("").to_string(),
        model_changed: v.get("model_changed").and_then(|b| b.as_bool()).unwrap_or(false),
    })
}

/// Talks to the Python intelligence module over protocol v1. A call cannot be interrupted once
/// sent (protocol v1 has no cancel message); `timeout` bounds it.
pub struct ModuleModelClient {
    process: Mutex<ModuleProcess>,
    timeout: Duration,
    sink: Mutex<Option<DeltaSink>>,
    /// Network settings from the person's configuration (None: the module's built-in defaults and the plain timeout).
    network: Mutex<Option<NetworkTuning>>,
    side_usage: Mutex<(u64, u64)>,
}

/// How long to wait for silence, and the options sent to the module (see `host::userconfig::Network`).
#[derive(Debug, Clone)]
pub struct NetworkTuning {
    pub idle: Duration,
    pub retries_same: u64,
    pub params: Value,
}

/// Live model output. Deltas contain model text, so they go to the person's screen only: never to the
/// event bus or the durable log.
#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    Text(String),
    /// The stream failed after text was shown; discard what was shown, a retry or fallback follows.
    Reset,
    /// The module received `chunks` more stream lines (a heartbeat, at most twice a second); no text.
    Progress(u64),
    /// A short, human-readable line from the module ("connection lost, continuing from where it stopped").
    Notice(String),
}

pub type DeltaSink = Arc<dyn Fn(Delta) + Send + Sync>;

impl ModuleModelClient {
    pub fn new(process: ModuleProcess, timeout: Duration) -> ModuleModelClient {
        ModuleModelClient { process: Mutex::new(process), timeout, sink: Mutex::new(None), network: Mutex::new(None), side_usage: Mutex::new((0, 0)) }
    }

    /// Turns on streaming: requests carry `stream: true` and deltas are passed to `sink` as they arrive.
    pub fn set_delta_sink(&self, sink: Option<DeltaSink>) {
        *self.sink.lock().unwrap_or_else(|e| e.into_inner()) = sink;
    }

    pub fn set_network(&self, tuning: Option<NetworkTuning>) {
        *self.network.lock().unwrap_or_else(|e| e.into_inner()) = tuning;
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        self.process.lock().unwrap_or_else(|e| e.into_inner()).request(method, params, self.timeout)
    }

    pub fn into_process(self) -> ModuleProcess {
        self.process.into_inner().unwrap_or_else(|e| e.into_inner())
    }
}

impl ModelClient for ModuleModelClient {
    fn take_side_usage(&self) -> (u64, u64) {
        std::mem::take(&mut *self.side_usage.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn generate(&self, requirements: &Value, request: &Value, cancel: &Arc<AtomicBool>) -> Result<ModelReply, ModelError> {
        // `quiet: true` marks a host-internal call (capability ranking): its text must not stream to the person's screen.
        let quiet = request.get("quiet").and_then(|q| q.as_bool()).unwrap_or(false);
        let request = &if quiet {
            let mut o = Value::obj();
            if let Some(m) = request.as_object() {
                for (k, v) in m.iter().filter(|(k, _)| k.as_str() != "quiet") {
                    o = o.with(k, v.clone());
                }
            }
            o
        } else {
            request.clone()
        };
        let sink = if quiet { None } else { self.sink.lock().unwrap_or_else(|e| e.into_inner()).clone() };
        let request = if sink.is_some() { request.clone().with("stream", Value::Bool(true)) } else { request.clone() };
        let tuning = self.network.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let request = match &tuning {
            Some(t) => request.with("timeout", Value::Num(t.idle.as_secs().max(1) as f64)),
            None => request,
        };
        let mut params = Value::obj().with("requirements", requirements.clone()).with("request", request);
        if let Some(t) = &tuning {
            params = params.with("network", t.params.clone());
        }
        let mut guard = self.process.lock().unwrap_or_else(|e| e.into_inner());
        // The hook also runs ~10x per second while waiting: a cancelled session must not sit in a model call.
        let mut hook = |n: Option<(&str, &Value)>| -> bool {
            match n {
                Some(("model.delta", p)) => {
                    if let (Some(sink), Some(t)) = (&sink, p.get("text").and_then(|t| t.as_str())) {
                        sink(Delta::Text(t.to_string()));
                    }
                    !cancel.load(std::sync::atomic::Ordering::SeqCst)
                }
                Some(("model.reset", _)) => {
                    if let Some(sink) = &sink {
                        sink(Delta::Reset);
                    }
                    true
                }
                Some(("model.progress", p)) => {
                    if let Some(sink) = &sink {
                        sink(Delta::Progress(p.get("chunks").and_then(|c| c.as_i64()).unwrap_or(0).max(0) as u64));
                    }
                    !cancel.load(std::sync::atomic::Ordering::SeqCst)
                }
                Some(("model.notice", p)) => {
                    if let (Some(sink), Some(t)) = (&sink, p.get("text").and_then(|t| t.as_str())) {
                        sink(Delta::Notice(t.chars().take(300).collect()));
                    }
                    true
                }
                Some(_) => true,
                None => !cancel.load(std::sync::atomic::Ordering::SeqCst),
            }
        };
        // With tuning, the wait is for SILENCE (every module notification resets it); the guard value is the
        // longest a healthy-but-slow call can take: the module's own retries, each bounded by `idle`, plus slack.
        let result = match &tuning {
            Some(t) => guard.request_idle("generate", params, t.idle * (t.retries_same as u32 + 3) + Duration::from_secs(30), &mut hook),
            None => guard.request_with("generate", params, self.timeout, &mut hook),
        };
        drop(guard);
        match result {
            Ok(v) => {
                let reply = parse_reply(&v).map_err(|m| ModelError { message: format!("bad model reply: {}", m), retryable: false })?;
                if quiet {
                    let mut g = self.side_usage.lock().unwrap_or_else(|e| e.into_inner());
                    g.0 += reply.input_tokens.unwrap_or(0);
                    g.1 += reply.output_tokens.unwrap_or(0);
                }
                Ok(reply)
            }
            Err(CallError::Aborted) => Err(ModelError { message: "cancelled; the model module was stopped".into(), retryable: false }),
            Err(CallError::Timeout) => Err(ModelError { message: "model call timed out".into(), retryable: true }),
            Err(e) => Err(ModelError { message: e.to_string(), retryable: false }),
        }
    }
}
