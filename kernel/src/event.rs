//! Event envelope (contract: protocols/event-envelope.v1.md).

use crate::json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: u32 = 1;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static EPOCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Identifies this process run: start time (seconds) and process id. Event ids carry it so that the process-local counter
/// restarting at 1 after a restart can never produce an id already present in a durable log (review item K3). Old logs
/// with plain `evt_000001` ids stay readable: an event id is an opaque string.
fn epoch() -> &'static str {
    EPOCH.get_or_init(|| {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("{:x}{:x}", secs, std::process::id())
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub event_id: String,
    pub event_type: String,
    pub schema_version: u32,
    pub timestamp: String,
    pub source: String,
    pub correlation_id: Option<String>,
    pub causation_id: Option<String>,
    pub payload: Value,
}

/// Event types are dotted lowercase segments: `tool.execution.completed`.
pub fn valid_event_type(t: &str) -> bool {
    !t.is_empty() && t.split('.').all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
}

impl Event {
    pub fn new(event_type: &str, source: &str, payload: Value) -> Event {
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Event {
            event_id: format!("evt_{}_{:06}", epoch(), n),
            event_type: event_type.to_string(),
            schema_version: SCHEMA_VERSION,
            timestamp: now_iso(),
            source: source.to_string(),
            correlation_id: None,
            causation_id: None,
            payload,
        }
    }

    pub fn with_correlation(mut self, id: &str) -> Event {
        self.correlation_id = Some(id.to_string());
        self
    }

    pub fn with_causation(mut self, id: &str) -> Event {
        self.causation_id = Some(id.to_string());
        self
    }

    pub fn to_json(&self) -> Value {
        let mut v = Value::obj()
            .with("event_id", Value::str(&self.event_id))
            .with("event_type", Value::str(&self.event_type))
            .with("schema_version", Value::Num(self.schema_version as f64))
            .with("timestamp", Value::str(&self.timestamp))
            .with("source", Value::str(&self.source))
            .with("payload", self.payload.clone());
        if let Some(c) = &self.correlation_id {
            v = v.with("correlation_id", Value::str(c));
        }
        if let Some(c) = &self.causation_id {
            v = v.with("causation_id", Value::str(c));
        }
        v
    }

    pub fn from_json(v: &Value) -> Result<Event, String> {
        let req = |k: &str| -> Result<String, String> { v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string()).ok_or_else(|| format!("missing or non-string field '{}'", k)) };
        let opt = |k: &str| -> Result<Option<String>, String> {
            match v.get(k) {
                None => Ok(None),
                Some(x) => x.as_str().map(|s| Some(s.to_string())).ok_or_else(|| format!("field '{}' must be a string", k)),
            }
        };
        let version = v.get("schema_version").and_then(|x| x.as_i64()).ok_or("missing or non-integer field 'schema_version'")?;
        if version != SCHEMA_VERSION as i64 {
            return Err(format!("unsupported schema_version {}", version));
        }
        let event_type = req("event_type")?;
        if !valid_event_type(&event_type) {
            return Err(format!("invalid event_type '{}'", event_type));
        }
        let payload = v.get("payload").ok_or("missing field 'payload'")?;
        if payload.as_object().is_none() {
            return Err("payload must be an object".to_string());
        }
        Ok(Event {
            event_id: req("event_id")?,
            event_type,
            schema_version: SCHEMA_VERSION,
            timestamp: req("timestamp")?,
            source: req("source")?,
            correlation_id: opt("correlation_id")?,
            causation_id: opt("causation_id")?,
            payload: payload.clone(),
        })
    }
}

fn now_iso() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    iso_from_epoch(secs)
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (UTC), no external crates.
pub fn iso_from_epoch(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

// Howard Hinnant's civil_from_days algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_known_dates() {
        assert_eq!(iso_from_epoch(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_epoch(951_782_400), "2000-02-29T00:00:00Z"); // leap day
        assert_eq!(iso_from_epoch(1_763_164_800), "2025-11-15T00:00:00Z");
    }

    #[test]
    fn event_roundtrip() {
        let e = Event::new("system.started", "kernel", Value::obj()).with_correlation("c1").with_causation("evt_000000");
        let back = Event::from_json(&e.to_json()).unwrap();
        assert_eq!(e, back);
    }

    #[test]
    fn ids_carry_the_run_epoch_and_old_ids_still_parse() {
        let e = Event::new("a.b", "t", Value::obj());
        assert!(e.event_id.starts_with("evt_") && e.event_id.matches('_').count() == 2, "{}", e.event_id);
        let old = e.to_json().with("event_id", Value::str("evt_000001"));
        assert_eq!(Event::from_json(&old).unwrap().event_id, "evt_000001");
    }

    #[test]
    fn ids_are_unique() {
        let a = Event::new("a.b", "t", Value::obj());
        let b = Event::new("a.b", "t", Value::obj());
        assert_ne!(a.event_id, b.event_id);
    }

    #[test]
    fn rejects_invalid_envelopes() {
        let good = Event::new("a.b", "t", Value::obj()).to_json();
        // wrong schema version
        let bad_ver = good.clone().with("schema_version", Value::Num(2.0));
        assert!(Event::from_json(&bad_ver).is_err());
        // bad type
        let bad_type = good.clone().with("event_type", Value::str("Bad Type"));
        assert!(Event::from_json(&bad_type).is_err());
        // payload not an object
        let bad_payload = good.clone().with("payload", Value::str("x"));
        assert!(Event::from_json(&bad_payload).is_err());
        // missing source
        if let Value::Obj(mut m) = good {
            m.remove("source");
            assert!(Event::from_json(&Value::Obj(m)).is_err());
        }
    }

    #[test]
    fn event_type_validation() {
        assert!(valid_event_type("tool.execution.completed"));
        assert!(!valid_event_type(""));
        assert!(!valid_event_type("a..b"));
        assert!(!valid_event_type("A.b"));
        assert!(!valid_event_type("a.b."));
    }
}
