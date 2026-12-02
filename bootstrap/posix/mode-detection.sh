# Installed / Portable recommendation and the first-run approval. A recommendation is evidence-based and explained;
# nothing permanent happens before the person approves it.

NX_REC_MODE=undecided
NX_REC_WHY=why_unknown
NX_DIST_CLASS=unknown

nx_recommend_mode() {
    NX_DIST_CLASS=$(nx_storage_class "$NX_DIST_ROOT")
    # A package on shared storage / a noexec mount cannot run programs or hold live state whatever its "kind": say so first.
    if nx_limited_storage "$NX_DIST_ROOT"; then
        NX_DIST_CLASS=limited; NX_REC_MODE=installed; NX_REC_WHY=why_limited
        nx_log storage "dist_class=limited recommended=installed"
        return 0
    fi
    case "$NX_DIST_CLASS" in
        removable) NX_REC_MODE=portable; NX_REC_WHY=why_removable ;;
        internal) NX_REC_MODE=installed; NX_REC_WHY=why_internal ;;
        *) NX_REC_MODE=undecided; NX_REC_WHY=why_unknown ;;
    esac
    nx_log storage "dist_class=$NX_DIST_CLASS recommended=$NX_REC_MODE"
}

nx_mode_label() { case "$1" in installed) nx_msg mode_installed ;; portable) nx_msg mode_portable ;; *) nx_msg mode_undecided ;; esac; }

# The first-run record: which mode the person approved for this distribution, and when.
nx_first_run_file() { printf '%s/first-run.state' "$NX_STATE_DIR"; }
nx_first_run_mode() { # prints the approved mode for this distribution, or nothing
    nx_ff=$(nx_first_run_file)
    [ -r "$nx_ff" ] || return 1
    [ "$(nx_kv_get "$nx_ff" distribution_id)" = "$NX_DIST_ID" ] || return 1
    nx_fm=$(nx_kv_get "$nx_ff" mode)
    case "$nx_fm" in installed|portable) printf '%s' "$nx_fm" ;; *) return 1 ;; esac
}
nx_first_run_write() { # MODE
    mkdir -p "$NX_STATE_DIR" 2>/dev/null || return 1
    {
        printf 'format_version=1\n'
        printf 'mode=%s\n' "$1"
        printf 'distribution_id=%s\n' "$NX_DIST_ID"
        printf 'project_id=%s\n' "$NX_PJ_ID"
        printf 'approved_at=%s\n' "$(nx_ts)"
    } | nx_write_atomic "$(nx_first_run_file)"
}

nx_ask() { # nx_ask PROMPT -> reply on stdout; fails when there is no terminal (never blocks a non-interactive run)
    [ "$NX_TTY" = 1 ] || return 1
    printf '%s' "$1" >&2
    IFS= read -r nx_reply || return 1
    printf '%s' "$nx_reply"
}

nx_show_first_run() {
    nx_say
    nx_say "$(nx_msg title_first_run)"
    nx_say
    nx_kv "$(nx_msg platform '' | sed 's/: $//')" "$NX_PLATFORM_TEXT"
    nx_kv "$(nx_msg environment '' | sed 's/: $//')" "$NX_ENV"
    nx_kv "$(nx_msg distribution '' | sed 's/: $//')" "$( [ "$NX_DIST_INTEGRITY" = verified ] && nx_msg verified || nx_msg unverified )"
    nx_kv "$(nx_msg project '' | sed 's/: $//')" "$NX_PJ_NAME ($(nx_msg identified))"
    nx_kv "Path" "$NX_PJ_ROOT"
    nx_say
    nx_say "$(nx_msg recommended_mode "$(nx_mode_label "$NX_REC_MODE")")"
    nx_say "$(nx_msg reason)"
    nx_say "$(nx_msg "$NX_REC_WHY")"
    nx_say
    nx_say "$(nx_msg opt_install)"
    nx_say "$(nx_msg opt_portable)"
    nx_say "$(nx_msg opt_change)"
    nx_say "$(nx_msg opt_cancel)"
}

# nx_approve_mode: sets NX_APPROVED_MODE (installed|portable), or returns 1 (cancelled / no decision possible),
# or 2 when the person wants a different project location (NX_OPT_PROJECT was set).
nx_approve_mode() {
    NX_APPROVED_MODE=
    if [ -n "$NX_OPT_MODE" ]; then NX_APPROVED_MODE=$NX_OPT_MODE; return 0; fi
    [ "$NX_TTY" = 1 ] || return 1
    nx_show_first_run
    while :; do
        nx_c1=$(nx_ask "$(nx_msg choose)") || return 1
        case "$nx_c1" in
            1) NX_APPROVED_MODE=installed; return 0 ;;
            2) NX_APPROVED_MODE=portable; return 0 ;;
            3) nx_np=$(nx_ask "Path: ") || return 1
               if nx_project_check "$nx_np"; then NX_OPT_PROJECT=$nx_np; return 2; fi
               nx_warn "$nx_np: $NX_PJ_WHY" ;;
            4|q|Q) return 1 ;;
            *) nx_warn "$(nx_msg bad_choice)" ;;
        esac
    done
}
