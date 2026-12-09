//! Fallback process handling for non-Unix targets: only the direct child can be stopped.
#![cfg_attr(unix, allow(dead_code))]

use std::process::{Child, Command};

pub fn configure(_cmd: &mut Command) {}

/// The operating system as the sandbox code names it.
pub fn os_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "other"
    }
}

pub fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}

/// Whether a process with this id exists (`tasklist` on Windows); None when it cannot be told.
pub fn pid_alive(pid: u32) -> Option<bool> {
    if !cfg!(windows) {
        return None;
    }
    let out = Command::new("tasklist").args(["/FI", &format!("PID eq {}", pid), "/NH", "/FO", "CSV"]).stdin(std::process::Stdio::null()).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).contains(&format!("\"{}\"", pid)))
}
