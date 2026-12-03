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


def main():
    problems = []
    status = run(["git", "status", "--porcelain"])
    if status.returncode != 0:
        problems.append("not a git repository")
    elif status.stdout.strip():
        problems.append("working tree has uncommitted changes")
    version = conf()["version"]
    problems += version_mismatches(version)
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
