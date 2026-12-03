#!/bin/sh
# Nexdra independent Rescue (POSIX sh). Self-contained on purpose: it sources NOTHING from the Bootstrap or the Bootloader,
# so it still works when they are missing or damaged. It diagnoses, verifies the package, shows the recorded history, and can
# restore the last known-good Nexdra host binary after explicit approval. It never installs, never needs root, never
# deletes user data, never starts Nexdra, and says "not verified" when it could not verify.
#   sh rescue/posix/rescue.sh [diagnose|verify|history|restore] [--project DIR] [--state-dir DIR] [--yes]
RS_DIR=$(cd -P "$(dirname "$0")" 2>/dev/null && pwd -P) || { echo "rescue: cannot enter its own directory" >&2; exit 78; }
ROOT=$(cd -P "$RS_DIR/../.." 2>/dev/null && pwd -P)
CMD=diagnose; PROJECT=; STATE=; YES=0; LANGSEL=${NEXDRA_LANG:-}
while [ $# -gt 0 ]; do
    case "$1" in
        diagnose|verify|history|restore) CMD=$1 ;;
        --project) PROJECT=${2:-}; shift ;;
        --state-dir) STATE=${2:-}; shift ;;
        --yes) YES=1 ;;
        --lang) LANGSEL=${2:-}; shift ;;
        --help|-h) sed -n 2,8p "$0"; exit 0 ;;
        *) echo "rescue: unknown argument: $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done
[ -n "$PROJECT" ] || PROJECT=$ROOT
if [ -z "$STATE" ]; then
    if [ -d "$ROOT/.nexdra-portable" ]; then STATE=$ROOT/.nexdra-portable
    elif [ -n "${XDG_STATE_HOME:-}" ]; then STATE=$XDG_STATE_HOME/nexdra
    elif [ "$(uname -s 2>/dev/null)" = Darwin ]; then STATE=${HOME:-/nonexistent}/Library/Application\ Support/Nexdra
    else STATE=${HOME:-/nonexistent}/.local/state/nexdra; fi
fi
case "$LANGSEL" in ar*) L=ar ;; en*) L=en ;; *) case "${LANG:-}" in ar*) L=ar ;; *) L=en ;; esac ;; esac
# m KEY: the fixed messages in English or Arabic (technical names, paths and codes stay as they are)
m() {
    case "$L:$1" in
        ar:title) echo 'نكسدرا - الإنقاذ المستقل (لا يغيّر شيئاً)' ;;
        en:title) echo 'Nexdra Rescue (independent; changes nothing)' ;;
        ar:integrity) echo 'سلامة الحزمة:' ;;
        en:integrity) echo 'Package integrity:' ;;
        ar:intact) echo 'النتيجة: ملفات الحزمة سليمة.' ;;
        en:intact) echo 'Result: the package files are intact.' ;;
        ar:notverified) echo 'النتيجة: لم يتم التحقق.' ;;
        en:notverified) echo 'Result: NOT VERIFIED.' ;;
        ar:damaged) echo 'النتيجة: الحزمة تالفة. أعد استخراجها من الأرشيف الأصلي؛ بياناتك وحالتها منفصلة ولم تُمس.' ;;
        en:damaged) echo 'Result: the package is damaged. Re-extract it from the original archive; your data and state are separate and were not touched.' ;;
        ar:notconfirmed) echo 'لم يتم التأكيد؛ لم يتغير شيء' ;;
        en:notconfirmed) echo 'not confirmed; nothing was changed' ;;
        ar:restore_q) echo 'هل تريد الاستعادة؟' ;;
        en:restore_q) echo 'Restore?' ;;
        ar:restored) echo '[تم] تمت الاستعادة والتحقق. شغّل نكسدرا بشكل عادي للتأكد من سلامتها (الإنقاذ لا يشغّله).' ;;
        en:restored) echo '[OK] restored and verified. Start Nexdra normally to confirm it is healthy (Rescue does not start it).' ;;
        ar:nostate) echo 'لا توجد حالة مسجلة لهذا المشروع' ;;
        en:nostate) echo 'no state recorded for this project' ;;
    esac
}
say() { printf '%s\n' "$*"; }
warn() { printf '[WARNING] %s\n' "$*" >&2; }
kvget() { [ -r "$1" ] || return 1; while IFS= read -r l || [ -n "$l" ]; do case "$l" in "$2="*) printf '%s' "${l#*=}"; return 0 ;; esac; done <"$1"; return 1; }
hashof() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" 2>/dev/null | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" 2>/dev/null | cut -d ' ' -f 1
    elif command -v openssl >/dev/null 2>&1; then openssl dgst -sha256 "$1" 2>/dev/null | sed 's/^.*= *//'
    else return 1; fi
}
confirm() { [ "$YES" = 1 ] && return 0; [ -t 0 ] && [ -t 1 ] || return 1; printf '%s [y/N] ' "$1"; read -r a || return 1; case "$a" in y|Y|yes) return 0 ;; esac; return 1; }

