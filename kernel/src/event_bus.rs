//! In-process event bus (DECISIONS D-005): synchronous dispatch, subscriber
//! isolation, bounded history, bounded re-entrancy.

use crate::event::Event;
use crate::json::Value;
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

pub type Handler = Box<dyn Fn(&Event) -> Result<(), String> + Send + Sync>;

const MAX_DISPATCH_DEPTH: usize = 16;
const DEFAULT_HISTORY_CAP: usize = 10_000;
const FAILURE_EVENT: &str = "system.subscriber.failed";
/// Events are control-plane messages: bulk data belongs in artifacts (spec V1.1).
pub const MAX_EVENT_BYTES: usize = 64 * 1024;

thread_local! {
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct DepthGuard;
impl DepthGuard {
    fn enter() -> Option<DepthGuard> {
        DEPTH.with(|d| {
            if d.get() >= MAX_DISPATCH_DEPTH {
                None
            } else {
                d.set(d.get() + 1);
                Some(DepthGuard)
            }
        })
    }
}
impl Drop for DepthGuard {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

struct Subscription {
    id: u64,
    pattern: String,
    handler: Handler,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

#[derive(Debug, Default, Clone, PartialEq)]
pub struct DeliveryReport {
    pub delivered: usize,
    pub failed: usize,
}

pub struct EventBus {
    subs: Mutex<Vec<Arc<Subscription>>>,
    history: Mutex<Vec<Event>>,
    next_sub: AtomicU64,
    history_cap: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `*` matches everything, `prefix.*` matches `prefix.<anything>`, otherwise exact.
pub fn pattern_matches(pattern: &str, event_type: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix(".*") {
        return event_type.len() > prefix.len() && event_type.starts_with(prefix) && event_type.as_bytes()[prefix.len()] == b'.';
    }
    pattern == event_type
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> EventBus {
        EventBus::with_history_cap(DEFAULT_HISTORY_CAP)
    }

    pub fn with_history_cap(cap: usize) -> EventBus {
        EventBus { subs: Mutex::new(Vec::new()), history: Mutex::new(Vec::new()), next_sub: AtomicU64::new(1), history_cap: cap.max(1) }
    }

    pub fn subscribe(&self, pattern: &str, handler: Handler) -> SubscriptionId {
        let id = self.next_sub.fetch_add(1, Ordering::Relaxed);
        lock(&self.subs).push(Arc::new(Subscription { id, pattern: pattern.to_string(), handler }));
        SubscriptionId(id)
    }

    pub fn unsubscribe(&self, id: SubscriptionId) -> bool {
        let mut subs = lock(&self.subs);
        let before = subs.len();
        subs.retain(|s| s.id != id.0);
        subs.len() != before
    }

    /// Records the event, then delivers it to every matching subscriber.
    /// A failing or panicking subscriber never blocks the others; it is
    /// reported through a `system.subscriber.failed` event.
    pub fn publish(&self, event: Event) -> Result<DeliveryReport, String> {
        let _guard = DepthGuard::enter().ok_or_else(|| "event dispatch depth exceeded (possible event loop)".to_string())?;
        let size = crate::json::to_string(&event.to_json()).len();
        if size > MAX_EVENT_BYTES {
            return Err(format!("event '{}' is {} bytes, over the {} byte control-plane limit; store bulk data as an artifact", event.event_type, size, MAX_EVENT_BYTES));
        }

        {
            let mut h = lock(&self.history);
            h.push(event.clone());
            if h.len() > self.history_cap {
                let excess = h.len() - self.history_cap;
                h.drain(0..excess);
            }
        }

        // Snapshot subscribers so handlers may publish or subscribe without deadlock.
        let targets: Vec<Arc<Subscription>> = lock(&self.subs).iter().filter(|s| pattern_matches(&s.pattern, &event.event_type)).cloned().collect();

        let mut report = DeliveryReport::default();
        for sub in targets {
            let outcome = catch_unwind(AssertUnwindSafe(|| (sub.handler)(&event)));
            let failure = match outcome {
                Ok(Ok(())) => None,
                Ok(Err(msg)) => Some(msg),
                Err(_) => Some("subscriber panicked".to_string()),
            };
            match failure {
                None => report.delivered += 1,
                Some(msg) => {
                    report.failed += 1;
                    if event.event_type != FAILURE_EVENT {
                        let payload = Value::obj().with("subscription_pattern", Value::str(&sub.pattern)).with("failed_event_id", Value::str(&event.event_id)).with("error", Value::str(&msg));
                        let fe = Event::new(FAILURE_EVENT, "event-bus", payload).with_causation(&event.event_id);
                        // Ignore a depth error here: the original event is already delivered.
                        let _ = self.publish(fe);
                    }
                }
            }
        }
        Ok(report)
    }

    pub fn history(&self) -> Vec<Event> {
        lock(&self.history).clone()
    }

    /// History filtered by an event-type pattern (same syntax as subscriptions).
    pub fn history_matching(&self, pattern: &str) -> Vec<Event> {
        lock(&self.history).iter().filter(|e| pattern_matches(pattern, &e.event_type)).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn oversized_events_are_rejected_and_not_recorded() {
        let bus = EventBus::new();
        let big = Value::obj().with("blob", Value::str(&"x".repeat(MAX_EVENT_BYTES)));
        let r = bus.publish(Event::new("test.big", "t", big));
        assert!(r.unwrap_err().contains("artifact"));
        assert!(bus.history().is_empty());
        let ok = Value::obj().with("blob", Value::str(&"x".repeat(1000)));
        assert!(bus.publish(Event::new("test.ok", "t", ok)).is_ok());
    }

    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn ev(t: &str) -> Event {
        Event::new(t, "test", Value::obj())
    }

    #[test]
    fn pattern_rules() {
        assert!(pattern_matches("*", "a.b"));
        assert!(pattern_matches("tool.*", "tool.requested"));
        assert!(pattern_matches("tool.*", "tool.execution.completed"));
        assert!(!pattern_matches("tool.*", "tool"));
        assert!(!pattern_matches("tool.*", "toolbox.x"));
        assert!(pattern_matches("a.b", "a.b"));
        assert!(!pattern_matches("a.b", "a.b.c"));
    }

    #[test]
    fn delivers_to_matching_only() {
        let bus = EventBus::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        bus.subscribe(
            "task.*",
            Box::new(move |_| {
                h.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        bus.publish(ev("task.created")).unwrap();
        bus.publish(ev("model.selected")).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failing_subscriber_is_isolated_and_reported() {
        let bus = EventBus::new();
        let good = Arc::new(AtomicUsize::new(0));
        bus.subscribe("x.y", Box::new(|_| Err("boom".into())));
        bus.subscribe("x.y", Box::new(|_| panic!("kaboom")));
        let g = good.clone();
        bus.subscribe(
            "x.y",
            Box::new(move |_| {
                g.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        let report = bus.publish(ev("x.y")).unwrap();
        assert_eq!(report.failed, 2);
        assert_eq!(report.delivered, 1);
        assert_eq!(good.load(Ordering::SeqCst), 1);
        assert_eq!(bus.history_matching("system.subscriber.failed").len(), 2);
    }

    #[test]
    fn failure_event_failures_do_not_recurse() {
        let bus = EventBus::new();
        bus.subscribe("system.subscriber.failed", Box::new(|_| Err("again".into())));
        bus.subscribe("x.y", Box::new(|_| Err("first".into())));
        bus.publish(ev("x.y")).unwrap();
        // one failure event, its own failure is not re-reported
        assert_eq!(bus.history_matching("system.subscriber.failed").len(), 1);
    }

    #[test]
    fn runaway_event_loop_is_stopped() {
        let bus = Arc::new(EventBus::new());
        let b = bus.clone();
        let rejected = Arc::new(AtomicUsize::new(0));
        let r = rejected.clone();
        bus.subscribe(
            "loop.me",
            Box::new(move |_| {
                if b.publish(ev("loop.me")).is_err() {
                    r.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }),
        );
        bus.publish(ev("loop.me")).unwrap();
        assert!(rejected.load(Ordering::SeqCst) >= 1);
        assert!(bus.history().len() <= MAX_DISPATCH_DEPTH + 1);
    }

    #[test]
    fn unsubscribe_stops_delivery() {
        let bus = EventBus::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let id = bus.subscribe(
            "*",
            Box::new(move |_| {
                h.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        bus.publish(ev("a.b")).unwrap();
        assert!(bus.unsubscribe(id));
        assert!(!bus.unsubscribe(id));
        bus.publish(ev("a.b")).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn history_is_bounded() {
        let bus = EventBus::with_history_cap(3);
        for _ in 0..10 {
            bus.publish(ev("a.b")).unwrap();
        }
        assert_eq!(bus.history().len(), 3);
    }
}
