#!/usr/bin/env python3
"""Release gate (standard library only). Refuses a release unless the tree is in a state we can vouch for.
Checks: git tree clean, scripts/check.sh passes, CHANGELOG mentions the version (or has an Unreleased section).
It cannot judge whether claims in the documents are true; that stays a human review (see docs/FEATURES.md)."""
import os
import re
import subprocess
import sys

root = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))


def run(cmd):
    return subprocess.run(cmd, cwd=root, capture_output=True, text=True)


def conf():
    """release.conf: the single source of the product name, slug, version, channel and repository."""
    out = {}
    with open(os.path.join(root, "release.conf"), encoding="utf-8") as f:
        for line in f:
            if "=" in line and not line.lstrip().startswith("#"):
                k, v = line.strip().split("=", 1)
                out[k.strip()] = v.strip()
    return out


def version_mismatches(version):
    """Every place that states the version or the product must agree with release.conf (the single source)."""
    out = []
    try:
        with open(os.path.join(root, "VERSION"), encoding="utf-8") as f:
            if f.read().strip() != version:
                out.append("VERSION is not what release.conf says (%s): run sh scripts/set_version.sh" % version)
    except OSError:
        out.append("VERSION is missing: run sh scripts/set_version.sh")
    for d, _, files in os.walk(root):
        if "target" in d.split(os.sep) or ".git" in d.split(os.sep) or "fixtures" in d.split(os.sep) or "node_modules" in d.split(os.sep):
            continue
        if "Cargo.toml" in files:
            m = re.search(r'^version = "([^"]+)"', open(os.path.join(d, "Cargo.toml")).read(), re.M)
            if m and m.group(1) != version:
                out.append("%s has version %s but VERSION says %s" % (os.path.relpath(d, root) or ".", m.group(1), version))
    # The other places that state the version must agree with it too.
    product = conf().get("product", "")
    mp = os.path.join(root, "manifests", "distribution.manifest")
    if os.path.exists(mp):
        mt = open(mp, encoding="utf-8").read()
        mm = re.search(r"^product=(.+)$", mt, re.M)
        if not mm or mm.group(1).strip() != product:
            out.append("manifests/distribution.manifest has product %s but release.conf says %s" % (mm.group(1).strip() if mm else "none", product))
    for rel, pattern in (("manifests/distribution.manifest", r"^version=(.+)$"),):
        path = os.path.join(root, rel)
        if os.path.exists(path):
            m = re.search(pattern, open(path).read(), re.M)
            if not m:
                out.append("%s states no version" % rel)
            elif m.group(1).strip() != version:
                out.append("%s has version %s but VERSION says %s" % (rel, m.group(1).strip(), version))
    # Documents do not state the version (VERSION is the one file that does): a hard-coded copy would go stale and touch every file at each release.
    for rel in ("README.md", "ARCHITECTURE.md", "CONTRIBUTING.md", "ROADMAP.md", "SECURITY.md", "ALPHA_RELEASE_NOTES.md"):
        path = os.path.join(root, rel)
        if os.path.exists(path) and version in open(path, encoding="utf-8").read():
            out.append("%s states the version %s: documents must not (release.conf is the only place; see scripts/set_version.sh)" % (rel, version))
    # Every release explains itself: updates/<VERSION>/OVERVIEW.md with real text (the updater refuses an update without it).
    notes = os.path.join(root, "updates", version, "OVERVIEW.md")
    if not os.path.isfile(notes):
        out.append("updates/%s/OVERVIEW.md is missing: every release must explain itself (see updates/README.md)" % version)
    elif len("".join(open(notes, encoding="utf-8").read().split())) < 80:
        out.append("updates/%s/OVERVIEW.md is too short to explain anything" % version)
    return out


SKIP_DIRS = {".git", "target", "node_modules", "__pycache__", "updates"}
HISTORY_FILES = {"CHANGELOG.md"}  # a changelog is history by definition
VERSION_RE = re.compile(r"(?<![\w.])v?(\d+\.\d+\.\d+)(?!\w)")
# Statements that go stale at the next release: "this repository is 0.13.0", "the current release is 0.15.6".
CURRENT_CLAIM_RE = re.compile(r"(?i)(?<!\w)(this (repository|release|build|version) is|the (current|latest) (release|version) is|currently at)\s+v?\d+\.\d+\.\d+")
# A version in a document title ("# Something (v0.13.0)") goes stale as well; "(introduced in 0.11.0)" is fine.
TITLE_VERSION_RE = re.compile(r"^#{1,6} .*\(\s*v?\d+\.\d+\.\d+\s*\)\s*$")


def markdown_files():
    for d, dirs, names in os.walk(root):
        dirs[:] = [x for x in dirs if x not in SKIP_DIRS]
        for n in sorted(names):
            if n.endswith(".md") and n not in HISTORY_FILES:
                yield os.path.join(d, n)


def stale_version_claims():
    """Statements in the documents that claim a version as 'current' or put one in a title. They are wrong at the next release; say 'introduced in X'
    or 'written against X' instead. Returns a list of 'file:line: text'."""
    out = []
    for path in markdown_files():
        rel = os.path.relpath(path, root).replace(os.sep, "/")
        try:
            lines = open(path, encoding="utf-8").read().splitlines()
        except OSError:
            continue
        for i, line in enumerate(lines, 1):
            if CURRENT_CLAIM_RE.search(line) or TITLE_VERSION_RE.match(line):
                out.append("%s:%d: %s" % (rel, i, line.strip()[:140]))
    return out


def audit():
    """`--audit`: every version string in the documents (file:line), then the findings. Nothing is changed and nothing is sent anywhere."""
    version = conf()["version"]
    seen = 0
    for path in markdown_files():
        rel = os.path.relpath(path, root).replace(os.sep, "/")
        for i, line in enumerate(open(path, encoding="utf-8").read().splitlines(), 1):
            for m in VERSION_RE.finditer(line):
                seen += 1
                kind = "CURRENT" if m.group(1) == version else "history"
                print("%-8s %s:%d: %s" % (kind, rel, i, line.strip()[:110]))
    problems = version_mismatches(version) + ["a document claims a version as current or puts it in a title -> " + s for s in stale_version_claims()]
    print("")
    print("version in release.conf: %s; %d version string(s) in the documents (CHANGELOG.md and updates/ are history and are not listed)" % (version, seen))
    for p in problems:
        print("FINDING: " + p)
    print("version audit: %s" % ("clean" if not problems else "%d finding(s)" % len(problems)))
    return 1 if problems else 0


def main():
    if "--audit" in sys.argv:
        return audit()
    problems = []
    status = run(["git", "status", "--porcelain"])
    if status.returncode != 0:
        problems.append("not a git repository")
    elif status.stdout.strip():
        problems.append("working tree has uncommitted changes")
    version = conf()["version"]
    problems += version_mismatches(version)
    problems += ["a document claims a version as current or puts it in a title -> " + s for s in stale_version_claims()]
    with open(os.path.join(root, "CHANGELOG.md")) as f:
        changelog = f.read()
    if version not in changelog and "Unreleased" not in changelog:
        if True:
            problems.append("CHANGELOG.md mentions neither version %s nor an Unreleased section" % version)
    if "--skip-checks" not in sys.argv:
        r = run(["bash", "scripts/check.sh"])
        if r.returncode != 0:
            problems.append("scripts/check.sh failed:\n" + r.stdout[-2000:])
    for p in problems:
        print("RELEASE BLOCKED: " + p)
    if not problems:
        print("release gate passed for version %s (this does not mean the features are verified: see docs/FEATURES.md)" % version)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
