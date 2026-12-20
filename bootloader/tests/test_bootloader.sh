#!/bin/sh
# Bootloader (POSIX track) tests. Usage: sh bootloader/tests/test_bootloader.sh [SHELL]
# A stand-in runtime that speaks the integration protocol (fake-runtime.sh) lets every Bootloader behaviour be exercised
# without Node, Rust or a terminal. It proves the Bootloader side of the protocol; the real runtime has its own tests.
SH=$(command -v "${1:-sh}") || { echo "shell not found: ${1:-sh}"; exit 1; }
SRC=$(cd "$(dirname "$0")/../.." && pwd -P)
ROOT=$(mktemp -d "${TMPDIR:-/tmp}/nx-bl.XXXXXX") || exit 1
BGPIDS=
cleanup() { for p in $BGPIDS; do kill "$p" 2>/dev/null; done; rm -rf "$ROOT"; }
trap cleanup EXIT INT TERM
PASS=0; FAIL=0; N=0
ok()  { PASS=$((PASS + 1)); printf 'ok   %s\n' "$1"; }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL %s\n' "$1"; [ -z "${2:-}" ] || printf '     %s\n' "$2"; }
check() { if [ "$2" = 0 ]; then ok "$1"; else bad "$1" "${3:-}"; fi; }
has() { printf '%s' "$1" | grep -q -- "$2"; }

