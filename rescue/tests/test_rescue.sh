#!/bin/sh
# Rescue tests: it must work with the Bootstrap and the Bootloader DELETED. Usage: sh rescue/tests/test_rescue.sh [SHELL]
SH=$(command -v "${1:-sh}") || exit 1
SRC=$(cd "$(dirname "$0")/../.." && pwd -P)
ROOT=$(mktemp -d "${TMPDIR:-/tmp}/nx-rs.XXXXXX"); trap 'rm -rf "$ROOT"' EXIT INT TERM
P=0; F=0
chk() { if [ "$2" = 0 ]; then P=$((P + 1)); echo "ok   $1"; else F=$((F + 1)); echo "FAIL $1"; [ -z "${3:-}" ] || echo "     $3"; fi; }
has() { printf '%s' "$1" | grep -q -- "$2"; }
D="$ROOT/pkg dir"; S="$ROOT/state"; mkdir -p "$D"
for f in bootstrap bootloader rescue manifests START-NEXDRA-UNIX.sh; do cp -R "$SRC/$f" "$D/"; done
(cd "$D" && sh "$SRC/scripts/gen_manifests.sh" "$D" >/dev/null)
PID=$(sed -n 's/^project_id=//p' "$D/manifests/project.manifest"); PD="$S/projects/$PID"
r() { OUT=$($SH "$D/rescue/posix/rescue.sh" --state-dir "$S" "$@" </dev/null 2>&1); RC=$?; }
r diagnose; chk "intact package: diagnose says intact, exit 0" $([ $RC = 0 ] && has "$OUT" 'intact' && echo 0 || echo 1) "$OUT"
# independence: remove Bootstrap and Bootloader entirely
mv "$D/bootstrap" "$ROOT/bs.away"; mv "$D/bootloader" "$ROOT/bl.away"
r diagnose; chk "with Bootstrap and Bootloader missing it still runs and names the damage" $([ $RC != 0 ] && has "$OUT" 'MISSING   bootstrap/posix/main.sh' && has "$OUT" 'Re-extract' && echo 0 || echo 1) "rc=$RC $OUT"
mv "$ROOT/bs.away" "$D/bootstrap"; mv "$ROOT/bl.away" "$D/bootloader"
echo '# x' >> "$D/bootloader/posix/boot.sh"; r verify
chk "verify reports a changed file" $([ $RC != 0 ] && has "$OUT" 'CHANGED   bootloader/posix/boot.sh' && echo 0 || echo 1) "$OUT"
cp "$SRC/bootloader/posix/boot.sh" "$D/bootloader/posix/boot.sh"
rm "$D/manifests/files.sha256"; r verify; chk "without files.sha256: NOT VERIFIED, never 'intact'" $([ $RC = 2 ] && ! has "$OUT" 'intact' && echo 0 || echo 1) "rc=$RC $OUT"
(cd "$D" && sh "$SRC/scripts/gen_manifests.sh" "$D" >/dev/null)
mkdir -p "$PD/attempts" "$PD/lkg" "$PD/logs"
printf 'format_version=1\nproject_id=%s\nconsecutive_failures=2\nlast_result=failed\nlast_success=1\nupdated=1\n' "$PID" > "$PD/boot.state"
printf 'state=failed\nstage=launch\nfailure_stage=health\nerror=boom\n' > "$PD/attempts/100-1.attempt"
r diagnose; chk "diagnose shows failure count and last attempt" $(has "$OUT" 'consecutive failed starts: 2' && has "$OUT" 'failure_stage=health' && echo 0 || echo 1) "$OUT"
r history; chk "history lists attempts with their errors" $(has "$OUT" '100-1.attempt  failed' && has "$OUT" 'boom' && echo 0 || echo 1) "$OUT"
mkdir -p "$D/target/release"; echo good > "$PD/lkg/nexdra-host"; H=$(sha256sum "$PD/lkg/nexdra-host" | cut -d ' ' -f 1)
printf 'format_version=1\nversion=1.0\nverified=5\nhost_sha256=%s\n' "$H" > "$PD/lkg/lkg.state"; echo bad > "$D/target/release/nexdra-host"
r restore; chk "restore without approval changes nothing" $([ $RC != 0 ] && grep -q bad "$D/target/release/nexdra-host" && echo 0 || echo 1) "$OUT"
r restore --yes; chk "restore with approval verifies and keeps the previous binary" $([ $RC = 0 ] && grep -q good "$D/target/release/nexdra-host" && grep -q bad "$D/target/release/nexdra-host.before-restore" && echo 0 || echo 1) "$OUT"
echo tampered > "$PD/lkg/nexdra-host"; echo bad > "$D/target/release/nexdra-host"; r restore --yes
chk "tampered backup is refused" $([ $RC != 0 ] && grep -q bad "$D/target/release/nexdra-host" && echo 0 || echo 1) "$OUT"
r diagnose --lang ar; chk "Arabic output with --lang ar (technical tokens stay ASCII)" $(has "$OUT" 'نكسدرا' && has "$OUT" 'سلامة الحزمة' && echo 0 || echo 1) "$OUT"
OUT=$(NEXDRA_LANG=ar $SH "$D/rescue/posix/rescue.sh" --state-dir "$S" verify </dev/null 2>&1); chk "NEXDRA_LANG=ar selects Arabic" $(has "$OUT" 'سلامة' && echo 0 || echo 1)
r --bogus; chk "unknown argument: exit 2" $([ $RC = 2 ] && echo 0 || echo 1)
SO=$(grep -nE '^[[:space:]]*(\.|source)[[:space:]]' "$SRC/rescue/posix/rescue.sh" | grep -v ':[0-9]*:[[:space:]]*#'); EV=$(grep -nE '(^|[^a-z_])eval[ (]' "$SRC/rescue/posix/rescue.sh" | grep -v ':[0-9]*:[[:space:]]*#')
chk "static: Rescue sources no other file and uses no eval" $([ -z "$SO$EV" ] && echo 0 || echo 1) "$SO $EV"
echo; echo "Rescue tests under $SH: $P passed, $F failed"; [ "$F" = 0 ]
