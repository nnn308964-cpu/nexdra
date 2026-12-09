//! `nexdra_help`: how the agent learns to use a Nexdra feature on demand, instead of every feature being described in its prompt.
//!
//! One short page per feature lives in `docs/explain/` (see `docs/explain/INDEX.md`, generated). The tool returns the index, or one
//! page by its topic name. It is read-only and has no authority: the folder is fixed by the host, the topic is a plain name
//! (letters, digits and `-`, so no path can be built from it), and a page is cut at `MAX_BYTES`.

use crate::{file_tool_platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

pub const MAX_BYTES: usize = 8 * 1024;

static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Where the explain pages are (set by the host from the installation folder). `None` means the tool has nothing to offer.
pub fn set_dir(d: Option<PathBuf>) {
    *DIR.lock().unwrap_or_else(|e| e.into_inner()) = d;
}

fn dir() -> Option<PathBuf> {
    DIR.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub struct HelpTool {
    spec: ToolSpec,
}

impl Default for HelpTool {
    fn default() -> Self {
        Self::new()
    }
}

impl HelpTool {
    pub fn new() -> HelpTool {
        HelpTool {
            spec: ToolSpec {
                id: "nexdra_help".into(),
                name: "Nexdra help".into(),
                description: "Read how a Nexdra feature works (sandbox, access, secrets, storage, rollback, ...). Without a topic it lists them. Read-only.".into(),
                version: "1.0.0".into(),
                input_schema: schema(r#"{"type":"object","additionalProperties":false,"properties":{"topic":{"type":"string","minLength":1,"maxLength":48}}}"#),
                output_schema: schema(r#"{"type":"object","required":["status"]}"#),
                permissions: vec![],
                platforms: file_tool_platforms(),
                timeout: Duration::from_secs(10),
                classification: Classification::READ_ONLY,
            },
        }
    }
}

fn valid_topic(t: &str) -> bool {
    !t.is_empty() && t.len() <= 48 && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !t.starts_with('-')
}

fn clip(mut s: String) -> String {
    if s.len() > MAX_BYTES {
        let mut cut = MAX_BYTES;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n[cut: the page is longer than the limit]");
    }
    s
}

/// The topics that exist: the names of the `.md` pages other than the index.
pub fn topics(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".md")).map(String::from))
        .filter(|n| n != "INDEX" && valid_topic(n))
        .collect();
    v.sort();
    v
}

impl Tool for HelpTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/nexdra_help.md").to_string() })
    }

    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn needs(&self, _input: &Value) -> Result<Vec<Need>, String> {
        Ok(vec![])
    }

    fn execute(&self, _ctx: &ExecContext, _grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let Some(dir) = dir() else { return Ok(Value::obj().with("status", Value::str("unavailable")).with("message", Value::str("No help pages are installed with this copy."))) };
        let list = topics(&dir);
        match input.get("topic").and_then(|t| t.as_str()) {
            None => {
                let index = std::fs::read_to_string(dir.join("INDEX.md")).unwrap_or_default();
                Ok(Value::obj().with("status", Value::str("ok")).with("topics", Value::Arr(list.iter().map(|t| Value::str(t)).collect())).with("index", Value::str(&clip(index))))
            }
            Some(t) if valid_topic(t) && list.iter().any(|x| x == t) => {
                let text = std::fs::read_to_string(dir.join(format!("{}.md", t))).map_err(|e| ToolError::Failed(format!("cannot read the page: {}", e)))?;
                Ok(Value::obj().with("status", Value::str("ok")).with("topic", Value::str(t)).with("page", Value::str(&clip(text))))
            }
            Some(t) => Ok(Value::obj()
                .with("status", Value::str("unknown_topic"))
                .with("topic", Value::str(&t.chars().take(48).collect::<String>()))
                .with("topics", Value::Arr(list.iter().map(|t| Value::str(t)).collect()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_plain_names_and_cannot_be_turned_into_paths() {
        for ok in ["sandbox", "network-guard", "a1"] {
            assert!(valid_topic(ok), "{}", ok);
        }
        for bad in ["", "../x", "a/b", "A", "-x", "a.b", "a b", "INDEX"] {
            assert!(!valid_topic(bad), "{}", bad);
        }
    }

    #[test]
    fn the_tool_has_a_valid_skill() {
        // Every registered tool must have one (the host test `every_builtin_tool_has_a_valid_skill` found this missing in CI).
        let t = HelpTool::new();
        nexdra_tool_runtime::catalog::check_skill(t.spec(), &t.skill().expect("a skill")).unwrap();
    }

    #[test]
    fn long_pages_are_cut_on_a_character_boundary() {
        let s = clip("é".repeat(MAX_BYTES));
        assert!(s.len() <= MAX_BYTES + 60 && s.ends_with("limit]"));
        assert_eq!(clip("short".into()), "short");
    }
}