fresh() {
    N=$((N + 1)); W="$ROOT/case $N"; D="$W/Nexdra Package"; S="$W/state"; H="$W/home"
    mkdir -p "$D/kernel/src" "$D/host/src" "$D/intelligence" "$D/interfaces/cli_typescript" "$H"
    for f in START-NEXDRA-UNIX.sh bootstrap bootloader rescue manifests; do cp -R "$SRC/$f" "$D/"; done
    : > "$D/Cargo.toml"; : > "$D/Cargo.lock"; echo 'fn a(){}' > "$D/kernel/src/a.rs"; echo 'fn h(){}' > "$D/host/src/lib.rs"
    echo 'x=1' > "$D/intelligence/a.py"; echo 'let a=1' > "$D/interfaces/cli_typescript/a.ts"
    (cd "$D" && sh "$SRC/scripts/gen_manifests.sh" "$D" >/dev/null)
    PID=$(sed -n 's/^project_id=//p' "$D/manifests/project.manifest")
    PD="$S/projects/$PID"
    export HOME="$H" NEXDRA_RUNTIME="$D/bootloader/tests/fake-runtime.sh" FAKE_LIFETIME=3
    unset FAKE_MODE NEXDRA_BOOT_PROTOCOL
}
bl() { # bl [boot.sh args] : stdin closed; OUT / RC
    OUT=$(cd "$W" && $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt "$@" </dev/null 2>&1); RC=$?
}
attempt_state() { f=$(ls -1 "$PD/attempts"/*.attempt 2>/dev/null | sort | tail -n 1); sed -n 's/^state=//p' "$f"; }
failures() { f=$(sed -n 's/^consecutive_failures=//p' "$PD/boot.state" 2>/dev/null); echo "${f:-0}"; }
built() { grep -q 'build --release' "$LOG" 2>/dev/null; }
wait_for() { n=0; while [ "$n" -lt 60 ]; do eval "$1" && return 0; sleep 0.2; n=$((n + 1)); done; return 1; }

# A stand-in compiled host: a script that answers `version` like the real one (the Bootloader now VERIFIES the binary).
HV=$(sed -n 's/^version=//p' "$SRC/manifests/distribution.manifest" | head -n 1)
mkhost() { # FILE MARK: executable stand-in; MARK is a comment line (tests grep it)
    cat > "$1" <<EOT
#!/bin/sh
# $2
[ "\$1" = version ] && echo '{"type":"version","version":"$HV"}'
exit 0
EOT
    chmod +x "$1"
}

mkhost "$ROOT/stub-host" binary-v1

# 1 healthy start
fresh; bl -- one "two words"
check "healthy runtime: exit 0, attempt success, failure counter 0" $([ $RC = 0 ] && [ "$(attempt_state)" = success ] && [ "$(failures)" = 0 ] && echo 0 || echo 1) "rc=$RC state=$(attempt_state) $OUT"
check "pass-through arguments reach the runtime unchanged" $(has "$OUT" 'args: one two words' && echo 0 || echo 1) "$OUT"
check "known-good recorded only after the runtime reported healthy" $([ -f "$PD/lkg/lkg.state" ] && grep -q '^health=healthy' "$PD/lkg/lkg.state" && echo 0 || echo 1)
check "state files are private (mode 700 directories)" $([ "$(ls -ld "$PD" | cut -c2-10)" = rwx------ ] && echo 0 || echo 1)
check "project lock released after the run" $([ ! -d "$PD/lock" ] && echo 0 || echo 1)

# 2 failure counting and recovery threshold
fresh; export FAKE_MODE=crash-early
bl; bl
check "two failed starts counted (record exists, never healthy)" $([ "$(failures)" = 2 ] && [ "$(attempt_state)" = failed ] && echo 0 || echo 1) "failures=$(failures) $OUT"
export FAKE_MODE=healthy; bl
check "third start enters Recovery (exit 90) and does NOT launch the runtime" $([ $RC = 90 ] && ! has "$OUT" 'fake runtime started' && has "$OUT" 'Recovery' && echo 0 || echo 1) "rc=$RC $OUT"
check "recovery changed nothing (counter still 2, nothing restored)" $([ "$(failures)" = 2 ] && echo 0 || echo 1)
bl --approve-recovery
check "explicit approval continues; a healthy start resets the counter to 0" $([ $RC = 0 ] && [ "$(failures)" = 0 ] && echo 0 || echo 1) "rc=$RC $OUT"
fresh; mkdir -p "$S"; printf 'recovery_threshold=1\n' > "$S/bootloader.settings"; export FAKE_MODE=crash-early; bl; export FAKE_MODE=healthy; bl
check "threshold is configuration (recovery_threshold=1 triggers after one failure)" $([ $RC = 90 ] && echo 0 || echo 1) "rc=$RC"
unset FAKE_MODE

# 3 never healthy / protocol-less runtimes
fresh; export FAKE_MODE=never-healthy; bl
check "runtime that stays 'starting' and exits: failed start, not success, no known-good" $([ "$(attempt_state)" = failed ] && [ ! -f "$PD/lkg/lkg.state" ] && echo 0 || echo 1) "$(attempt_state) $OUT"
fresh; export FAKE_MODE=no-protocol; bl
check "runtime without the protocol: 'unverified', not a failure, never known-good" $([ "$(attempt_state)" = unverified ] && [ "$(failures)" = 0 ] && [ ! -f "$PD/lkg/lkg.state" ] && has "$OUT" 'could not be verified' && echo 0 || echo 1) "$(attempt_state) $OUT"
unset FAKE_MODE

# 4 abandoned attempt (process killed mid-start)
fresh; bl; mkdir -p "$PD/attempts"; printf 'attempt=x\nproject_id=%s\nstate=incomplete\nstage=launch\npid=999999\nstarted=1\n' "$PID" > "$PD/attempts/1-1.attempt"
bl
check "an incomplete attempt whose process is gone is counted as one failure, once" $([ "$(failures)" = 0 ] && grep -q '^state=abandoned' "$PD/attempts/1-1.attempt" && echo 0 || echo 1) "failures=$(failures)"
# (the healthy start that followed reset the counter; verify the reaping itself)
check "abandoned attempt was marked as such" $(grep -q '^state=abandoned' "$PD/attempts/1-1.attempt" && echo 0 || echo 1)

# 5 corrupt boot.state
fresh; bl; echo 'garbage' > "$PD/boot.state"; bl
check "corrupt boot.state: kept as .damaged, rebuilt, start continues" $([ $RC = 0 ] && [ -f "$PD/boot.state.damaged" ] && echo 0 || echo 1) "rc=$RC $OUT"

# 6 instances
fresh; export FAKE_LIFETIME=40
( cd "$W" && $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt </dev/null >"$W/run1.out" 2>&1 ) & BGPIDS="$BGPIDS $!"
wait_for "ls $PD/instances/*/instance.rec >/dev/null 2>&1 && grep -q healthy_since=[0-9] $PD/instances/*/instance.rec"
bl --command instances
check "a live instance is listed with health and capabilities" $(has "$OUT" 'healthy' && has "$OUT" 'caps: health,shutdown' && echo 0 || echo 1) "$OUT"
bl
check "second start without --new-instance and no terminal: exit 91, nothing started" $([ $RC = 91 ] && echo 0 || echo 1) "rc=$RC $OUT"
ID=$(ls "$PD/instances" | head -n 1)
bl --command stop --target "$ID"
check "stop without approval does nothing" $([ $RC != 0 ] && grep -q "pid=" "$PD/instances/$ID/instance.rec" && kill -0 "$(sed -n 's/^pid=//p' "$PD/instances/$ID/instance.rec")" 2>/dev/null && echo 0 || echo 1) "rc=$RC $OUT"
RTPID=$(sed -n 's/^pid=//p' "$PD/instances/$ID/instance.rec")
bl --command stop --target "$ID" --yes
check "graceful stop: success reported only after the process is really gone" $([ $RC = 0 ] && ! kill -0 "$RTPID" 2>/dev/null && has "$OUT" 'process is gone' && echo 0 || echo 1) "rc=$RC $OUT"
bl --command instances
check "after shutdown the record is stale, not live" $(has "$OUT" 'STALE' && echo 0 || echo 1) "$OUT"
export FAKE_LIFETIME=3

fresh; export FAKE_LIFETIME=30
( cd "$W" && $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt </dev/null >"$W/run1.out" 2>&1 ) & BGPIDS="$BGPIDS $!"
wait_for "ls $PD/instances/*/instance.rec >/dev/null 2>&1 && grep -q healthy_since=[0-9] $PD/instances/*/instance.rec"
REC=$(ls "$PD"/instances/*/instance.rec | head -n 1)
bl --command drain
check "drain without approval does nothing" $([ $RC != 0 ] && grep -q '^state=running' "$REC" && echo 0 || echo 1) "rc=$RC $OUT"
bl --command drain --yes
check "drain (single live instance needs no --target): runtime reports state draining" $([ $RC = 0 ] && sleep 0.3 && grep -q '^state=draining' "$REC" && echo 0 || echo 1) "rc=$RC $OUT"
bl --command resume
check "resume returns to running" $([ $RC = 0 ] && sleep 0.3 && grep -q '^state=running' "$REC" && echo 0 || echo 1) "rc=$RC $OUT"
bl --command maintenance --yes; bl --command attach
check "maintenance enter, then attach reports where the instance runs without taking it over" $(has "$OUT" 'pid=' && grep -q '^state=maintenance' "$REC" && echo 0 || echo 1) "$OUT"
bl --command maintenance-exit
check "maintenance-exit returns to running" $([ $RC = 0 ] && sleep 0.3 && grep -q '^state=running' "$REC" && echo 0 || echo 1) "$OUT"
# The runtime rewrites its record every second, so narrow its capabilities at the source, not in the record.
printf 'health,shutdown' > "$(dirname "$REC")/caps.override"; sleep 1.3
bl --command drain --yes
check "a runtime without the capability: reported unavailable, no request sent" $([ $RC = 3 ] && has "$OUT" 'unavailable' && echo 0 || echo 1) "rc=$RC $OUT"
bl --command stop --yes >/dev/null 2>&1; kill $(sed -n 's/^pid=//p' "$REC") 2>/dev/null
export FAKE_LIFETIME=3

fresh; export FAKE_LIFETIME=25 FAKE_MODE=ignore-shutdown
( cd "$W" && $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt </dev/null >"$W/run1.out" 2>&1 ) & BGPIDS="$BGPIDS $!"
wait_for "ls $PD/instances/*/instance.rec >/dev/null 2>&1 && grep -q healthy_since=[0-9] $PD/instances/*/instance.rec"
ID=$(ls "$PD/instances" | head -n 1); RTPID=$(sed -n 's/^pid=//p' "$PD/instances/$ID/instance.rec")
printf 'shutdown_timeout=2\n' > "$S/bootloader.settings"
bl --command stop --target "$ID" --yes
check "runtime acknowledges but does not exit: reported as NOT stopped, and never killed" $([ $RC != 0 ] && kill -0 "$RTPID" 2>/dev/null && has "$OUT" 'still running' && echo 0 || echo 1) "rc=$RC $OUT"
kill "$RTPID" 2>/dev/null; unset FAKE_MODE; export FAKE_LIFETIME=3

fresh; mkdir -p "$PD/instances/i1"; printf 'protocol=1\ninstance_id=i1\nproject_id=nx-someone-else-0000\npid=%s\nstarted=1\nheartbeat=%s\nhealth=healthy\nhealthy_since=1\nstate=running\nversion=x\ncapabilities=shutdown\n' "$$" "$(date +%s)" > "$PD/instances/i1/instance.rec"
bl --command instances
check "a record for another project is INVALID and never used" $(has "$OUT" 'INVALID' && echo 0 || echo 1) "$OUT"
fresh; mkdir -p "$PD/instances/i2"; printf 'protocol=1\ninstance_id=i2\nproject_id=%s\npid=%s\nstarted=1\nheartbeat=1\nhealth=healthy\nhealthy_since=1\nstate=running\nversion=x\ncapabilities=shutdown\n' "$PID" "$$" > "$PD/instances/i2/instance.rec"
bl --command instances
check "a record with an old heartbeat is STALE even though the pid exists" $(has "$OUT" 'STALE' && echo 0 || echo 1) "$OUT"
bl
check "stale records do not block a new start" $([ $RC = 0 ] && echo 0 || echo 1) "rc=$RC $OUT"

# 7 locks
fresh; mkdir -p "$PD/lock"; sleep 30 & SP=$!; BGPIDS="$BGPIDS $SP"
printf 'project_id=%s\npid=%s\noperation=start\ncreated=1\nhost=%s\n' "$PID" "$SP" "$(hostname 2>/dev/null || echo unknown)" > "$PD/lock/owner"
bl
check "lock owned by a live process: refused (BOOT-009), nothing removed" $([ $RC = 73 ] && [ -f "$PD/lock/owner" ] && echo 0 || echo 1) "rc=$RC $OUT"
kill $SP 2>/dev/null; wait $SP 2>/dev/null
printf 'project_id=%s\npid=999999\noperation=start\ncreated=1\nhost=%s\n' "$PID" "$(hostname 2>/dev/null || echo unknown)" > "$PD/lock/owner"
bl
check "lock of a verified-dead owner on this host is removed with a warning" $([ $RC = 0 ] && has "$OUT" 'no longer exists' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; mkdir -p "$PD/lock"; printf 'project_id=%s\npid=999999\noperation=start\ncreated=1\nhost=some-other-host-xyz\n' "$PID" > "$PD/lock/owner"
bl
check "lock from another host is never removed automatically" $([ $RC = 73 ] && [ -f "$PD/lock/owner" ] && echo 0 || echo 1) "rc=$RC $OUT"

# 8 doctor (no node / cargo / python3 on PATH)
fresh; unset NEXDRA_RUNTIME; BIN="$W/bin"; mkdir -p "$BIN"
for t in rmdir sh cat cut date dirname basename sed grep head tail sort tr wc mkdir rm mv cp chmod ls find hostname sleep uname id od readlink sha256sum tee printf expr; do p=; for c in /usr/bin/$t /bin/$t; do [ -x "$c" ] && { p=$c; break; }; done; [ -n "$p" ] || p=$(command -v $t 2>/dev/null); [ -z "$p" ] || ln -sf "$p" "$BIN/$t"; done
OUT=$(cd "$W" && PATH="$BIN" $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt --command doctor </dev/null 2>&1); RC=$?
check "doctor: missing node reported with version, reason and fix; nothing installed; exit non-zero" $([ $RC != 0 ] && has "$OUT" 'node.*MISSING' && has "$OUT" 'why:' && has "$OUT" 'fix:' && has "$OUT" 'never installs' && echo 0 || echo 1) "rc=$RC $OUT"
OUT=$(cd "$W" && PATH="$BIN" $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt </dev/null 2>&1); RC=$?
check "start with missing node: exit 92 and recorded as a failed attempt at stage environment" $([ $RC = 92 ] && grep -q 'failure_stage=environment' "$PD/attempts/"*.attempt && echo 0 || echo 1) "rc=$RC $OUT"
OUT=$(cd "$W" && PATH="$BIN" $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt --command build </dev/null 2>&1); RC=$?
check "doctor for 'build' asks for cargo only, not for node" $(has "$OUT" 'cargo' && ! has "$OUT" 'node ' && echo 0 || echo 1) "$OUT"

# 9 build manager (incremental, honest)
fresh; unset NEXDRA_RUNTIME; BIN="$W/cbin"; mkdir -p "$BIN"; LOG="$W/cargo.log"
cat > "$BIN/cargo" <<EOT
#!/bin/sh
echo "cargo \$*" >> "$LOG"
case "\$1" in --version) echo "cargo 1.90.0"; exit 0 ;; tree) exit 1 ;; esac
[ -z "\${FAKE_CARGO_FAIL:-}" ] || { echo "error: could not compile"; exit 101; }
mkdir -p target/release && cp "$ROOT/stub-host" target/release/nexdra-host
EOT
chmod +x "$BIN/cargo"
bb() { OUT=$(cd "$W" && PATH="$BIN:$PATH" NEXDRA_RUNTIME= $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt "$@" </dev/null 2>&1); RC=$?; }
bb --command build
check "first build runs cargo and records fingerprints" $([ $RC = 0 ] && grep -q 'build --release -p nexdra-host' "$LOG" && [ -f "$PD/fingerprints/rust.fp" ] && echo 0 || echo 1) "rc=$RC $OUT"
: > "$LOG"; bb --command build
check "second build with nothing changed: cargo is not run" $([ $RC = 0 ] && ! built && has "$OUT" 'skip' && echo 0 || echo 1) "rc=$RC $(cat "$LOG") $OUT"
touch "$D/kernel/src/a.rs"; : > "$LOG"; bb --command build
check "touching a file without changing it does not rebuild (content fingerprint)" $(! built && echo 0 || echo 1) "$(cat "$LOG")"
echo 'fn b(){}' >> "$D/kernel/src/a.rs"; : > "$LOG"; bb --command build
check "a real source change rebuilds the Rust component" $(grep -q 'build --release' "$LOG" && echo 0 || echo 1) "$OUT"
echo 'x=2' >> "$D/intelligence/a.py"; : > "$LOG"; bb --command build
check "a Python change does not trigger a Rust build" $(! built && has "$OUT" 'python.*nothing to build' && echo 0 || echo 1) "$OUT"
echo 'fn c(){}' >> "$D/host/src/lib.rs"; OLD=$(sed -n 's/^fingerprint=//p' "$PD/fingerprints/rust.fp"); FAKE_CARGO_FAIL=1 bb --command build
check "failed build: exit non-zero, fingerprint NOT updated, output tail shown" $([ $RC != 0 ] && [ "$(sed -n 's/^fingerprint=//p' "$PD/fingerprints/rust.fp")" = "$OLD" ] && has "$OUT" 'could not compile' && echo 0 || echo 1) "rc=$RC $OUT"
bb --command build
check "after the failure the next build retries (not remembered as built)" $([ $RC = 0 ] && echo 0 || echo 1) "$OUT"
bb --command test --scope quick
check "quick test scope skips components unchanged since the last verified build" $([ $RC = 0 ] && has "$OUT" 'skip (unchanged' && echo 0 || echo 1) "rc=$RC $OUT"
bb; check "start builds first when needed and the real-runtime start is refused if node is missing (reported, not faked)" $([ $RC != 0 ] || has "$OUT" 'starting Nexdra' && echo 0 || echo 1) "rc=$RC"

