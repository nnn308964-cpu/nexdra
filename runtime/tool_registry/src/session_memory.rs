//! Session Tool Reference Memory: exactly ten lightweight tool-reference slots per conversation session.
//!
//! The memory stores references only (canonical tool id, short purpose, argument signature, schema fingerprint,
//! counters). The `Catalog` stays the authority for definitions, schemas and permissions: evicting or clearing a
//! reference never unloads a tool, and a miss here must be followed by a registry lookup before any discovery.
//!
//! Replacement is LFU (lowest use count) with LRU (oldest last use) as the tie-breaker among the lowest counts.
//! Counters change only on a real dispatch, once per invocation id (duplicate event delivery is ignored).

use std::collections::{HashSet, VecDeque};

/// The number of reference slots of one session. Not a limit on how many tools can be used.
pub const SLOTS: usize = 10;
/// How many recent invocation ids are remembered for idempotency.
const SEEN_LIMIT: usize = 4096;

/// What is remembered about one tool: no schema, no description text, no arguments, no results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefMeta {
    pub tool_id: String,
    pub name: String,
    /// Very short purpose (one line).
    pub purpose: String,
    /// Compact argument signature, e.g. `path, content`.
    pub signature: String,
    /// Fingerprint of the registry schema this reference was made from.
    pub schema_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRef {
    pub slot: usize,
    pub meta: RefMeta,
    pub available: bool,
    /// Actual dispatch attempts through this reference.
    pub uses: u64,
    /// Logical clock value of the last use (or of the registration, before the first use).
    pub last_used: u64,
    /// Outcome of the latest dispatch, when known.
    pub last_ok: Option<bool>,
}

impl ToolRef {
    /// The stable session reference id, `T01` .. `T10`.
    pub fn ref_id(&self) -> String {
        format!("T{:02}", self.slot + 1)
    }
}

/// A reference as saved between requests of one conversation: the reference plus its counters. Contains no schema,
/// arguments or results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRef {
    pub meta: RefMeta,
    pub uses: u64,
    pub last_used: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    /// Lookups that were answered from the memory and so needed no discovery.
    pub discovery_avoided: u64,
}

/// The outcome of `register`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub ref_id: String,
    /// The tool id whose reference was evicted to make room (the tool itself stays registered).
    pub evicted: Option<String>,
    /// False when the tool already had a slot (its metadata was refreshed, no new slot was taken).
    pub inserted: bool,
}

#[derive(Debug)]
pub struct SessionToolMemory {
    slots: Vec<Option<ToolRef>>,
    clock: u64,
    stats: Stats,
    seen: HashSet<String>,
    seen_order: VecDeque<String>,
}

impl Default for SessionToolMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionToolMemory {
    pub fn new() -> SessionToolMemory {
        SessionToolMemory { slots: vec![None; SLOTS], clock: 0, stats: Stats::default(), seen: HashSet::new(), seen_order: VecDeque::new() }
    }

    pub fn capacity(&self) -> usize {
        SLOTS
    }

    pub fn occupied(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn slot_of(&self, tool_id: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.as_ref().is_some_and(|r| r.meta.tool_id == tool_id))
    }

