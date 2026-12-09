//! `nexdra create scaffold|check`: drafting a feature package (a skill) safely, so a model can write one and a person can approve it.
//!
//! The request was "the model builds an item into a draft folder, it is tested, and it is activated on approval". A feature package is
//! DATA (see `nexdra_features::manifest`: skills, workflows, agents; no code, no authority), which is what makes this safe to offer now:
//!
//! 1. `nexdra create scaffold --id ID --dir DIR` writes a VALID skeleton (`feature.json`, `skills/ID/skill.json`, `SKILL.md`) into a
//!    draft folder (refused if the folder is not empty). The model then edits `SKILL.md` with its ordinary Write tool; the draft folder
//!    is in the workspace, never in Nexdra's own storage.
//! 2. `nexdra create check --path DIR` runs the SAME strict validation as every installed feature and reports what it would provide,
//!    every problem, and the size. Nothing is installed.
//! 3. Activation is the person's decision with the existing commands: `nexdra features install --path DIR` (installs DISABLED), then
//!    `nexdra features enable --id ID`. There is no tool that installs or enables.
//!
//! Not covered: drafts that contain CODE (extensions, hooks, MCP servers, adapters). Those would run with the user's rights, so they are
//! not created this way; and "tested" here means validated (structure, names, sizes, links), not that the skill's advice is good.

use nexdra_features::manifest;
use nexdra_kernel::json::Value;
use std::path::Path;

pub fn scaffold(dir: &Path, id: &str, description: &str) -> Result<Value, String> {
    if !manifest::id_ok(id) {
        return Err("--id may only use a-z, 0-9, '-' and '_' (at most 40 characters)".into());
    }
    let description = description.trim();
    let description = if description.is_empty() { "Describe in one sentence when this skill should be used." } else { description };
    if description.len() > 300 || description.contains('"') || description.contains('\\') || description.chars().any(|c| c.is_control()) {
        return Err("--description must be one plain line of at most 300 characters without quotes or backslashes".into());
    }
    if dir.exists() && std::fs::read_dir(dir).map_err(|e| e.to_string())?.next().is_some() {
        return Err(format!("{} is not empty: scaffold into a new or empty folder", dir.display()));
    }
    let skill = dir.join("skills").join(id);
    std::fs::create_dir_all(&skill).map_err(|e| format!("{}: {}", skill.display(), e))?;
    let write = |p: std::path::PathBuf, text: String| std::fs::write(&p, text).map_err(|e| format!("{}: {}", p.display(), e));
    write(dir.join("feature.json"), format!("{{\"id\":\"{id}\",\"name\":\"{id}\",\"version\":\"0.1.0\",\"summary\":\"{description}\"}}\n"))?;
    write(skill.join("skill.json"), format!("{{\"name\":\"{id}\",\"description\":\"{description}\",\"version\":\"0.1.0\"}}\n"))?;
    write(skill.join("SKILL.md"), format!("# {id}\n\nWrite here, in plain instructions, how to do this task: when to use it, the steps, and what to check.\n"))?;
    Ok(Value::obj()
        .with("type", Value::str("create_scaffold"))
        .with("dir", Value::str(&dir.display().to_string()))
        .with("id", Value::str(id))
        .with("next", Value::str(&format!("Edit {}/SKILL.md, then: nexdra create check --path {}", skill.display(), dir.display()))))
}

pub fn check(dir: &Path) -> Result<Value, String> {
    match manifest::validate(dir) {
        Ok(m) => {
            let files = manifest::walk(dir).unwrap_or_default();
            let bytes: u64 = files.iter().map(|f| f.1).sum();
            Ok(Value::obj()
                .with("type", Value::str("create_check"))
                .with("valid", Value::Bool(true))
                .with("id", Value::str(&m.id))
                .with("version", Value::str(&m.version.to_string()))
                .with("summary", Value::str(&m.summary))
                .with("skills", Value::Arr(m.provides.skills.iter().map(|s| Value::str(s)).collect()))
                .with("workflows", Value::Arr(m.provides.workflows.iter().map(|s| Value::str(s)).collect()))
                .with("agents", Value::Arr(m.provides.agents.iter().map(|s| Value::str(s)).collect()))
                .with("files", Value::Num(files.len() as f64))
                .with("bytes", Value::Num(bytes as f64))
                .with(
                    "next",
                    Value::str(&format!(
                        "Nothing was installed. If you approve this draft: nexdra features install --path {} (installs it disabled), then nexdra features enable --id {}. Read SKILL.md first: once enabled, a model may follow it.",
                        dir.display(),
                        m.id
                    )),
                ))
        }
        Err(problems) => Ok(Value::obj().with("type", Value::str("create_check")).with("valid", Value::Bool(false)).with("problems", Value::Arr(problems.iter().map(|p| Value::str(p)).collect()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nexdra-create-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_scaffold_is_valid_as_it_is_and_check_says_what_it_would_install() {
        let d = temp("ok");
        let v = scaffold(&d, "release-notes", "Write release notes from a list of changes.").unwrap();
        assert!(v.get("next").and_then(|n| n.as_str()).unwrap().contains("create check"));
        let c = check(&d).unwrap();
        assert_eq!(c.get("valid").and_then(|b| b.as_bool()), Some(true), "{:?}", c);
        assert_eq!(c.get("id").and_then(|s| s.as_str()), Some("release-notes"));
        assert_eq!(c.get("skills").and_then(|s| s.as_array()).map(|a| a.len()), Some(1));
        assert!(c.get("next").and_then(|n| n.as_str()).unwrap().contains("Nothing was installed"));
        assert!(manifest::validate(&d).is_ok(), "the skeleton passes the strict validation unchanged");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn bad_input_is_refused_and_a_non_empty_folder_is_never_overwritten() {
        let d = temp("bad");
        for id in ["", "Has Space", "../x", "UPPER", &"a".repeat(41)] {
            assert!(scaffold(&d, id, "x").is_err(), "{}", id);
        }
        for desc in ["has \"quotes\"", "back\\slash", "new\nline", &"d".repeat(301)] {
            assert!(scaffold(&d, "ok", desc).is_err(), "{:?}", desc);
        }
        assert!(!d.exists(), "nothing is written for refused input");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("keep.txt"), "mine").unwrap();
        assert!(scaffold(&d, "ok", "x").unwrap_err().contains("not empty"));
        assert_eq!(std::fs::read_to_string(d.join("keep.txt")).unwrap(), "mine");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn check_reports_every_problem_of_a_draft_that_is_not_data() {
        let d = temp("evil");
        scaffold(&d, "pack", "A pack").unwrap();
        std::fs::write(d.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        std::fs::write(d.join("feature.json"), "{\"id\":\"pack\",\"name\":\"p\",\"version\":\"0.1.0\",\"summary\":\"s\",\"permissions\":[\"write\"]}").unwrap();
        let c = check(&d).unwrap();
        assert_eq!(c.get("valid").and_then(|b| b.as_bool()), Some(false));
        let text = nexdra_kernel::json::to_string(&c);
        assert!(text.contains("permissions") || text.contains("not allowed"), "{}", text);
        let _ = std::fs::remove_dir_all(d);
        assert_eq!(check(&temp("missing")).unwrap().get("valid").and_then(|b| b.as_bool()), Some(false));
    }
}
