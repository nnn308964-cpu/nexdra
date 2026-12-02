# Nexdra Universal Bootstrap, POSIX sh implementation: the startup coordinator. It gets the Primary Bootloader running
# safely and nothing more. Sourced by START-NEXDRA-UNIX.sh after that entry verified this directory.
# Behaviour contract: bootstrap/contracts/bootstrap-protocol.md (shared with the Bash and PowerShell implementations).

NX_BOOT_DIR=${NX_BOOT_DIR:?}
# shellcheck disable=SC1090
. "$NX_BOOT_DIR/posix/diagnostics.sh"
. "$NX_BOOT_DIR/posix/platform.sh"
. "$NX_BOOT_DIR/posix/distribution.sh"
. "$NX_BOOT_DIR/posix/storage-discovery.sh"
. "$NX_BOOT_DIR/posix/project-discovery.sh"
. "$NX_BOOT_DIR/posix/mode-detection.sh"
. "$NX_BOOT_DIR/installer/posix/register.sh"

nx_usage() {
    cat <<'EOT'
Nexdra Universal Bootstrap (POSIX sh)

  START-NEXDRA-UNIX.sh [options] [-- arguments for the Bootloader]

  --project PATH        use exactly this Nexdra project (never replaced by a guess)
  --distribution PATH   use this distribution's Bootloader (default: where this launcher lives)
  --mode installed|portable   approve the mode without a prompt (the only way to approve when not interactive)
  --quiet               hide progress notes (errors, warnings, security and recovery text always show)
  --lang en|ar          interface language (also NEXDRA_LANG; remembered in the settings file)
  --state-dir DIR       the user-level state directory
  --search              also search accessible storage for projects (bounded, read-only); --network adds network mounts
  --no-prompt           never ask anything
  --diagnose            print what was detected; change nothing; do not start Nexdra
  --verify              verify every file of the distribution against manifests/files.sha256
  --list-projects       list registered projects
  --add-path            with --mode installed: also append the user-level PATH line to your shell profile
  --repair              rewrite the global command (for example after moving the package)
  --repair-registry     allow rewriting a corrupt project registry (the damaged file is kept as .damaged)
  --uninstall-launcher  remove the global command (only if Nexdra created it)
  --command CMD         Bootloader command: start (default) menu doctor status build test instances stop drain resume maintenance maintenance-exit attach recovery restore lkg version
  --scope quick|full | --target ID | --yes | --new-instance | --approve-recovery   forwarded to the Bootloader
  --no-handoff          stop after the checks (used by tests)
  --version, --help
EOT
}

nx_opt_value() { # nx_opt_value OPTION VALUE
    [ -n "$2" ] || { nx_info "option $1 needs a value"; return 1; }
}

