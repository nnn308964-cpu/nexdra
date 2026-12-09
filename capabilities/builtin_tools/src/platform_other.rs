//! Fallback process handling for non-Unix targets: only the direct child can be stopped.
#![cfg_attr(unix, allow(dead_code))]

use std::process::{Child, Command};

pub fn configure(_cmd: &mut Command) {}

/// Whether this is Linux (the only platform with a Bubblewrap sandbox).
pub fn is_linux() -> bool {
    false
}

pub fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}
