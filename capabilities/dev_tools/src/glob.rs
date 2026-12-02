//! Glob matching and a bounded, symlink-safe directory walk.
//!
//! Patterns: `*` (not across `/`), `**` (any number of directories, also zero), `?`, `[a-z]` / `[!a-z]`, and `{a,b}`
//! alternatives (expanded up front, at most 32 variants). Paths are matched relative to the search root with `/` as
//! the separator on every platform.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Directories skipped unless the caller asks for everything: version control, dependency and build output.
pub const IGNORED_DIRS: &[&str] = &[".git", ".hg", ".svn", "node_modules", "target", "__pycache__", ".nexdra", ".venv", "venv", "dist", "build", ".cache"];
const MAX_VARIANTS: usize = 32;

pub fn expand_braces(p: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = p.chars().collect();
    let mut out = vec![String::new()];
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            let mut depth = 0;
            let mut j = i;
            while j < chars.len() {
                match chars[j] {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            if j >= chars.len() {
                return Err("unclosed { in glob".into());
            }
            let inner: String = chars[i + 1..j].iter().collect();
            let mut alts = vec![];
            let (mut d, mut cur) = (0, String::new());
            for c in inner.chars() {
                match c {
                    '{' => {
                        d += 1;
                        cur.push(c)
                    }
                    '}' => {
                        d -= 1;
                        cur.push(c)
                    }
                    ',' if d == 0 => alts.push(std::mem::take(&mut cur)),
                    _ => cur.push(c),
                }
            }
            alts.push(cur);
            let mut next = vec![];
            for base in &out {
                for a in &alts {
                    for e in expand_braces(a)? {
                        next.push(format!("{}{}", base, e));
                    }
                }
            }
            if next.len() > MAX_VARIANTS {
                return Err(format!("glob expands to more than {} alternatives", MAX_VARIANTS));
            }
            out = next;
            i = j + 1;
        } else {
            for o in out.iter_mut() {
                o.push(chars[i]);
            }
            i += 1;
        }
    }
    Ok(out)
}

fn seg_match(p: &[char], s: &[char]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some(('*', rest)) => (0..=s.len()).any(|k| seg_match(rest, &s[k..])),
        Some(('?', rest)) => !s.is_empty() && seg_match(rest, &s[1..]),
        Some(('[', _)) => {
            let Some(close) = p.iter().skip(2).position(|c| *c == ']').map(|x| x + 2) else {
                return !s.is_empty() && s[0] == '[' && seg_match(&p[1..], &s[1..]);
            };
            if s.is_empty() {
                return false;
            }
            let (neg, body) = if p[1] == '!' || p[1] == '^' { (true, &p[2..close]) } else { (false, &p[1..close]) };
            let mut hit = false;
            let mut i = 0;
            while i < body.len() {
                if i + 2 < body.len() && body[i + 1] == '-' {
                    hit |= body[i] <= s[0] && s[0] <= body[i + 2];
                    i += 3;
                } else {
                    hit |= body[i] == s[0];
                    i += 1;
                }
            }
            hit != neg && seg_match(&p[close + 1..], &s[1..])
        }
        Some((c, rest)) => !s.is_empty() && s[0] == *c && seg_match(rest, &s[1..]),
    }
}

fn path_match(pat: &[&str], path: &[&str]) -> bool {
    match pat.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|k| path_match(rest, &path[k..])),
        Some((p, rest)) => !path.is_empty() && seg_match(&p.chars().collect::<Vec<_>>(), &path[0].chars().collect::<Vec<_>>()) && path_match(rest, &path[1..]),
    }
}

#[derive(Debug, Clone)]
pub struct Glob {
    variants: Vec<Vec<String>>,
    /// A pattern with no `/` matches the file name at any depth (like `*.rs`), as people expect.
    any_depth: bool,
}

