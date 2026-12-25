#!/usr/bin/env bash
# Installs Nexdra from a source checkout. Needs cargo (to build the host), python3 and node >= 22.
#   scripts/install.sh [--prefix DIR] [--no-build]     (default prefix: $HOME/.local)
# Layout: PREFIX/bin/nexdra, PREFIX/bin/nexdra-host, PREFIX/share/nexdra/{intelligence,prompts,protocols/sdk/{python,typescript,web},interfaces,VERSION,target/release}
# Nothing is downloaded. No network is used. Uninstall: scripts/install.sh --uninstall [--prefix DIR]
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
prefix="${HOME:-/tmp}/.local"; build=1; uninstall=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) prefix="$2"; shift 2 ;;
    --no-build) build=0; shift ;;
    --uninstall) uninstall=1; shift ;;
    -h|--help) sed -n 2,6p "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done
share="$prefix/share/nexdra"
if [ "$uninstall" = 1 ]; then
  rm -rf "$share" "$prefix/bin/nexdra" "$prefix/bin/nexdra-host"
  echo "removed Nexdra from $prefix"; exit 0
fi
need() { command -v "$1" >/dev/null 2>&1 || { echo "missing required tool: $1" >&2; exit 1; }; }
need python3; need node
node_major="$(node -p 'process.versions.node.split(".")[0]')"
[ "$node_major" -ge 22 ] || { echo "node >= 22 is required (found $(node -v))" >&2; exit 1; }
if [ "$build" = 1 ]; then need cargo; (cd "$here" && cargo build --release -p nexdra-host); fi
host="$here/target/release/nexdra-host"
[ -x "$host" ] || { echo "no release build at $host (run without --no-build)" >&2; exit 1; }
rm -rf "$share"; mkdir -p "$share/target/release" "$share/interfaces" "$prefix/bin"
cp "$host" "$share/target/release/nexdra-host"
cp -R "$here/intelligence" "$share/intelligence"
cp -R "$here/prompts" "$share/prompts"
mkdir -p "$share/protocols/sdk"
cp -R "$here/protocols/sdk/python" "$share/protocols/sdk/python"
# the TypeScript SDK (the shared host lifecycle, the web bridge, the command helpers) and the web interface files
mkdir -p "$share/protocols/sdk/typescript"
for f in "$here"/protocols/sdk/typescript/*.ts; do cp "$f" "$share/protocols/sdk/typescript/"; done
cp -R "$here/protocols/sdk/web" "$share/protocols/sdk/web"
mkdir -p "$share/interfaces/cli_typescript"
for f in "$here"/interfaces/cli_typescript/*.ts; do cp "$f" "$share/interfaces/cli_typescript/"; done
mkdir -p "$share/interfaces/cli_typescript/ui"
for f in "$here"/interfaces/cli_typescript/ui/*.ts; do cp "$f" "$share/interfaces/cli_typescript/ui/"; done
cp "$here/VERSION" "$share/VERSION"
find "$share" -name __pycache__ -type d -prune -exec rm -rf {} + 2>/dev/null || true
rm -rf "$share/intelligence/tests"
cat > "$prefix/bin/nexdra" <<EOF
#!/bin/sh
NEXDRA_HOME="$share" exec node "$share/interfaces/cli_typescript/nexdra.ts" "\$@"
EOF
cat > "$prefix/bin/nexdra-host" <<EOF
#!/bin/sh
NEXDRA_HOME="$share" exec "$share/target/release/nexdra-host" "\$@"
EOF
chmod 755 "$prefix/bin/nexdra" "$prefix/bin/nexdra-host"
echo "installed Nexdra $(cat "$here/VERSION") into $prefix (add $prefix/bin to PATH)"
