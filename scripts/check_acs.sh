#!/usr/bin/env bash
# The ACS (permission system) checks only: quick enough for a phone. Run it on the real device (Android ARM32/Termux)
# as well as on Linux x86_64; the full project check is scripts/check.sh. Exit code 0 only if every step passes.
set -u
cd "$(dirname "$0")/.."
printf 'machine: %s, rustc %s\n' "$(uname -m)" "$(rustc --version 2>/dev/null | awk '{print $2}')"
fail=0
step() { printf '== %s\n' "$1"; shift; if "$@"; then printf '   ok\n'; else printf '   FAILED\n'; fail=1; fi; }
step "kernel ACS unit tests"            cargo test -p nexdra-kernel --lib acs
step "ACS engine tests (modes, security)" cargo test -p nexdra-kernel --test acs_engine
step "ACS through the real tools"        cargo test -p nexdra-builtin-tools --test acs_tools
step "ACS through the real host process" cargo test -p nexdra-host --test acs_e2e
step "permission engine regression"      cargo test -p nexdra-kernel --lib permissions
exit $fail
