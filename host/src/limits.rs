//! Request limits (`limits.json` in the configuration directory): how many model requests may be made per minute and at the same time,
//! overall and per provider. They are the settings of the admission controller (`nexdra_request_runtime::admission`); the model client
//! that enforces them is `crate::admission::AdmittedModelClient`.
//!
//! Nothing is limited until the person sets a limit. A damaged file, an unknown key or a bad value never stops a run: that value is
//! ignored and `warning` says why. A limit of zero is refused, because it would admit nothing for ever; `off` removes a limit.
//!
//! ```json
//! { "max_wait_s": 60,
//!   "global": { "requests_per_minute": 30, "max_concurrent": 2 },
//!   "providers": { "openrouter": { "requests_per_minute": 10, "max_concurrent": 1 } } }
//! ```

use crate::userconfig::UserConfig;
use nexdra_kernel::json::Value;
use nexdra_request_runtime::admission::{RateLimit, ScopeLimits};
use std::collections::BTreeMap;

pub const FILE: &str = "limits.json";
/// (key, default, min, max). `max_wait_s` is how long a request may wait for a free slot before it is refused with the time to retry.
pub const MAX_WAIT: (&str, i64, i64, i64) = ("max_wait_s", 60, 0, 3600);
pub const RATE_RANGE: (i64, i64) = (1, 100_000);
pub const CONCURRENT_RANGE: (i64, i64) = (1, 1000);
const SCOPE_KEYS: [&str; 2] = ["requests_per_minute", "max_concurrent"];

/// The limits of one scope (all providers together, or one provider). `None` means no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScopeSpec {
    pub requests_per_minute: Option<u32>,
    pub max_concurrent: Option<u32>,
}

impl ScopeSpec {
    pub fn is_empty(&self) -> bool {
        self.requests_per_minute.is_none() && self.max_concurrent.is_none()
    }
    /// The controller's form: a rolling 60-second window.
    pub fn to_scope_limits(&self) -> ScopeLimits {
        ScopeLimits { rate: self.requests_per_minute.map(|n| RateLimit { max_requests: n, window_ms: 60_000 }), max_concurrent: self.max_concurrent }
    }
    fn to_value(self) -> Value {
        let mut v = Value::obj();
        if let Some(n) = self.requests_per_minute {
            v = v.with("requests_per_minute", Value::Num(n as f64));
        }
        if let Some(n) = self.max_concurrent {
            v = v.with("max_concurrent", Value::Num(n as f64));
        }
        v
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub max_wait_s: i64,
    pub global: ScopeSpec,
    pub providers: BTreeMap<String, ScopeSpec>,
    /// Set when the file was damaged or held a bad value; that part was ignored.
    pub warning: Option<String>,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_wait_s: MAX_WAIT.1, global: ScopeSpec::default(), providers: BTreeMap::new(), warning: None }
    }
}

impl Limits {
    pub fn any(&self) -> bool {
        !self.global.is_empty() || self.providers.values().any(|p| !p.is_empty())
    }
    pub fn to_value(&self) -> Value {
        let mut provs = Value::obj();
        for (name, spec) in &self.providers {
            if !spec.is_empty() {
                provs = provs.with(name, spec.to_value());
            }
        }
        Value::obj().with("max_wait_s", Value::Num(self.max_wait_s as f64)).with("global", self.global.to_value()).with("providers", provs)
    }
}

/// A provider name is a short plain word: it becomes part of a scope label and of a key typed on a command line.
pub fn valid_provider_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn parse_number(v: &Value, what: &str, (lo, hi): (i64, i64)) -> Result<u32, String> {
    match v.as_i64() {
        Some(n) if (lo..=hi).contains(&n) => Ok(n as u32),
        _ => Err(format!("{} must be a whole number from {} to {}", what, lo, hi)),
    }
}

fn parse_scope(v: &Value, label: &str, problems: &mut Vec<String>) -> ScopeSpec {
    let mut spec = ScopeSpec::default();
    let Some(obj) = v.as_object() else {
        problems.push(format!("{} must be an object", label));
        return spec;
    };
    for (k, val) in obj {
        let what = format!("{}.{}", label, k);
        match k.as_str() {
            "requests_per_minute" => match parse_number(val, &what, RATE_RANGE) {
                Ok(n) => spec.requests_per_minute = Some(n),
                Err(e) => problems.push(e),
            },
            "max_concurrent" => match parse_number(val, &what, CONCURRENT_RANGE) {
                Ok(n) => spec.max_concurrent = Some(n),
                Err(e) => problems.push(e),
            },
            _ => problems.push(format!("unknown setting '{}'", what)),
        }
    }
    spec
}

