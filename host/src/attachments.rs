//! Long pasted texts the interface saved as attachments (`<state>/attachments/`), and which conversation each one belongs to.
//!
//! The interface writes the file (exactly the pasted text) and names it on the run (`--attachments NAME,NAME`). Here the host links each
//! named file to the conversation of the run, once; a file already linked to another conversation is not shared (it is reported and
//! skipped). The agent then gets `read_attachment` for the names linked to its conversation, including those from earlier turns, so a
//! reopened conversation still finds them. Nothing here reads or interprets the text.

use nexdra_builtin_tools::attachment::valid_name;
use nexdra_kernel::json::{self, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn dir(state: &Path) -> PathBuf {
    state.join("attachments")
}

fn links_path(state: &Path) -> PathBuf {
    dir(state).join("links.json")
}

fn load(state: &Path) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(links_path(state)) else { return BTreeMap::new() };
    let Ok(v) = json::parse(&text) else { return BTreeMap::new() };
    v.get("files").and_then(|f| f.as_object()).map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|c| (k.clone(), c.to_string()))).collect()).unwrap_or_default()
}

fn save(state: &Path, links: &BTreeMap<String, String>) -> Result<(), String> {
    let mut files = Value::obj();
    for (k, c) in links {
        files = files.with(k, Value::str(c));
    }
    let text = json::to_string(&Value::obj().with("version", Value::Num(1.0)).with("files", files));
    let path = links_path(state);
    std::fs::create_dir_all(dir(state)).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Links the requested attachments to `conversation` and returns every name linked to it (sorted), plus a warning per refused name.
pub fn link(state: &Path, conversation: &str, requested: &[String]) -> (Vec<String>, Vec<String>) {
    let mut links = load(state);
    let mut warnings = Vec::new();
    let mut changed = false;
    for name in requested {
        if !valid_name(name) || name == "links.json" || !dir(state).join(name).is_file() {
            warnings.push(format!("attachment '{}' was not found and is not attached", name.chars().take(60).collect::<String>()));
            continue;
        }
        match links.get(name) {
            Some(c) if c != conversation => warnings.push(format!("attachment '{}' belongs to another conversation and is not attached here", name)),
            Some(_) => {}
            None => {
                links.insert(name.clone(), conversation.to_string());
                changed = true;
            }
        }
    }
    if changed {
        if let Err(e) = save(state, &links) {
            warnings.push(format!("attachments could not be recorded: {}", e));
        }
    }
    let names = links.iter().filter(|(n, c)| c.as_str() == conversation && dir(state).join(n).is_file()).map(|(n, _)| n.clone()).collect();
    (names, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("nexdra-att-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(dir(&p)).unwrap();
        p
    }

    #[test]
    fn a_file_is_linked_once_and_found_again_by_its_conversation() {
        let s = tmp("link");
        std::fs::write(dir(&s).join("pasted-content-001.txt"), "x").unwrap();
        std::fs::write(dir(&s).join("pasted-content-002.txt"), "y").unwrap();
        let (names, w) = link(&s, "c1", &["pasted-content-001.txt".to_string()]);
        assert_eq!((names, w.len()), (vec!["pasted-content-001.txt".to_string()], 0));
        // a later turn of the same conversation names another file: both are available
        let (names, _) = link(&s, "c1", &["pasted-content-002.txt".to_string()]);
        assert_eq!(names.len(), 2);
        // a turn that names nothing still sees them (a reopened conversation)
        assert_eq!(link(&s, "c1", &[]).0.len(), 2);
        // another conversation neither sees nor takes them
        let (other, w) = link(&s, "c2", &["pasted-content-001.txt".to_string()]);
        assert!(other.is_empty() && w.len() == 1, "{:?}", w);
    }

    #[test]
    fn names_that_are_not_plain_files_are_refused() {
        let s = tmp("bad");
        std::fs::write(s.join("secret.txt"), "no").unwrap();
        let req: Vec<String> = ["../secret.txt", "links.json", "missing.txt", ".x"].iter().map(|x| x.to_string()).collect();
        let (names, w) = link(&s, "c1", &req);
        assert!(names.is_empty());
        assert_eq!(w.len(), 4);
    }
}