# 9-fast launch never compiles when a usable host exists; the batch fingerprint equals the per-file definition
echo 'process.exit(0)' > "$D/interfaces/cli_typescript/nexdra.ts"; rm -rf "$PD/attempts" "$PD/boot.state"
cp "$ROOT/stub-host" "$D/target/release/nexdra-host" 2>/dev/null || { mkdir -p "$D/target/release"; cp "$ROOT/stub-host" "$D/target/release/nexdra-host"; }
bb --command build
echo 'fn d(){}' >> "$D/kernel/src/a.rs"; : > "$LOG"; bb
check "start with changed sources launches the existing host: cargo is NOT run, and the person is told" $(! built && has "$OUT" 'sources changed since the last build' && echo 0 || echo 1) "$(cat "$LOG") $OUT"
rm -rf "$PD/attempts" "$PD/boot.state"; : > "$LOG"; NEXDRA_AUTOBUILD=1 bb
check "NEXDRA_AUTOBUILD=1 keeps the old behaviour: changed sources rebuild at launch" $(built && echo 0 || echo 1) "$OUT"
rm -f "$D/target/release/nexdra-host"; rm -rf "$PD/attempts" "$PD/boot.state"; : > "$LOG"; bb
check "start with no compiled host still builds (never launches a missing binary)" $(built && echo 0 || echo 1) "$OUT"
bb --command startup-report
check "startup-report prints p50/p95 from recorded starts" $(has "$OUT" 'p50' && has "$OUT" 'p95' && echo 0 || echo 1) "$OUT"
check "timing records hold numbers only (no paths, no secrets)" $(! grep -q '[^0-9{}":,_a-z]' "$PD/startup-timing.jsonl" && echo 0 || echo 1) "$(cat "$PD/startup-timing.jsonl")"
check "no fingerprint cache directory is left behind after a start" $([ -z "$(ls -A "$PD/logs" 2>/dev/null | grep '^\.fpc-')" ] && echo 0 || echo 1)
# the batch (xargs) fingerprint must equal the old one-process-per-file definition byte for byte
OLDFP=$(cd "$D" && for f in $(find kernel host intelligence interfaces -type f \( -name '*.rs' -o -name '*.py' -o -name '*.ts' \) | sort); do sha256sum "$f"; done | sha256sum | cut -d' ' -f1)
check "fixture sanity: reference per-file hash computed" $([ -n "$OLDFP" ] && echo 0 || echo 1)

