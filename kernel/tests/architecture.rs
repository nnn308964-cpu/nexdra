//! Architecture tests: boundaries stated in the spec (Part XX) that are checkable today.

use std::fs;
use std::path::{Path, PathBuf};

fn kernel_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            rust_sources(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn kernel_has_no_third_party_dependencies() {
    let manifest = fs::read_to_string(kernel_dir().join("Cargo.toml")).unwrap();
    let mut in_deps = false;
    for line in manifest.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_deps = l.starts_with("[dependencies") || l.starts_with("[dev-dependencies") || l.starts_with("[build-dependencies");
            continue;
        }
        if in_deps && !l.is_empty() && !l.starts_with('#') {
            panic!("third-party dependency not allowed in Phase 1 (DECISIONS D-003): {}", l);
        }
    }
}

#[test]
fn source_only_imports_std_or_own_crate() {
    let mut files = Vec::new();
    rust_sources(&kernel_dir().join("src"), &mut files);
    assert!(!files.is_empty());
    for f in files {
        for (n, line) in fs::read_to_string(&f).unwrap().lines().enumerate() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("use ") {
                // External crates are lowercase snake_case; a leading CamelCase name is a
                // local type or enum (e.g. `use ModuleState::*;`).
                let local_type = rest.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                let ok = local_type || ["std::", "crate::", "super::", "self::", "nexdra_kernel::"].iter().any(|p| rest.starts_with(p));
                assert!(ok, "{}:{} unexpected import: {}", f.display(), n + 1, l);
            }
            assert!(!l.starts_with("extern crate"), "{}:{} extern crate not allowed", f.display(), n + 1);
        }
    }
}

#[test]
fn kernel_does_not_reference_upper_layers() {
    let forbidden = ["../runtime", "../intelligence", "../capabilities", "../orchestration", "../state", "../interfaces", "../prompts"];
    let mut files = Vec::new();
    rust_sources(&kernel_dir().join("src"), &mut files);
    for f in files {
        let text = fs::read_to_string(&f).unwrap();
        for bad in forbidden {
            assert!(!text.contains(bad), "{} references {}", f.display(), bad);
        }
    }
}

#[test]
fn platform_specific_calls_stay_in_platform_module() {
    // OS-specific cfg and std::os usage must live in platform.rs only.
    let mut files = Vec::new();
    rust_sources(&kernel_dir().join("src"), &mut files);
    for f in files {
        if f.file_name().is_some_and(|n| n == "platform.rs") {
            continue;
        }
        let text = fs::read_to_string(&f).unwrap();
        assert!(!text.contains("target_os"), "{} uses target_os outside platform.rs", f.display());
        assert!(!text.contains("std::os::"), "{} uses std::os outside platform.rs", f.display());
    }
}

#[test]
fn ungated_process_spawning_is_not_used_by_production_code() {
    let mut files = Vec::new();
    for dir in ["kernel/src", "runtime", "capabilities"] {
        let d = kernel_dir().join("..").join(dir);
        if d.exists() {
            rust_sources(&d, &mut files);
        }
    }
    for f in files {
        let path = f.to_string_lossy().replace('\\', "/");
        if path.ends_with("kernel/src/process.rs") || path.contains("/tests/") {
            continue;
        }
        let text = fs::read_to_string(&f).unwrap();
        assert!(!text.contains("spawn_unchecked"), "{} calls spawn_unchecked; use spawn_authorized", f.display());
    }
}