nx_parse_args() {
    NX_OPT_PROJECT=; NX_OPT_DIST=; NX_OPT_MODE=; NX_OPT_LANG=; NX_OPT_STATE=; NX_OPT_SEARCH=0; NX_OPT_NETWORK=
    NX_NO_PROMPT=0; NX_OPT_DIAGNOSE=0; NX_OPT_VERIFY=0; NX_OPT_LIST=0; NX_OPT_ADDPATH=0; NX_OPT_REPAIR=0
    NX_OPT_REPAIR_REG=0; NX_OPT_UNINSTALL=0; NX_BL_ARGS=; NX_OPT_NOHANDOFF=0; NX_OPT_VERSION=0; NX_OPT_HELP=0
    NX_BL_CMD=; NX_BL_SCOPE=; NX_BL_TARGET=; NX_BL_YES=0; NX_BL_NEW=0; NX_BL_APPROVE=0
    NX_LAUNCHER_MODE=0; nx_argc=$#
    while [ $# -gt 0 ]; do
        case "$1" in
            --project) nx_opt_value "$1" "${2:-}" || return 2; NX_OPT_PROJECT=$2; shift ;;
            --distribution) nx_opt_value "$1" "${2:-}" || return 2; NX_OPT_DIST=$2; shift ;;
            --mode) nx_opt_value "$1" "${2:-}" || return 2
                case "$2" in installed|portable) NX_OPT_MODE=$2 ;; *) nx_info "--mode must be installed or portable"; return 2 ;; esac; shift ;;
            --quiet) NEXDRA_QUIET=1; export NEXDRA_QUIET ;;
            --lang) nx_opt_value "$1" "${2:-}" || return 2; NX_OPT_LANG=$2; shift ;;
            --state-dir) nx_opt_value "$1" "${2:-}" || return 2; NX_OPT_STATE=$2; shift ;;
            --search) NX_OPT_SEARCH=1 ;;
            --network) NX_OPT_NETWORK=with-network; NX_OPT_SEARCH=1 ;;
            --no-prompt) NX_NO_PROMPT=1 ;;
            --diagnose) NX_OPT_DIAGNOSE=1 ;;
            --verify) NX_OPT_VERIFY=1 ;;
            --list-projects) NX_OPT_LIST=1 ;;
            --add-path) NX_OPT_ADDPATH=1 ;;
            --repair) NX_OPT_REPAIR=1 ;;
            --repair-registry) NX_OPT_REPAIR_REG=1 ;;
            --uninstall-launcher) NX_OPT_UNINSTALL=1 ;;
            --no-handoff) NX_OPT_NOHANDOFF=1 ;;
            --command) nx_opt_value "$1" "${2:-}" || return 2; NX_BL_CMD=$2; shift ;;
            --scope) nx_opt_value "$1" "${2:-}" || return 2; NX_BL_SCOPE=$2; shift ;;
            --target) nx_opt_value "$1" "${2:-}" || return 2; NX_BL_TARGET=$2; shift ;;
            --yes) NX_BL_YES=1 ;;
            --new-instance) NX_BL_NEW=1 ;;
            --approve-recovery) NX_BL_APPROVE=1 ;;
            --launcher-mode) NX_LAUNCHER_MODE=1 ;;
            --version) NX_OPT_VERSION=1 ;;
            --help|-h) NX_OPT_HELP=1 ;;
            --) shift; break ;;
            *) nx_info "unknown option: $1 (see --help)"; return 2 ;;
        esac
        shift
    done
    NX_SHIFT=$((nx_argc - $#))
}

nx_abs_dir() { (cd -P "$1" 2>/dev/null && pwd -P); }

nx_choose_candidate() { # interactive choice among NX_CANDIDATES; sets NX_OPT_PROJECT
    [ "$NX_TTY" = 1 ] || return 1
    nx_describe_candidates >&2
    nx_pick=$(nx_ask "$(nx_msg choose)") || return 1
    case "$nx_pick" in ''|*[!0-9]*) return 1 ;; esac
    nx_chosen=$(printf '%s' "$NX_CANDIDATES" | sed -n "${nx_pick}p" | cut -f 1)
    [ -n "$nx_chosen" ] || return 1
    NX_OPT_PROJECT=$nx_chosen
}