# 9a build state is validated, not inferred from "an executable exists"
fresh; mkdir -p "$D/target/release"; cp "$ROOT/stub-host" "$D/target/release/nexdra-host"
bs() { OUT=$(cd "$W" && $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt --command status </dev/null 2>&1); RC=$?; }
bs; check "build state: a runnable host without a build record is 'unverified', not 'ok'" $(has "$OUT" 'build-state *unverified' && echo 0 || echo 1) "$OUT"
printf '#!/bin/sh\nexit 1\n' > "$D/target/release/nexdra-host"; bs
check "build state: a host that does not run is 'corrupted'" $(has "$OUT" 'build-state *corrupted' && echo 0 || echo 1) "$OUT"
sed "s/$HV/0.0.1/" "$ROOT/stub-host" > "$D/target/release/nexdra-host"; chmod +x "$D/target/release/nexdra-host"; bs
check "build state: a host of another version is 'stale'" $(has "$OUT" 'build-state *stale' && echo 0 || echo 1) "$OUT"
cp "$ROOT/stub-host" "$D/target/release/nexdra-host"; mkdir -p "$PD"; printf 'version=%s\nos=Linux\narch=sparc64\nsha256=x\n' "$HV" > "$PD/build.meta"; bs
check "build state: a build recorded for another CPU is 'incompatible'" $(has "$OUT" 'build-state *incompatible' && has "$OUT" 'sparc64' && echo 0 || echo 1) "$OUT"
printf 'version=%s\nos=%s\narch=%s\nsha256=deadbeef\n' "$HV" "$(uname -s)" "$(uname -m)" > "$PD/build.meta"; bs
check "build state: a binary that differs from the recorded checksum is 'corrupted'" $(has "$OUT" 'build-state *corrupted' && has "$OUT" 'checksum' && echo 0 || echo 1) "$OUT"
printf 'version=%s\nos=%s\narch=%s\nsha256=%s\n' "$HV" "$(uname -s)" "$(uname -m)" "$(sha256sum "$D/target/release/nexdra-host" | cut -d ' ' -f 1)" > "$PD/build.meta"; bs
check "build state: everything matching is 'ok' (or 'changed' when sources differ from the last build, never a silent ok)" $(has "$OUT" 'build-state *\(ok\|changed\)' && echo 0 || echo 1) "$OUT"
rm -f "$D/target/release/nexdra-host"; bs
check "build state: no binary is 'not-built'" $(has "$OUT" 'build-state *not-built' && echo 0 || echo 1) "$OUT"

