//! Recovery tool. Deliberately independent of Python, Node and the model layer: it only needs the
//! state directory. Opening the state repairs a torn log tail; the report says what was repaired.
//! It never resumes a session (not supported) and never deletes anything.

use nexdra_host::{inspect_session, list_sessions, recovery_report};
use nexdra_kernel::json;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let state = match a.get(1) {
        Some(s) => PathBuf::from(s),
        None => match nexdra_kernel::paths::resolve(None, &nexdra_kernel::paths::Snapshot::capture()) {
            Ok(p) => p.root,
            Err(e) => {
                eprintln!("error: {}", e);
                return ExitCode::from(2);
            }
        },
    };
    let r = match a.first().map(|s| s.as_str()) {
        Some("report") => recovery_report(&state),
        Some("sessions") => list_sessions(&state, false),
        Some("session") => match a.get(2) {
            Some(id) => inspect_session(&state, id, false),
            None => Err("usage: nexdra-recover session <state-dir> <session-id>".into()),
        },
        _ => Err("usage: nexdra-recover report|sessions <state-dir> | session <state-dir> <id>".into()),
    };
    match r {
        Ok(v) => {
            println!("{}", json::to_string(&v));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {}", e);
            ExitCode::from(1)
        }
    }
}
