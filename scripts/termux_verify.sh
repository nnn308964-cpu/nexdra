#!/usr/bin/env bash
# Run this ON the Android/Termux device (ARM32 or ARM64). It records what actually ran there; it makes no claim
# about anything it did not execute. Output: a report on the screen and in termux-verify-report.txt.
set -u
cd "$(dirname "$0")/.."
report=termux-verify-report.txt
: > "$report"
log() { printf '%s\n' "$*" | tee -a "$report"; }
run() { local name="$1"; shift; if "$@" >>"$report" 2>&1; then log "PASS  $name"; else log "FAIL  $name"; fi; }
log "Nexdra Termux verification  $(date -u +%Y-%m-%dT%H:%MZ)"
log "machine:  $(uname -m)   kernel: $(uname -sr)"
log "termux:   ${TERMUX_VERSION:-not Termux (TERMUX_VERSION unset)}   prefix: ${PREFIX:-unset}"
log "node:     $(node --version 2>&1 | head -1)"
log "rust:     $(rustc --version 2>&1 | head -1)"
log "tty:      $( [ -t 0 ] && echo interactive || echo not-interactive )   size: $(stty size 2>/dev/null || echo unknown)"
run "node runs and has no missing libraries" node -e "process.exit(0)"
run "menu, narration, token and preference tests (TypeScript)" node --test interfaces/cli_typescript/test/tui.test.ts interfaces/cli_typescript/test/narration.test.ts interfaces/cli_typescript/test/ui.test.ts interfaces/cli_typescript/test/workspace.test.ts
run "REPL tests" node --test interfaces/cli_typescript/test/repl.test.ts
if command -v cargo >/dev/null 2>&1; then
  run "cargo build (host)" cargo build --release -p nexdra-host
  run "cargo test (agent loop, tool registry, memory, host)" cargo test -p nexdra-agent-loop -p nexdra-tool-runtime -p nexdra-memory -p nexdra-host -- --test-threads=1
else
  log "SKIP  cargo not installed: the Rust parts were not built or tested on this device"
fi
state="$(mktemp -d)"
if [ -x target/release/nexdra-host ]; then
  run "memory survives a restart (save, then a fresh process reads it)" bash -c "
    export NEXDRA_STATE_DIR='$state'
    target/release/nexdra-host usermem add --text 'my name is Muhammad' --state '$state' &&
    target/release/nexdra-host usermem list --state '$state' | grep -q Muhammad"
fi
log "Manual checks (not automated, answer them yourself and note the result):"
log "  1. Type / : exactly four rows show, Down scrolls, first Enter inserts, second Enter runs."
log "  2. Virtual keyboard: Enter, Tab, Esc (or Ctrl+[), arrows via the extra-keys row."
log "  3. Narrow screen (portrait): compact view stays readable, no wrapped garbage."
log "  4. Ctrl-C during a request leaves the terminal usable."
log "Report saved to $report"
