#!/bin/sh
# Downloads a Nexdra release from GitHub, verifies its SHA-256 checksum, and unpacks it. Linux and Termux (POSIX sh).
#
#   sh get-nexdra.sh [--version X.Y.Z] [--dir DIR]      (default: the newest release, unpacked into ~/nexdra-<version>)
#
# What it does, in order:
#   1. downloads SHA256SUMS and the .tar.gz archive of the release from the official repository's Releases page;
#   2. checks the archive against SHA256SUMS; on any mismatch it deletes the download and stops (nothing is unpacked);
#   3. unpacks the verified archive. It never runs anything it downloaded: you start Nexdra yourself afterwards.
#
# The archive is NOT signed (no release signing key is published yet), so the checksum proves the download matches the
# SHA256SUMS published next to it on GitHub, not who built it. The only official repository is the one named below.
# Testing hook: NEXDRA_RELEASE_BASE replaces the download base URL (a file:// URL works).
set -eu
REPO="nnn308964-cpu/nexdra"
SLUG="nexdra"
version=""
dir=""
while [ $# -gt 0 ]; do
  case "$1" in
    --version) version="${2:-}"; shift 2 ;;
    --dir) dir="${2:-}"; shift 2 ;;
    -h|--help) sed -n 2,13p "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

fetch() { # url dest
  if command -v curl >/dev/null 2>&1; then curl -fsSL --proto '=https,file' -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then wget -q -O "$2" "$1"
  else echo "curl or wget is required" >&2; return 1; fi
}
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  else echo "sha256sum (or shasum) is required to verify the download" >&2; return 1; fi
}

if [ -z "$version" ]; then
  if [ -n "${NEXDRA_RELEASE_BASE:-}" ]; then
    echo "--version is required with NEXDRA_RELEASE_BASE" >&2; exit 2
  fi
  tmpv=$(mktemp)
  fetch "https://api.github.com/repos/$REPO/releases/latest" "$tmpv" || { rm -f "$tmpv"; echo "could not ask GitHub for the latest release (no network, or no release published yet)" >&2; exit 1; }
  version=$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\{0,1\}\([0-9][0-9.]*[0-9A-Za-z.-]*\)".*/\1/p' "$tmpv" | head -n 1)
  rm -f "$tmpv"
  [ -n "$version" ] || { echo "could not read the latest release version" >&2; exit 1; }
fi
case "$version" in *[!0-9A-Za-z.-]*|"") echo "invalid version: $version" >&2; exit 2 ;; esac
base="${NEXDRA_RELEASE_BASE:-https://github.com/$REPO/releases/download/v$version}"
archive="$SLUG-$version.tar.gz"
[ -n "$dir" ] || dir="${HOME:-.}/$SLUG-$version"
if [ -e "$dir" ]; then echo "$dir already exists; choose another --dir (nothing was changed)" >&2; exit 1; fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM
echo "downloading Nexdra $version from $base"
fetch "$base/SHA256SUMS" "$work/SHA256SUMS"
fetch "$base/$archive" "$work/$archive"
want=$(awk -v f="$archive" '$2 == f || $2 == "*"f { print $1 }' "$work/SHA256SUMS" | head -n 1)
[ -n "$want" ] || { echo "SHA256SUMS has no entry for $archive; refusing it" >&2; exit 1; }
got=$(sha256 "$work/$archive")
if [ "$got" != "$want" ]; then
  echo "CHECKSUM MISMATCH for $archive: expected $want, got $got. The download was deleted; nothing was unpacked." >&2
  exit 1
fi
echo "checksum verified: $got"
mkdir -p "$dir"
tar -xzf "$work/$archive" -C "$dir" --strip-components=1
echo "Nexdra $version is in $dir (alpha; unsigned archive; no operating-system sandbox)."
echo "Start it with:  cd \"$dir\" && sh START-NEXDRA-UNIX.sh"
echo "Updates: inside Nexdra run /update (to follow published releases: nexdra update source set $REPO --channel release)."
