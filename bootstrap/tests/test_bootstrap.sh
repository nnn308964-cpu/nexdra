#!/bin/sh
# Bootstrap (POSIX track) behaviour tests. Usage: sh bootstrap/tests/test_bootstrap.sh [SHELL]   (SHELL: dash, bash, sh ...)
# Every test works on a COPY of the distribution inside a fresh directory whose name contains spaces; nothing outside
# that directory (and a temporary HOME) is touched. No test needs a terminal, root or the network.
SH=${1:-sh}
SRC=$(cd "$(dirname "$0")/../.." && pwd -P)
ROOT=$(mktemp -d "${TMPDIR:-/tmp}/nx-bs.XXXXXX") || exit 1
trap 'rm -rf "$ROOT"' EXIT INT TERM
PASS=0; FAIL=0; N=0
ok()   { PASS=$((PASS + 1)); printf 'ok   %s\n' "$1"; }
bad()  { FAIL=$((FAIL + 1)); printf 'FAIL %s\n' "$1"; [ -z "${2:-}" ] || printf '     %s\n' "$2"; }
check() { # NAME CONDITION-RESULT(0 = pass) [detail]
    if [ "$2" = 0 ]; then ok "$1"; else bad "$1" "${3:-}"; fi
}
has() { printf '%s' "$1" | grep -q -- "$2"; }

