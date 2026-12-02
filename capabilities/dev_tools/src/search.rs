//! Glob and Grep tools. Both only read, resolve their root through the permission engine's grant, never follow
//! symbolic links, and bound their work (files, bytes, steps, time) so a careless call cannot stall the session.

use crate::glob::{walk, Entry, Glob, WalkOptions};
use crate::regex::Regex;
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_kernel::platform::Support;
use nexdra_tool_runtime::{Classification, ExecContext, Need, Tool, ToolError, ToolSpec};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(crate) fn schema(t: &str) -> Value {
    json::parse(t).expect("built-in schema literal must be valid JSON")
}

pub(crate) fn platforms() -> Vec<(&'static str, Support)> {
    vec![
        ("linux", Support::Supported),
        ("android", Support::SupportedWithLimitations("not yet tested on Termux")),
        ("macos", Support::SupportedWithLimitations("not tested")),
        ("windows", Support::SupportedWithLimitations("not yet tested on Windows")),
    ]
}

fn root_need(input: &Value) -> Result<Vec<Need>, String> {
    let path = input.get("path").and_then(|p| p.as_str()).unwrap_or(".");
    Ok(vec![Need { category: Category::Read, target: Target::Path(path.into()), cwd: None }])
}

fn grant_path(grants: &[Grant]) -> Result<&Path, ToolError> {
    grants.first().and_then(|g| g.path()).ok_or_else(|| ToolError::Failed("missing grant".into()))
}

fn uint(input: &Value, k: &str, default: usize, max: usize) -> usize {
    input.get(k).and_then(|v| v.as_i64()).filter(|n| *n >= 0).map(|n| n as usize).unwrap_or(default).min(max)
}
fn flag(input: &Value, k: &str) -> bool {
    input.get(k).and_then(|v| v.as_bool()).unwrap_or(false)
}

// ---------------------------------------------------------------- Glob

pub struct GlobTool {
    spec: ToolSpec,
}
impl Default for GlobTool {
    fn default() -> Self {
        Self::new()
    }
}
impl GlobTool {
    pub fn new() -> GlobTool {
        GlobTool {
            spec: ToolSpec {
                id: "glob".into(),
                name: "Glob".into(),
                description: "Find files by name pattern (**, *, ?, [a-z], {a,b}); newest first. Skips .git, node_modules, target and similar unless asked.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["pattern"],"additionalProperties":false,"properties":{
                        "pattern":{"type":"string","minLength":1,"maxLength":1000},
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "sort":{"type":"string","enum":["modified","path"]},
                        "limit":{"type":"integer","minimum":1,"maximum":1000},
                        "include_hidden":{"type":"boolean"},
                        "include_ignored":{"type":"boolean"}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["files","count"]}"#),
                permissions: vec![Category::Read],
                platforms: platforms(),
                timeout: Duration::from_secs(30),
                classification: Classification::READ_ONLY,
            },
        }
    }
}
impl Tool for GlobTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/glob.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        Glob::new(input.get("pattern").and_then(|p| p.as_str()).ok_or("missing pattern")?)?;
        root_need(input)
    }
    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let root = grant_path(grants)?;
        let g = Glob::new(input.get("pattern").and_then(|p| p.as_str()).unwrap_or("")).map_err(ToolError::Failed)?;
        let limit = uint(input, "limit", 200, 1000);
        let opts = WalkOptions { include_hidden: flag(input, "include_hidden"), include_ignored: flag(input, "include_ignored"), max_files: 100_000, max_depth: 64 };
        let w = walk(root, &opts, &|rel| g.matches(rel));
        if ctx.cancel.load(Ordering::SeqCst) {
            return Err(ToolError::Cancelled);
        }
        let mut files: Vec<Entry> = w.files;
        if input.get("sort").and_then(|s| s.as_str()) == Some("path") {
            files.sort_by(|a, b| a.rel.cmp(&b.rel));
        } else {
            files.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.rel.cmp(&b.rel)));
        }
        let total = files.len();
        let shown: Vec<Value> = files.iter().take(limit).map(|e| Value::str(&e.rel)).collect();
        Ok(Value::obj()
            .with("pattern", Value::str(input.get("pattern").and_then(|p| p.as_str()).unwrap_or("")))
            .with("root", Value::str(&root.display().to_string()))
            .with("count", Value::Num(total as f64))
            .with("files", Value::Arr(shown))
            .with("truncated", Value::Bool(total > limit || w.truncated))
            .with("unreadable_directories", Value::Num(w.unreadable as f64)))
    }
}