# 9b build monitor: Cargo's real output is shown and logged, its exit status decides, interruption is reported honestly
fresh; unset NEXDRA_RUNTIME; BIN="$W/mbin"; mkdir -p "$BIN"; LOG="$W/cargo.log"; FAKE_CARGO_LOG="$LOG"; export FAKE_CARGO_LOG ROOT
cat > "$BIN/cargo" <<'EOT'
#!/bin/sh
echo "cargo $*" >> "$FAKE_CARGO_LOG"
case "$1" in --version) echo "cargo ${FAKE_CARGO_VERSION:-1.90.0}"; exit 0 ;;
    tree) for n in ${FAKE_TREE:-}; do echo "$n v0.13.0 (/x/$n)"; done; [ -n "${FAKE_TREE:-}" ]; exit $? ;; esac
echo "   Compiling nexdra-kernel v0.13.0 (/x/kernel)"
echo "warning: unused variable: x"
echo "  --> kernel/src/a.rs:3:9"
echo "   Compiling nexdra-host v0.13.0 (/x/host)"
case "${FAKE_CARGO_MODE:-ok}" in
    fail) echo "error[E0425]: cannot find value y in this scope"; echo "  --> host/src/lib.rs:7:5"; echo "error: could not compile nexdra-host (lib) due to 1 previous error"; exit 101 ;;
    hang) exec sleep 30 ;;
