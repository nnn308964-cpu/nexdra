#!/bin/sh
# Applies release.conf (THE single source of the product name, slug, version, channel and repository) to every derived place.
#   sh scripts/set_version.sh [X.Y.Z]     (with a version: writes it into release.conf first; otherwise applies what release.conf says)
# Derived: VERSION, Cargo.toml [workspace.package] version (every crate inherits it), the nexdra-* entries of Cargo.lock,
#   manifests/distribution.manifest (product, version), manifests/files.sha256 and docs/SBOM.json (via the existing generators).
#   Documents do not state these values; the Python intelligence module reads release.conf. It also creates updates/X.Y.Z/OVERVIEW.md from a
#   template when it is missing (the explanation every release needs: write it before releasing).
set -eu
cd "$(dirname "$0")/.."
if [ $# -ge 1 ]; then
    sed "s/^version=.*/version=$1/" release.conf >release.conf.tmp.$$ && mv release.conf.tmp.$$ release.conf
fi
V=$(sed -n 's/^version=//p' release.conf | tr -d ' \011\015' | head -n 1)
case "$V" in [0-9]*.[0-9]*.[0-9]*) ;; *) echo "release.conf: version must look like 1.2.3, found '$V'" >&2; exit 1 ;; esac
printf '%s\n' "$V" >VERSION
PYBIN=; for c in python3 python; do if command -v "$c" >/dev/null 2>&1 && "$c" -c "" >/dev/null 2>&1; then PYBIN=$c; break; fi; done
[ -n "$PYBIN" ] || { echo "python is needed" >&2; exit 1; }
"$PYBIN" - "$V" <<'PY'
import re
import sys

v = sys.argv[1]


def edit(path, fn):
    with open(path, encoding="utf-8", newline="") as f:
        s = f.read()
    t = fn(s)
    if t != s:
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(t)


edit("Cargo.toml", lambda s: re.sub(r'(\[workspace\.package\]\s*\r?\nversion = ")[^"]+(")', lambda m: m.group(1) + v + m.group(2), s))
edit("Cargo.lock", lambda s: re.sub(r'(name = "nexdra[^"]*"\r?\nversion = ")[^"]+(")', lambda m: m.group(1) + v + m.group(2), s))
PY
if [ ! -f "updates/$V/OVERVIEW.md" ]; then
    mkdir -p "updates/$V"
    cat >"updates/$V/OVERVIEW.md" <<TPL
# Nexdra $V - what this update does

(Write this for a person, not a developer: what the update does, what changes for them, what stays theirs, what to do afterwards, how to undo
it, and the known limits. The updater refuses a release whose explanation is missing or only a few words long.)
TPL
    echo "created updates/$V/OVERVIEW.md: write it before releasing"
fi
sh scripts/gen_manifests.sh
"$PYBIN" scripts/sbom.py
echo "release.conf applied: version $V"
