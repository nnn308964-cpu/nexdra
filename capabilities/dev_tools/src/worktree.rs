//! Git worktrees: worktree_create makes an isolated checkout on a new branch, worktree_list shows them, and
//! worktree_remove deletes one (refusing when it has uncommitted changes, unless forced). Needs `git` on PATH.

use crate::search::{platforms, schema};
use nexdra_kernel::json::Value;
use nexdra_kernel::permissions::{Category, Grant, Target};
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Create,
    List,
    Remove,
}

pub struct WorktreeTool {
    spec: ToolSpec,
    kind: Kind,
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && !n.starts_with('-') && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, ToolError> {
    let out = Command::new("git").args(args).current_dir(cwd).stdin(Stdio::null()).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| ToolError::Failed(format!("cannot run git: {}", e)))?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        return Err(ToolError::Failed(format!("git {} failed: {}", args.first().unwrap_or(&""), e.trim().lines().last().unwrap_or("unknown error"))));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

fn mk(id: &str, name: &str, desc: &str, props: &str, required: &str, class: Classification) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: name.into(),
        description: desc.into(),
        version: "1.0.0".into(),
        input_schema: schema(&format!(r#"{{"type":"object","required":[{}],"additionalProperties":false,"properties":{{{}}}}}"#, required, props)),
        output_schema: schema(r#"{"type":"object"}"#),
        permissions: vec![Category::Execute],
        platforms: platforms(),
        timeout: Duration::from_secs(60),
        classification: class,
    }
}

impl Tool for WorktreeTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: include_str!("../skills/worktree.md").to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        let cwd = s(input, "repo").map(|c| c.into());
        let cmd = match self.kind {
            Kind::List => "git worktree list".to_string(),
            _ => {
                let n = s(input, "name").ok_or("missing name")?;
                if !valid_name(n) {
                    return Err("name may only contain letters, digits, '-', '_' and '.', and must not start with '-' or '.'".into());
                }
                if self.kind == Kind::Create {
                    format!("git worktree add .nexdra/worktrees/{} -b nexdra/{}", n, n)
                } else {
                    format!("git worktree remove .nexdra/worktrees/{}", n)
                }
            }
        };
        Ok(vec![Need { category: Category::Execute, target: Target::Command(cmd), cwd }])
    }
    fn execute(&self, _ctx: &ExecContext, grants: &[Grant], input: &Value) -> Result<Value, ToolError> {
        let cwd = grants.first().and_then(|g| g.cwd()).ok_or_else(|| ToolError::Failed("missing working directory".into()))?;
        git(cwd, &["rev-parse", "--show-toplevel"]).map_err(|_| ToolError::Failed("not inside a git repository".into()))?;
        match self.kind {
            Kind::List => Ok(Value::obj()
                .with("worktrees", Value::Arr(git(cwd, &["worktree", "list", "--porcelain"])?.split("\n\n").filter(|b| !b.trim().is_empty()).map(|b| Value::str(&b.replace('\n', " "))).collect()))),
            Kind::Create => {
                let n = s(input, "name").unwrap_or("");
                let top = git(cwd, &["rev-parse", "--show-toplevel"])?.trim().to_string();
                let dir = Path::new(&top).join(".nexdra").join("worktrees").join(n);
                if dir.exists() {
                    return Err(ToolError::Failed(format!("worktree '{}' already exists", n)));
                }
                let branch = format!("nexdra/{}", n);
                let mut args = vec!["worktree", "add", "-b", &branch];
                let d = dir.display().to_string();
                args.push(&d);
                if let Some(b) = s(input, "base") {
                    if b.starts_with('-') {
                        return Err(ToolError::Failed("base must be a branch or commit".into()));
                    }
                    args.push(b);
                }
                git(cwd, &args)?;
                Ok(Value::obj().with("name", Value::str(n)).with("path", Value::str(&d)).with("branch", Value::str(&branch)))
            }
            Kind::Remove => {
                let n = s(input, "name").unwrap_or("");
                let top = git(cwd, &["rev-parse", "--show-toplevel"])?.trim().to_string();
                let dir = Path::new(&top).join(".nexdra").join("worktrees").join(n);
                if !dir.exists() {
                    return Err(ToolError::Failed(format!("no worktree named '{}'", n)));
                }
                let d = dir.display().to_string();
                let force = input.get("force").and_then(|f| f.as_bool()).unwrap_or(false);
                let dirty = !git(&dir, &["status", "--porcelain"])?.trim().is_empty();
                if dirty && !force {
                    return Err(ToolError::Failed(format!("worktree '{}' has uncommitted changes; commit them or pass force to discard", n)));
                }
                let mut args = vec!["worktree", "remove"];
                if force {
                    args.push("--force");
                }
                args.push(&d);
                git(cwd, &args)?;
                let _ = git(cwd, &["branch", "-D", &format!("nexdra/{}", n)]);
                Ok(Value::obj().with("removed", Value::str(n)).with("discarded_changes", Value::Bool(dirty)))
            }
        }
    }
}

pub fn register(exec: &Executor) -> Result<(), String> {
    let name = r#""name":{"type":"string","minLength":1,"maxLength":64},"repo":{"type":"string","maxLength":4096}"#;
    exec.register(Arc::new(WorktreeTool {
        kind: Kind::Create,
        spec: mk(
            "worktree_create",
            "EnterWorktree",
            "Create an isolated git worktree on a new branch.",
            &format!(r#"{},"base":{{"type":"string","maxLength":200}}"#, name),
            r#""name""#,
            Classification::EXECUTE,
        ),
    }))?;
    exec.register(Arc::new(WorktreeTool {
        kind: Kind::List,
        spec: mk("worktree_list", "ListWorktrees", "List git worktrees.", r#""repo":{"type":"string","maxLength":4096}"#, "", Classification::READ_ONLY),
    }))?;
    exec.register(Arc::new(WorktreeTool {
        kind: Kind::Remove,
        spec: mk("worktree_remove", "ExitWorktree", "Remove a worktree made by worktree_create.", &format!(r#"{},"force":{{"type":"boolean"}}"#, name), r#""name""#, Classification::EXECUTE),
    }))?;
    Ok(())
}