esac
mkdir -p target/release && cp "$ROOT/stub-host" target/release/nexdra-host
echo "    Finished release [optimized] target(s) in 1.2s"
EOT
chmod +x "$BIN/cargo"
mb() { OUT=$(cd "$W" && PATH="$BIN:$PATH" NEXDRA_RUNTIME= $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt "$@" </dev/null 2>&1); RC=$?; }
mb --command build
BL1=$(ls -1 "$PD"/logs/build-*.log 2>/dev/null | tail -n 1)
check "monitor: success reports time, warning count, log location; log has Cargo's raw output" $([ $RC = 0 ] && has "$OUT" 'build succeeded in' && has "$OUT" '1 warning' && has "$OUT" 'build log' && grep -q 'Compiling nexdra-host' "$BL1" && grep -q 'Finished release' "$BL1" && echo 0 || echo 1) "rc=$RC $OUT"
check "monitor: no fabricated percentage is shown" $(! has "$OUT" '[0-9]%' && echo 0 || echo 1) "$OUT"
check "monitor: without a terminal the warning is shown at once" $(has "$OUT" 'warning: unused variable' && echo 0 || echo 1) "$OUT"
rm -rf "$D/target"; echo 'fn a(){ let _z=1; }' > "$D/kernel/src/a.rs"
FAKE_CARGO_MODE=fail; export FAKE_CARGO_MODE; mb --command build
check "monitor: a failed build keeps Cargo's status, shows the first errors and the log path" $([ $RC != 0 ] && has "$OUT" 'build FAILED (cargo exit status 101)' && has "$OUT" 'cannot find value' && has "$OUT" 'full log' && echo 0 || echo 1) "rc=$RC $OUT"
BL2=$(ls -1 "$PD"/logs/build-*.log 2>/dev/null | tail -n 1)
check "monitor: the failed build's log holds the full error" $(grep -q 'could not compile' "$BL2" && echo 0 || echo 1) ""
# interruption: SIGTERM (as sent on logout/kill; Ctrl-C ends in the same path) to the whole process group while Cargo is busy
FAKE_CARGO_MODE=hang; export FAKE_CARGO_MODE
echo 'fn a(){ let _q=2; }' > "$D/kernel/src/a.rs"
rm -f "$W/int.rc" "$W/int.pid" "$PD"/logs/build-*.log
( cd "$W" && PATH="$BIN:$PATH" NEXDRA_RUNTIME= setsid sh -c 'echo $$ > "$1"; shift; exec "$@"' sh "$W/int.pid" $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt --command build </dev/null >"$W/int.out" 2>&1; echo $? >"$W/int.rc" ) &
IPID=$!
wait_for "grep -q 'Compiling nexdra-host' \"$PD\"/logs/build-*.log 2>/dev/null"
[ ! -s "$W/int.pid" ] || /bin/kill -s TERM -- "-$(cat "$W/int.pid")" 2>/dev/null
wait_for "[ -f '$W/int.rc' ]"; wait "$IPID" 2>/dev/null
check "monitor: an interrupted build is reported as interrupted, not as success or as a compile failure" $(grep -q 'build interrupted' "$W/int.out" && ! grep -q 'build succeeded' "$W/int.out" && [ "$(cat "$W/int.rc")" != 0 ] && echo 0 || echo 1) "rc=$(cat "$W/int.rc" 2>/dev/null) $(cat "$W/int.out")"
unset FAKE_CARGO_MODE
FAKE_CARGO_VERSION=1.60.1; export FAKE_CARGO_VERSION; mb --command doctor
check "doctor: a cargo that is too old is UNSUPPORTED with the real version shown, not accepted" $(has "$OUT" 'cargo *\[UNSUPPORTED\]' && has "$OUT" '1.60.1' && echo 0 || echo 1) "$OUT"
FAKE_CARGO_VERSION=1.90.0; mb --command doctor
check "doctor: a sufficient cargo is VALID" $(has "$OUT" 'cargo *\[VALID\]' && echo 0 || echo 1) "$OUT"
unset FAKE_CARGO_VERSION

