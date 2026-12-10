//! `nexdra compression [on|off|stats]` (`/compression`): the person's switch for NACL (see `nexdra_kernel::nacl`) and what it has done.
//!
//! The setting lives in `<config>/compression.json` (on by default: it only touches tool results that were over the size limit and would
//! have been cut off anyway). `NEXDRA_COMPRESSION=0` turns it off for one run without changing the file. After each run that handled any
//! long result its counters are appended to `<state>/compression-stats.jsonl`, and `stats` sums them. Sizes are bytes, not tokens: no
//! tokenizer is used, so no token-saving figure is claimed.

use nexdra_kernel::json::{self, Value};
use nexdra_kernel::nacl::Stats;
use std::path::Path;

pub const FILE: &str = "compression.json";
pub const STATS_FILE: &str = "compression-stats.jsonl";

pub fn saved(config: &Path) -> bool {
    std::fs::read_to_string(config.join(FILE)).ok().and_then(|t| json::parse(&t).ok()).and_then(|v| v.get("enabled").and_then(|b| b.as_bool())).unwrap_or(true)
}

pub fn enabled(config: Option<&Path>, env: Option<&str>) -> bool {
    if matches!(env.map(|s| s.trim()), Some("0") | Some("off") | Some("false")) {
        return false;
    }
    config.is_none_or(saved)
}

pub fn set(config: &Path, on: bool) -> Result<(), String> {
    std::fs::create_dir_all(config).map_err(|e| e.to_string())?;
    let path = config.join(FILE);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, json::to_string(&Value::obj().with("enabled", Value::Bool(on)))).map_err(|e| format!("{}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {}", path.display(), e))
}

/// Appends one run's counters (nothing is written when no long result was handled).
pub fn record(state: &Path, st: &Stats) {
    if st.handled == 0 {
        return;
    }
    let line = json::to_string(
        &Value::obj()
            .with("handled", Value::Num(st.handled as f64))
            .with("shortened", Value::Num(st.shortened as f64))
            .with("refused", Value::Num(st.refused as f64))
            .with("original_bytes", Value::Num(st.original_bytes as f64))
            .with("sent_bytes", Value::Num(st.shaped_bytes as f64)),
    );
    if std::fs::create_dir_all(state).is_ok() {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(state.join(STATS_FILE)) {
            use std::io::Write;
            let _ = writeln!(f, "{}", line);
        }
    }
}

pub fn totals(state: &Path) -> (u64, Stats) {
    let mut runs = 0;
    let mut t = Stats::default();
    for l in std::fs::read_to_string(state.join(STATS_FILE)).unwrap_or_default().lines() {
        let Ok(v) = json::parse(l) else { continue };
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0).max(0) as u64;
        runs += 1;
        t.handled += n("handled");
        t.shortened += n("shortened");
        t.refused += n("refused");
        t.original_bytes += n("original_bytes");
        t.shaped_bytes += n("sent_bytes");
    }
    (runs, t)
}

pub fn value(config: &Path, state: &Path) -> Value {
    let (runs, t) = totals(state);
    let saved_bytes = t.original_bytes.saturating_sub(t.shaped_bytes);
    Value::obj()
        .with("type", Value::str("compression"))
        .with("enabled", Value::Bool(enabled(Some(config), std::env::var("NEXDRA_COMPRESSION").ok().as_deref())))
        .with("saved_setting", Value::Bool(saved(config)))
        .with("runs_with_long_results", Value::Num(runs as f64))
        .with("long_results_handled", Value::Num(t.handled as f64))
        .with("shortened", Value::Num(t.shortened as f64))
        .with("refused_as_unsafe", Value::Num(t.refused as f64))
        .with("original_bytes", Value::Num(t.original_bytes as f64))
        .with("sent_bytes", Value::Num(t.shaped_bytes as f64))
        .with("bytes_not_sent", Value::Num(saved_bytes as f64))
        .with("code_and_data", Value::str("never rewritten: only cut and referenced"))
        .with("error_lines", Value::str("never dropped or changed; a shortening that would lose one is refused"))
        .with("note", Value::str("Only tool results over the size limit are touched, and the full text stays retrievable during the session with retrieve_output. Sizes are bytes, not tokens (no tokenizer is used), so no token saving is claimed. The /compression adaptive, aggressive, inspect, test and restore commands of the proposal are not implemented."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_by_default_saved_off_the_environment_wins_for_a_run_and_a_damaged_file_means_on() {
        let d = std::env::temp_dir().join(format!("nexdra-compcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert!(enabled(Some(&d), None));
        set(&d, false).unwrap();
        assert!(!enabled(Some(&d), None));
        set(&d, true).unwrap();
        assert!(!enabled(Some(&d), Some("0")) && !enabled(None, Some("off")) && enabled(Some(&d), Some("1")));
        std::fs::write(d.join(FILE), "{broken").unwrap();
        assert!(saved(&d));
    }

    #[test]
    fn runs_add_up_and_a_run_that_handled_nothing_writes_nothing() {
        let d = std::env::temp_dir().join(format!("nexdra-compstats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        record(&d, &Stats::default());
        assert!(!d.join(STATS_FILE).exists());
        record(&d, &Stats { handled: 2, shortened: 1, refused: 1, original_bytes: 30_000, shaped_bytes: 9_000 });
        record(&d, &Stats { handled: 1, shortened: 1, refused: 0, original_bytes: 12_000, shaped_bytes: 3_000 });
        let (runs, t) = totals(&d);
        assert_eq!((runs, t.handled, t.shortened, t.refused, t.original_bytes, t.shaped_bytes), (2, 3, 2, 1, 42_000, 12_000));
        let v = value(&d, &d);
        assert_eq!(v.get("bytes_not_sent").and_then(|x| x.as_i64()), Some(30_000));
    }
}
