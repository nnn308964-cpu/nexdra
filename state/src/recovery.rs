//! Durable state directory and recovery: event log + snapshots under one root.

use crate::event_log::{EventLog, OpenReport};
use crate::snapshot::{Loaded, SnapshotStore};
use nexdra_kernel::event::Event;
use nexdra_kernel::json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct StateDir {
    pub log: Arc<EventLog>,
    pub snapshots: SnapshotStore,
    pub open_report: OpenReport,
}

#[derive(Debug)]
pub struct Recovery {
    pub snapshot: Option<Loaded>,
    /// Events logged after the snapshot, to be applied by the owner of the state.
    pub events_since: Vec<(u64, Event)>,
    pub open_report: OpenReport,
}

impl StateDir {
    pub fn open(root: &Path, segment_limit: u64) -> Result<StateDir, String> {
        let (log, open_report) = EventLog::open(&root.join("event_log"), segment_limit).map_err(|e| e.to_string())?;
        Ok(StateDir { log: Arc::new(log), snapshots: SnapshotStore::open(&root.join("snapshots"), 5)?, open_report })
    }

    /// Syncs the log, then writes a snapshot tied to the current log position.
    pub fn checkpoint(&self, name: &str, data: &Value) -> Result<PathBuf, String> {
        self.log.sync().map_err(|e| e.to_string())?;
        self.snapshots.save(name, self.log.last_seq(), data)
    }

    pub fn recover(&self, name: &str) -> Result<Recovery, String> {
        let snapshot = self.snapshots.load_latest(name)?;
        let from = snapshot.as_ref().map(|s| s.log_seq + 1).unwrap_or(1);
        let events_since = self.log.replay(from).map_err(|e| e.to_string())?;
        Ok(Recovery { snapshot, events_since, open_report: self.open_report.clone() })
    }
}
