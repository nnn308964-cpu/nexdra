#!/usr/bin/env bash
# Runs a command, keeps its full output in the job log, and on failure also publishes the last lines as a check
# annotation, which is readable through the public API without a login (useful when iterating on CI remotely).
log=$(mktemp)
"$@" 2>&1 | tee "$log"
code=${PIPESTATUS[0]}
if [ "$code" -ne 0 ]; then
  msg=$( { grep -nE 'FAILED|^error|panicked|^---- |warning: unused|not ok' "$log" | grep -v ResourceWarning | head -n 40; echo '--- tail ---'; tail -n 25 "$log"; } | sed 's/%/%25/g' | awk '{printf "%s%%0A", $0}' | head -c 14000)
  echo "::error title=failed: $*::$msg"
fi
exit "$code"