impl Glob {
    pub fn new(pattern: &str) -> Result<Glob, String> {
        if pattern.is_empty() || pattern.len() > 1000 {
            return Err("glob must be 1..1000 characters".into());
        }
        let any_depth = !pattern.contains('/');
        let variants = expand_braces(pattern)?.into_iter().map(|v| v.split('/').filter(|s| !s.is_empty()).map(String::from).collect()).collect();
        Ok(Glob { variants, any_depth })
    }
    pub fn matches(&self, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        self.variants.iter().any(|v| {
            let pat: Vec<&str> = v.iter().map(String::as_str).collect();
            if self.any_depth {
                parts.last().is_some_and(|name| path_match(&pat, &[name]))
            } else {
                path_match(&pat, &parts)
            }
        })
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub rel: String,
    pub abs: PathBuf,
    pub mtime: SystemTime,
    pub size: u64,
}

pub struct WalkOptions {
    pub include_hidden: bool,
    pub include_ignored: bool,
    pub max_files: usize,
    pub max_depth: usize,
}

pub struct Walk {
    pub files: Vec<Entry>,
    pub truncated: bool,
    pub unreadable: usize,
}

/// Regular files under `root` (symbolic links are never followed or listed, so a link cannot lead outside the root).
pub fn walk(root: &Path, o: &WalkOptions, keep: &dyn Fn(&str) -> bool) -> Walk {
    let mut w = Walk { files: vec![], truncated: false, unreadable: 0 };
    if root.is_file() {
        if let Ok(m) = fs::metadata(root) {
            let rel = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if keep(&rel) {
                w.files.push(Entry { rel, abs: root.to_path_buf(), mtime: m.modified().unwrap_or(SystemTime::UNIX_EPOCH), size: m.len() });
            }
        }
        return w;
    }
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            w.unreadable += 1;
            continue;
        };
        let mut names: Vec<_> = rd.filter_map(Result::ok).collect();
        names.sort_by_key(|e| e.file_name());
        for e in names {
            let name = e.file_name().to_string_lossy().into_owned();
            if !o.include_hidden && name.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let child_rel = if rel.is_empty() { name.clone() } else { format!("{}/{}", rel, name) };
            if ft.is_dir() {
                if (!o.include_ignored && IGNORED_DIRS.contains(&name.as_str())) || depth + 1 > o.max_depth {
                    continue;
                }
                stack.push((e.path(), child_rel, depth + 1));
            } else if ft.is_file() && keep(&child_rel) {
                if w.files.len() >= o.max_files {
                    w.truncated = true;
                    return w;
                }
                if let Ok(m) = e.metadata() {
                    w.files.push(Entry { rel: child_rel, abs: e.path(), mtime: m.modified().unwrap_or(SystemTime::UNIX_EPOCH), size: m.len() });
                }
            }
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(p: &str, s: &str) -> bool {
        Glob::new(p).unwrap().matches(s)
    }
    #[test]
    fn patterns() {
        assert!(m("*.rs", "src/deep/lib.rs") && !m("*.rs", "src/lib.rsx"));
        assert!(m("src/**/*.rs", "src/a/b/c.rs") && m("src/**/*.rs", "src/c.rs") && !m("src/**/*.rs", "tests/c.rs"));
        assert!(m("**/test_*.py", "a/b/test_x.py") && m("**/test_*.py", "test_x.py"));
        assert!(m("file?.txt", "file1.txt") && !m("file?.txt", "file12.txt"));
        assert!(m("[a-c]*.md", "b.md") && !m("[a-c]*.md", "d.md") && m("[!a-c]*.md", "d.md"));
        assert!(m("*.{ts,tsx}", "a/b.tsx") && !m("*.{ts,tsx}", "a/b.js"));
        assert!(m("src/{a,b}/*.rs", "src/b/x.rs") && !m("src/{a,b}/*.rs", "src/c/x.rs"));
        assert!(Glob::new("{").is_err() && Glob::new("").is_err());
        assert!(Glob::new(&"{a,b}".repeat(6)).is_err(), "too many alternatives");
    }
}
