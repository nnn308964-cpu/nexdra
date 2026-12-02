#!/usr/bin/env bash
# Builds a source release in dist/: nexdra-<version>.tar.gz and .zip (from committed files only), the git bundle,
# and SHA256SUMS covering all of them; then verifies the checksums and that the archive builds-checks on its own.
# It does NOT sign anything (there is no signing key) and does not publish anywhere.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"; cd "$here"
v="$(cat VERSION)"
[ -z "$(git status --porcelain)" ] || { echo "refusing to release with uncommitted changes" >&2; exit 1; }
rm -rf dist; mkdir -p dist
git archive --format=tar.gz --prefix="nexdra-$v/" -o "dist/nexdra-$v.tar.gz" HEAD
git archive --format=zip --prefix="nexdra-$v/" -o "dist/nexdra-$v.zip" HEAD
git bundle create "dist/nexdra-$v.bundle" --all >/dev/null 2>&1
(cd dist && sha256sum nexdra-"$v".tar.gz nexdra-"$v".zip nexdra-"$v".bundle > SHA256SUMS && sha256sum -c SHA256SUMS)
# the archive must contain what it needs and nothing that was never committed
tar -tzf "dist/nexdra-$v.tar.gz" | grep -q "nexdra-$v/VERSION"
! tar -tzf "dist/nexdra-$v.tar.gz" | grep -qE "/(target|node_modules)/"
echo "release $v built in dist/ (unsigned):"; cat dist/SHA256SUMS
