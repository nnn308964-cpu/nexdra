//! Model assistance switches: model-ordered capability search (ranking) and model-backed intent interpretation (UIRE).
//!
//! Both are ON by default since 0.16.0 and can be turned off. They never change a permission and never run anything on
//! their own: ranking only reorders search hits, the intent interpreter only proposes, and every proposal is validated by
//! trusted code. When the model fails or is slow the deterministic path is used (see `catalog::Ranker` and
//! `nexdra_uire::Router::route`).
//!
//! Off switches (any of them): `NEXDRA_MODEL_RANKING=0`, `NEXDRA_INTENT_MODEL=0`, or `NEXDRA_MODEL_ASSIST=0` for both;
//! on the command line `--no-model-ranking` / `--no-model-assist`. The values `0`, `false`, `off` and `no` all mean off.

use std::path::Path;

/// Seconds the intent interpreter may take before the router falls back to its deterministic decision.
pub const INTENT_TIMEOUT_SECS: u64 = 8;

fn off(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no")
}

fn enabled_with(get: &dyn Fn(&str) -> Option<String>, var: &str) -> bool {
    if get("NEXDRA_MODEL_ASSIST").map(|v| off(&v)).unwrap_or(false) {
        return false;
    }
    !get(var).map(|v| off(&v)).unwrap_or(false)
}

/// Model-ordered capability search (default on).
pub fn ranking_enabled() -> bool {
    enabled_with(&|k| std::env::var(k).ok(), "NEXDRA_MODEL_RANKING")
}

/// Model-backed intent interpretation (default on).
pub fn intent_enabled() -> bool {
    enabled_with(&|k| std::env::var(k).ok(), "NEXDRA_INTENT_MODEL")
}

/// The model reads typed answers to permission questions (default on, `NEXDRA_REPLY_JUDGE=0` turns it off; then only exact yes/no words count).
pub fn reply_judge_enabled() -> bool {
    enabled_with(&|k| std::env::var(k).ok(), "NEXDRA_REPLY_JUDGE")
}

const NOTICE_FILE: &str = "model-assist-notice";

/// The disclosure shown the first time model assistance is used in a state directory.
pub const NOTICE: &str = "Model assistance is on: short capability summaries (tool, skill and resource names with one-line \
descriptions) are sent to your model provider to order search results and to understand requests. It never grants a \
permission or runs anything, and falls back to the deterministic order if the model fails or is slow. It can add cost and \
latency. Turn it off with NEXDRA_MODEL_ASSIST=0 (or NEXDRA_MODEL_RANKING=0 / NEXDRA_INTENT_MODEL=0).";

/// True once per state directory: the caller shows `NOTICE`. A marker file records that it was shown.
pub fn take_first_use_notice(state_dir: &Path) -> bool {
    let f = state_dir.join(NOTICE_FILE);
    if f.exists() {
        return false;
    }
    std::fs::write(&f, "shown\n").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn with(pairs: &[(&str, &str)], var: &str) -> bool {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        enabled_with(&|k| m.get(k).cloned(), var)
    }

    #[test]
    fn on_by_default_and_each_switch_turns_off() {
        assert!(with(&[], "NEXDRA_MODEL_RANKING"));
        assert!(with(&[], "NEXDRA_INTENT_MODEL"));
        assert!(!with(&[("NEXDRA_MODEL_RANKING", "0")], "NEXDRA_MODEL_RANKING"));
        assert!(with(&[("NEXDRA_MODEL_RANKING", "0")], "NEXDRA_INTENT_MODEL"));
        assert!(!with(&[("NEXDRA_INTENT_MODEL", "off")], "NEXDRA_INTENT_MODEL"));
        assert!(!with(&[("NEXDRA_MODEL_ASSIST", "false")], "NEXDRA_MODEL_RANKING"));
        assert!(!with(&[("NEXDRA_MODEL_ASSIST", "No")], "NEXDRA_INTENT_MODEL"));
        assert!(with(&[("NEXDRA_INTENT_MODEL", "1")], "NEXDRA_INTENT_MODEL"));
    }

    #[test]
    fn the_notice_is_given_once_per_state_directory() {
        let d = std::env::temp_dir().join(format!("nx-assist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(take_first_use_notice(&d));
        assert!(!take_first_use_notice(&d));
        let _ = std::fs::remove_dir_all(&d);
    }
}
