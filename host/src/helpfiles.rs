//! `nexdra help-files [on|off]` (`/help-files`): whether the agent gets the `nexdra_help` tool, which reads the explain pages
//! (`docs/explain/`) on demand. On by default when the pages are installed. The setting lives in `<config>/help_files.json`;
//! `NEXDRA_HELP_FILES=0` turns it off for one run without changing the file.
//!
//! What it costs: the tool's description is a few dozen tokens of every request; a page is read only when the agent asks for it
//! (each page is kept under about 700 estimated tokens; `nexdra help-files` shows the sizes).

use nexdra_kernel::json::{self, Value};
use std::path::Path;

pub const FILE: &str = "help_files.json";

/// The saved setting; true when there is none (a damaged file is also "on": it only changes what the agent may read).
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

pub fn value(config: &Path, pages: &Path) -> Value {
    let topics = nexdra_builtin_tools::help::topics(pages);
    let mut chars = 0usize;
    let rows: Vec<Value> = topics
        .iter()
        .map(|t| {
            let len = std::fs::read_to_string(pages.join(format!("{}.md", t))).map(|s| s.len()).unwrap_or(0);
            chars += len;
            Value::obj().with("topic", Value::str(t)).with("approx_tokens", Value::Num(len.div_ceil(4) as f64))
        })
        .collect();
    Value::obj()
        .with("type", Value::str("help_files"))
        .with("enabled", Value::Bool(enabled(Some(config), std::env::var("NEXDRA_HELP_FILES").ok().as_deref())))
        .with("saved", Value::Bool(saved(config)))
        .with("pages_installed", Value::Bool(!topics.is_empty()))
        .with("pages", Value::Arr(rows))
        .with("approx_tokens_all_pages", Value::Num(chars.div_ceil(4) as f64))
        .with("note", Value::str("Sizes are estimates (about four characters per token), not a tokenizer's count. A page is read only when the agent asks for it; the tool itself adds a short description to each request. NEXDRA_HELP_FILES=0 turns it off for one run."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_on_by_default_can_be_saved_off_and_the_environment_wins_for_one_run() {
        let d = std::env::temp_dir().join(format!("nexdra-helpfiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert!(enabled(Some(&d), None));
        set(&d, false).unwrap();
        assert!(!enabled(Some(&d), None) && !saved(&d));
        set(&d, true).unwrap();
        assert!(enabled(Some(&d), None));
        assert!(!enabled(Some(&d), Some("0")) && !enabled(None, Some("off")), "the environment turns it off for the run");
        assert!(saved(&d), "...without changing what is saved");
        std::fs::write(d.join(FILE), "{broken").unwrap();
        assert!(saved(&d));
        let _ = std::fs::remove_dir_all(&d);
    }
}
