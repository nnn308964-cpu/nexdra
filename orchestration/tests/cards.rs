use nexdra_kernel::json;
use nexdra_orchestration::cards::{scan, AgentCardSource};
use nexdra_tool_runtime::catalog::{CapabilitySource, Catalog};
use std::path::PathBuf;
use std::sync::Arc;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nexdra-cards-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn card(root: &std::path::Path, id: &str, body: &str) {
    std::fs::create_dir_all(root.join(id)).unwrap();
    std::fs::write(root.join(id).join("agent.json"), body).unwrap();
}

const GOOD: &str = r#"{"id":"reviewer","name":"Reviewer","version":"1.0.0","summary":"Reviews diffs for defects.","strengths":["reading diffs"],"not_for":["writing code"],"tags":["review"],"needs_tools":["read"],"prompt":"prompt.md"}"#;

#[test]
fn with_no_cards_there_are_no_agents() {
    let d = dir("none");
    assert!(AgentCardSource::new(d.clone()).list().is_empty());
    assert!(AgentCardSource::new(d.join("missing")).list().is_empty());
}

#[test]
fn a_valid_card_is_discoverable_inspectable_and_loadable_with_its_prompt() {
    let d = dir("ok");
    card(&d, "reviewer", GOOD);
    std::fs::write(d.join("reviewer/prompt.md"), "Review carefully.").unwrap();
    let cat = Catalog::new();
    cat.add_source(Arc::new(AgentCardSource::new(d)));
    let r = cat.search("review diffs", Some("agent"), &[], None, 1, 10);
    assert_eq!(r.get("total").unwrap().as_i64(), Some(1));
    let i = cat.inspect("agent", "reviewer").unwrap();
    assert_eq!(i.get("may_speak_to_user").unwrap().as_bool(), Some(false), "default: an agent does not talk to the user");
    assert!(i.get("authority").unwrap().as_str().unwrap().starts_with("none"));
    let l = cat.load("agent", "reviewer").unwrap();
    assert_eq!(l.get("guidance").unwrap().as_str(), Some("Review carefully."));
    assert!(cat.loaded().is_empty(), "loading a card activates no tool");
}

#[test]
fn a_card_cannot_grant_authority_or_be_malformed() {
    let d = dir("bad");
    card(&d, "greedy", &GOOD.replace("reviewer", "greedy").replace("\"tags\"", "\"permissions\":[\"WRITE\"],\"tags\""));
    card(&d, "mismatch", GOOD);
    card(&d, "nolists", r#"{"id":"nolists","name":"n","version":"1.0.0","summary":"s"}"#);
    card(&d, "junk", "{not json");
    card(&d, "escape", &GOOD.replace("reviewer", "escape").replace("prompt.md", "../x.md"));
    let (ok, bad) = scan(&d);
    assert!(ok.is_empty(), "{:?}", ok.iter().map(|c| &c.id).collect::<Vec<_>>());
    let why = |l: &str| bad.iter().find(|b| b.0 == l).unwrap().1.clone();
    assert!(why("greedy").contains("cannot grant authority"));
    assert!(why("mismatch").contains("directory name"));
    assert!(why("nolists").contains("strengths"));
    assert!(why("junk").contains("JSON"));
    assert!(why("escape").contains("relative path"));
    let src = AgentCardSource::new(d);
    assert!(src.load("greedy").is_err());
    assert!(src.list().iter().all(|x| format!("{:?}", x.status).contains("Invalid")), "invalid cards are listed with the reason, not hidden");
    let _ = json::parse("{}");
}

#[test]
fn an_oversized_or_escaping_prompt_is_refused() {
    let d = dir("prompt");
    card(&d, "reviewer", GOOD);
    std::fs::write(d.join("reviewer/prompt.md"), "x".repeat(20_000)).unwrap();
    assert!(AgentCardSource::new(d.clone()).load("reviewer").unwrap_err().contains("16 KiB"));
    std::fs::remove_file(d.join("reviewer/prompt.md")).unwrap();
    std::fs::write(d.join("secret.txt"), "s").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(d.join("secret.txt"), d.join("reviewer/prompt.md")).unwrap();
    #[cfg(unix)]
    assert!(AgentCardSource::new(d).load("reviewer").unwrap_err().contains("escapes"));
}
