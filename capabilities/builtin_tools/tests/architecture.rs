//! Architecture tests for the tool runtime (layer 2) and built-in tools (layer 4).

use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn dependency_lines(manifest: &Path) -> Vec<String> {
    let text = fs::read_to_string(manifest).unwrap();
    let mut in_deps = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_deps = l.contains("dependencies");
            continue;
        }
        if in_deps && !l.is_empty() && !l.starts_with('#') {
            out.push(l.to_string());
        }
    }
    out
}

#[test]
fn only_internal_path_dependencies_are_allowed() {
    for krate in ["runtime/tool_registry", "capabilities/builtin_tools"] {
        for dep in dependency_lines(&repo().join(krate).join("Cargo.toml")) {
            assert!(dep.starts_with("nexdra-") && dep.contains("path ="), "{}: third-party or non-path dependency: {}", krate, dep);
        }
    }
}

#[test]
fn layering_is_respected() {
    // the kernel depends on nothing; layer 2 depends only on the kernel; layer 4 may use layers 1 and 2
    assert!(dependency_lines(&repo().join("kernel/Cargo.toml")).is_empty());
    let runtime = dependency_lines(&repo().join("runtime/tool_registry/Cargo.toml")).join("\n");
    assert!(runtime.contains("nexdra-kernel") && !runtime.contains("builtin"), "layer 2 must not depend on layer 4: {}", runtime);
    let mut files = Vec::new();
    rs_files(&repo().join("runtime/tool_registry/src"), &mut files);
    for f in files {
        assert!(!fs::read_to_string(&f).unwrap().contains("nexdra_builtin_tools"), "{} references the built-in tools", f.display());
    }
}

#[test]
fn imports_are_std_or_internal_only() {
    let mut files = Vec::new();
    rs_files(&repo().join("runtime/tool_registry/src"), &mut files);
    rs_files(&repo().join("capabilities/builtin_tools/src"), &mut files);
    for f in files {
        for (i, line) in fs::read_to_string(&f).unwrap().lines().enumerate() {
            if let Some(rest) = line.trim().strip_prefix("use ") {
                let local_type = rest.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                let ok = local_type || ["std::", "crate::", "super::", "self::", "nexdra_kernel::", "nexdra_tool_runtime::", "platform_"].iter().any(|p| rest.starts_with(p));
                assert!(ok, "{}:{} unexpected import: {}", f.display(), i + 1, line.trim());
            }
        }
    }
}

#[test]
fn platform_specific_code_lives_only_in_platform_adapters() {
    let mut files = Vec::new();
    rs_files(&repo().join("runtime/tool_registry/src"), &mut files);
    rs_files(&repo().join("capabilities/builtin_tools/src"), &mut files);
    for f in files {
        let adapter = f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("platform_"));
        if adapter {
            continue;
        }
        let text = fs::read_to_string(&f).unwrap();
        assert!(!text.contains("std::os::"), "{} uses std::os outside a platform adapter", f.display());
        assert!(!text.contains("target_os"), "{} uses target_os outside a platform adapter", f.display());
        assert!(!text.contains("Command::new(\"kill\")"), "{} spawns kill outside a platform adapter", f.display());
    }
}