    /// The slot to give up: lowest use count first (LFU), the oldest last use among those (LRU).
    fn victim(&self) -> Option<usize> {
        self.slots.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|r| (i, r.uses, r.last_used))).min_by_key(|&(_, uses, last)| (uses, last)).map(|(i, _, _)| i)
    }

    /// Looks a reference up by canonical tool id or by session reference id (`T01`). Counts a hit or a miss.
    /// A miss is not a reason to discover: the caller must check the registry first.
    pub fn lookup(&mut self, key: &str) -> Option<&ToolRef> {
        let found = self.slots.iter().position(|s| s.as_ref().is_some_and(|r| r.meta.tool_id == key || r.ref_id() == key));
        match found {
            Some(i) => {
                self.stats.hits += 1;
                self.stats.discovery_avoided += 1;
                self.slots[i].as_ref()
            }
            None => {
                self.stats.misses += 1;
                None
            }
        }
    }

    /// Registers a reference after a successful resolution. One tool id occupies at most one slot. When all ten
    /// slots are taken, the LFU entry (LRU among ties) is evicted. The counter of a new entry starts at zero.
    pub fn register(&mut self, meta: RefMeta) -> Registered {
        if let Some(i) = self.slot_of(&meta.tool_id) {
            if let Some(r) = self.slots[i].as_mut() {
                r.meta = meta;
                r.available = true;
                return Registered { ref_id: r.ref_id(), evicted: None, inserted: false };
            }
        }
        let now = self.tick();
        let (slot, evicted) = match self.slots.iter().position(|s| s.is_none()) {
            Some(free) => (free, None),
            None => {
                // All slots are occupied, so a victim always exists.
                let v = self.victim().unwrap_or(0);
                let gone = self.slots[v].take().map(|r| r.meta.tool_id);
                self.stats.evictions += 1;
                (v, gone)
            }
        };
        let r = ToolRef { slot, meta, available: true, uses: 0, last_used: now, last_ok: None };
        let ref_id = r.ref_id();
        self.slots[slot] = Some(r);
        Registered { ref_id, evicted, inserted: true }
    }

    /// Counts one actual dispatch of `tool_id`, once per `invocation_id`. Returns false (and changes nothing) when
    /// the tool has no reference or the invocation was already counted.
    pub fn record_dispatch(&mut self, tool_id: &str, invocation_id: &str) -> bool {
        let Some(i) = self.slot_of(tool_id) else { return false };
        if self.seen.contains(invocation_id) {
            return false;
        }
        if self.seen_order.len() >= SEEN_LIMIT {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen.remove(&old);
            }
        }
        self.seen.insert(invocation_id.to_string());
        self.seen_order.push_back(invocation_id.to_string());
        let now = self.tick();
        if let Some(r) = self.slots[i].as_mut() {
            r.uses = r.uses.saturating_add(1);
            r.last_used = now;
        }
        true
    }

    /// Records whether the latest dispatch worked. Availability is separate from invocation success: a failed call
    /// with bad arguments leaves the reference available.
    pub fn record_result(&mut self, tool_id: &str, ok: bool) {
        if let Some(i) = self.slot_of(tool_id) {
            if let Some(r) = self.slots[i].as_mut() {
                r.last_ok = Some(ok);
            }
        }
    }

    /// Drops one reference (the tool was removed, renamed, its schema changed incompatibly, or permission was
    /// revoked). The registry is not touched. Returns whether a reference existed.
    pub fn invalidate(&mut self, tool_id: &str) -> bool {
        match self.slot_of(tool_id) {
            Some(i) => {
                self.slots[i] = None;
                true
            }
            None => false,
        }
    }

    /// Keeps only the references `is_valid` accepts (used when a session is recovered: every reference is
    /// revalidated against the current registry). Returns how many were dropped.
    pub fn revalidate<F: Fn(&RefMeta) -> bool>(&mut self, is_valid: F) -> usize {
        let mut dropped = 0;
        for s in self.slots.iter_mut() {
            if s.as_ref().is_some_and(|r| !is_valid(&r.meta)) {
                *s = None;
                dropped += 1;
            }
        }
        dropped
    }

    /// The references and counters worth keeping for the next request of this conversation.
    pub fn snapshot(&self) -> Vec<SavedRef> {
        self.entries().iter().map(|r| SavedRef { meta: r.meta.clone(), uses: r.uses, last_used: r.last_used }).collect()
    }

    /// Restores saved references (oldest use first, so recency order is kept). Every reference is revalidated against
    /// the current registry through `is_valid`; those it rejects (tool removed, schema changed) are dropped. At most
    /// ten are kept. Returns how many were dropped.
    pub fn restore<F: Fn(&RefMeta) -> bool>(&mut self, mut saved: Vec<SavedRef>, is_valid: F) -> usize {
        saved.sort_by_key(|s| s.last_used);
        let mut dropped = 0;
        for s in saved {
            if !is_valid(&s.meta) {
                dropped += 1;
                continue;
            }
            if self.occupied() >= SLOTS && self.slot_of(&s.meta.tool_id).is_none() {
                dropped += 1;
                continue;
            }
            self.register(s.meta.clone());
            if let Some(i) = self.slot_of(&s.meta.tool_id) {
                if let Some(r) = self.slots[i].as_mut() {
                    r.uses = s.uses;
                    r.last_used = self.clock;
                }
            }
        }
        dropped
    }

    /// Empties this session's references and counters. Nothing outside the session memory is touched.
    pub fn clear(&mut self) {
        *self = SessionToolMemory::new();
    }

    /// References in slot order.
    pub fn entries(&self) -> Vec<&ToolRef> {
        self.slots.iter().flatten().collect()
    }

    /// The compact manifest shown to the model instead of full schemas.
    pub fn manifest(&self) -> String {
        let mut out = String::from("AVAILABLE SESSION TOOLS");
        for r in self.entries().iter().filter(|r| r.available) {
            out.push_str(&format!("\n{} {}({}) \u{2014} {}", r.ref_id(), r.meta.tool_id, r.meta.signature, r.meta.purpose));
        }
        out
    }

    /// Text for `/tools memory`. Every number comes from a real counter.
    pub fn report(&self) -> String {
        let s = self.stats;
        let mut out = format!(
            "SESSION TOOL MEMORY\nCapacity: {} | Occupied: {} | Available: {}\nPolicy: LFU + LRU tie-break\nLookup hits: {} | misses: {}\nDiscovery operations avoided: {} | Evictions: {}\n",
            SLOTS,
            self.occupied(),
            SLOTS - self.occupied(),
            s.hits,
            s.misses,
            s.discovery_avoided,
            s.evictions
        );
        for r in self.entries() {
            out.push_str(&format!(" {} {:<24} Uses: {}\n", r.ref_id(), r.meta.tool_id, r.uses));
        }
        out.push_str("Scope: Current Session");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str) -> RefMeta {
        RefMeta { tool_id: id.into(), name: id.into(), purpose: format!("{id} purpose"), signature: "path".into(), schema_fingerprint: "f1".into() }
    }

    fn uses(m: &SessionToolMemory, id: &str) -> u64 {
        m.entries().iter().find(|r| r.meta.tool_id == id).map(|r| r.uses).unwrap_or(u64::MAX)
    }

    #[test]
    fn one_reference_is_reused_and_counts_each_dispatch() {
        let mut m = SessionToolMemory::new();
        let first = m.register(meta("filesystem.read"));
        assert!(first.inserted && first.ref_id == "T01");
        for n in 0..3 {
            assert!(m.lookup("filesystem.read").is_some());
            assert!(m.record_dispatch("filesystem.read", &format!("inv-{n}")));
        }
        assert_eq!(m.occupied(), 1);
        assert_eq!(uses(&m, "filesystem.read"), 3);
        assert_eq!(m.stats().hits, 3);
        assert_eq!(m.stats().discovery_avoided, 3);
        // registering the same tool again takes no new slot and keeps the counter
        let again = m.register(meta("filesystem.read"));
        assert!(!again.inserted && again.ref_id == "T01");
        assert_eq!((m.occupied(), uses(&m, "filesystem.read")), (1, 3));
        assert!(m.lookup("T01").is_some(), "lookup by reference id works");
    }

    #[test]
    fn capacity_is_exactly_ten_and_the_eleventh_evicts_the_least_frequently_used() {
        let mut m = SessionToolMemory::new();
        for i in 0..SLOTS {
            m.register(meta(&format!("t{i}")));
        }
        assert_eq!((m.capacity(), m.occupied()), (10, 10));
        // every tool except t3 is used at least once; t3 stays at zero
        for i in 0..SLOTS {
            if i != 3 {
                m.record_dispatch(&format!("t{i}"), &format!("a{i}"));
            }
        }
        // a frequent tool must not be evicted merely because another was used more recently
        for n in 0..5 {
            m.record_dispatch("t0", &format!("b{n}"));
        }
        m.record_dispatch("t9", "c");
        let r = m.register(meta("new"));
        assert_eq!(r.evicted.as_deref(), Some("t3"));
        assert_eq!(m.occupied(), 10);
        assert!(m.lookup("t0").is_some() && m.lookup("t3").is_none());
        assert_eq!(m.stats().evictions, 1);
    }

    #[test]
    fn lru_only_breaks_ties_among_the_lowest_counts() {
        let mut m = SessionToolMemory::new();
        for i in 0..SLOTS {
            m.register(meta(&format!("t{i}")));
            m.record_dispatch(&format!("t{i}"), &format!("first{i}"));
        }
        // t5 and t6 get a second use; everyone else stays at one, so the oldest of those (t0) goes first
        m.record_dispatch("t5", "x1");
        m.record_dispatch("t6", "x2");
        assert_eq!(m.register(meta("n1")).evicted.as_deref(), Some("t0"));
        // n1 has zero uses now, so it is the lowest and goes next, even though it is the most recent
        assert_eq!(m.register(meta("n2")).evicted.as_deref(), Some("n1"));
    }

    #[test]
    fn duplicate_event_delivery_counts_once_and_unknown_tools_count_nothing() {
        let mut m = SessionToolMemory::new();
        m.register(meta("a"));
        assert!(m.record_dispatch("a", "inv"));
        assert!(!m.record_dispatch("a", "inv"));
        assert!(!m.record_dispatch("missing", "inv2"));
        assert_eq!(uses(&m, "a"), 1);
    }

    #[test]
    fn a_failed_invocation_still_counts_as_a_use_and_leaves_the_reference_available() {
        let mut m = SessionToolMemory::new();
        m.register(meta("a"));
        assert!(m.record_dispatch("a", "i1"));
        m.record_result("a", false);
        let r = m.lookup("a").cloned().unwrap();
        assert_eq!((r.uses, r.last_ok, r.available), (1, Some(false), true));
    }

    #[test]
    fn invalidate_revalidate_and_clear_only_touch_the_session_memory() {
        let mut m = SessionToolMemory::new();
        m.register(meta("a"));
        m.register(meta("b"));
        m.register(meta("c"));
        assert!(m.invalidate("a"));
        assert!(!m.invalidate("a"));
        assert_eq!(m.revalidate(|r| r.tool_id != "b"), 1);
        assert_eq!(m.occupied(), 1);
        // a freed slot is reused before anything is evicted
        let r = m.register(meta("d"));
        assert!(r.evicted.is_none());
        m.clear();
        assert_eq!((m.occupied(), m.stats()), (0, Stats::default()));
    }

    #[test]
    fn manifest_and_report_come_from_real_state() {
        let mut m = SessionToolMemory::new();
        m.register(meta("filesystem.read"));
        m.record_dispatch("filesystem.read", "i");
        m.lookup("nothing");
        assert!(m.manifest().contains("T01 filesystem.read(path)"));
        let rep = m.report();
        assert!(rep.contains("Capacity: 10 | Occupied: 1 | Available: 9"), "{rep}");
        assert!(rep.contains("misses: 1") && rep.contains("Uses: 1") && rep.contains("LFU + LRU"));
    }

    #[test]
    fn a_snapshot_is_restored_for_the_next_request_after_revalidation() {
        let mut m = SessionToolMemory::new();
        for id in ["a", "b", "c"] {
            m.register(meta(id));
        }
        m.record_dispatch("a", "1");
        m.record_dispatch("a", "2");
        m.record_dispatch("b", "3");
        let saved = m.snapshot();
        let mut next = SessionToolMemory::new();
        let dropped = next.restore(saved, |r| r.tool_id != "c"); // "c" was removed from the registry
        assert_eq!(dropped, 1);
        assert_eq!(next.occupied(), 2);
        assert_eq!((uses(&next, "a"), uses(&next, "b")), (2, 1));
        assert!(next.lookup("c").is_none());
    }

    #[test]
    fn the_counter_saturates_instead_of_overflowing() {
        let mut m = SessionToolMemory::new();
        m.register(meta("a"));
        if let Some(Some(r)) = m.slots.iter_mut().find(|s| s.is_some()) {
            r.uses = u64::MAX;
        }
        assert!(m.record_dispatch("a", "i"));
        assert_eq!(uses(&m, "a"), u64::MAX);
    }
}
