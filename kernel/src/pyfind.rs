//! Finds a working Python 3 interpreter for the model-intelligence module. A bare `python3` does not exist on Windows
//! (the name is either missing or a Microsoft Store stub that exits with an error), so the first candidate that really
//! starts and reports Python 3 is used. `NEXDRA_PYTHON` or `--python` always wins.

use std::process::{Command, Stdio};

fn works(cmd: &str) -> bool {
    Command::new(cmd)
        .args(["-c", "import sys; sys.exit(0 if sys.version_info[0] == 3 else 1)"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The interpreter to run, chosen once per call: an explicit choice, else the first working candidate for this OS,
/// else `python3` (so the later error message names what was tried).
pub fn find_python(explicit: Option<&str>) -> String {
    if let Some(p) = explicit.filter(|p| !p.is_empty()) {
        return p.to_string();
    }
    if let Ok(p) = std::env::var("NEXDRA_PYTHON") {
        if !p.is_empty() {
            return p;
        }
    }
    let candidates: &[&str] = if cfg!(windows) { &["python", "py", "python3"] } else { &["python3", "python"] };
    candidates.iter().find(|c| works(c)).map(|c| c.to_string()).unwrap_or_else(|| "python3".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_choice_is_never_overridden() {
        assert_eq!(find_python(Some("/opt/py/bin/python")), "/opt/py/bin/python");
    }

    #[test]
    fn a_missing_interpreter_does_not_work() {
        assert!(!works("definitely-not-a-python-xyz"));
    }
}