nx_diagnose() {
    nx_say "Nexdra Bootstrap diagnostics"
    nx_kv platform "$NX_PLATFORM_TEXT"
    nx_kv environment "$NX_ENV"
    nx_kv shell "$NX_SHELL_NAME $NX_SHELL_VERSION"
    nx_kv hash-tool "$NX_HASH_TOOL"
    nx_kv distribution "$NX_DIST_ID $NX_DIST_VERSION ($NX_DIST_INTEGRITY)"
    nx_kv dist-root "$NX_DIST_ROOT"
    case "$NX_DIST_CLASS" in limited) nx_kv dist-storage "shared storage (limited)" ;; *) nx_kv dist-storage "$NX_DIST_CLASS" ;; esac
    nx_kv state-dir "$NX_STATE_DIR"
    nx_kv language "$NX_LANG"
    nx_kv bootloader "$NX_DIST_ROOT/$NX_ENTRY_BOOTLOADER"
    nx_kv rescue "$NX_DIST_ROOT/$NX_ENTRY_RESCUE"
    if nx_discover_project; then nx_kv project "$NX_PJ_NAME id=$NX_PJ_ID via=$NX_DISCOVERY_VIA"; nx_kv project-root "$NX_PJ_ROOT"
    else nx_kv project "not resolved ($NX_DISCOVERY_DETAIL)"; fi
    nx_kv registry "$(nx_registry_list | grep -c .) record(s)$( [ "$NX_REGISTRY_CORRUPT" = 1 ] && echo ', CORRUPT lines present')"
    nx_registration_status >/dev/null
    case "$NX_REG_STATUS" in
        absent) nx_kv command "not installed" ;;
        ok) nx_kv command "installed at $(nx_launcher_path) -> $(nx_launcher_target)" ;;
        foreign) nx_kv command "$(nx_launcher_path) exists and is NOT Nexdra's; left untouched" ;;
        *) nx_kv command "$NX_REG_STATUS: $(nx_launcher_path) -> $(nx_launcher_target); run START-NEXDRA-UNIX.sh --repair from this directory" ;;
    esac
    nx_mm=$(nx_first_run_mode) || nx_mm=none
    nx_kv approved-mode "$nx_mm"
    if nx_limited_storage "$NX_DIST_ROOT"; then nx_kv location "limited: programs cannot run here; build and state use home"; else nx_kv location "normal (programs can run from here)"; fi
    [ "$NX_NEED_TERMUX_STORAGE" != 1 ] || nx_kv storage "shared storage not granted: run termux-setup-storage to allow it"
}

