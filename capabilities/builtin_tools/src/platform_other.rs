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
