//! Dependency Manager against stand-in `openssl` programs: missing, LibreSSL (unsupported), present-but-broken and
//! the real tool. NEXDRA_OPENSSL is process-wide, so these run in one test.
use nexdra_kernel::deps::{self, Status};
use std::os::unix::fs::PermissionsExt;

fn script(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{}\n", body)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.to_string_lossy().into()
}

#[test]
fn openssl_states_degrade_only_the_capability_and_never_fall_back() {
    let dir = std::env::temp_dir().join(format!("nx-depstest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = deps::find("openssl").unwrap();

    std::env::set_var("NEXDRA_OPENSSL", dir.join("absent").to_string_lossy().to_string());
    let v = deps::verify(&d);
    assert!(matches!(v.status, Status::Missing { .. }) && !v.active());

    std::env::set_var("NEXDRA_OPENSSL", script(&dir, "libre", "echo 'LibreSSL 3.8.2'"));
    let v = deps::verify(&d);
    assert!(matches!(v.status, Status::Unsupported { .. }) && !v.active());

    std::env::set_var("NEXDRA_OPENSSL", script(&dir, "old", "echo 'OpenSSL 1.1.1w  11 Sep 2023'"));
    assert!(matches!(deps::verify(&d).status, Status::Unsupported { .. }));

    // Claims to be OpenSSL 3 but cannot do anything: present by version, broken by the functional check.
    std::env::set_var("NEXDRA_OPENSSL", script(&dir, "liar", "[ \"$1\" = version ] && echo 'OpenSSL 3.0.0 7 Sep 2021' && exit 0; exit 1"));
    let v = deps::verify(&d);
    assert!(matches!(v.status, Status::Present { .. }));
    assert!(matches!(v.functional, Some(Err(_))) && !v.active(), "a version string alone must not activate the capability");
    let j = nexdra_kernel::json::to_string(&deps::status_json(&d, &v));
    assert!(j.contains("\"state\":\"broken\"") && j.contains("\"active\":false"));

    std::env::remove_var("NEXDRA_OPENSSL");
    let v = deps::verify(&d);
    if matches!(v.status, Status::Present { .. }) {
        assert!(v.active(), "real OpenSSL passes the seal/unseal/tamper round trip: {:?}", v.functional);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