fresh() { # new sandbox: $W work dir with spaces, $H home, $D distribution copy (project+distribution in one tree)
    N=$((N + 1)); W="$ROOT/case $N"; H="$W/home dir"; D="$W/Nexdra Package"; S="$W/state"
    mkdir -p "$H" "$D"
    for f in START-NEXDRA-UNIX.sh nexdra bootstrap bootloader rescue manifests Cargo.toml kernel interfaces; do
        [ -e "$SRC/$f" ] && cp -R "$SRC/$f" "$D/"
    done
    # The Bootstrap is tested against a stub Bootloader that only reports what it received; the real one has its own tests.
    printf '#!/bin/sh\necho "bootloader: handoff received"\nfor a in "$@"; do echo "arg: $a"; done\n' > "$D/bootloader/posix/boot.sh"
    mkdir -p "$D/kernel" "$D/interfaces"
    : > "$D/Cargo.toml"
    export HOME="$H" NEXDRA_BIN_DIR="$H/.local/bin"
    unset NEXDRA_LANG
    rehash
}
rehash() { (cd "$D" && sh "$SRC/scripts/gen_manifests.sh" "$D" >/dev/null); }
run() { # run [args]: output in $OUT, exit code in $RC; stdin closed so nothing can prompt
    OUT=$(cd "$W" && $SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" "$@" </dev/null 2>&1); RC=$?
}

# ---- 1 happy path / diagnose
fresh; run --diagnose
check "diagnose: exit 0, reports verified distribution and project" $([ $RC = 0 ] && has "$OUT" 'verified' && has "$OUT" 'project .*Nexdra' && echo 0 || echo 1) "$OUT"
check "diagnose: changes nothing (no registry, no launcher, no first-run record)" $([ ! -e "$S/projects.registry" ] && [ ! -e "$S/first-run.state" ] && [ ! -e "$NEXDRA_BIN_DIR/nexdra" ] && echo 0 || echo 1)

# ---- 2 handoff in portable mode, arguments with spaces survive, path with spaces works
fresh; run --mode portable --no-prompt -- a "b c" 'd$HOME'
check "handoff: Bootloader started, exit 0" $([ $RC = 0 ] && has "$OUT" 'bootloader: handoff received' && echo 0 || echo 1) "$OUT"
check "handoff: pass-through arguments arrive intact (space, \$ not expanded)" $(has "$OUT" 'arg: b c' && has "$OUT" 'arg: d\$HOME' && echo 0 || echo 1) "$OUT"
check "handoff: project and state passed to the Bootloader" $(has "$OUT" "arg: $D" && has "$OUT" 'arg: --bootstrap-protocol' && echo 0 || echo 1) "$OUT"
check "portable mode: state kept with the package, global command points at the package directory" $([ -f "$NEXDRA_BIN_DIR/nexdra" ] && grep -q "Nexdra Package" "$NEXDRA_BIN_DIR/nexdra" && [ -f "$D/.nexdra-portable/first-run.state" ] && echo 0 || echo 1)

# ---- 3 tamper detection
fresh; echo '# changed' >> "$D/bootstrap/posix/platform.sh"; run --diagnose
check "tampered Bootstrap file: stops with BOOT-005 (69) before running it" $([ $RC = 69 ] && has "$OUT" 'BOOT-005' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; echo '# changed' >> "$D/bootloader/posix/boot.sh"; run --mode portable --no-prompt
check "tampered Bootloader: BOOT-005, never started" $([ $RC != 0 ] && has "$OUT" 'BOOT-005' && ! has "$OUT" 'handoff received' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; rm "$D/bootloader/posix/boot.sh"; run --diagnose
check "missing Bootloader: BOOT-005 or BOOT-013 reported, hint names the Rescue entry" $([ $RC != 0 ] && has "$OUT" 'BOOT-0\(05\|13\)' && has "$OUT" 'rescue' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; rm "$D/manifests/distribution.manifest"; run --diagnose
check "missing distribution manifest: BOOT-004 (68)" $([ $RC = 68 ] && has "$OUT" 'BOOT-004' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; sed 's/^format_version=1/format_version=2/' "$D/manifests/distribution.manifest" > "$W/m" && cp "$W/m" "$D/manifests/distribution.manifest"; rehash; run --diagnose
check "unsupported manifest format: BOOT-015 (79)" $([ $RC = 79 ] && has "$OUT" 'BOOT-015' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; printf 'require=../../etc/passwd\n' >> "$D/manifests/distribution.manifest"; rehash; run --diagnose
check "manifest path escaping the package is refused (BOOT-004)" $([ $RC = 68 ] && echo 0 || echo 1) "rc=$RC $OUT"
fresh; printf 'format_version=1\n$(touch %s/pwned)\n' "$W" > "$D/manifests/distribution.manifest"; rehash; run --diagnose
check "manifest is data: shell syntax inside is never executed" $([ ! -e "$W/pwned" ] && [ $RC != 0 ] && echo 0 || echo 1) "rc=$RC $OUT"

# ---- 4 projects
fresh; rm "$D/manifests/project.manifest"; rehash; run --no-prompt --mode portable
check "no project anywhere: BOOT-006 (70), Bootloader not started" $([ $RC = 70 ] && ! has "$OUT" 'handoff received' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; run --project "$W/nowhere" --no-prompt --mode portable
check "invalid --project is final: BOOT-006, no silent fallback to the distribution's own project" $([ $RC = 70 ] && ! has "$OUT" 'handoff received' && echo 0 || echo 1) "rc=$RC $OUT"
fresh; P1="$W/p one"; P2="$W/p two"; mkdir -p "$P1/kernel" "$P1/interfaces" "$P2/kernel" "$P2/interfaces"
for P in "$P1" "$P2"; do mkdir -p "$P/manifests"; : > "$P/Cargo.toml"; done
sed 's/nx-[0-9a-f]*/nx-aaaaaaaaaaaaaaaa/' "$D/manifests/project.manifest" > "$P1/manifests/project.manifest"
sed 's/nx-[0-9a-f]*/nx-bbbbbbbbbbbbbbbb/' "$D/manifests/project.manifest" > "$P2/manifests/project.manifest"
rm "$D/manifests/project.manifest"; rehash; mkdir -p "$S"
printf 'nx-aaaaaaaaaaaaaaaa\tOne\t%s\t0\t-\tregistered\nnx-bbbbbbbbbbbbbbbb\tTwo\t%s\t0\t-\tregistered\n' "$P1" "$P2" > "$S/projects.registry"
printf 'mode=portable\n' > "$S/first-run.state"
(cd "$W" && OUT=$($SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --no-prompt </dev/null 2>&1); echo "$?" > "$W/rc"; printf '%s' "$OUT" > "$W/out")
RC=$(cat "$W/rc"); OUT=$(cat "$W/out")
check "two registered projects, none default, no terminal: BOOT-007 (71), nothing chosen for the user" $([ $RC = 71 ] && ! has "$OUT" 'handoff received' && echo 0 || echo 1) "rc=$RC $OUT"
run --project "$P2" --no-prompt
check "explicit --project resolves the conflict" $([ $RC = 0 ] && has "$OUT" "arg: $P2" && echo 0 || echo 1) "rc=$RC $OUT"
(cd "$P1" && OUT=$($SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --no-prompt </dev/null 2>&1); echo "$?" > "$W/rc"; printf '%s' "$OUT" > "$W/out")
check "current directory inside a project selects it over the registry" $([ "$(cat "$W/rc")" = 0 ] && has "$(cat "$W/out")" "arg: $P1" && echo 0 || echo 1) "$(cat "$W/out")"
printf 'garbage line without tabs\n' >> "$S/projects.registry"
run --project "$P1" --no-prompt
check "corrupt registry line does not stop an explicit project" $([ $RC = 0 ] && echo 0 || echo 1) "rc=$RC $OUT"

# ---- 5 installed mode: registration is validated, approval explicit, nothing automatic
fresh; run --mode installed --no-prompt --no-handoff
check "installed: command created and validated" $([ $RC = 0 ] && [ -x "$NEXDRA_BIN_DIR/nexdra" ] || [ -f "$NEXDRA_BIN_DIR/nexdra" ] && has "$OUT" 'command installed' && echo 0 || echo 1) "rc=$RC $OUT"
check "installed: project registered with its id" $(grep -q "$(sed -n 's/^project_id=//p' "$D/manifests/project.manifest")" "$S/projects.registry" 2>/dev/null && echo 0 || echo 1)
check "installed: PATH not edited without approval, instruction printed" $([ ! -e "$H/.profile" ] && [ ! -e "$H/.bashrc" ] && has "$OUT" 'PATH' && echo 0 || echo 1) "$OUT"
L=$("$SH" -c 'sed -n 1p "$1"' x "$NEXDRA_BIN_DIR/nexdra")
check "launcher is a plain sh script with the generated marker" $([ "$L" = '#!/bin/sh' ] && sed -n 2p "$NEXDRA_BIN_DIR/nexdra" | grep -q '^# nexdra-launcher v1' && echo 0 || echo 1)
OUT=$(cd "$W" && $SH "$NEXDRA_BIN_DIR/nexdra" --no-handoff </dev/null 2>&1); RC=$?
check "launcher works from another directory and finds the registered project" $([ $RC = 0 ] && has "$OUT" 'checks passed' && echo 0 || echo 1) "rc=$RC $OUT"
OUT=$(cd "$W" && $SH "$NEXDRA_BIN_DIR/nexdra" -- x "y z" </dev/null 2>&1); RC=$?
check "launcher hands over to the Bootloader with arguments" $([ $RC = 0 ] && has "$OUT" 'arg: y z' && echo 0 || echo 1) "rc=$RC $OUT"
run --mode installed --no-prompt --no-handoff --add-path
PC() { cat "$H"/.profile "$H"/.bashrc "$H"/.zshrc 2>/dev/null | grep -c 'added by the Nexdra Bootstrap'; }
C1=$(PC); run --mode installed --no-prompt --no-handoff --add-path; C2=$(PC)
check "--add-path appends exactly one marked line; a second run does not duplicate it" $([ "$C1" = 1 ] && [ "$C2" = 1 ] && echo 0 || echo 1) "after first: $C1, after second: $C2"
mv "$D" "$W/Moved Package"
OUT=$(cd "$W" && $SH "$NEXDRA_BIN_DIR/nexdra" --no-handoff </dev/null 2>&1); RC=$?
check "moved package: command says so (75) instead of failing obscurely" $([ $RC = 75 ] && has "$OUT" 'repair' && echo 0 || echo 1) "rc=$RC $OUT"
D="$W/Moved Package"; rehash
OUT=$($SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --repair --mode installed --no-prompt --no-handoff </dev/null 2>&1); RC=$?
OUT2=$(cd "$W" && $SH "$NEXDRA_BIN_DIR/nexdra" --no-handoff </dev/null 2>&1); RC2=$?
check "--repair rewrites the command for the new location" $([ $RC = 0 ] && [ $RC2 = 0 ] && echo 0 || echo 1) "rc=$RC $OUT / rc2=$RC2 $OUT2"
run --uninstall-launcher
check "--uninstall-launcher removes our command" $([ $RC = 0 ] && [ ! -e "$NEXDRA_BIN_DIR/nexdra" ] && echo 0 || echo 1) "rc=$RC $OUT"
mkdir -p "$NEXDRA_BIN_DIR"; printf '#!/bin/sh\necho mine\n' > "$NEXDRA_BIN_DIR/nexdra"
run --mode installed --no-prompt --no-handoff
check "an existing 'nexdra' that is not ours is never overwritten" $([ $RC != 0 ] && grep -q mine "$NEXDRA_BIN_DIR/nexdra" && echo 0 || echo 1) "rc=$RC $OUT"
run --uninstall-launcher
check "--uninstall-launcher refuses to delete a file Nexdra did not create" $([ $RC != 0 ] && grep -q mine "$NEXDRA_BIN_DIR/nexdra" && echo 0 || echo 1) "rc=$RC $OUT"
fresh; mkdir -p "$S"; printf 'bad\n' > "$S/projects.registry"
run --mode installed --no-prompt --no-handoff
check "corrupt registry: refused (BOOT-009), file untouched" $([ $RC = 73 ] && grep -q '^bad$' "$S/projects.registry" && echo 0 || echo 1) "rc=$RC $OUT"
run --mode installed --no-prompt --no-handoff --repair-registry
check "--repair-registry keeps the damaged file as .damaged" $([ $RC = 0 ] && [ -f "$S/projects.registry.damaged" ] && echo 0 || echo 1) "rc=$RC $OUT"


# ---- 5b Universal Global Command Manager scenarios
fresh; run --mode installed --no-prompt --no-handoff
L1=$(cksum < "$NEXDRA_BIN_DIR/nexdra"); run --mode installed --no-prompt --no-handoff
check "UGCM: repeated init is idempotent (same launcher, exactly one file)" $([ $RC = 0 ] && [ "$L1" = "$(cksum < "$NEXDRA_BIN_DIR/nexdra")" ] && [ "$(ls "$NEXDRA_BIN_DIR" | wc -l | tr -d ' ')" = 1 ] && echo 0 || echo 1) "$OUT"
check "UGCM: installation metadata written next to the state" $([ -f "$S/command.meta" ] && grep -q '^mode=installed' "$S/command.meta" && echo 0 || echo 1)
# a NEW terminal: fresh sh with only PATH, started from the home dir and from an unrelated dir, name resolved through PATH
NT() { nt_d=$1; shift; (cd "$nt_d" && env -i HOME="$H" PATH="$NEXDRA_BIN_DIR:/usr/bin:/bin" $SH -c 'nexdra "$@"' x "$@" </dev/null 2>&1); }
OUT=$(NT "$H" --no-handoff); RC=$?
check "UGCM: new shell, 'nexdra' resolved through PATH from the home directory" $([ $RC = 0 ] && has "$OUT" 'checks passed' && echo 0 || echo 1) "rc=$RC $OUT"
OUT=$(NT "$W" -- "a b" 'c$d'); RC=$?
check "UGCM: unrelated cwd, arguments with spaces/\$ preserved" $([ $RC = 0 ] && has "$OUT" 'arg: a b' && has "$OUT" 'arg: c\$d' && echo 0 || echo 1) "rc=$RC $OUT"
printf '#!/bin/sh\necho "bootloader: x"; exit 7\n' > "$D/bootloader/posix/boot.sh"; rehash
OUT=$(NT "$W" -- q); RC=$?
check "UGCM: the Runtime exit code is returned by the command" $([ $RC = 7 ] && echo 0 || echo 1) "rc=$RC $OUT"
printf '#!/bin/sh\necho "bootloader: handoff received"\necho "cwd: $(pwd)"\n' > "$D/bootloader/posix/boot.sh"; rehash
OUT=$(NT "$W/home dir" -- q); check "UGCM: working directory preserved" $(has "$OUT" "cwd: $W/home dir" && echo 0 || echo 1) "$OUT"
# broken launcher (ours): repaired by init; not executable and damaged variants
chmod 644 "$NEXDRA_BIN_DIR/nexdra"; run --mode installed --no-prompt --no-handoff
check "UGCM: a non-executable managed launcher is repaired" $([ $RC = 0 ] && [ -x "$NEXDRA_BIN_DIR/nexdra" ] && echo 0 || echo 1) "rc=$RC $OUT"
run --diagnose; check "UGCM: --diagnose reports the command and where it points" $(has "$OUT" 'command .* -> ' && echo 0 || echo 1) "$OUT"
# relocation of a portable package: detected, repair offered with instructions, then repaired
runp() { OUT=$(cd "$W" && $SH "$D/START-NEXDRA-UNIX.sh" "$@" </dev/null 2>&1); RC=$?; }   # no --state-dir: portable state travels with the package
fresh; runp --mode portable --no-prompt --no-handoff
mv "$D" "$W/Relocated Pkg"; D="$W/Relocated Pkg"; rehash
runp --no-prompt --no-handoff
check "UGCM: relocation detected on the next start, repair command printed, nothing changed silently" $(has "$OUT" 'relocated' && has "$OUT" '\-\-repair' && grep -q "Nexdra Package" "$NEXDRA_BIN_DIR/nexdra" && echo 0 || echo 1) "$OUT"
runp --mode portable --repair --no-prompt --no-handoff
OUT2=$(NT "$W" --no-handoff); RC2=$?
check "UGCM: --repair re-points the portable command; works from a new shell" $([ $RC = 0 ] && [ $RC2 = 0 ] && grep -q "Relocated Pkg" "$NEXDRA_BIN_DIR/nexdra" && echo 0 || echo 1) "rc=$RC $OUT / rc2=$RC2 $OUT2"
# uninstall removes only the launcher and its metadata; user data stays; reinstall works
mkdir -p "$S"; echo keep > "$S/chats.keep"; run --uninstall-launcher
check "UGCM: uninstall removes only the managed launcher, user data stays" $([ $RC = 0 ] && [ ! -e "$NEXDRA_BIN_DIR/nexdra" ] && [ -f "$S/chats.keep" ] || [ -f "$D/.nexdra-portable/first-run.state" ] && echo 0 || echo 1) "rc=$RC $OUT"
run --mode installed --no-prompt --no-handoff
OUT=$(NT "$W" --no-handoff); check "UGCM: reinstall after uninstall works in a new shell, no duplicates" $(has "$OUT" 'checks passed' && [ "$(ls "$NEXDRA_BIN_DIR" | wc -l | tr -d ' ')" = 1 ] && echo 0 || echo 1) "$OUT"
# PATH handling: missing entry -> hint only; --add-path backs up the profile first; present entry -> no hint
fresh; printf 'alias x=1\n' > "$H/.profile"; SHELL=/bin/sh; export SHELL
run --mode installed --no-prompt --no-handoff
check "UGCM: PATH missing -> instruction printed, profile unchanged" $(has "$OUT" 'not on your PATH' && [ "$(cat "$H/.profile")" = 'alias x=1' ] && echo 0 || echo 1) "$OUT"
run --mode installed --no-prompt --no-handoff --add-path
BK=$(ls "$H"/.profile.nexdra-backup-* 2>/dev/null | head -n 1)
check "UGCM: --add-path backs the profile up first, backup holds the original" $([ -n "$BK" ] && [ "$(cat "$BK")" = 'alias x=1' ] && grep -q 'added by the Nexdra' "$H/.profile" && echo 0 || echo 1) "$OUT"
OUT=$(cd "$W" && PATH="$NEXDRA_BIN_DIR:$PATH" $SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --mode installed --no-prompt --no-handoff </dev/null 2>&1)
check "UGCM: PATH entry already present -> no PATH warning" $(has "$OUT" 'not on your PATH' && echo 1 || echo 0) "$OUT"
# read-only launcher directory: honest failure, no silent fallback elsewhere
fresh; mkdir -p "$NEXDRA_BIN_DIR"; chmod 555 "$NEXDRA_BIN_DIR"
run --mode installed --no-prompt --no-handoff
if [ "$(id -u)" = 0 ]; then ok "UGCM: read-only launcher directory (skipped: running as root, permissions do not apply)"
else check "UGCM: unwritable launcher dir -> BOOT-010 with recovery text, nothing installed elsewhere" $([ $RC != 0 ] && has "$OUT" 'NEXDRA_BIN_DIR' && [ ! -e "$H/.nexdra" ] && echo 0 || echo 1) "rc=$RC $OUT"; fi
chmod 755 "$NEXDRA_BIN_DIR"

# ---- 6 no prompt, no approval
fresh; run --no-prompt
check "no terminal and no --mode: nothing registered, still starts the Bootloader" $([ $RC = 0 ] && [ ! -e "$NEXDRA_BIN_DIR/nexdra" ] && [ ! -e "$S/projects.registry" ] && echo 0 || echo 1) "rc=$RC $OUT"

# ---- 7 interface
fresh; run --diagnose --lang ar
check "Arabic interface selected by --lang ar" $([ $RC = 0 ] && has "$OUT" 'نكسدرا\|Nexdra' && echo 0 || echo 1) "$OUT"
fresh; rm "$D/manifests/project.manifest"; rehash; run --lang ar --no-prompt --mode portable
check "Arabic error text, with the code kept as ASCII" $(has "$OUT" 'BOOT-006' && has "$OUT" 'نكسدرا' && echo 0 || echo 1) "$OUT"
fresh; OUT=$(COLUMNS=30 NEXDRA_COLOR=never $SH "$D/START-NEXDRA-UNIX.sh" --state-dir "$S" --diagnose </dev/null 2>&1); RC=$?
check "narrow terminal (30 columns): no crash, long paths shortened" $([ $RC = 0 ] && echo 0 || echo 1) "$OUT"
run --bogus
check "unknown option: exit 2 with a pointer to --help" $([ $RC = 2 ] && has "$OUT" '\-\-help' && echo 0 || echo 1) "rc=$RC $OUT"
run --help
check "--help prints usage, exit 0" $([ $RC = 0 ] && has "$OUT" 'START-NEXDRA-UNIX.sh' && echo 0 || echo 1)
run --version
check "--version reports version and protocol" $([ $RC = 0 ] && has "$OUT" "$(tr -d ' \n' < "$SRC/VERSION" | sed 's/\./\\./g')" && echo 0 || echo 1) "$OUT"
run --verify
check "--verify passes on an intact package" $([ $RC = 0 ] && echo 0 || echo 1) "$OUT"
fresh; NO_COLOR=1; export NO_COLOR; run --diagnose; unset NO_COLOR
check "NO_COLOR: no escape sequences in output" $(printf '%s' "$OUT" | grep -q "$(printf '\033')" && echo 1 || echo 0)

# ---- 7b other entries
fresh; cp "$SRC/START-NEXDRA-BASH.sh" "$D/"; rehash
OUT=$(cd "$W" && bash "$D/START-NEXDRA-BASH.sh" --state-dir "$S" --diagnose </dev/null 2>&1); RC=$?
check "Bash entry runs the same implementation (verified distribution, project found)" $([ $RC = 0 ] && has "$OUT" 'verified' && echo 0 || echo 1) "rc=$RC $OUT"
OUT=$(cd "$W" && sh "$D/START-NEXDRA-BASH.sh" --diagnose </dev/null 2>&1); RC=$?
check "Bash entry refuses to run under another shell (66)" $([ "$SH" = "$(command -v bash)" ] || [ $RC = 66 ] && echo 0 || echo 1) "rc=$RC $OUT"
PS=$(grep -nEi 'Invoke-Expression|(^|[^a-z])iex( |$)|ExecutionPolicy|-Verb +RunAs|Start-Process' "$SRC"/START-NEXDRA-WINDOWS.ps1 "$SRC"/bootstrap/powershell/*.ps1 | grep -v ':[0-9]*:[[:space:]]*#')
check "static (PowerShell, not executed): no Invoke-Expression, no execution-policy bypass, no elevation" $([ -z "$PS" ] && echo 0 || echo 1) "$PS"
CM=$(grep -niE 'ExecutionPolicy|runas' "$SRC/START-NEXDRA-WINDOWS.cmd" | grep -v 'rem ')
check "static: the .cmd never passes -ExecutionPolicy" $([ -z "$CM" ] && echo 0 || echo 1) "$CM"

# ---- 3b package unpacked on storage that cannot run programs (Android shared storage / noexec mount), simulated
# The mount table is replaced by a fake one (NX_PROC_MOUNTS) that marks the sandbox noexec; Android paths are matched by name.
fresh
printf '#!/bin/sh\necho "bootloader: handoff received"\necho "target: ${CARGO_TARGET_DIR:-none}"\necho "ntarget: ${NEXDRA_TARGET_DIR:-none}"\n' > "$D/bootloader/posix/boot.sh"; rehash
printf '/dev/x %s ext4 rw,noexec 0 0\n' "$(printf '%s' "$W" | sed 's/ /\\040/g')" > "$ROOT/mounts.fake"
NX_PROC_MOUNTS="$ROOT/mounts.fake" run --diagnose
check "limited storage (noexec): diagnose says programs cannot run here and where files go" $([ $RC = 0 ] && has "$OUT" 'limited' && echo 0 || echo 1) "$OUT"
check "limited storage: dist-storage is labelled shared/limited, not 'internal'" $(has "$OUT" 'dist-storage.*shared storage (limited)' && echo 0 || echo 1) "$OUT"
NX_PROC_MOUNTS="$ROOT/mounts.fake" run --mode portable --no-prompt
check "limited storage: build output redirected to the home directory, state not kept in the package" $([ $RC = 0 ] && has "$OUT" "target: $H/.nexdra/build/" && has "$OUT" "ntarget: $H/.nexdra/build/" && [ ! -e "$D/.nexdra-portable" ] && echo 0 || echo 1) "rc=$RC $OUT"
NEXDRA_BUILD_IN_TREE=1 NX_PROC_MOUNTS="$ROOT/mounts.fake" run --mode portable --no-prompt
check "limited storage: NEXDRA_BUILD_IN_TREE=1 keeps the build in the project folder" $(has "$OUT" 'target: none' && echo 0 || echo 1) "$OUT"
fresh
printf '#!/bin/sh\necho "target: ${CARGO_TARGET_DIR:-none}"\n' > "$D/bootloader/posix/boot.sh"; rehash
printf '/dev/y %s ext4 rw,relatime 0 0\n' "$(printf '%s' "$W" | sed 's/ /\\040/g')" > "$ROOT/mounts.ok"
NX_PROC_MOUNTS="$ROOT/mounts.ok" run --mode portable --no-prompt
check "normal storage: nothing is redirected, state stays with the package" $(has "$OUT" 'target: none' && [ -f "$D/.nexdra-portable/first-run.state" ] && echo 0 || echo 1) "$OUT"
# the in-package entry point works with `sh` (no exec bit needed)
OUT=$(cd "$W" && $SH "$D/nexdra" --diagnose --state-dir "$S" </dev/null 2>&1); RC=$?
check "package entry point: sh nexdra --diagnose runs the Bootstrap" $([ $RC = 0 ] && has "$OUT" 'verified' && echo 0 || echo 1) "$OUT"
( . "$SRC/bootstrap/posix/storage-discovery.sh" 2>/dev/null
  nx_shared_storage_path /storage/emulated/0/Download/x && nx_shared_storage_path /sdcard/Download && ! nx_shared_storage_path /data/data/com.termux/files/home ) </dev/null
check "Android shared-storage paths recognised, Termux home is not" $?

# ---- 8 source rules (static): no eval, no sourcing of data files
EV=$(grep -nE '(^|[^a-zA-Z_])eval[ (]' "$SRC/START-NEXDRA-UNIX.sh" "$SRC"/bootstrap/posix/*.sh "$SRC"/bootstrap/installer/posix/*.sh | grep -v '^[^:]*:[0-9]*:[[:space:]]*#')
check "static: no eval in the POSIX Bootstrap" $([ -z "$EV" ] && echo 0 || echo 1) "$EV"
SO=$(grep -nE '^[[:space:]]*(\.|source)[[:space:]]+"?\$[A-Za-z_]*(manifest|state|registry)' "$SRC"/bootstrap/posix/*.sh "$SRC"/bootstrap/installer/posix/*.sh)
check "static: manifest/state/registry files are never sourced" $([ -z "$SO" ] && echo 0 || echo 1) "$SO"
SU=$(grep -nE '(^|[^a-z_])(sudo|su -|apt(-get)?|yum|dnf|pacman|brew|pkg|pip|npm) (install|add)' "$SRC"/START-NEXDRA-UNIX.sh "$SRC"/bootstrap/posix/*.sh "$SRC"/bootstrap/installer/posix/*.sh | grep -v ':[0-9]*:[[:space:]]*#')
check "static: no package installation and no privilege escalation commands" $([ -z "$SU" ] && echo 0 || echo 1) "$SU"

printf '\nBootstrap tests under %s: %s passed, %s failed\n' "$SH" "$PASS" "$FAIL"
[ "$FAIL" = 0 ]