nx_main() {
    nx_parse_args "$@" || return 2
    shift "$NX_SHIFT"   # what is left (after --) belongs to the Bootloader; kept as real positional parameters, never re-parsed
    if [ "$NX_OPT_HELP" = 1 ]; then nx_usage; return 0; fi
    nx_init_ui
    nx_state PLATFORM_DETECTION
    nx_detect_platform
    case "$NX_OS" in
        linux|macos|termux) ;;
        *) nx_pick_lang "$NX_OPT_LANG"
           nx_fail BOOT-001 "$NX_ENV; use START-NEXDRA-WINDOWS.cmd on Windows"; return $? ;;
    esac
    # state directory: a portable package that already carries its own state keeps using it
    NX_DIST_ROOT=$NX_ENTRY_DIR
    if [ -n "$NX_OPT_DIST" ]; then NX_DIST_ROOT=$(nx_abs_dir "$NX_OPT_DIST") || { nx_pick_lang "$NX_OPT_LANG"; nx_fail BOOT-005 "distribution path not found: $NX_OPT_DIST"; return $?; }; fi
    NX_STATE_DIR=$NX_OPT_STATE
    if [ -z "$NX_STATE_DIR" ]; then
        if [ -r "$NX_DIST_ROOT/.nexdra-portable/first-run.state" ] && [ "$(nx_kv_get "$NX_DIST_ROOT/.nexdra-portable/first-run.state" mode 2>/dev/null)" = portable ]; then
            NX_STATE_DIR=$NX_DIST_ROOT/.nexdra-portable
        else NX_STATE_DIR=$(nx_default_state_dir); fi
    fi
    nx_pick_lang "$NX_OPT_LANG"
    nx_log_open "$NX_STATE_DIR" || nx_log state_dir_unwritable "$NX_STATE_DIR"

    nx_state INTERPRETER_SELECTION
    if ! nx_detect_interpreter; then nx_fail BOOT-002 "$NX_MISSING"; return $?; fi

    nx_state DISTRIBUTION_VALIDATION
    if ! nx_dist_validate "$NX_DIST_ROOT"; then nx_fail "$NX_DIST_CODE" "$NX_DIST_WHY" "$NX_DIST_ROOT/rescue"; return $?; fi
    nx_log distribution "$NX_DIST_ID $NX_DIST_VERSION integrity=$NX_DIST_INTEGRITY"
    if [ "$NX_DIST_INTEGRITY" != verified ]; then nx_warn "$(nx_msg unverified): $NX_HASH_TOOL"; fi
    if [ "$NX_OPT_VERSION" = 1 ]; then nx_say "Nexdra $NX_DIST_VERSION (bootstrap protocol $NX_BOOTSTRAP_PROTOCOL, $NX_DIST_ID)"; return 0; fi
    nx_recommend_mode

    if [ "$NX_OPT_VERIFY" = 1 ]; then
        if nx_why=$(nx_files_verify "$NX_DIST_ROOT" ""); then nx_ok "every listed file matches manifests/files.sha256"; return 0; fi
        nx_fail BOOT-005 "$nx_why"; return $?
    fi
    if [ "$NX_OPT_UNINSTALL" = 1 ]; then
        if nx_uninstall_launcher; then nx_ok "command removed: $(nx_launcher_path) (PATH lines you approved earlier in your shell profile are yours to remove)"; return 0; fi
        nx_fail BOOT-011 "$NX_REG_DETAIL"; return $?
    fi
    if [ "$NX_OPT_LIST" = 1 ]; then
        nx_registry_list | while IFS="$NX_TAB" read -r nx_i nx_n nx_p nx_d nx_l nx_s; do
            if [ -d "$nx_p" ]; then nx_st=available; else nx_st=unavailable; fi
            printf '%s\t%s\t%s\tdefault=%s\t%s\n' "$nx_i" "$nx_n" "$nx_p" "$nx_d" "$nx_st"
        done
        return 0
    fi
    if [ "$NX_OPT_DIAGNOSE" = 1 ]; then nx_diagnose; return 0; fi

    nx_state PROJECT_DISCOVERY
    nx_resolve_project || return $?
    nx_state PROJECT_VALIDATION
    nx_log project "$NX_PJ_ID $NX_PJ_ROOT via=$NX_DISCOVERY_VIA"
    NX_PROJECT_ROOT=$NX_PJ_ROOT; NX_PROJECT_ID=$NX_PJ_ID; NX_PROJECT_NAME=$NX_PJ_NAME

    if [ "$NX_LAUNCHER_MODE" != 1 ] || [ "$NX_OPT_REPAIR" = 1 ]; then
        nx_state STORAGE_INSPECTION; nx_state MODE_RECOMMENDATION
        nx_first_run || return $?
    fi

    nx_state PREFLIGHT
    nx_prepare_build_location || nx_warn "$NX_BUILD_NOTE"
    [ -z "${NX_BUILD_DIR:-}" ] || nx_info "  build output: $NX_BUILD_DIR ($NX_BUILD_NOTE)"
    nx_preflight || return $?
    nx_handoff "$@"
}

# nx_resolve_project: discovery plus the interactive ways out (choose among candidates, name a path), never a guess.
nx_resolve_project() {
    nx_tries=0
    while :; do
        nx_tries=$((nx_tries + 1)); [ "$nx_tries" -le 4 ] || break
        nx_discover_project; nx_rc=$?
        case $nx_rc in
            0) return 0 ;;
            2) if nx_choose_candidate; then continue; fi
               nx_info "$(nx_msg err_BOOT-007 'several projects match')"; nx_describe_candidates >&2
               nx_fail BOOT-007 "choose one with --project"; return $? ;;
            1) if [ "$NX_TTY" = 1 ] && [ -z "$NX_OPT_PROJECT" ]; then
                   nx_np=$(nx_ask "Path to a Nexdra project (empty to cancel): ") || break
                   [ -n "$nx_np" ] || break
                   NX_OPT_PROJECT=$nx_np; continue
               fi
               break ;;
        esac
    done
    nx_fail BOOT-006 "${NX_DISCOVERY_DETAIL:-no project found}"; return $?
}

