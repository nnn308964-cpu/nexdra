#!/usr/bin/env bash
# Runs every automated check of the project. Exit code 0 only if all of them pass.
# Nothing here is skipped silently: a missing tool is reported as FAILED.
set -u
cd "$(dirname "$0")/.."
fail=0
pinned=$(tr -d '[:space:]' < TESTED_RUST_VERSION 2>/dev/null)
have=$(rustc --version 2>/dev/null | awk '{print $2}')
lint_note=""
# Newer compilers add lints, so -D warnings can fail on code that is fine on the pinned one. On a different compiler a
# clippy failure is reported loudly but does not fail the run, unless NEXDRA_STRICT_CLIPPY=1.
if [ -n "$pinned" ] && [ "$have" != "$pinned" ] && [ "${NEXDRA_STRICT_CLIPPY:-0}" != "1" ]; then lint_note="lenient"; fi
printf 'compiler: rustc %s (pinned %s)%s\n' "$have" "${pinned:-none}" "${lint_note:+ - clippy findings will be reported, not fatal}"
# Preflight: problems that look like project failures but are environment ones.
here_dir=$(pwd)
if command -v findmnt >/dev/null 2>&1 && findmnt -no OPTIONS -T "$here_dir" 2>/dev/null | grep -qw noexec; then
  printf 'WARNING: %s is on a filesystem mounted noexec (typical of Android shared storage); test binaries will fail with "Permission denied". Copy the project to a normal directory (e.g. ~/) and run again.\n' "$here_dir"
fi
if ! node --version >/dev/null 2>&1; then printf 'WARNING: node does not run here (%s). On Termux a library error such as libicui18n.so means node and its libraries are out of step: run `pkg upgrade` (or reinstall nodejs).\n' "$(node --version 2>&1 | head -1)"; fi
step() { local name="$1"; shift; printf '== %s\n' "$name"; local log; log=$(mktemp); if "$@" >"$log" 2>&1; then cat "$log"; printf '   ok\n'; else cat "$log"; printf '   FAILED: %s\n' "$name"; if [ -n "${GITHUB_ACTIONS:-}" ]; then printf '::error title=check.sh step failed - %s::%s\n' "$name" "$(tail -n 30 "$log" | tr '\012' '|' | sed 's/%/%25/g' | cut -c1-1500)"; fi; fail=1; fi; rm -f "$log"; }

step "rust formatting"        cargo fmt --all -- --check
step "rust build"            cargo build --workspace --all-targets
step "rust tests"            cargo test --workspace -- --test-threads=1
if [ -n "$lint_note" ]; then
  step "rust clippy (reported only: compiler differs from the pinned one)" bash -c 'cargo clippy --workspace --all-targets -- -D warnings || { echo "   (clippy findings above are NOT fatal on this compiler; please report them)"; true; }'
else
  step "rust clippy (deny warnings)" cargo clippy --workspace --all-targets -- -D warnings