impl UserConfig {
    /// The effective limits. A missing file means no limits; a damaged file or a bad value is ignored and reported in `warning`.
    pub fn limits(&self) -> Limits {
        let mut lim = Limits::default();
        let v = match self.read_json(FILE) {
            Ok(Some(v)) => v,
            Ok(None) => return lim,
            Err(e) => {
                lim.warning = Some(format!("{}; no request limits are applied", e));
                return lim;
            }
        };
        let Some(obj) = v.as_object() else {
            lim.warning = Some("limits.json must be an object; no request limits are applied".into());
            return lim;
        };
        let mut problems = Vec::new();
        for (k, val) in obj {
            match k.as_str() {
                "max_wait_s" => match parse_number(val, "max_wait_s", (MAX_WAIT.2, MAX_WAIT.3)) {
                    Ok(n) => lim.max_wait_s = n as i64,
                    Err(e) => problems.push(e),
                },
                "global" => lim.global = parse_scope(val, "global", &mut problems),
                "providers" => match val.as_object() {
                    Some(m) => {
                        for (name, spec) in m {
                            if !valid_provider_name(name) {
                                problems.push(format!("providers.{}: not a valid provider name", name));
                                continue;
                            }
                            let s = parse_scope(spec, &format!("providers.{}", name), &mut problems);
                            if !s.is_empty() {
                                lim.providers.insert(name.clone(), s);
                            }
                        }
                    }
                    None => problems.push("providers must be an object".into()),
                },
                _ => problems.push(format!("unknown setting '{}'", k)),
            }
        }
        if !problems.is_empty() {
            lim.warning = Some(format!("limits.json: {}; those values are ignored", problems.join("; ")));
        }
        lim
    }

    /// Changes one limit after validating it; the rest of the file is kept. Keys: `max_wait_s`, `global.requests_per_minute`,
    /// `global.max_concurrent`, `provider.<name>.requests_per_minute`, `provider.<name>.max_concurrent`. The value `off` removes a limit.
    pub fn limits_set(&self, key: &str, value: &str) -> Result<Limits, String> {
        let mut cur = self.limits();
        cur.warning = None;
        let off = matches!(value.trim().to_lowercase().as_str(), "off" | "none" | "unlimited");
        let number = |range: (i64, i64)| -> Result<u32, String> {
            let n: i64 = value.trim().parse().map_err(|_| format!("{} must be a whole number from {} to {} (or `off`)", key, range.0, range.1))?;
            if !(range.0..=range.1).contains(&n) {
                return Err(format!("{} must be from {} to {} (got {}); use `off` to remove the limit", key, range.0, range.1, n));
            }
            Ok(n as u32)
        };
        let parts: Vec<&str> = key.split('.').collect();
        match parts.as_slice() {
            ["max_wait_s"] => {
                if off {
                    return Err("max_wait_s cannot be switched off; use 0 to refuse at once instead of waiting".into());
                }
                cur.max_wait_s = number((MAX_WAIT.2, MAX_WAIT.3))? as i64;
            }
            ["global", field] if SCOPE_KEYS.contains(field) => apply(&mut cur.global, field, if off { None } else { Some(number(range_of(field))?) }),
            ["provider", name, field] if SCOPE_KEYS.contains(field) => {
                if !valid_provider_name(name) {
                    return Err(format!("'{}' is not a valid provider name (letters, digits, '-', '_' and '.' only)", name));
                }
                let n = if off { None } else { Some(number(range_of(field))?) };
                let spec = cur.providers.entry(name.to_string()).or_default();
                apply(spec, field, n);
                if spec.is_empty() {
                    cur.providers.remove(*name);
                }
            }
            _ => {
                return Err(format!(
                    "unknown limit '{}'; use max_wait_s, global.requests_per_minute, global.max_concurrent, provider.<name>.requests_per_minute or provider.<name>.max_concurrent",
                    key
                ))
            }
        }
        self.write(FILE, &cur.to_value(), false)?;
        Ok(self.limits())
    }

    /// Removes every limit. The previous file is kept as limits.json.bak by the normal write path.
    pub fn limits_reset(&self) -> Result<Limits, String> {
        self.write(FILE, &Value::obj(), false)?;
        Ok(self.limits())
    }
}

fn range_of(field: &str) -> (i64, i64) {
    if field == "requests_per_minute" {
        RATE_RANGE
    } else {
        CONCURRENT_RANGE
    }
}

