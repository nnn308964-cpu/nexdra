#!/usr/bin/env bash
# Builds a source release in dist/: nexdra-<version>.tar.gz and .zip (from committed files only), the git bundle,
# and SHA256SUMS covering all of them; then verifies the checksums and that the archive builds-checks on its own.
# It does NOT sign anything (there is no signing key) and does not publish anywhere.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"; cd "$here"
v="$(sed -n 's/^version=//p' release.conf | head -n 1)"; slug="$(sed -n 's/^slug=//p' release.conf | head -n 1)"
[ -n "$v" ] && [ -n "$slug" ] || { echo "release.conf must state slug and version" >&2; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "refusing to release with uncommitted changes" >&2; exit 1; }
rm -rf dist; mkdir -p dist
git archive --format=tar.gz --prefix="$slug-$v/" -o "dist/$slug-$v.tar.gz" HEAD
git archive --format=zip --prefix="$slug-$v/" -o "dist/$slug-$v.zip" HEAD
git bundle create "dist/$slug-$v.bundle" --all >/dev/null 2>&1
(cd dist && sha256sum "$slug"-"$v".tar.gz "$slug"-"$v".zip "$slug"-"$v".bundle > SHA256SUMS && sha256sum -c SHA256SUMS)
# the archive must contain what it needs and nothing that was never committed
# (listed to a file first: `tar | grep -q` can end with SIGPIPE, which `set -o pipefail` turns into a failure on Linux)
tar -tzf "dist/$slug-$v.tar.gz" > dist/.archive-list
grep -q "$slug-$v/VERSION" dist/.archive-list || { echo "the archive has no VERSION file" >&2; exit 1; }
if grep -qE "/(target|node_modules)/" dist/.archive-list; then echo "the archive contains build output" >&2; exit 1; fi
rm -f dist/.archive-list
echo "release $v built in dist/ (unsigned):"; cat dist/SHA256SUMS
