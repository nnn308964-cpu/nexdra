#!/usr/bin/env python3
"""Project audit (standard library only). Exit code 0 = all checks passed.

Checks: zero third-party dependencies (Rust, Python, Node), no secrets in files, required documents,
crate versions agree.
Usage: audit.py [ROOT]
"""
import ast
import os
import re
import sys

SKIP_DIRS = {".git", "target", "node_modules", "__pycache__"}
REQUIRED_DOCS = ["README.md", "ARCHITECTURE.md", "SECURITY.md", "CONTRIBUTING.md", "CHANGELOG.md", "ALPHA_RELEASE_NOTES.md", "DECISIONS.md",
                 "DEPENDENCIES.md", "TEST_REPORT.md", "ROADMAP.md", "docs/INSTALLATION.md", "docs/USER_GUIDE.md", "docs/COMMANDS.md",
                 "docs/MODES.md", "docs/CONFIGURATION.md", "docs/EXTENDING_NEXDRA.md", "docs/TROUBLESHOOTING.md", "docs/LEARNING_GUIDE.md",
                 "docs/FEATURES.md", "AGENTS.md"]
SECRET_PATTERNS = [
    (re.compile(r"sk-[A-Za-z0-9_-]{20,}"), "API-key-like token (sk-...)"),
    (re.compile(r"ghp_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}"), "GitHub token"),
    (re.compile(r"AKIA[0-9A-Z]{16}"), "AWS access key id"),
    (re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"), "private key block"),
    (re.compile(r"""["']?(api[_-]?key|secret|password|token)["']?\s*[:=]\s*["'][A-Za-z0-9_\-/+=]{16,}["']""", re.I), "hard-coded credential"),
]


def files(root, exts=None):
    for d, dirs, names in os.walk(root):
        dirs[:] = [x for x in dirs if x not in SKIP_DIRS]
        for n in names:
            if exts is None or n.endswith(exts):
                yield os.path.join(d, n)


def read(p):
    with open(p, encoding="utf-8", errors="replace") as f:
        return f.read()


def check_rust_deps(root):
    problems = []
    lock = os.path.join(root, "Cargo.lock")
    if os.path.exists(lock):
        for block in read(lock).split("[[package]]")[1:]:
            name = re.search(r'name = "([^"]+)"', block)
            if re.search(r'^source = ', block, re.M):
                problems.append("Cargo.lock: external package %s" % (name.group(1) if name else "?"))
    for p in files(root, "Cargo.toml"):
        in_deps = False
        for line in read(p).splitlines():
            s = line.strip()
            if s.startswith("["):
                in_deps = s.endswith("dependencies]") or ".dependencies." in s
                continue
            if in_deps and "=" in s and not s.startswith("#") and "path" not in s:
                problems.append("%s: non-path dependency: %s" % (os.path.relpath(p, root), s))
    return problems


def local_python_modules(root):
    mods = set()
    for d, dirs, names in os.walk(root):
        dirs[:] = [x for x in dirs if x not in SKIP_DIRS]
        for n in names:
            if n.endswith(".py"):
                mods.add(n[:-3])
        for x in dirs:
            mods.add(x)
    return mods


def check_python_imports(root):
    problems = []
    local = local_python_modules(root)
    std = set(sys.stdlib_module_names)
    for p in files(root, ".py"):
        try:
            tree = ast.parse(read(p))
        except SyntaxError as e:
            problems.append("%s: syntax error %s" % (os.path.relpath(p, root), e))
            continue
        for node in ast.walk(tree):
            names = []
            if isinstance(node, ast.Import):
                names = [a.name.split(".")[0] for a in node.names]
            elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
                names = [node.module.split(".")[0]]
            for n in names:
                if n not in std and n not in local:
                    problems.append("%s: third-party import '%s'" % (os.path.relpath(p, root), n))
    return problems


def check_node_deps(root):
    problems = []
    for p in files(root, "package.json"):
        import json
        pkg = json.loads(read(p))
        for k in ("dependencies", "devDependencies", "peerDependencies", "optionalDependencies"):
            if pkg.get(k):
                problems.append("%s: has %s" % (os.path.relpath(p, root), k))
    for p in files(root, (".ts", ".js", ".mjs")):
        for m in re.finditer(r"""(?:import|from)\s+(?:[^'"]*?\s+from\s+)?["']([^"']+)["']""", read(p)):
            spec = m.group(1)
            if not (spec.startswith("node:") or spec.startswith(".") or spec.startswith("/")):
                problems.append("%s: non-builtin import '%s'" % (os.path.relpath(p, root), spec))
    return problems


def check_secrets(root):
    problems = []
    for p in files(root):
        if p.endswith((".png", ".zip", ".bundle")):
            continue
        if os.path.relpath(p, root) == os.path.join("scripts", "audit.py") or os.path.basename(p) == "test_audit.py":
            continue  # these files contain the patterns/fixtures themselves
        try:
            text = read(p)
        except OSError:
            continue
        # A line containing "audit-allow" is a deliberate fake value (test fixtures); everything else is checked.
        text = "\n".join(l for l in text.splitlines() if "audit-allow" not in l)
        for rx, what in SECRET_PATTERNS:
            if rx.search(text):
                problems.append("%s: possible %s" % (os.path.relpath(p, root), what))
    return problems


def check_docs(root):
    problems = []
    for d in REQUIRED_DOCS:
        p = os.path.join(root, d)
        if not os.path.exists(p) or not read(p).strip():
            problems.append("missing or empty document: " + d)
    return problems


def check_versions(root):
    versions = {}
    for p in files(root, "Cargo.toml"):
        m = re.search(r'^version = "([^"]+)"', read(p), re.M)
        if m:
            versions[os.path.relpath(p, root)] = m.group(1)
    if len(set(versions.values())) > 1:
        return ["crate versions differ: %s" % versions]
    return []


CHECKS = [("rust dependencies", check_rust_deps), ("python imports", check_python_imports), ("node dependencies", check_node_deps),
          ("secrets", check_secrets), ("documents", check_docs), ("versions", check_versions)]


def main(argv):
    root = os.path.abspath(argv[1] if len(argv) > 1 else os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
    bad = 0
    for name, fn in CHECKS:
        problems = fn(root)
        print("%-20s %s" % (name, "ok" if not problems else "FAILED"))
        for p in problems:
            print("   - " + p)
        bad += len(problems)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