nx_first_run() {
    nx_have=$(nx_first_run_mode) || nx_have=
    if [ -n "$nx_have" ] && [ -z "$NX_OPT_MODE" ] && [ "$NX_OPT_REPAIR" != 1 ]; then NX_APPROVED_MODE=$nx_have; nx_log mode "already approved: $nx_have"; nx_check_registration; return 0; fi
    [ "$NX_OPT_REPAIR" != 1 ] || { [ -n "$NX_OPT_MODE" ] || NX_OPT_MODE=${nx_have:-installed}; }
    nx_state AWAITING_APPROVAL
    nx_approve_mode; nx_ar=$?
    if [ "$nx_ar" = 2 ]; then nx_resolve_project || return $?; NX_PROJECT_ROOT=$NX_PJ_ROOT; NX_PROJECT_ID=$NX_PJ_ID; NX_PROJECT_NAME=$NX_PJ_NAME; nx_approve_mode; nx_ar=$?; fi
    if [ "$nx_ar" != 0 ]; then
        if [ "$NX_TTY" = 1 ]; then nx_say "$(nx_msg cancelled)"; NX_STATE=STOPPED; exit 0; fi
        nx_info "$(nx_msg no_prompt_mode)"; NX_APPROVED_MODE=; return 0
    fi
    nx_log mode "recommended=$NX_REC_MODE approved=$NX_APPROVED_MODE"
    nx_state MODE_INITIALIZATION
    case "$NX_APPROVED_MODE" in
        portable) nx_init_portable || return $? ;;
        installed) nx_init_installed || return $? ;;
    esac
}

nx_init_portable() {
    # state stays with the package when it can be written; otherwise the user-level directory is used and said so
    if nx_limited_storage "$NX_DIST_ROOT"; then
        nx_warn "the package folder $NX_LIMITED_WHY: state (chats, memory, config) goes to $NX_STATE_DIR instead, where it works"
    elif nx_is_writable "$NX_DIST_ROOT" && { [ -d "$NX_DIST_ROOT/.nexdra-portable" ] || mkdir "$NX_DIST_ROOT/.nexdra-portable" 2>/dev/null; }; then
        NX_STATE_DIR=$NX_DIST_ROOT/.nexdra-portable
    else
        nx_warn "the package location is read-only: portable state goes to $NX_STATE_DIR"
    fi
    nx_first_run_write portable || { nx_fail BOOT-009 "cannot write the first-run record in $NX_STATE_DIR"; return $?; }
    nx_ok "portable mode: files stay in $(nx_shorten "$NX_DIST_ROOT" $((NX_COLS - 30))); state is in $(nx_shorten "$NX_STATE_DIR" $((NX_COLS - 20)))"
    # the global command points at the portable directory; a failure here does not stop portable use, and is said plainly
    if nx_install_launcher && nx_validate_registration; then
        nx_meta_write portable 2>/dev/null
        nx_ok "command installed: $(nx_launcher_path) -> $NX_DIST_ROOT"
        nx_path_hint
    else nx_warn "global command not registered: $NX_REG_DETAIL. Portable use still works: run START-NEXDRA-UNIX.sh from this directory."; fi
}

# nx_check_registration: on a later start, notice a command that is broken or points at an old location and offer the repair.
# Only a launcher Nexdra created is ever rewritten; nothing is changed without a yes (or --repair).
nx_check_registration() {
    [ "$NX_LAUNCHER_MODE" != 1 ] || return 0
    nx_registration_status >/dev/null
    case "$NX_REG_STATUS" in
        relocated|moved|broken) ;;
        *) return 0 ;;
    esac
    nx_warn "the global command $(nx_launcher_path) is $NX_REG_STATUS (points to: $(nx_launcher_target))"
    if [ "$NX_TTY" = 1 ]; then
        nx_yn=$(nx_ask "Repair it to point to $NX_DIST_ROOT? [y/N] ") || nx_yn=n
        case "$nx_yn" in
            y|Y|yes) if nx_install_launcher && nx_validate_registration; then nx_meta_write "${NX_APPROVED_MODE:-installed}" 2>/dev/null; nx_ok "command repaired: $(nx_launcher_path) -> $NX_DIST_ROOT"; else nx_warn "repair failed: $NX_REG_DETAIL"; fi ;;
        *) nx_info "  repair later with: sh \"$NX_DIST_ROOT/START-NEXDRA-UNIX.sh\" --repair" ;;
    esac
    else nx_info "  repair with: sh \"$NX_DIST_ROOT/START-NEXDRA-UNIX.sh\" --repair"; fi
}