verify_files() { # prints a result line per problem; returns 0 only when every listed file matches
    list=$ROOT/manifests/files.sha256; bad=0; n=0; nmal=0; nmiss=0; nchg=0
    [ -r "$list" ] || { say "  manifests/files.sha256: MISSING (the package cannot be verified)"; return 2; }
    hashof "$list" >/dev/null 2>&1 || { say "  no SHA-256 tool (sha256sum, shasum or openssl): NOT VERIFIED"; return 2; }
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in ''|'#'*) continue ;; esac
        h=${line%% *}; rest=${line#"$h"}
        # canonical "hash  path"; the legacy " *path" of a binary-mode sha256sum is accepted, anything else is a SYNTAX problem of the list
        case "$rest" in "  "*) f=${rest#"  "} ;; " *"*) f=${rest#" *"} ;; *) say "  BAD LIST LINE (not 'hash, two spaces, path'): $line"; nmal=$((nmal + 1)); bad=$((bad + 1)); continue ;; esac
        case "$h" in *[!0-9a-f]*|'') say "  BAD LIST LINE (hash is not 64 lowercase hex digits): $line"; nmal=$((nmal + 1)); bad=$((bad + 1)); continue ;; esac
        [ ${#h} -eq 64 ] || { say "  BAD LIST LINE (hash is not 64 lowercase hex digits): $line"; nmal=$((nmal + 1)); bad=$((bad + 1)); continue; }
        case "$f" in ''|/*|*..*) say "  UNSAFE PATH in the list: $f"; nmal=$((nmal + 1)); bad=$((bad + 1)); continue ;; esac
        n=$((n + 1))
        if [ ! -f "$ROOT/$f" ]; then say "  MISSING   $f"; nmiss=$((nmiss + 1)); bad=$((bad + 1)); continue; fi
        [ "$(hashof "$ROOT/$f")" = "$h" ] || { say "  CHANGED   $f"; nchg=$((nchg + 1)); bad=$((bad + 1)); }
    done <"$list"
    say "  $n file(s) checked, $bad problem(s): $nmal list syntax, $nmiss missing, $nchg changed"
    [ "$nmal" = 0 ] || say "  The list itself is malformed: regenerate it (sh scripts/gen_manifests.sh) or re-extract the package; files reported here are not necessarily damaged."
    [ "$bad" = 0 ]
}
pstate() { # the project's state directory, found by its manifest id
    id=$(kvget "$PROJECT/manifests/project.manifest" project_id) || return 1
    [ -d "$STATE/projects/$id" ] || return 1
    printf '%s' "$STATE/projects/$id"
}

diagnose() {
    say "$(m title)"
    say "  package      $ROOT"
    say "  platform     $(uname -s 2>/dev/null) $(uname -m 2>/dev/null)"
    say "  state        $STATE"
    for t in node cargo python3 sha256sum; do if command -v $t >/dev/null 2>&1; then say "  tool         $t: present"; else say "  tool         $t: not found"; fi; done
    say "$(m integrity)"; verify_files; vr=$?
    for f in bootstrap/posix/main.sh bootloader/posix/boot.sh; do [ -f "$ROOT/$f" ] || say "  required file missing: $f"; done
    pd=$(pstate) || pd=
    if [ -n "$pd" ]; then
        say "Project state: $pd"
        say "  consecutive failed starts: $(kvget "$pd/boot.state" consecutive_failures || echo unknown)"
        say "  last result: $(kvget "$pd/boot.state" last_result || echo unknown)"
        last=$(ls -1 "$pd/attempts" 2>/dev/null | sort | tail -n 1)
        [ -z "$last" ] || say "  last attempt: $last state=$(kvget "$pd/attempts/$last" state) stage=$(kvget "$pd/attempts/$last" stage) failure_stage=$(kvget "$pd/attempts/$last" failure_stage)"
        if [ -f "$pd/lkg/lkg.state" ]; then say "  last known-good: version $(kvget "$pd/lkg/lkg.state" version), verified $(kvget "$pd/lkg/lkg.state" verified)"; [ -f "$pd/lkg/nexdra-host" ] && say "  restorable binary: yes (rescue restore)" || say "  restorable binary: no"
        else say "  last known-good: none recorded"; fi
    else say "Project state: none found for this project in $STATE"; fi
    if [ "$vr" = 0 ]; then say "$(m intact)"; elif [ "$vr" = 2 ]; then say "$(m notverified)"; else say "$(m damaged)"; fi
    return $vr
}
history() {
    pd=$(pstate) || { say "no state recorded for this project in $STATE"; return 1; }
    for a in $(ls -1 "$pd/attempts" 2>/dev/null | sort | tail -n 10); do say "$a  $(kvget "$pd/attempts/$a" state)  stage=$(kvget "$pd/attempts/$a" stage)  $(kvget "$pd/attempts/$a" error)"; done
    log=$(ls -1t "$pd"/logs/boot-*.log 2>/dev/null | head -n 1); [ -z "$log" ] || { say "--- newest log: $log"; tail -n 25 "$log"; }
}
restore() {
    pd=$(pstate) || { warn "no state for this project: nothing to restore from"; return 1; }
    [ -f "$pd/lkg/lkg.state" ] && [ -f "$pd/lkg/nexdra-host" ] || { warn "no known-good record with a binary backup exists"; return 1; }
    want=$(kvget "$pd/lkg/lkg.state" host_sha256); have=$(hashof "$pd/lkg/nexdra-host") || have=
    [ -n "$want" ] && [ "$want" = "$have" ] || { warn "the backup does not match its recorded hash: not restoring"; return 1; }
    t=$PROJECT/target/release/nexdra-host
    say "Restore plan: replace $t with the known-good binary (version $(kvget "$pd/lkg/lkg.state" version)). The current file is kept as $t.before-restore. Your data, configuration and sources are not touched."
    confirm "$(m restore_q)" || { say "$(m notconfirmed)"; return 1; }
    mkdir -p "$PROJECT/target/release" 2>/dev/null || { warn "cannot create target/release"; return 1; }
    if [ -f "$t" ]; then cp -p "$t" "$t.before-restore" 2>/dev/null || { warn "cannot keep the current binary; not restoring"; return 1; }; fi
    cp "$pd/lkg/nexdra-host" "$t.restoring" 2>/dev/null && chmod 755 "$t.restoring" && mv -f "$t.restoring" "$t" || { rm -f "$t.restoring"; warn "restore failed; the previous binary is unchanged"; return 1; }
    [ "$(hashof "$t")" = "$want" ] || { warn "the restored file does not verify"; return 1; }
    say "$(m restored)"
}
case $CMD in
    diagnose) diagnose; exit $? ;;
    verify) say "$(m integrity)"; verify_files; exit $? ;;
    history) history; exit $? ;;
    restore) restore; exit $? ;;
esac