fn apply(spec: &mut ScopeSpec, field: &str, n: Option<u32>) {
    if field == "requests_per_minute" {
        spec.requests_per_minute = n;
    } else {
        spec.max_concurrent = n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(tag: &str) -> UserConfig {
        let d = std::env::temp_dir().join(format!("nexdra-limits-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        UserConfig { dir: d }
    }

    #[test]
    fn no_file_means_no_limits_and_no_warning() {
        let c = cfg("none");
        let l = c.limits();
        assert!(!l.any());
        assert_eq!((l.max_wait_s, l.warning), (60, None));
    }

    #[test]
    fn set_validates_stores_and_off_removes() {
        let c = cfg("set");
        let l = c.limits_set("global.requests_per_minute", "30").unwrap();
        assert_eq!(l.global.requests_per_minute, Some(30));
        c.limits_set("provider.openrouter.max_concurrent", "2").unwrap();
        c.limits_set("provider.openrouter.requests_per_minute", "10").unwrap();
        c.limits_set("max_wait_s", "5").unwrap();
        let l = c.limits();
        assert_eq!(l.providers["openrouter"], ScopeSpec { requests_per_minute: Some(10), max_concurrent: Some(2) });
        assert_eq!(l.max_wait_s, 5);
        assert!(l.any() && l.warning.is_none());
        // the stored file is what `limits()` reads back, including a fresh UserConfig on the same directory
        assert_eq!(UserConfig { dir: c.dir.clone() }.limits(), l);
        c.limits_set("provider.openrouter.requests_per_minute", "off").unwrap();
        c.limits_set("provider.openrouter.max_concurrent", "off").unwrap();
        assert!(c.limits().providers.is_empty(), "a provider with no limit left disappears");
        c.limits_set("global.requests_per_minute", "off").unwrap();
        assert!(!c.limits().any());
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn bad_input_is_refused_and_changes_nothing() {
        let c = cfg("bad");
        c.limits_set("global.max_concurrent", "3").unwrap();
        let before = std::fs::read_to_string(c.dir.join(FILE)).unwrap();
        for (k, v) in [
            ("global.requests_per_minute", "0"),
            ("global.requests_per_minute", "-1"),
            ("global.requests_per_minute", "many"),
            ("global.requests_per_minute", "100001"),
            ("global.max_concurrent", "1001"),
            ("max_wait_s", "3601"),
            ("max_wait_s", "off"),
            ("provider.bad name.max_concurrent", "1"),
            ("provider..max_concurrent", "1"),
            ("provider.x.speed", "1"),
            ("global", "1"),
            ("nonsense", "1"),
        ] {
            assert!(c.limits_set(k, v).is_err(), "{k}={v} must be refused");
        }
        assert_eq!(std::fs::read_to_string(c.dir.join(FILE)).unwrap(), before);
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn a_damaged_or_wrong_file_never_stops_a_run_and_says_so() {
        let c = cfg("damaged");
        std::fs::create_dir_all(&c.dir).unwrap();
        std::fs::write(c.dir.join(FILE), "{not json").unwrap();
        let l = c.limits();
        assert!(!l.any());
        assert!(l.warning.unwrap().contains("no request limits are applied"));
        std::fs::write(c.dir.join(FILE), "[1]").unwrap();
        assert!(c.limits().warning.unwrap().contains("must be an object"));
        // good values survive next to bad ones; a zero limit is NOT taken (it would admit nothing)
        std::fs::write(
            c.dir.join(FILE),
            r#"{"global":{"requests_per_minute":0,"max_concurrent":4},"providers":{"ok":{"max_concurrent":1},"bad name":{"max_concurrent":1}},"mystery":1,"max_wait_s":99999}"#,
        )
        .unwrap();
        let l = c.limits();
        assert_eq!(l.global, ScopeSpec { requests_per_minute: None, max_concurrent: Some(4) });
        assert_eq!(l.providers.keys().collect::<Vec<_>>(), vec!["ok"]);
        assert_eq!(l.max_wait_s, 60);
        let w = l.warning.unwrap();
        for needle in ["global.requests_per_minute", "bad name", "mystery", "max_wait_s"] {
            assert!(w.contains(needle), "{needle} in {w}");
        }
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn reset_removes_everything_and_keeps_a_backup() {
        let c = cfg("reset");
        c.limits_set("global.max_concurrent", "2").unwrap();
        c.limits_set("global.requests_per_minute", "5").unwrap();
        assert!(c.limits_reset().unwrap().global.is_empty());
        assert!(c.dir.join("limits.json.bak").exists());
        std::fs::remove_dir_all(&c.dir).unwrap();
    }

    #[test]
    fn scope_spec_converts_to_a_rolling_minute() {
        let l = ScopeSpec { requests_per_minute: Some(7), max_concurrent: Some(2) }.to_scope_limits();
        assert_eq!((l.rate, l.max_concurrent), (Some(RateLimit { max_requests: 7, window_ms: 60_000 }), Some(2)));
        assert_eq!(ScopeSpec::default().to_scope_limits(), ScopeLimits::default());
    }
}