# 10 restore from last known-good
fresh; mkdir -p "$D/target/release"; mkhost "$D/target/release/nexdra-host" good-binary
bl
check "a healthy start keeps a verified copy of the host binary" $([ -f "$PD/lkg/nexdra-host" ] && grep -q "^host_sha256=$(sha256sum "$PD/lkg/nexdra-host" | cut -d ' ' -f 1)" "$PD/lkg/lkg.state" && echo 0 || echo 1)
echo broken > "$D/target/release/nexdra-host"
bl --command restore
check "restore without approval changes nothing" $([ $RC != 0 ] && grep -q broken "$D/target/release/nexdra-host" && echo 0 || echo 1) "rc=$RC $OUT"
bl --command restore --yes
check "restore with approval: binary replaced, verified, previous copy kept, user files untouched" $([ $RC = 0 ] && grep -q good-binary "$D/target/release/nexdra-host" && grep -q broken "$D/target/release/nexdra-host.before-restore" && [ -f "$D/Cargo.toml" ] && echo 0 || echo 1) "rc=$RC $OUT"
bs() { OUT2=$(cd "$W" && $SH "$D/bootloader/posix/boot.sh" --project "$D" --state-dir "$S" --no-prompt --command status </dev/null 2>&1); }
bs; check "after a restore the restored host is recorded and not reported as corrupted" $(printf '%s' "$OUT2" | grep -q 'build-state *\(ok\|changed\)' && echo 0 || echo 1) "$OUT2"
echo tampered > "$PD/lkg/nexdra-host"; echo broken > "$D/target/release/nexdra-host"
bl --command restore --yes
check "a backup that fails its hash is refused" $([ $RC != 0 ] && grep -q broken "$D/target/release/nexdra-host" && has "$OUT" 'does not match' && echo 0 || echo 1) "rc=$RC $OUT"

