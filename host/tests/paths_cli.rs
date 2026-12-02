//! CWD independence: where Nexdra keeps its data never depends on the directory it was started from.

use nexdra_kernel::json::{self, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

fn base(tag: &str) -> PathBuf {
    let b = std::env::temp_dir().join(format!("nexdra-paths-cli-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&b);
    std::fs::create_dir_all(&b).unwrap();
    std::fs::canonicalize(&b).unwrap()
}
fn paths(cwd: &Path, home: &Path, extra: &[&str], env: &[(&str, &str)]) -> Value {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexdra-host"));
    c.arg("paths").args(extra).current_dir(cwd).env_remove("XDG_DATA_HOME").env_remove("NEXDRA_DATA_DIR").env_remove("NEXDRA_STATE_DIR").env("HOME", home);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    json::parse(String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("{}")).unwrap_or(Value::Null)
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

#[test]
fn the_same_location_from_any_directory_and_all_of_it_absolute() {
    let b = base("any");
    let (d1, d2, home) = (b.join("one"), b.join("two"), b.join("home"));
    for d in [&d1, &d2, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (a, c) = (paths(&d1, &home, &[], &[]), paths(&d2, &home, &[], &[]));
    assert_eq!(s(&a, "root"), s(&c, "root"));
    assert_eq!(s(&a, "source"), "platform-default");
    assert!(s(&a, "root").starts_with(home.to_str().unwrap()));
    for n in ["config", "state", "cache", "logs", "sessions", "conversations", "memory", "credentials", "plugins", "skills", "databases", "backups", "temp"] {
        assert!(Path::new(s(&a, n)).is_absolute() && s(&a, n).starts_with(s(&a, "root")), "{}", n);
    }
}

#[test]
fn flag_and_environment_win_and_a_relative_flag_is_fixed_against_the_start_directory_once() {
    let b = base("over");
    let home = b.join("home");
    std::fs::create_dir_all(&home).unwrap();
    assert_eq!(s(&paths(&b, &home, &["--state", "/somewhere/else"], &[]), "root"), "/somewhere/else");
    assert_eq!(s(&paths(&b, &home, &[], &[("NEXDRA_DATA_DIR", "/from/env")]), "root"), "/from/env");
    assert_eq!(s(&paths(&b, &home, &["--state", "rel"], &[]), "root"), b.join("rel").to_str().unwrap());
}

#[test]
fn an_older_dot_nexdra_is_kept_in_use_until_a_central_directory_exists_and_is_never_touched() {
    let b = base("legacy");
    let (cwd, home) = (b.join("proj"), b.join("home"));
    std::fs::create_dir_all(cwd.join(".nexdra")).unwrap();
    std::fs::write(cwd.join(".nexdra/keep.txt"), "x").unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let v = paths(&cwd, &home, &[], &[]);
    assert_eq!((s(&v, "source"), s(&v, "root")), ("legacy-current-directory", cwd.join(".nexdra").to_str().unwrap()));
    std::fs::create_dir_all(home.join(".local/share/nexdra")).unwrap();
    assert_eq!(s(&paths(&cwd, &home, &[], &[]), "source"), "platform-default");
    assert_eq!(std::fs::read_to_string(cwd.join(".nexdra/keep.txt")).unwrap(), "x");
}

#[test]
fn termux_layout_stays_inside_the_termux_home() {
    let b = base("termux");
    let home = b.join("data/data/com.termux/files/home");
    std::fs::create_dir_all(&home).unwrap();
    let v = paths(&b, &home, &[], &[("PREFIX", "/data/data/com.termux/files/usr")]);
    assert!(s(&v, "root").starts_with(home.to_str().unwrap()), "{}", s(&v, "root"));
}

#[test]
fn without_a_home_the_host_refuses_instead_of_using_a_relative_path() {
    let b = base("nohome");
    let o = Command::new(env!("CARGO_BIN_EXE_nexdra-host")).arg("paths").current_dir(&b).env_clear().output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && text.contains("NEXDRA_DATA_DIR"), "{}", text);
}

#[test]
fn static_check_no_source_falls_back_to_a_current_directory_state() {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            if p.is_dir() {
                if !["target", "tests", "node_modules", ".git", "test"].contains(&n.as_str()) {
                    walk(&p, out);
                }
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("rs" | "ts")) {
                out.push(p);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = vec![];
    for d in ["host", "kernel", "capabilities", "runtime", "interfaces"] {
        walk(&root.join(d), &mut files);
    }
    for f in files {
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(!t.contains("\"./.nexdra\"") && !t.contains("?? \".nexdra\""), "{} falls back to ./.nexdra", f.display());
    }
}

#[test]
fn migrate_copies_the_legacy_directory_into_the_central_one_and_afterwards_the_central_one_is_used() {
    let b = base("migrate");
    let (cwd, home) = (b.join("proj"), b.join("home"));
    std::fs::create_dir_all(cwd.join(".nexdra/sessions")).unwrap();
    std::fs::write(cwd.join(".nexdra/sessions/s1.json"), "data").unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let run = |args: &[&str]| {
        let o =
            Command::new(env!("CARGO_BIN_EXE_nexdra-host")).arg("migrate").args(args).current_dir(&cwd).env_remove("XDG_DATA_HOME").env_remove("NEXDRA_DATA_DIR").env("HOME", &home).output().unwrap();
        (o.status.success(), json::parse(String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("{}")).unwrap_or(Value::Null))
    };
    let (ok, dry) = run(&["--dry-run"]);
    assert!(ok && dry.get("dry_run").and_then(|v| v.as_bool()) == Some(true) && !home.join(".local/share/nexdra").exists());
    let (ok, done) = run(&[]);
    assert!(ok, "{}", json::to_string(&done));
    assert_eq!(std::fs::read_to_string(home.join(".local/share/nexdra/sessions/s1.json")).unwrap(), "data");
    assert!(cwd.join(".nexdra/sessions/s1.json").exists(), "the original stays");
    assert_eq!(s(&paths(&cwd, &home, &[], &[]), "source"), "platform-default", "from now on the central directory is used");
    assert!(!run(&[]).0, "a second migration refuses to merge");
}
