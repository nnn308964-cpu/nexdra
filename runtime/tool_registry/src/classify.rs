//! Tool classification and scheduling (spec V1.1).
//!
//! Every tool declares how it behaves; the scheduler turns an ordered list of calls into batches:
//! consecutive parallel-safe calls share a batch, anything exclusive runs alone, and batches run in
//! order. Order of calls is never changed, so a read after a write always sees the write.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    ReadOnly,
    Mutating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    pub effect: Effect,
    /// May run at the same time as other parallel-safe calls.
    pub parallel_safe: bool,
    pub destructive: bool,
    pub idempotent: bool,
    /// When this call fails, calls queued behind it and running with it are aborted.
    pub aborts_siblings: bool,
}

impl Classification {
    pub const READ_ONLY: Classification = Classification { effect: Effect::ReadOnly, parallel_safe: true, destructive: false, idempotent: true, aborts_siblings: false };
    pub const WRITE: Classification = Classification { effect: Effect::Mutating, parallel_safe: false, destructive: false, idempotent: false, aborts_siblings: true };
    /// Arbitrary commands: nothing can be assumed.
    pub const EXECUTE: Classification = Classification { effect: Effect::Mutating, parallel_safe: false, destructive: true, idempotent: false, aborts_siblings: true };

    /// A tool may only be parallel when it cannot change anything.
    pub fn is_consistent(&self) -> bool {
        !(self.parallel_safe && self.effect == Effect::Mutating) && !(self.destructive && self.effect == Effect::ReadOnly)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// Indices into the submitted call list, in submission order.
    pub calls: Vec<usize>,
    pub parallel: bool,
}

pub struct ToolScheduler {
    pub max_parallel: usize,
}

impl Default for ToolScheduler {
    fn default() -> Self {
        ToolScheduler { max_parallel: 4 }
    }
}

impl ToolScheduler {
    pub fn plan(&self, classes: &[Classification]) -> Vec<Batch> {
        let cap = self.max_parallel.max(1);
        let mut out: Vec<Batch> = Vec::new();
        for (i, c) in classes.iter().enumerate() {
            let joinable = c.parallel_safe && c.effect == Effect::ReadOnly;
            match out.last_mut() {
                Some(b) if joinable && b.parallel && b.calls.len() < cap => b.calls.push(i),
                _ => out.push(Batch { calls: vec![i], parallel: joinable }),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Classification = Classification::READ_ONLY;
    const W: Classification = Classification::WRITE;
    const X: Classification = Classification::EXECUTE;

    /// The worked example of the design: [read a, read b, write c, read d, shell "cargo build"].
    #[test]
    fn worked_example_produces_four_batches() {
        let plan = ToolScheduler::default().plan(&[R, R, W, R, X]);
        assert_eq!(
            plan,
            vec![Batch { calls: vec![0, 1], parallel: true }, Batch { calls: vec![2], parallel: false }, Batch { calls: vec![3], parallel: true }, Batch { calls: vec![4], parallel: false },]
        );
    }

    #[test]
    fn reads_never_move_across_a_write() {
        let plan = ToolScheduler::default().plan(&[R, W, R]);
        assert_eq!(plan.len(), 3);
    }

    #[test]
    fn parallel_batches_are_capped() {
        let plan = ToolScheduler { max_parallel: 2 }.plan(&[R, R, R, R, R]);
        let sizes: Vec<usize> = plan.iter().map(|b| b.calls.len()).collect();
        assert_eq!(sizes, vec![2, 2, 1]);
    }

    #[test]
    fn empty_and_all_exclusive() {
        assert!(ToolScheduler::default().plan(&[]).is_empty());
        assert_eq!(ToolScheduler::default().plan(&[W, X, W]).len(), 3);
    }

    #[test]
    fn inconsistent_declarations_are_detected() {
        assert!(R.is_consistent() && W.is_consistent() && X.is_consistent());
        assert!(!Classification { parallel_safe: true, ..W }.is_consistent());
        assert!(!Classification { destructive: true, ..R }.is_consistent());
    }

    #[test]
    fn a_mutating_call_is_never_joined_even_if_declared_parallel() {
        let bad = Classification { parallel_safe: true, ..W };
        let plan = ToolScheduler::default().plan(&[R, bad, R]);
        assert_eq!(plan.len(), 3, "scheduler must not trust an inconsistent declaration");
    }
}
