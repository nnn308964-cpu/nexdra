//! Fallback process handling for non-Unix targets: only the direct child can be stopped.
#![cfg_attr(unix, allow(dead_code))]

use std::process::{Child, Command};

pub fn configure(_cmd: &mut Command) {}

pub fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}
