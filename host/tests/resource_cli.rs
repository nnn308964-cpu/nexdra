//! End-to-end through the real `nexdra-host` binary: registry persistence, the missing-specification gate and secret
//! refusal. No adapter ships, so nothing here executes a resource operation (that is covered by runtime/resources tests
//! with a MOCK adapter).

use std::process::Command;

fn host(state: &std::path::Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_nexdra-host")).args(args).arg("--state").arg(state).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn register_requires_spec_and_secrets_are_never_stored() {
    let d = std::env::temp_dir().join(format!("nexdra-rescli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (ok, out) = host(&d, &["resource", "register", "Work", "Mail", "--type", "mailbox", "--auth", "api_key", "--secret", "work-key"]);
    assert!(ok, "{}", out);
    assert!(out.contains("work-mail") && out.contains("SPECIFICATION_REQUIRED"), "{}", out);
    let (_, list) = host(&d, &["resource", "list"]);
    assert!(list.contains("SPECIFICATION_REQUIRED"), "{}", list);
    // activation is blocked without a specification
    let (ok, out) = host(&d, &["resource", "activate", "work-mail"]);
    assert!(!ok, "{}", out);
    let (_, adv) = host(&d, &["resource", "advance", "work-mail"]);
    assert!(adv.contains("SPECIFICATION_REQUIRED"), "{}", adv);
    // a secret value comes from stdin, is stored encrypted and is never shown
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexdra-host"))
        .args(["secrets", "set", "work-key"])
        .arg("--state")
        .arg(&d)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(c.stdin.as_mut().unwrap(), b"tok_CLISECRET_424242\n").unwrap();
    let o = c.wait_with_output().unwrap();
    let so = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success() && !so.contains("CLISECRET"), "{}", so);
    let (_, l) = host(&d, &["secrets", "list"]);
    assert!(l.contains("work-key") && !l.contains("CLISECRET"), "{}", l);
    let vault = std::fs::read(d.join("resources").join("vault.sealed")).unwrap();
    assert!(!String::from_utf8_lossy(&vault).contains("CLISECRET"));
    let (ok, out) = host(&d, &["secrets", "set", "empty"]);
    assert!(!ok, "an empty secret must be refused: {}", out);
    // the registry file never contains a secret value (none was ever given) and keeps the alias only
    let reg = std::fs::read_to_string(d.join("resources").join("registry.json")).unwrap();
    assert!(reg.contains("work-key"));
}
