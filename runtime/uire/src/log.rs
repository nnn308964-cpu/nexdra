//! Intent events (`intent.*`): references and metadata only, written to a bounded, pruned per-conversation file.
//! Never contains credentials; the request text is stored truncated and only when the caller asks for it.

use nexdra_kernel::json::Value;
use nexdra_kernel::tracelog;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(1);

/// A correlation id linking the request, interpretation, routing, authorization and execution events.
pub fn correlation_id() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("cor-{:x}-{:x}", t, SEQ.fetch_add(1, Ordering::Relaxed))
}

pub fn dir(state: &Path) -> PathBuf {
    state.join("intent")
}

pub fn file(state: &Path, conversation: &str) -> PathBuf {
    tracelog::file_for(&dir(state), conversation)
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn record(state: &Path, conversation: &str, correlation: &str, event: &str, data: Value) {
    let line = Value::obj().with("ts", Value::Num(now() as f64)).with("correlation_id", Value::str(correlation)).with("event", Value::str(event)).with("data", data);
    let _ = tracelog::append(&file(state, conversation), &line, 400, 400_000);
}

pub fn prune(state: &Path) {
    tracelog::prune(&dir(state), 14 * 86_400, 40);
}

pub fn read(state: &Path, conversation: &str) -> Vec<Value> {
    tracelog::read(&file(state, conversation))
}
