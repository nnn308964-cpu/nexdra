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

/// The operating system as the sandbox code names it.
pub fn os_name() -> &'static str {
    if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "android") {
        "android"
    } else {
        "other"
    }
}

/// Kills the child's process group (children and grandchildren), then the child itself.
pub fn kill_tree(child: &mut Child) {
    let pid = child.id();
    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", pid)]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    let _ = child.kill();
}
