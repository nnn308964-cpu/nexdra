//! Emergency Lockdown through the REAL host binary: the person's `lockdown` command switches the file that every host watches.
use std::process::{Command, Stdio};

fn run(args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_nexdra-host")).args(args).stdin(Stdio::null()).output().unwrap();
    String::from_utf8_lossy(&o.stdout).to_string()
}

#[test]
fn lockdown_on_off_and_status_switch_the_watched_file_and_unknown_words_are_refused() {
    let dir = std::env::temp_dir().join(format!("nexdra-lockcli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let d = dir.to_string_lossy().to_string();
    let file = dir.join(nexdra_kernel::permissions::LOCKDOWN_FILE);
    assert!(run(&["lockdown", "status", "--state", &d]).contains("\"on\":false"));
    assert!(run(&["lockdown", "on", "--state", &d]).contains("\"on\":true"));
    assert!(file.exists(), "the file every running host watches exists");
    assert!(run(&["lockdown", "status", "--state", &d]).contains("\"on\":true"));
    assert!(run(&["lockdown", "off", "--state", &d]).contains("\"on\":false"));
    assert!(!file.exists());
    assert!(!run(&["lockdown", "maybe", "--state", &d]).contains("\"type\":\"lockdown\""), "an unknown word changes nothing and reports no state");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recommend_reads_a_catalogue_file_and_installs_nothing() {
    let f = std::env::temp_dir().join(format!("nexdra-rec-{}.json", std::process::id()));
    std::fs::write(&f, r#"{"source":"c","entries":[{"id":"github","name":"GitHub","description":"Work with issues and pull requests","transport":"stdio","install":"npx x"},{"id":"bad id","name":"x","description":"y","transport":"stdio"}]}"#).unwrap();
    let out = run(&["recommend", "--file", &f.to_string_lossy(), "--query", "pull requests"]);
    assert!(out.contains("\"id\":\"github\"") && out.contains("\"installs_nothing\":true") && out.contains("bad id"), "{}", out);
    let _ = std::fs::remove_file(&f);
}