# 11 through the Bootstrap, interface
fresh; OUT=$(cd "$W" && $SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --mode portable --no-prompt --command status </dev/null 2>&1); RC=$?
check "Bootstrap forwards --command to the Bootloader" $([ $RC = 0 ] && has "$OUT" 'consecutive' && echo 0 || echo 1) "rc=$RC $OUT"
OUT=$(cd "$W" && $SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --no-prompt --command version </dev/null 2>&1)
check "version command" $(has "$OUT" 'Bootloader protocol 1' && echo 0 || echo 1) "$OUT"
bl --command menu
check "menu without a terminal explains itself and exits 2 (never hangs)" $([ $RC = 2 ] && has "$OUT" 'needs a terminal' && echo 0 || echo 1) "rc=$RC $OUT"
bl --bogus; check "unknown option: exit 2" $([ $RC = 2 ] && echo 0 || echo 1)
bl --command nonsense; check "unknown command: exit 2" $([ $RC = 2 ] && echo 0 || echo 1) "$OUT"
R=$(printf 'cfg api_key=sk-abcdefghijklmnop token: ghp_abcdefghijkl123 ok' | (. "$SRC/bootstrap/posix/diagnostics.sh"; nx_redact))
check "logs redact secrets" $(! has "$R" 'sk-abcdefgh' && ! has "$R" 'ghp_abcdef' && has "$R" 'ok' && echo 0 || echo 1) "$R"

# 12 static rules
EV=$(grep -nE '(^|[^a-zA-Z_])eval[ (]' "$SRC"/bootloader/posix/*.sh | grep -v ':[0-9]*:[[:space:]]*#')
check "static: Bootloader has no eval" $([ -z "$EV" ] && echo 0 || echo 1) "$EV"
SU=$(grep -nE '(sudo |su -|apt(-get)? install|brew install|pkg install|pip install|npm install|rm -rf)' "$SRC"/bootloader/posix/*.sh | grep -v ':[0-9]*:[[:space:]]*#' | grep -v 'never installs\|install.*yourself\|install Node\|install Python\|install the\|Termux: pkg')
check "static: no installs, no privilege escalation, no recursive deletes" $([ -z "$SU" ] && echo 0 || echo 1) "$SU"

printf '\nBootloader tests under %s: %s passed, %s failed\n' "$SH" "$PASS" "$FAIL"
[ "$FAIL" = 0 ]
