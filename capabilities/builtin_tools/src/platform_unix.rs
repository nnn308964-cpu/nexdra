//! Unix process-group handling for the Shell tool. All `std::os` usage lives in platform_* files.
#![cfg_attr(not(unix), allow(dead_code))]

#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

/// Puts the child in its own process group so the whole tree can be stopped.
#[cfg(unix)]
pub fn configure(cmd: &mut Command) {
    cmd.process_group(0);
}

#[cfg(not(unix))]
pub fn configure(_cmd: &mut Command) {}

/// Whether this is Linux (the only platform with a Bubblewrap sandbox).
pub fn is_linux() -> bool {
    cfg!(target_os = "linux")
}

/// Kills the child's process group (children and grandchildren), then the child itself.
pub fn kill_tree(child: &mut Child) {
    let pid = child.id();
    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", pid)]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    let _ = child.kill();
}
