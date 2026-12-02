# Project identity, discovery and the project registry. Finding the distribution, finding a project and remembering
# projects are three separate things. A path or a name is never an identity: the project_id in the project's own
# manifest is, and it is always re-read from the project before anything runs.

NX_PROJECT_KEYS='format_version product project_id project_name project_layout bootloader_compatibility marker'
NX_PJ_ROOT=; NX_PJ_ID=; NX_PJ_NAME=

nx_pw() { NX_PJ_WHY=$1; }
# nx_project_check DIR: 0 when DIR is a valid Nexdra project (sets NX_PJ_*; current shell, not a subshell), else 1 with NX_PJ_WHY.
nx_project_check() {
    nx_pd=$1; nx_pm="$nx_pd/manifests/project.manifest"
    [ -d "$nx_pd" ] || { nx_pw "not a directory"; return 1; }
    [ -r "$nx_pm" ] || { nx_pw "no manifests/project.manifest"; return 1; }
    nx_why=$(nx_kv_strict "$nx_pm" "$NX_PROJECT_KEYS") || { nx_pw "project manifest: $nx_why"; return 1; }
    [ "$(nx_kv_get "$nx_pm" format_version)" = 1 ] || { nx_pw "project manifest format_version is not 1"; return 1; }
    [ "$(nx_kv_get "$nx_pm" product)" = Nexdra ] || { nx_pw "product is not Nexdra"; return 1; }
    nx_id=$(nx_kv_get "$nx_pm" project_id)
    case "$nx_id" in ''|*[!a-z0-9-]*) nx_pw "project_id missing or invalid"; return 1 ;; esac
    [ ${#nx_id} -ge 8 ] && [ ${#nx_id} -le 64 ] || { nx_pw "project_id length"; return 1; }
    [ "$(nx_kv_get "$nx_pm" project_layout)" = 1 ] || { nx_pw "project_layout is not supported"; return 1; }
    [ "$(nx_kv_get "$nx_pm" bootloader_compatibility)" = 1 ] || { nx_pw "bootloader_compatibility is not supported"; return 1; }
    nx_name=$(nx_kv_get "$nx_pm" project_name)
    nx_safe_text "$nx_name" || { nx_pw "project_name missing or has control characters"; return 1; }
    while IFS= read -r nx_mk; do
        [ -n "$nx_mk" ] || continue
        nx_path_ok "$nx_mk" || { nx_pw "marker '$nx_mk' is not a safe relative path"; return 1; }
        [ -e "$nx_pd/$nx_mk" ] || { nx_pw "structure marker missing: $nx_mk"; return 1; }
    done <<NX_EOF
$(nx_kv_all "$nx_pm" marker)
NX_EOF
    NX_PJ_ROOT=$(cd -P "$nx_pd" 2>/dev/null && pwd -P) || { nx_pw "cannot enter directory"; return 1; }
    NX_PJ_ID=$nx_id; NX_PJ_NAME=$nx_name
    return 0
}

# ------------------------------------------------------------------ registry (user-approved projects only)
# projects.registry: id TAB name TAB path TAB default(0|1) TAB last_ok(epoch|-) TAB status(registered|unavailable)
nx_registry_file() { printf '%s/projects.registry' "$NX_STATE_DIR"; }
NX_REGISTRY_CORRUPT=0

# nx_registry_list: valid records on stdout. A malformed line marks the registry corrupt and is skipped; the file is
# never rewritten or removed here.
nx_registry_list() {
    nx_rf=$(nx_registry_file); NX_REGISTRY_CORRUPT=0
    [ -r "$nx_rf" ] || return 0
    while IFS= read -r nx_l || [ -n "$nx_l" ]; do
        [ -n "$nx_l" ] || continue
        nx_n=$(printf '%s' "$nx_l" | tr -cd '\t' | wc -c | tr -d ' ')
        if [ "$nx_n" != 5 ]; then NX_REGISTRY_CORRUPT=1; continue; fi
        printf '%s\n' "$nx_l"
    done <"$nx_rf"
}
nx_registry_corrupt_check() { nx_registry_list >/dev/null; return $NX_REGISTRY_CORRUPT; }

# nx_registry_put ID NAME PATH DEFAULT LAST STATUS: replaces the record with that ID (or adds it). Refuses when the
# file is corrupt (repair is an explicit act) and when a field cannot be stored safely.
nx_registry_put() {
    for nx_f in "$1" "$2" "$3" "$4" "$5" "$6"; do nx_safe_text "$nx_f" || return 1; done
    nx_registry_corrupt_check || return 2
    mkdir -p "$NX_STATE_DIR" 2>/dev/null || return 1
    nx_tmp=$(nx_registry_list | while IFS= read -r nx_l; do
        [ "${nx_l%%"$NX_TAB"*}" = "$1" ] && continue
        if [ "$4" = 1 ]; then # a new default clears the old one
            nx_l=$(printf '%s' "$nx_l" | awk -F"$NX_TAB" -v OFS="$NX_TAB" '{ $4 = 0; print }')
        fi
        printf '%s\n' "$nx_l"
    done)
    { [ -z "$nx_tmp" ] || printf '%s\n' "$nx_tmp"; printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" "$5" "$6"; } | nx_write_atomic "$(nx_registry_file)"
}

# nx_registry_field LINE N
nx_registry_field() { printf '%s' "$1" | cut -f "$2"; }

# ------------------------------------------------------------------ discovery
# Candidates are collected as `path TAB id` lines in NX_CANDIDATES. Nothing is chosen here.
NX_CANDIDATES=
nx_candidate_add() { # DIR WHERE
    nx_project_check "$1" || { nx_log candidate_rejected "$1: $NX_PJ_WHY"; return 1; }
    case "$NX_CANDIDATES" in *"$NX_PJ_ROOT$NX_TAB"*) return 0 ;; esac
    NX_CANDIDATES="$NX_CANDIDATES$NX_PJ_ROOT$NX_TAB$NX_PJ_ID$NX_TAB$2
"
    nx_log candidate "$NX_PJ_ROOT id=$NX_PJ_ID via=$2"
}

# nx_find_up DIR: the nearest enclosing directory (DIR itself included) that is a valid project root.
nx_find_up() {
    nx_u=$(cd -P "$1" 2>/dev/null && pwd -P) || return 1
    while :; do
        if nx_project_check "$nx_u" >/dev/null; then printf '%s' "$nx_u"; return 0; fi
        [ "$nx_u" != / ] && [ -n "$nx_u" ] || return 1
        nx_u=${nx_u%/*}; [ -n "$nx_u" ] || nx_u=/
    done
}

# nx_discover_project: runs the documented priority order and stops at the first stage that yields candidates.
# Returns 0 with exactly one candidate in NX_PJ_*, 1 when none, 2 when several (NX_CANDIDATES lists them).
# Explicit input (--project) is final: when it is invalid the result is `none`, never a silent fallback.
nx_discover_project() {
    NX_CANDIDATES=
    if [ -n "$NX_OPT_PROJECT" ]; then
        nx_project_check "$NX_OPT_PROJECT" || { NX_DISCOVERY_DETAIL="$NX_OPT_PROJECT: $NX_PJ_WHY"; return 1; }
        nx_candidate_add "$NX_OPT_PROJECT" explicit; NX_DISCOVERY_VIA=explicit
        return 0
    fi
    # the project this distribution is part of (not first when the global command is used from somewhere else)
    if [ "$NX_LAUNCHER_MODE" != 1 ] && nx_project_check "$NX_DIST_ROOT" >/dev/null; then nx_candidate_add "$NX_DIST_ROOT" distribution; NX_DISCOVERY_VIA=distribution; return 0; fi
    # current directory (checked, but it never overrides explicit input)
    if [ -n "${PWD:-}" ] && nx_up=$(nx_find_up "$PWD"); then nx_candidate_add "$nx_up" current-directory; NX_DISCOVERY_VIA=current-directory; return 0; fi
    # 4/5. registered projects (default, last used, single)
    nx_reg=$(nx_registry_list)
    if [ -n "$nx_reg" ]; then
        nx_def=; nx_last=; nx_lastts=0; nx_cnt=0
        while IFS= read -r nx_l; do
            [ -n "$nx_l" ] || continue
            nx_cnt=$((nx_cnt + 1))
            nx_rp=$(nx_registry_field "$nx_l" 3); nx_ri=$(nx_registry_field "$nx_l" 1)
            nx_project_check "$nx_rp" >/dev/null || { NX_REGISTRY_STALE="$NX_REGISTRY_STALE$nx_l
"; continue; }
            [ "$NX_PJ_ID" = "$nx_ri" ] || { nx_log registry_identity_mismatch "$nx_rp expected=$nx_ri found=$NX_PJ_ID"; NX_REGISTRY_STALE="$NX_REGISTRY_STALE$nx_l
"; continue; }
            [ "$(nx_registry_field "$nx_l" 4)" != 1 ] || nx_def=$NX_PJ_ROOT
            nx_ts=$(nx_registry_field "$nx_l" 5)
            case "$nx_ts" in ''|*[!0-9]*) nx_ts=0 ;; esac
            # strictly newer: a registry without launch times has no last-used project
            if [ "$nx_ts" -gt "$nx_lastts" ]; then nx_lastts=$nx_ts; nx_last=$NX_PJ_ROOT; fi
            nx_candidate_add "$NX_PJ_ROOT" registry
        done <<NX_EOF
$nx_reg
NX_EOF
        for nx_pick in "$nx_def" "$nx_last"; do
            if [ -n "$nx_pick" ] && nx_project_check "$nx_pick" >/dev/null; then NX_DISCOVERY_VIA=registry; return 0; fi
        done
    fi
    nx_ncand=$(printf '%s' "$NX_CANDIDATES" | grep -c . 2>/dev/null || true)
    if [ "${nx_ncand:-0}" = 1 ]; then
        nx_project_check "$(printf '%s' "$NX_CANDIDATES" | cut -f 1)" >/dev/null && { NX_DISCOVERY_VIA=registry; return 0; }
    fi
    [ "${nx_ncand:-0}" -le 1 ] || return 2
    if [ "$NX_LAUNCHER_MODE" = 1 ] && nx_project_check "$NX_DIST_ROOT" >/dev/null; then nx_candidate_add "$NX_DIST_ROOT" distribution; NX_DISCOVERY_VIA=distribution; return 0; fi
    # bounded search of known project roots and accessible storage (only when asked: it can be slow)
    if [ "$NX_OPT_SEARCH" = 1 ]; then
        nx_roots=$(nx_storage_roots "$NX_OPT_NETWORK")
        while IFS= read -r nx_root; do
            [ -n "$nx_root" ] || continue
            nx_found=$(nx_find_projects "$nx_root" 3)
            while IFS= read -r nx_fd; do
                [ -n "$nx_fd" ] || continue
                nx_candidate_add "$nx_fd" search
            done <<NX_EOF
$nx_found
NX_EOF
        done <<NX_EOF
$nx_roots
NX_EOF
        NX_DISCOVERY_VIA=search
    fi
    nx_ncand=$(printf '%s' "$NX_CANDIDATES" | grep -c . 2>/dev/null || true)
    case "${nx_ncand:-0}" in
        0) NX_DISCOVERY_DETAIL='no valid project in the stages searched'; return 1 ;;
        1) nx_project_check "$(printf '%s' "$NX_CANDIDATES" | cut -f 1)" >/dev/null; return 0 ;;
        *) return 2 ;;
    esac
}
NX_REGISTRY_STALE=
NX_DISCOVERY_VIA=
NX_DISCOVERY_DETAIL=

# nx_describe_candidates: a human list that makes copies and different projects distinguishable (never auto-merged).
nx_describe_candidates() {
    nx_i=0
    while IFS="$NX_TAB" read -r nx_p nx_id nx_via; do
        [ -n "$nx_p" ] || continue
        nx_i=$((nx_i + 1))
        nx_dups=$(printf '%s' "$NX_CANDIDATES" | cut -f 2 | grep -c -x -F "$nx_id")
        nx_note=
        [ "$nx_dups" -le 1 ] || nx_note=" [same project_id as another copy: possible conflicting copies]"
        printf '  %s. %s  (id %s, found via %s)%s\n' "$nx_i" "$(nx_shorten "$nx_p" $((NX_COLS - 8)))" "$nx_id" "$nx_via" "$nx_note"
    done <<NX_EOF
$NX_CANDIDATES
NX_EOF
}
