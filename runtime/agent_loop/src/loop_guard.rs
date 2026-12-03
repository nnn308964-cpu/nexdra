//! Non-progress guard: stops the same call from being repeated when nothing changed, without blocking legitimate
//! repeated work (reading many different files, reading a file again after something was written).
//!
//! A call is identified by tool and arguments. It is "not progressing" when the same call returned the same result
//! `MAX_NO_PROGRESS` times in a row and no state-changing call ran in between. Argument identity, result and state
//! decide, never the tool name alone.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// The same call with the same result this many times (and no state change in between) is not run again.
pub const MAX_NO_PROGRESS: u32 = 3;

#[derive(Debug, Default)]
pub struct LoopGuard {
    /// Bumped by every state-changing call: it is the "something actually changed" evidence.
    epoch: u64,
    /// call key -> (epoch of the last observation, fingerprint of its result, how many identical in a row)
    seen: HashMap<String, (u64, u64, u32)>,
}

fn fingerprint(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl LoopGuard {
    pub fn new() -> LoopGuard {
        LoopGuard::default()
    }

    /// The reason to refuse this call, or None when it may run.
    pub fn check(&self, tool: &str, call_key: &str) -> Option<String> {
        match self.seen.get(call_key) {
            Some((epoch, _, n)) if *epoch == self.epoch && *n >= MAX_NO_PROGRESS => Some(format!(
                "'{}' was already called {} times with these exact arguments and returned the same result each time, and nothing changed since. Repeating it cannot give new information. next: use the result you already have, change the arguments or the tool, or tell the person what is blocking you.",
                tool, n
            )),
            _ => None,
        }
    }

    /// Records what a call returned. `mutating` is true for a call that can change state (files, processes, settings).
    pub fn record(&mut self, call_key: &str, result: &str, mutating: bool) {
        if mutating {
            self.epoch += 1;
        }
        let fp = fingerprint(result);
        let epoch = self.epoch;
        let entry = self.seen.entry(call_key.to_string()).or_insert((epoch, fp, 0));
        if entry.0 == epoch && entry.1 == fp {
            entry.2 += 1;
        } else {
            *entry = (epoch, fp, 1);
        }
        if self.seen.len() > 2000 {
            self.seen.retain(|_, v| v.0 == epoch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_reads_are_never_blocked() {
        let mut g = LoopGuard::new();
        for f in ["a", "b", "c", "d", "e"] {
            let key = format!("read|{f}");
            assert!(g.check("read", &key).is_none());
            g.record(&key, &format!("content of {f}"), false);
        }
    }

    #[test]
    fn the_same_call_with_the_same_result_is_blocked_after_three_times() {
        let mut g = LoopGuard::new();
        for _ in 0..MAX_NO_PROGRESS {
            assert!(g.check("discover", "discover|x").is_none());
            g.record("discover|x", "already_loaded", false);
        }
        assert!(g.check("discover", "discover|x").unwrap().contains("nothing changed"));
    }

    #[test]
    fn a_state_change_or_a_different_result_is_progress() {
        let mut g = LoopGuard::new();
        for _ in 0..MAX_NO_PROGRESS {
            g.record("read|f", "v1", false);
        }
        assert!(g.check("read", "read|f").is_some());
        g.record("write|f", "ok", true); // something changed: reading again is legitimate
        assert!(g.check("read", "read|f").is_none());
        for _ in 0..MAX_NO_PROGRESS {
            g.record("poll|j", "running", false);
        }
        g.record("poll|j", "done", false); // a different result is new information
        assert!(g.check("poll", "poll|j").is_none());
    }
}
