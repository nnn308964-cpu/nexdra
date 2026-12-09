//! Layer 6: durable state. File based and replaceable; no database, no vector store (spec part XIII).

pub mod context;
pub mod ctxintel;
pub mod ctxrender;
pub mod event_log;
pub mod labels;
pub mod recovery;
pub mod scrub;
pub mod snapshot;

use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
