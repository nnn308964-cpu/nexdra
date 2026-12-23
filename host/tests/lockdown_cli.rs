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

#[test]
fn lockdown_withdraws_waiting_prepared_actions_and_the_screen_and_cancel_commands_work_on_the_real_host() {
    use nexdra_kernel::dispatch::{Dispatched, Dispatcher};
    use nexdra_kernel::json::{self, Value};
    use nexdra_kernel::pending::Store;
    use nexdra_kernel::permissions::Principal;
    use std::sync::Arc;
    let dir = std::env::temp_dir().join(format!("nexdra-lockscreen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_string_lossy().to_string();
    let who = Principal::root("agent", &[], &[], &[]).unwrap();
    let params = Value::obj().with("level", Value::str("on"));
    let disp = Dispatcher::new(Arc::new(Store::open(dir.join("prepared-actions.json")).unwrap()), Box::new(|| false));
    disp.register("harness.compression", Box::new(|_, _| Ok(Value::obj()))).unwrap();
    let keep = disp.record_approval("harness.compression", &params, &who, "Turn compression on?").unwrap();
    let drop_one = disp.record_approval("harness.compression", &params, &who, "Turn compression on again?").unwrap();
    let screen = json::parse(run(&["permissions-screen", "--state", &d]).trim()).unwrap();
    assert_eq!(screen.get("waiting_actions").unwrap().as_array().unwrap().len(), 2, "the person sees what the AI could still do");
    // the person withdraws one
    assert!(run(&["permissions-cancel", "--id", &drop_one, "--state", &d]).contains("\"withdrawn\":true"));
    assert!(matches!(disp.execute("harness.compression", Some(&drop_one), &params, &who), Dispatched::Refused(_)));
    // lockdown withdraws the rest, so lifting it later does not bring them back
    let on = run(&["lockdown", "on", "--state", &d]);
    assert!(on.contains("\"withdrawn_prepared_actions\":1"), "{}", on);
    run(&["lockdown", "off", "--state", &d]);
    assert!(matches!(disp.execute("harness.compression", Some(&keep), &params, &who), Dispatched::Refused(_)), "an approval from before the lockdown is gone");
    let after = json::parse(run(&["permissions-screen", "--state", &d]).trim()).unwrap();
    assert!(after.get("waiting_actions").unwrap().as_array().unwrap().is_empty());
    let changes = format!("{}", json::to_string(after.get("recent_changes").unwrap()));
    assert!(changes.contains("lockdown.on") && changes.contains("prepared.withdrawn"), "the changes are in the audit view: {}", changes);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_operations_command_reports_the_registry_version_the_kernel_computes() {
    let out = run(&["operations"]);
    let want = format!("\"registry_version\":\"{}\"", nexdra_kernel::operations::registry_version());
    assert!(out.contains(&want), "the listing carries the same version the dispatcher's build computes: {}", &out[..out.len().min(200)]);
}