nx_path_hint() {
    [ "${NX_REG_PATH_STATE:-}" = not-on-path ] || return 0
    nx_warn "$(nx_launcher_dir) is not on your PATH yet, so typing 'nexdra' will not work until it is"
    nx_pa=0
    if [ "$NX_OPT_ADDPATH" = 1 ]; then nx_pa=1
    elif [ "$NX_TTY" = 1 ]; then
        nx_pf=$(nx_profile_candidates | head -n 1)
        nx_yn=$(nx_ask "Append a PATH line to $nx_pf? (a backup is made first) [y/N] ") || nx_yn=n
        case "$nx_yn" in y|Y|yes) nx_pa=1 ;; esac
    fi
    if [ "$nx_pa" = 1 ]; then
        nx_pf=$(nx_profile_candidates | head -n 1)
        if nx_path_append "$nx_pf"; then
            nx_ok "PATH line added to $nx_pf (new terminals only)${NX_REG_BACKUP:+; backup: $NX_REG_BACKUP}"
        else nx_warn "could not update $nx_pf: ${NX_REG_DETAIL:-write failed}. Add this yourself:  export PATH=\"$(nx_launcher_dir):\$PATH\""; fi
    else nx_info "  add this to your shell profile yourself:  export PATH=\"$(nx_launcher_dir):\$PATH\""; fi
}

nx_init_installed() {
    nx_state REGISTRATION
    if ! nx_install_launcher; then nx_fail BOOT-010 "$NX_REG_DETAIL. Nothing was installed elsewhere instead. Fix the permission, or choose another directory with NEXDRA_BIN_DIR=DIR and run again"; return $?; fi
    if [ "$NX_REGISTRY_FIXED" != 1 ] && ! nx_registry_corrupt_check; then
        if [ "$NX_OPT_REPAIR_REG" = 1 ]; then cp "$(nx_registry_file)" "$(nx_registry_file).damaged" 2>/dev/null && : >"$(nx_registry_file)"
        else nx_fail BOOT-009 "the project registry is damaged; rerun with --repair-registry (the damaged file is kept)"; return $?; fi
    fi
    nx_registry_put "$NX_PROJECT_ID" "$NX_PROJECT_NAME" "$NX_PROJECT_ROOT" 0 - registered || { nx_fail BOOT-009 "cannot update the project registry in $NX_STATE_DIR"; return $?; }
    if ! nx_validate_registration; then nx_fail BOOT-010 "$NX_REG_DETAIL"; return $?; fi
    nx_first_run_write installed || { nx_fail BOOT-009 "cannot write the first-run record"; return $?; }
    nx_meta_write installed 2>/dev/null
    nx_ok "command installed: $(nx_launcher_path)"
    nx_path_hint
}
NX_REGISTRY_FIXED=0

