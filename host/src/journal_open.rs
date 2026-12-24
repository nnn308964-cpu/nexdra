//! Opening the request journal of `nexdra-host serve` so that it can never be written by two hosts and never locks the host out.
//!
//! * One writer. The journal numbers its records itself, so two hosts appending to one file interleave their numbers and the
//!   next start refuses the file ("sequence goes backwards"). `serve` therefore holds `SERVE.LOCK` for as long as it runs. A host
//!   that finds it held (the web interface and the terminal interface each start one host on the same state folder) keeps its own
//!   journal, `requests-PID.journal`, which is removed when it ends cleanly; it has no crash recovery of its own.
//! * No permanent lock-out. A journal that cannot be read (damaged, written by two hosts before this rule existed) is moved aside as
//!   `requests.journal.corrupt-SECONDS`, kept for inspection, and a new one is started. The journal holds request ids and states
//!   only (never a prompt), so what is lost is the recovery notice for requests that were in flight.

use crate::lock::StateLock;
use nexdra_request_runtime::journal::{FileStorage, Journal, JournalError, Recovery};
use std::path::{Path, PathBuf};

/// Holds the serve lock and removes a private journal when the host ends.
pub struct JournalGuard {
    _lock: Option<StateLock>,
    private: Option<PathBuf>,
}

impl Drop for JournalGuard {
    fn drop(&mut self) {
        if let Some(p) = &self.private {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub struct Opened {
    pub journal: Journal<FileStorage>,
    pub recovery: Recovery,
    /// Things the person must be told (shown as host errors/notices); empty on the ordinary path.
    pub notices: Vec<String>,
    pub guard: JournalGuard,
}

fn open_file(path: &Path) -> Result<(Journal<FileStorage>, Recovery), JournalError> {
    let storage = FileStorage::open(path).map_err(|e| JournalError::Io(e.to_string()))?;
    Journal::open(storage)
}

pub fn open(state: &Path) -> Result<Opened, String> {
    let mut notices = vec![];
    let (lock, path, private) = match StateLock::acquire_named(state, "SERVE.LOCK") {
        Ok(l) => (Some(l), state.join("requests.journal"), None),
        Err(why) => {
            let p = state.join(format!("requests-{}.journal", std::process::id()));
            notices.push(format!(
                "another nexdra host is already serving this state folder ({}). This host keeps its own request journal, so a request of this host that is cut off by a crash is not recovered on the next start",
                why
            ));
            (None, p.clone(), Some(p))
        }
    };
    let first = open_file(&path);
    let (journal, recovery) = match first {
        Ok(v) => v,
        Err(JournalError::Corrupt { line, why }) => {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "requests.journal".into());
            let aside = path.with_file_name(format!("{}.corrupt-{}", name, stamp));
            std::fs::rename(&path, &aside).map_err(|e| format!("request journal: damaged at line {} ({}) and could not be set aside: {}", line, why, e))?;
            notices.push(format!(
                "the request journal was damaged at line {} ({}); it was moved to {} and a new one was started. Requests that were running when it was damaged are not recovered",
                line,
                why,
                aside.display()
            ));
            open_file(&path).map_err(|e| format!("request journal: {:?}", e))?
        }
        Err(e) => return Err(format!("request journal: {:?}", e)),
    };
    Ok(Opened { journal, recovery, notices, guard: JournalGuard { _lock: lock, private } })
}