// ---------------------------------------------------------------- Grep

pub struct GrepTool {
    spec: ToolSpec,
}
impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}
const MAX_LINE_SHOWN: usize = 500;
const MAX_LINE_SEARCHED: usize = 4096;

impl GrepTool {
    pub fn new() -> GrepTool {
        GrepTool {
            spec: ToolSpec {
                id: "grep".into(),
                name: "Grep".into(),
                description: "Search file contents with a regular expression (or a fixed string). Modes: files_with_matches, content (with line numbers and context), count.".into(),
                version: "1.0.0".into(),
                input_schema: schema(
                    r#"{"type":"object","required":["pattern"],"additionalProperties":false,"properties":{
                        "pattern":{"type":"string","minLength":1,"maxLength":2000},
                        "path":{"type":"string","minLength":1,"maxLength":4096},
                        "glob":{"type":"string","minLength":1,"maxLength":1000},
                        "output_mode":{"type":"string","enum":["files_with_matches","content","count"]},
                        "case_insensitive":{"type":"boolean"},
                        "fixed_string":{"type":"boolean"},
                        "whole_word":{"type":"boolean"},
                        "before":{"type":"integer","minimum":0,"maximum":20},
                        "after":{"type":"integer","minimum":0,"maximum":20},
                        "context":{"type":"integer","minimum":0,"maximum":20},
                        "head_limit":{"type":"integer","minimum":1,"maximum":5000},
                        "offset":{"type":"integer","minimum":0},
                        "max_file_bytes":{"type":"integer","minimum":1024,"maximum":33554432},
                        "include_hidden":{"type":"boolean"},
                        "include_ignored":{"type":"boolean"}}}"#,
                ),
                output_schema: schema(r#"{"type":"object","required":["mode","results"]}"#),
                permissions: vec![Category::Read],
                platforms: platforms(),
                timeout: Duration::from_secs(60),
                classification: Classification::READ_ONLY,
            },
        }
    }
}

