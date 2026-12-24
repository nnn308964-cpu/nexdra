#!/usr/bin/env python3
"""Software bill of materials, generated from the sources (not written by hand), and a check that the
"zero third-party dependencies" statement is true. Writes docs/SBOM.json (CycloneDX 1.5 subset).
   python3 scripts/sbom.py            write docs/SBOM.json
   python3 scripts/sbom.py --check    fail if a third-party dependency exists or the file is stale
Checks: Cargo.lock holds only workspace packages; every Python import is stdlib or this package;
every TypeScript import is node:* or relative. It does NOT audit the toolchains (rustc, python, node) themselves."""
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SKIP = {"target", ".git", "node_modules", "__pycache__", "fixtures"}


def walk(ext):
    for d, dirs, files in os.walk(ROOT):
        dirs[:] = [x for x in dirs if x not in SKIP]
        for f in files:
            if f.endswith(ext):
                yield os.path.join(d, f)


def cargo():
    text = open(os.path.join(ROOT, "Cargo.lock")).read()
    pkgs = re.findall(r'\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"(\nsource = "[^"]+")?', text)
    return [(n, v) for n, v, src in pkgs if not src], [(n, v) for n, v, src in pkgs if src]


def python_imports():
    own = {"nexdra_intel", "nexdra_protocol", "audit", "release_check", "sbom", "tests", "vt", "nexdra_update", "test_update", "mcp_manager", "mcp_adapter", "mcp_oauth"}
    third = {}
    for path in walk(".py"):
        for line in open(path, encoding="utf-8"):
            m = re.match(r"\s*(?:from\s+(\.*)([\w\.]*)\s+import|import\s+([\w\.]+))", line)
            if not m:
                continue
            if m.group(1):
                continue  # relative import
            mod = (m.group(2) or m.group(3)).split(".")[0]
            if mod and mod not in sys.stdlib_module_names and mod not in own:
                third.setdefault(mod, []).append(os.path.relpath(path, ROOT))
    return third


def ts_imports():
    third = {}
    for path in walk(".ts"):
        for line in open(path, encoding="utf-8"):
            m = re.match(r"\s*(?:import|export)\b.*?\bfrom\s+[\"']([^\"']+)[\"']", line) or re.match(r"\s*import\s+[\"']([^\"']+)[\"']", line)
            if m and not (m.group(1).startswith("node:") or m.group(1).startswith(".")):
                third.setdefault(m.group(1), []).append(os.path.relpath(path, ROOT))
    return third


def build():
    own, foreign = cargo()
    version = open(os.path.join(ROOT, "VERSION")).read().strip()
    comps = [{"type": "library", "name": n, "version": v, "scope": "required", "properties": [{"name": "origin", "value": "this repository"}]} for n, v in sorted(own)]
    for f in sorted(os.listdir(os.path.join(ROOT, "protocols", "sdk", "web"))):
        if f.endswith(".woff2"):
            comps.append({"type": "data", "name": f, "scope": "required", "licenses": [{"license": {"id": "OFL-1.1"}}],
                          "supplier": {"name": "IBM Corp."}, "properties": [{"name": "origin", "value": "bundled font file (not code), see NOTICE"}]})
    return {
        "bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
        "metadata": {"component": {"type": "application", "name": "nexdra", "version": version},
                     "properties": [{"name": "third-party-dependencies", "value": "no code dependencies (verified by scripts/sbom.py --check); bundled font files are listed as data components"},
                                    {"name": "not-covered", "value": "rustc/cargo, python3, node and the operating system"}]},
        "components": comps,
    }, foreign


def main():
    doc, foreign = build()
    third_py, third_ts = python_imports(), ts_imports()
    problems = []
    if foreign:
        problems.append(f"Cargo.lock has third-party packages: {foreign}")
    if third_py:
        problems.append(f"Python imports outside the standard library: {third_py}")
    if third_ts:
        problems.append(f"TypeScript imports outside node:/relative: {third_ts}")
    target = os.path.join(ROOT, "docs", "SBOM.json")
    text = json.dumps(doc, indent=1, sort_keys=True) + "\n"
    if "--check" in sys.argv:
        if not os.path.exists(target) or open(target).read() != text:
            problems.append("docs/SBOM.json is missing or stale: run python3 scripts/sbom.py")
        for p in problems:
            print("SBOM:", p)
        return 1 if problems else 0
    if problems:
        for p in problems:
            print("SBOM:", p)
        return 1
    with open(target, "w") as f:
        f.write(text)
    print(f"wrote docs/SBOM.json ({len(doc['components'])} components, 0 third-party)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