fi
step "rust release build"    cargo build --release -p nexdra-host
step "python unit tests"     bash -c 'cd intelligence && PYTHONPATH=. python3 -m unittest discover -s tests -t .'
step "update system tests"  python3 update/tests/test_update.py
step "unified Git update and cleanup tests" python3 -m unittest update.tests.test_unified_cleanup
step "update strict-integrity tests" python3 update/tests/test_strict.py
step "update mode and self-update tests" python3 update/tests/test_mode.py
step "update after-update tests" python3 update/tests/test_after.py
step "update notes tests" python3 update/tests/test_notes.py
step "update release-manifest tests" python3 update/tests/test_manifest.py
step "distribution manifest contract tests" python3 tests/distribution/test_manifest_contract.py
step "python conformance"    python3 tests/contracts/run_conformance.py
step "typescript conformance" node tests/contracts/run_conformance.ts
step "cli tests (node)"      node --test interfaces/cli_typescript/test/cli.test.ts interfaces/cli_typescript/test/tui.test.ts interfaces/cli_typescript/test/repl.test.ts interfaces/cli_typescript/test/history.test.ts interfaces/cli_typescript/test/e2e.test.ts interfaces/cli_typescript/test/status.test.ts interfaces/cli_typescript/test/wrapper.test.ts interfaces/cli_typescript/test/depsui.test.ts interfaces/cli_typescript/test/activity.test.ts interfaces/cli_typescript/test/protocolv2.test.ts interfaces/cli_typescript/test/serveclient.test.ts interfaces/cli_typescript/test/ui.test.ts interfaces/cli_typescript/test/workspace.test.ts interfaces/cli_typescript/test/complete.test.ts interfaces/cli_typescript/test/readable.test.ts interfaces/cli_typescript/test/attachments.test.ts interfaces/cli_typescript/test/scrolling.test.ts interfaces/cli_typescript/test/scroller.test.ts interfaces/cli_typescript/test/delegation.test.ts interfaces/cli_typescript/test/sdk.test.ts
step "distribution manifest is current" bash -c 'cp manifests/files.sha256 /tmp/nx-files.before && sh scripts/gen_manifests.sh >/dev/null && cmp -s manifests/files.sha256 /tmp/nx-files.before || { echo "manifests/files.sha256 is stale: run sh scripts/gen_manifests.sh"; cp /tmp/nx-files.before manifests/files.sha256; exit 1; }'
step "bootstrap tests (dash)"   bash -c 'command -v dash >/dev/null && dash bootstrap/tests/test_bootstrap.sh dash'
step "bootstrap tests (bash)"   bash bootstrap/tests/test_bootstrap.sh bash
step "architecture detection (dash)" bash -c 'command -v dash >/dev/null && dash bootstrap/tests/test_arch.sh dash'
step "architecture detection (bash)" bash bootstrap/tests/test_arch.sh bash
step "bootloader tests (dash)"  bash -c 'command -v dash >/dev/null && dash bootloader/tests/test_bootloader.sh dash'
step "bootloader tests (bash)"  bash bootloader/tests/test_bootloader.sh bash
step "rescue tests (dash)"      bash -c 'command -v dash >/dev/null && dash rescue/tests/test_rescue.sh dash'
step "bootloader + real runtime (pty)" python3 -I bootloader/tests/e2e_real_runtime.py
step "bootloader menu, numbered (pty)" python3 -I bootloader/tests/menu_pty.py plain
step "bootloader menu, arrow keys (pty)" python3 -I bootloader/tests/menu_pty.py arrow
step "bootloader menu, arrow keys, narrow terminal (pty)" python3 -I bootloader/tests/menu_pty.py arrow-narrow
step "bootloader build progress board (pty)" python3 -I bootloader/tests/build_pty.py
step "bootloader menu follows build state (pty)" python3 -I bootloader/tests/menu_state_pty.py
step "design tokens in sync" python3 -I scripts/gen_tokens.py --check
step "bootloader link tests (node)" node --test interfaces/cli_typescript/test/bootlink.test.ts
step "audit script tests"    python3 scripts/test_audit.py
step "release installer tests (get-nexdra.sh)" python3 scripts/test_get_nexdra.py
step "sbom tests"           python3 scripts/test_sbom.py
step "sbom (no third-party dependencies)" python3 scripts/sbom.py --check
step "install script (installs and runs a copy)" python3 -W ignore scripts/test_install.py
step "explain files (pages, commands, index)" python3 scripts/check_explain.py
step "project audit"         python3 scripts/audit.py
step "release check tests"  python3 scripts/test_release_check.py
step "version audit (documents)" python3 scripts/release_check.py --audit
step "version consistency"  python3 -c "import sys; sys.path.insert(0,\"scripts\"); import release_check as r; m=r.version_mismatches(open(\"VERSION\").read().strip()); print(\"\\n\".join(m)); sys.exit(1 if m else 0)"
exit $fail