fn escape_regex(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

fn read_text(e: &Entry, max: u64) -> Result<Option<String>, ()> {
    if e.size > max {
        return Err(());
    }
    let mut f = fs::File::open(&e.abs).map_err(|_| ())?;
    let mut buf = Vec::with_capacity(e.size as usize);
    f.by_ref().take(max).read_to_end(&mut buf).map_err(|_| ())?;
    if buf[..buf.len().min(8192)].contains(&0) {
        return Ok(None); // binary
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

struct Counts {
    searched: usize,
    binary: usize,
    too_large: usize,
    unreadable: usize,
}

impl Tool for GrepTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/grep.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let p = input.get("pattern").and_then(|p| p.as_str()).ok_or("missing pattern")?;
        if !flag(input, "fixed_string") {
            Regex::new(p, false).map_err(|e| format!("invalid pattern: {}", e))?;
        }
        if let Some(g) = input.get("glob").and_then(|g| g.as_str()) {
            Glob::new(g)?;
        }
        root_need(input)
    }
    fn execute(&self, ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let root = grant_path(grants)?.to_path_buf();
        let pat = input.get("pattern").and_then(|p| p.as_str()).unwrap_or("").to_string();
        let mode = input.get("output_mode").and_then(|m| m.as_str()).unwrap_or("files_with_matches").to_string();
        let source = if flag(input, "fixed_string") { escape_regex(&pat) } else { pat };
        let source = if flag(input, "whole_word") { format!(r"\b(?:{})\b", source) } else { source };
        let re = Regex::new(&source, flag(input, "case_insensitive")).map_err(|e| ToolError::Failed(format!("invalid pattern: {}", e)))?;
        let glob = input.get("glob").and_then(|g| g.as_str()).map(Glob::new).transpose().map_err(ToolError::Failed)?;
        let ctx_n = uint(input, "context", 0, 20);
        let (before, after) = (uint(input, "before", ctx_n, 20), uint(input, "after", ctx_n, 20));
        let head = uint(input, "head_limit", 250, 5000);
        let offset = uint(input, "offset", 0, usize::MAX);
        let max_bytes = uint(input, "max_file_bytes", 2 << 20, 32 << 20) as u64;
        let opts = WalkOptions { include_hidden: flag(input, "include_hidden"), include_ignored: flag(input, "include_ignored"), max_files: 50_000, max_depth: 64 };
        let walked = walk(&root, &opts, &|rel| glob.as_ref().is_none_or(|g| g.matches(rel)));
        let mut files = walked.files;
        files.sort_by(|a, b| a.rel.cmp(&b.rel));
        let (cancel, deadline) = (ctx.cancel.clone(), ctx.deadline);
        let mode2 = mode.clone();
        // Backtracking recurses once per character, so the search runs on a thread with a large stack.
        let handle = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || -> Result<(Vec<String>, usize, bool, Counts, bool), ToolError> {
                let mut c = Counts { searched: 0, binary: 0, too_large: 0, unreadable: 0 };
                let mut results: Vec<String> = vec![];
                let mut emitted = 0usize; // results produced before offset/head are applied
                let mut total_matches = 0usize;
                let mut truncated = false;
                let mut expensive = false;
                'files: for e in &files {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(ToolError::Cancelled);
                    }
                    if Instant::now() >= deadline {
                        truncated = true;
                        break;
                    }
                    let text = match read_text(e, max_bytes) {
                        Ok(Some(t)) => t,
                        Ok(None) => {
                            c.binary += 1;
                            continue;
                        }
                        Err(()) if e.size > max_bytes => {
                            c.too_large += 1;
                            continue;
                        }
                        Err(()) => {
                            c.unreadable += 1;
                            continue;
                        }
                    };
                    c.searched += 1;
                    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
                    let mut hits: Vec<usize> = vec![];
                    for (i, l) in lines.iter().enumerate() {
                        let chars: Vec<char> = l.chars().take(MAX_LINE_SEARCHED).collect();
                        match re.find(&chars) {
                            Ok(Some(_)) => hits.push(i),
                            Ok(None) => {}
                            Err(_) => {
                                expensive = true;
                                break 'files;
                            }
                        }
                    }
                    if hits.is_empty() {
                        continue;
                    }
                    total_matches += hits.len();
                    let mut push = |s: String, results: &mut Vec<String>| {
                        if emitted >= offset && results.len() < head {
                            results.push(s);
                        } else if emitted >= offset {
                            truncated = true;
                        }
                        emitted += 1;
                    };
                    match mode2.as_str() {
                        "count" => push(format!("{}:{}", e.rel, hits.len()), &mut results),
                        "content" => {
                            let mut shown_upto: i64 = -1;
                            for &h in &hits {
                                let from = h.saturating_sub(before).max((shown_upto + 1) as usize);
                                let to = (h + after).min(lines.len().saturating_sub(1));
                                if from > (shown_upto + 1) as usize && shown_upto >= 0 && (before > 0 || after > 0) {
                                    push("--".to_string(), &mut results);
                                }
                                for (n, l) in lines.iter().enumerate().take(to + 1).skip(from) {
                                    let mark = if hits.binary_search(&n).is_ok() { ':' } else { '-' };
                                    let shown: String = if l.chars().count() > MAX_LINE_SHOWN { format!("{}…", l.chars().take(MAX_LINE_SHOWN).collect::<String>()) } else { (*l).to_string() };
                                    push(format!("{}{}{}{}{}", e.rel, mark, n + 1, mark, shown), &mut results);
                                }
                                shown_upto = to as i64;
                            }
                        }
                        _ => push(e.rel.clone(), &mut results),
                    }
                    if results.len() >= head && emitted > offset + head {
                        truncated = true;
                        break;
                    }
                }
                Ok((results, total_matches, truncated, c, expensive))
            })
            .map_err(|e| ToolError::Failed(format!("cannot start search: {}", e)))?;
        let (results, total, mut truncated, counts, expensive) = handle.join().map_err(|_| ToolError::Failed("search failed unexpectedly".into()))??;
        truncated |= walked.truncated;
        if expensive {
            return Err(ToolError::Failed("pattern is too expensive to evaluate (nested repetition?); simplify it or use fixed_string".into()));
        }
        Ok(Value::obj()
            .with("mode", Value::str(&mode))
            .with("results", Value::Arr(results.iter().map(|s| Value::str(s)).collect()))
            .with("matching_lines", Value::Num(total as f64))
            .with("truncated", Value::Bool(truncated))
            .with("files_searched", Value::Num(counts.searched as f64))
            .with("skipped_binary", Value::Num(counts.binary as f64))
            .with("skipped_too_large", Value::Num(counts.too_large as f64))
            .with("unreadable", Value::Num((counts.unreadable + walked.unreadable) as f64)))
    }
}