nx_preflight() {
    nx_log preflight "bootloader=$NX_ENTRY_BOOTLOADER rescue=$NX_ENTRY_RESCUE"
    nx_bl_dir=${NX_ENTRY_BOOTLOADER%/*}/
    nx_rs_dir=${NX_ENTRY_RESCUE%/*}/
    if [ "$NX_DIST_INTEGRITY" = verified ]; then
        nx_why=$(nx_files_verify "$NX_DIST_ROOT" "$nx_bl_dir") || { nx_fail BOOT-013 "$nx_why" "$NX_DIST_ROOT/$NX_ENTRY_RESCUE"; return $?; }
    fi
    [ -f "$NX_DIST_ROOT/$NX_ENTRY_BOOTLOADER" ] && [ -r "$NX_DIST_ROOT/$NX_ENTRY_BOOTLOADER" ] || { nx_fail BOOT-013 "$NX_ENTRY_BOOTLOADER" "$NX_DIST_ROOT/$NX_ENTRY_RESCUE"; return $?; }
    if [ -f "$NX_DIST_ROOT/$NX_ENTRY_RESCUE" ] && [ -r "$NX_DIST_ROOT/$NX_ENTRY_RESCUE" ]; then
        if [ "$NX_DIST_INTEGRITY" = verified ]; then
            nx_why=$(nx_files_verify "$NX_DIST_ROOT" "$nx_rs_dir") || { nx_warn "Rescue entry: $nx_why"; }
        fi
    else nx_warn "$(nx_msg err_BOOT-014 "$NX_ENTRY_RESCUE")"; fi
    return 0
}

nx_handoff() {
    if [ "$NX_OPT_NOHANDOFF" = 1 ]; then
        nx_log handoff "skipped by --no-handoff"; nx_state STOPPED
        nx_ok "checks passed: platform, distribution ($NX_DIST_INTEGRITY), project $NX_PROJECT_NAME. Bootloader was not started (--no-handoff)."
        return 0
    fi
    nx_state BOOTLOADER_HANDOFF
    nx_say "$(nx_msg handoff)"
    if [ -n "${NX_PROJECT_ID:-}" ] && [ -f "$(nx_registry_file)" ]; then
        nx_rline=$(nx_registry_list | while IFS= read -r nx_l; do [ "${nx_l%%"$NX_TAB"*}" = "$NX_PROJECT_ID" ] && printf '%s' "$nx_l"; done)
        if [ -n "$nx_rline" ]; then
            nx_registry_put "$NX_PROJECT_ID" "$(nx_registry_field "$nx_rline" 2)" "$NX_PROJECT_ROOT" "$(nx_registry_field "$nx_rline" 4)" "$(date +%s 2>/dev/null || echo -)" registered || true
        fi
    fi
    nx_log handoff "exec sh $NX_ENTRY_BOOTLOADER (the Bootloader records the outcome in its own log)"
    # The Bootloader's options go in front of `--`, the person's own arguments after it. Everything stays a real
    # positional parameter (appended, then the original arguments rotated to the end): no string is ever re-parsed.
    nx_n=$#
    set -- "$@" --project "$NX_PROJECT_ROOT" --distribution "$NX_DIST_ROOT" --state-dir "$NX_STATE_DIR" --lang "$NX_LANG" --bootstrap-protocol "$NX_BOOTSTRAP_PROTOCOL"
    [ -z "$NX_BL_CMD" ] || set -- "$@" --command "$NX_BL_CMD"
    [ -z "$NX_BL_SCOPE" ] || set -- "$@" --scope "$NX_BL_SCOPE"
    [ -z "$NX_BL_TARGET" ] || set -- "$@" --target "$NX_BL_TARGET"
    [ "$NX_BL_YES" != 1 ] || set -- "$@" --yes
    [ "$NX_BL_NEW" != 1 ] || set -- "$@" --new-instance
    [ "$NX_BL_APPROVE" != 1 ] || set -- "$@" --approve-recovery
    [ "$NX_NO_PROMPT" != 1 ] || set -- "$@" --no-prompt
    set -- "$@" --
    nx_i=0
    while [ "$nx_i" -lt "$nx_n" ]; do set -- "$@" "$1"; shift; nx_i=$((nx_i + 1)); done
    exec sh "$NX_DIST_ROOT/$NX_ENTRY_BOOTLOADER" "$@"
}
