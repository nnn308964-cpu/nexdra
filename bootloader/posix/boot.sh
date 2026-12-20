#!/bin/sh
# Nexdra Primary Bootloader — POSIX sh implementation (Linux, macOS, Termux).
# Normally started by the Bootstrap (START-NEXDRA-UNIX.sh); it can also be run directly:  sh bootloader/posix/boot.sh --help
# Contract: bootloader/CONTRACT.md. It has no third-party dependencies, needs no compilation, never installs anything,
# never escalates privilege, and never reports a success the Nexdra runtime did not itself confirm.

BL_DIR=$(cd -P "$(dirname "$0")" 2>/dev/null && pwd -P) || exit 77
BL_DIST_ROOT=$(cd -P "$BL_DIR/../.." && pwd -P)
NX_BOOT_DIR=$BL_DIST_ROOT/bootstrap
for bl_f in "$NX_BOOT_DIR/posix/diagnostics.sh" "$NX_BOOT_DIR/posix/platform.sh" "$NX_BOOT_DIR/posix/distribution.sh" "$NX_BOOT_DIR/posix/project-discovery.sh" "$NX_BOOT_DIR/posix/mode-detection.sh"; do
    [ -r "$bl_f" ] || { echo "Nexdra Bootloader: shared file missing: ${bl_f#"$BL_DIST_ROOT"/} [BOOT-013]" >&2; exit 77; }
done
. "$NX_BOOT_DIR/posix/diagnostics.sh"
. "$NX_BOOT_DIR/posix/platform.sh"
. "$NX_BOOT_DIR/posix/distribution.sh"
. "$NX_BOOT_DIR/posix/project-discovery.sh"
. "$NX_BOOT_DIR/posix/mode-detection.sh"
. "$BL_DIR/state.sh"
. "$BL_DIR/runtime-protocol.sh"
. "$BL_DIR/ops.sh"

BL_EXIT_RECOVERY=90      # recovery is required and nobody could approve a way forward
BL_EXIT_INSTANCE=91      # a live instance exists and no choice was possible
BL_EXIT_NOTREADY=92      # the environment cannot run the requested operation

bl_usage() {
    cat <<'EOT'
Nexdra Bootloader (POSIX sh)
  boot.sh [options] [--command CMD] [-- arguments for Nexdra]
  --project PATH  --distribution PATH  --state-dir DIR  --lang en|ar  --quiet  --no-prompt  --bootstrap-protocol N
  --new-instance       start another instance without asking
  --approve-recovery   continue a normal start even though recovery was triggered (explicit approval)
  --scope quick|full   test scope (default quick)
  --yes                approve the confirmation of the chosen command (non-interactive recovery actions)
  --target ID          instance id for stop / maintenance commands
Commands (--command):  start (default)  menu  doctor  status  build  rebuild  repair  test  instances  stop  drain  resume  maintenance  maintenance-exit  attach  recovery  restore  lkg  startup-report  version
  (drain/resume/maintenance/maintenance-exit/attach/stop take --target ID; with exactly one live instance it may be omitted)
EOT
}

bl_parse() {
    BL_PROJECT_OPT=; BL_DIST_OPT=; BL_STATE_OPT=; BL_LANG_OPT=; BL_CMD=start; BL_CMD_SET=0; BL_NEW=0; BL_APPROVE=0; BL_SCOPE=quick; BL_YES=0; BL_TARGET=; BL_HELP=0; bl_argc=$#
    while [ $# -gt 0 ]; do
        case "$1" in
            --project) BL_PROJECT_OPT=${2:-}; shift ;;
            --distribution) BL_DIST_OPT=${2:-}; shift ;;
            --state-dir) BL_STATE_OPT=${2:-}; shift ;;
            --lang) BL_LANG_OPT=${2:-}; shift ;;
            --quiet) NEXDRA_QUIET=1; export NEXDRA_QUIET ;;
            --bootstrap-protocol) BL_BS_PROTO=${2:-}; shift ;;
            --command) BL_CMD=${2:-}; BL_CMD_SET=1; shift ;;
            --scope) BL_SCOPE=${2:-quick}; shift ;;
            --target) BL_TARGET=${2:-}; shift ;;
            --no-prompt) NX_NO_PROMPT=1 ;;
            --new-instance) BL_NEW=1 ;;
            --approve-recovery) BL_APPROVE=1 ;;
            --yes) BL_YES=1 ;;
            --help|-h) BL_HELP=1 ;;
            --) shift; break ;;
            *) nx_info "unknown option: $1 (see --help)"; return 2 ;;
        esac
        shift
    done
    BL_SHIFT=$((bl_argc - $#))
}

# ------------------------------------------------------------------ interface
bl_banner() { nx_say "Nexdra $BL_VERSION  |  $BL_PROJECT_NAME  |  $NX_PLATFORM_TEXT"; }
bl_confirm() { # PROMPT: explicit approval; --yes approves, no terminal means no
    [ "$BL_YES" != 1 ] || return 0
    [ "$NX_TTY" = 1 ] || return 1
    bl_ans=$(nx_ask "$1 [y/N] ") || return 1
    case "$bl_ans" in y|Y|yes|YES) return 0 ;; esac
    return 1
}

# The command catalog is the single source for the menu AND the slash palette.
bl_catalog() {
    bl_cs=$(bl_build_state)
    case "$bl_cs" in
        not-built) printf 'build|Build Nexdra (no compiled runtime yet)\ndoctor|Check the environment\n' ;;
        corrupted|incompatible|stale) printf 'repair|Repair: rebuild the runtime (%s)\ndoctor|Check the environment\n' "$bl_cs" ;;
        changed) printf 'start|Start Nexdra\nbuild|Build what changed (sources changed)\ndoctor|Check the environment\n' ;;
        *) printf 'start|Start Nexdra\ndoctor|Check the environment\n' ;;
    esac
    cat <<'EOT'
status|Show state, attempts and instances
test|Run tests for what changed
rebuild|Rebuild the runtime from scratch
instances|List and manage running instances
stop|Ask a running instance to shut down gracefully
drain|Stop accepting new requests in an instance
resume|Accept requests again
maintenance|Put an idle instance into maintenance
maintenance-exit|Leave maintenance
attach|Show where an instance runs
recovery|Recovery: diagnosis and options
lkg|Show the last known-good state
restore|Restore the last known-good runtime
version|Show versions
quit|Leave
EOT
}
# Slash palette (line-based): "/" lists every command, "/te" narrows to commands starting with or containing "te",
# a number picks. It works over any terminal because it needs no raw key handling; arrow-key navigation is not offered.
bl_palette() { # FILTER -> prints the chosen command name
    bl_pf=$1
    bl_list=$(bl_catalog | while IFS='|' read -r bl_n bl_d; do case "$bl_n" in "$bl_pf"*) printf '%s|%s\n' "$bl_n" "$bl_d" ;; esac; done)
    [ -n "$bl_list" ] || bl_list=$(bl_catalog | while IFS='|' read -r bl_n bl_d; do case "$bl_n$bl_d" in *"$bl_pf"*) printf '%s|%s\n' "$bl_n" "$bl_d" ;; esac; done)
    [ -n "$bl_list" ] || { nx_info "no command matches '/$bl_pf'"; return 1; }
    if [ "$(printf '%s\n' "$bl_list" | grep -c .)" = 1 ]; then printf '%s' "${bl_list%%|*}"; return 0; fi
    bl_i=0; printf '%s\n' "$bl_list" | while IFS='|' read -r bl_n bl_d; do bl_i=$((bl_i + 1)); printf '  %2d  /%-17s  %s\n' "$bl_i" "$bl_n" "$bl_d" | cut -c1-$((NX_COLS - 1)) >&2; done
    bl_pk=$(nx_ask "number: ") || return 1
    case "$bl_pk" in ''|*[!0-9]*) return 1 ;; esac
    bl_sel=$(printf '%s\n' "$bl_list" | sed -n "${bl_pk}p"); [ -n "$bl_sel" ] || return 1
    printf '%s' "${bl_sel%%|*}"
}
# Arrow-key selection (POSIX: stty + dd, no third-party tool). Up/Down (or k/j) move, Enter runs, "/" opens the typed
# palette, q leaves. If stty cannot switch the terminal to raw input, or NEXDRA_MENU=plain, the numbered menu is used.
bl_key() { # prints UP DOWN ENTER ESC or the character
    bl_k=$(dd bs=1 count=1 2>/dev/null)
    case "$bl_k" in
        '') echo ENTER ;;
        "$(printf '\033')")
            stty min 0 time 1 2>/dev/null
            bl_k2=$(dd bs=1 count=1 2>/dev/null); bl_k3=$(dd bs=1 count=1 2>/dev/null)
            stty min 1 time 0 2>/dev/null
            case "$bl_k2$bl_k3" in '[A'|'OA') echo UP ;; '[B'|'OB') echo DOWN ;; *) echo ESC ;; esac ;;
        *) printf '%s\n' "$bl_k" ;;
    esac
}
bl_arrow_ok() { [ "${NEXDRA_MENU:-}" != plain ] && [ "$NX_TTY" = 1 ] && BL_STTY_SAVED=$(stty -g 2>/dev/null) && [ -n "$BL_STTY_SAVED" ]; }
# The menu is drawn once. A key press rewrites only the two rows involved (the one that loses the ">" and the one that
# gets it), moving the cursor relative to the line below the menu. Rows are clipped to the terminal width so that none can
# wrap (a wrapped row made the old "move up N lines and redraw" miscount and print the list again and again), and the menu
# is only drawn in place when it fits on the screen; otherwise the numbered menu is used.
bl_menu_row() { # INDEX CURRENT -> one row, without a newline, clipped to the width
    bl_mrow=$(printf '%s\n' "$bl_mtext" | sed -n "${1}p"); bl_mrn=${bl_mrow%%|*}; bl_mrd=${bl_mrow#*|}
    if [ "$1" = "$2" ]; then bl_mmk='>'; else bl_mmk=' '; fi
    printf "  %s %-${bl_mnw}s  %s" "$bl_mmk" "$bl_mrn" "$bl_mrd" | cut -c1-"$bl_mcw"
}
bl_arrow_select() { # prints the chosen command name; returns 1 for leave, 2 for "typed palette", 3 for "use the numbered menu"
    bl_mtext=$(bl_catalog); bl_names=$(printf '%s\n' "$bl_mtext" | cut -d '|' -f 1); bl_total=$(printf '%s\n' "$bl_names" | grep -c .); bl_cur=1
    bl_mnw=$(printf '%s\n' "$bl_names" | while IFS= read -r bl_x; do printf '%s\n' "${#bl_x}"; done | sort -n | tail -n 1)
    bl_mcw=$((NX_COLS - 1)); [ "$bl_mcw" -ge 20 ] || bl_mcw=20
    bl_mrows=$(stty size 2>/dev/null | cut -d ' ' -f 1); case "$bl_mrows" in ''|*[!0-9]*) bl_mrows=24 ;; esac
    [ "$bl_mrows" -ge $((bl_total + 3)) ] || return 3
    stty -icanon -echo min 1 time 0 2>/dev/null || return 3
    trap 'stty "$BL_STTY_SAVED" 2>/dev/null' INT TERM
    bl_i=0; while [ "$bl_i" -lt "$bl_total" ]; do bl_i=$((bl_i + 1)); printf '%s\n' "$(bl_menu_row "$bl_i" "$bl_cur")" >&2; done
    printf '   (Up/Down + Enter, / palette, q quit)\n' >&2
    while :; do
        bl_kk=$(bl_key); bl_old=$bl_cur
        case "$bl_kk" in
            UP|k) [ "$bl_cur" -le 1 ] && bl_cur=$bl_total || bl_cur=$((bl_cur - 1)) ;;
            DOWN|j) [ "$bl_cur" -ge "$bl_total" ] && bl_cur=1 || bl_cur=$((bl_cur + 1)) ;;
            ENTER) stty "$BL_STTY_SAVED" 2>/dev/null; trap - INT TERM; printf '%s\n' "$bl_names" | sed -n "${bl_cur}p"; return 0 ;;
            /) stty "$BL_STTY_SAVED" 2>/dev/null; trap - INT TERM; return 2 ;;
            q|Q|ESC) stty "$BL_STTY_SAVED" 2>/dev/null; trap - INT TERM; return 1 ;;
        esac
        [ "$bl_cur" != "$bl_old" ] || continue
        # the cursor is on the line below the hint: total + 2. Move to the old row, rewrite it, move to the new row, rewrite it, come back.
        bl_up=$((bl_total + 2 - bl_old)); bl_dd=$((bl_cur - bl_old))
        { printf '\033[%dA\r\033[K%s' "$bl_up" "$(bl_menu_row "$bl_old" "$bl_cur")"
          if [ "$bl_dd" -gt 0 ]; then printf '\033[%dB' "$bl_dd"; else printf '\033[%dA' $((0 - bl_dd)); fi
          printf '\r\033[K%s\033[%dB\r' "$(bl_menu_row "$bl_cur" "$bl_cur")" $((bl_total + 2 - bl_cur)); } >&2
    done
}
bl_menu() {
    [ "$NX_TTY" = 1 ] || { nx_info "the menu needs a terminal; run a command directly (see --help)"; return 2; }
    while :; do
        bl_banner
        bl_pick=
        if bl_arrow_ok; then
            bl_pick=$(bl_arrow_select); bl_ar=$?
            case $bl_ar in
                1) return 0 ;;
                2) bl_in=$(nx_ask "/") || return 0; bl_pick=$(bl_palette "$bl_in") || continue ;;
                3) bl_pick= ;;
            esac
        fi
        if [ -z "$bl_pick" ]; then
            bl_i=0; bl_nw=$(bl_catalog | cut -d '|' -f 1 | while IFS= read -r bl_x; do printf '%s\n' "${#bl_x}"; done | sort -n | tail -n 1)
            bl_catalog | while IFS='|' read -r bl_n bl_d; do bl_i=$((bl_i + 1)); printf "  %2d  %-${bl_nw}s  %s\n" "$bl_i" "$bl_n" "$bl_d" | cut -c1-$((NX_COLS - 1)); done
            nx_say "  (type a number, a command name, or / for the palette)"
            bl_in=$(nx_ask "> ") || return 0
            case "$bl_in" in
                /*) bl_pick=$(bl_palette "${bl_in#/}") || continue ;;
                ''|*[!0-9]*) bl_pick=$bl_in ;;
                *) bl_pick=$(bl_catalog | sed -n "${bl_in}p" | cut -d '|' -f 1) ;;
            esac
        fi
        case "$bl_pick" in quit|q|exit) return 0 ;; '') continue ;; menu) continue ;; esac
        BL_CMD=$bl_pick; bl_dispatch "$@"; bl_rc=$?
        case "$bl_pick" in start) return $bl_rc ;; esac
        nx_ask "(Enter to return to the menu) " >/dev/null || return 0
    done
}

# ------------------------------------------------------------------ commands
bl_cmd_status() {
    bl_banner
    nx_kv state-dir "$(bl_pdir)"
    nx_kv failures "$(bl_failures) consecutive (recovery threshold: $(bl_setting recovery_threshold 2))"
    nx_kv last-result "$(bl_get "$(bl_state_file)" last_result || echo none)"
    bl_la=$(bl_last_attempt)
    [ -z "$bl_la" ] || nx_kv last-attempt "$bl_la: $(bl_get "$(bl_pdir)/attempts/$bl_la" state), stage $(bl_get "$(bl_pdir)/attempts/$bl_la" stage)"
    if [ -f "$(bl_lkg_file)" ]; then nx_kv known-good "$(bl_get "$(bl_lkg_file)" version) verified $(bl_get "$(bl_lkg_file)" verified)"; else nx_kv known-good "none recorded"; fi
    bl_build_state >/dev/null; nx_kv build-state "$BL_BUILD_STATE"; nx_kv build-detail "$BL_BUILD_WHY"
    for bl_c in rust python ts; do nx_kv "build:$bl_c" "$(bl_component_status "$bl_c")"; done
    bl_cmd_instances list
    return 0
}
bl_cmd_instances() {
    bl_n=0
    for bl_id in $(bl_inst_ids); do
        bl_n=$((bl_n + 1)); bl_inst_validate "$bl_id"; bl_vr=$?
        case $bl_vr in
            0) printf '  %-22s pid %-7s %-9s %-11s caps: %s\n' "$bl_id" "$BL_I_PID" "$BL_I_HEALTH" "$BL_I_STATE" "$BL_I_CAPS" ;;
            2) printf '  %-22s STALE (process gone or heartbeat too old); record left in place\n' "$bl_id" ;;
            *) printf '  %-22s INVALID record (not trusted, not used)\n' "$bl_id" ;;
        esac
    done
    [ "$bl_n" -gt 0 ] || nx_say "  no instances recorded for this project"
    [ "${1:-}" = list ] || return 0
}
bl_live_instances() { for bl_id in $(bl_inst_ids); do bl_inst_validate "$bl_id" && printf '%s\n' "$bl_id"; done; }

bl_cmd_stop() {
    [ -n "$BL_TARGET" ] || { nx_info "stop needs --target INSTANCE_ID (see: --command instances)"; return 2; }
    bl_confirm "Request graceful shutdown of instance $BL_TARGET?" || { nx_info "not confirmed; nothing was done"; return 1; }
    if bl_inst_stop "$BL_TARGET"; then nx_ok "instance $BL_TARGET shut down (the process is gone)"; return 0; fi
    nx_warn "${BL_R_MESSAGE:-shutdown not completed}${BL_R_CODE:+ [$BL_R_CODE]}"; return 1
}

# drain | resume | maintenance | maintenance-exit | attach: each is offered only if the runtime published the capability.
bl_cmd_ctl() { # COMMAND -> request type, capability, whether approval is needed
    case "$1" in
        drain) bl_ty=drain; bl_cap=drain; bl_ask=1 ;;
        resume) bl_ty=resume; bl_cap=drain; bl_ask=0 ;;
        maintenance) bl_ty=maintenance_enter; bl_cap=maintenance; bl_ask=1 ;;
        maintenance-exit) bl_ty=maintenance_exit; bl_cap=maintenance; bl_ask=0 ;;
        attach) bl_ty=attach; bl_cap=attach; bl_ask=0 ;;
    esac
    if [ -z "$BL_TARGET" ]; then
        bl_ls=$(bl_live_instances); bl_cnt=$(printf '%s\n' "$bl_ls" | grep -c .)
        if [ "$bl_cnt" = 1 ]; then BL_TARGET=$bl_ls; else nx_info "$1 needs --target INSTANCE_ID ($bl_cnt live instance(s); see --command instances)"; return 2; fi
    fi
    bl_inst_validate "$BL_TARGET" || { nx_warn "instance $BL_TARGET is not a live, valid instance of this project"; return 1; }
    bl_has_cap "$bl_cap" || { nx_warn "unavailable: this runtime does not publish the '$bl_cap' capability (it offers: $BL_I_CAPS)"; return 3; }
    if [ "$bl_ask" = 1 ]; then bl_confirm "$1 instance $BL_TARGET?" || { nx_info "not confirmed; nothing was done"; return 1; }; fi
    if bl_inst_request "$BL_TARGET" "$bl_ty"; then nx_ok "$1: ${BL_R_MESSAGE:-done}"; return 0; fi
    nx_warn "$1 was not done: ${BL_R_MESSAGE:-no detail}${BL_R_CODE:+ [$BL_R_CODE]}"; return 1
}

bl_cmd_lkg() {
    [ -f "$(bl_lkg_file)" ] || { nx_say "no last known-good state has been recorded yet (it needs a runtime that reported healthy)"; return 0; }
    nx_say "Last known-good state"
    for bl_k in version attempt verified health host_sha256 source_fingerprint; do nx_kv "$bl_k" "$(bl_get "$(bl_lkg_file)" $bl_k)"; done
    [ -f "$(bl_pdir)/lkg/nexdra-host" ] && nx_kv backup "host binary kept in state (restore: --command restore)" || nx_kv backup "no binary backup (restore not possible)"
}

# Restoration of the known-good host binary: inspect, explain, verify, ask, then copy. User data is never touched.
bl_cmd_restore() {
    [ -f "$(bl_lkg_file)" ] && [ -f "$(bl_pdir)/lkg/nexdra-host" ] || { nx_warn "no restorable known-good state exists (a record and a binary backup are both needed)"; return 1; }
    bl_want=$(bl_get "$(bl_lkg_file)" host_sha256); bl_have=$(nx_sha256 "$(bl_pdir)/lkg/nexdra-host") || bl_have=
    [ -n "$bl_want" ] && [ "$bl_want" = "$bl_have" ] || { nx_warn "the backup does not match its recorded hash: not restoring"; return 1; }
    bl_t="$(bl_target_dir)/release/nexdra-host"
    nx_say "Restore plan"; nx_kv target "known-good $(bl_get "$(bl_lkg_file)" version), verified $(bl_get "$(bl_lkg_file)" verified)"
    nx_kv "will replace" "$bl_t"; nx_kv "not touched" "your data, configuration, memory databases, source files"
    if [ -f "$bl_t" ]; then nx_kv "current binary" "kept as $bl_t.before-restore"; fi
    bl_confirm "Restore this binary?" || { nx_info "not confirmed; nothing was changed"; return 1; }
    mkdir -p "$(bl_target_dir)/release" 2>/dev/null || { nx_warn "cannot create $(bl_target_dir)/release"; return 1; }
    if [ -f "$bl_t" ]; then cp -p "$bl_t" "$bl_t.before-restore" 2>/dev/null || { nx_warn "cannot keep the current binary; not restoring"; return 1; }; fi
    cp "$(bl_pdir)/lkg/nexdra-host" "$bl_t.restoring" 2>/dev/null && chmod 755 "$bl_t.restoring" && mv -f "$bl_t.restoring" "$bl_t" || { rm -f "$bl_t.restoring"; nx_warn "restore failed; the previous binary is unchanged"; return 1; }
    [ "$(nx_sha256 "$bl_t")" = "$bl_want" ] || { nx_warn "the restored file does not verify"; return 1; }
    bl_build_meta_write || nx_warn "could not record the restored binary in the build record"   # else it would read as 'corrupted'
    bl_state_write 0 restored "$(bl_get "$(bl_state_file)" last_success)"
    nx_ok "known-good host binary restored and verified. Start Nexdra normally to confirm it is healthy."
}

bl_cmd_recovery() {
    nx_say "Recovery diagnosis"
    nx_kv failures "$(bl_failures) consecutive failed start(s)"
    for bl_a in $(ls -1 "$(bl_pdir)/attempts" 2>/dev/null | sort | tail -n 3); do
        nx_kv "attempt" "$bl_a $(bl_get "$(bl_pdir)/attempts/$bl_a" state) at stage '$(bl_get "$(bl_pdir)/attempts/$bl_a" failure_stage)'"
        bl_er=$(bl_get "$(bl_pdir)/attempts/$bl_a" error); [ -z "$bl_er" ] || nx_kv "  error" "$bl_er"
    done
    bl_cmd_lkg
    nx_say "Nothing has been changed. Options:  start with --approve-recovery  |  --command doctor  |  --command restore  |  rescue: sh rescue/posix/rescue.sh"
    return 0
}

# ------------------------------------------------------------------ the start sequence
# Terminal ownership: BOOTLOADER_OWNED -> HANDOFF_PENDING -> RUNTIME_OWNED -> RUNTIME_RELEASED -> BOOTLOADER_OWNED.
# The Bootloader has no input handler running at this point (its menu has returned), so the handoff resets text
# attributes, shows the cursor and clears its own screen, then the runtime initialises its own UI. The saved stty
# settings are put back when the runtime ends, so a runtime that died in raw mode cannot leave the shell broken.
# Nothing under the state directory (logs, config, state) is touched.
BL_TTY_SAVED=
bl_term_handoff() {
    NEXDRA_TERMINAL_OWNER=handoff; export NEXDRA_TERMINAL_OWNER
    if [ -t 0 ] && [ -t 1 ]; then
        BL_TTY_SAVED=$(stty -g 2>/dev/null) || BL_TTY_SAVED=
        printf '\033[0m\033[?25h\033[2J\033[H'
    fi
    NEXDRA_TERMINAL_OWNER=runtime; export NEXDRA_TERMINAL_OWNER
}
bl_term_release() {
    NEXDRA_TERMINAL_OWNER=released
    if [ -t 0 ] && [ -t 1 ]; then
        [ -n "$BL_TTY_SAVED" ] && stty "$BL_TTY_SAVED" 2>/dev/null
        printf '\033[0m\033[?25h\033[?2004l'
    fi
    NEXDRA_TERMINAL_OWNER=bootloader; export NEXDRA_TERMINAL_OWNER
}

bl_cmd_start() {
    bl_attempt_begin || { nx_fail BOOT-009 "cannot record the boot attempt in $(bl_pdir)"; return $?; }
    nx_log attempt "$BL_ATTEMPT"
    bl_attempt_stage environment
    bl_doctor start >"$(bl_pdir)/logs/doctor-$BL_ATTEMPT.txt" 2>&1; bl_dr=$?
    if [ "$bl_dr" != 0 ]; then
        cat "$(bl_pdir)/logs/doctor-$BL_ATTEMPT.txt" >&2
        bl_attempt_failure environment "requirements missing for start"
        return $BL_EXIT_NOTREADY
    fi
    bl_t_env=$(bl_ms)
    if [ "${NEXDRA_RUNTIME:-}" = "" ]; then
        bl_attempt_stage build_plan
        bl_fpc_begin
        bl_build_state >/dev/null
        bl_t_state=$(bl_ms)
        # A normal launch never compiles when a host that runs, matches this platform and version, and is the recorded
        # file already exists. Only a missing/corrupted/incompatible/stale host (or NEXDRA_AUTOBUILD=1) builds at launch.
        case "$BL_BUILD_STATE:${NEXDRA_AUTOBUILD:-0}" in
            ok:0|unverified:0|changed:0)
                [ "$BL_BUILD_STATE" != changed ] || nx_note "sources changed since the last build; starting the existing build. Run: build (or set NEXDRA_AUTOBUILD=1 to rebuild at launch)"
                [ "$BL_BUILD_STATE" != unverified ] || nx_note "starting a host that runs but has no build record ($BL_BUILD_WHY)" ;;
            *) bl_build || { bl_fpc_end; bl_attempt_failure build "build failed"; return 1; } ;;
        esac
        bl_fpc_end
    else
        bl_t_state=$(bl_ms)
    fi
    bl_timing_record "$bl_t_env" "$bl_t_state" "$(bl_ms)"
    bl_attempt_stage launch
    BL_INSTANCE=i$(bl_now)$$
    BL_ICTL="$(bl_inst_root)/$BL_INSTANCE"
    mkdir -p "$BL_ICTL/requests" "$BL_ICTL/responses" 2>/dev/null && chmod 700 "$BL_ICTL" "$BL_ICTL/requests" "$BL_ICTL/responses" 2>/dev/null ||
        { bl_attempt_failure launch "cannot create the control directory"; nx_fail BOOT-009 "cannot create $BL_ICTL"; return $?; }
    bl_unlock   # the runtime is the long-running part: release the project lock before handing over the terminal
    NEXDRA_BOOT_PROTOCOL=$BL_PROTOCOL NEXDRA_BOOT_INSTANCE_ID=$BL_INSTANCE NEXDRA_BOOT_CONTROL_DIR=$BL_ICTL NEXDRA_BOOT_PROJECT_ID=$BL_PROJECT_ID NEXDRA_BOOT_PROJECT_ROOT=$BL_PROJECT_ROOT
    export NEXDRA_BOOT_PROTOCOL NEXDRA_BOOT_INSTANCE_ID NEXDRA_BOOT_CONTROL_DIR NEXDRA_BOOT_PROJECT_ID NEXDRA_BOOT_PROJECT_ROOT
    nx_note "starting Nexdra (instance $BL_INSTANCE)"
    BL_ATTEMPT_FILE=$(bl_pdir)/attempts/$BL_ATTEMPT.attempt
    # the watcher runs in the background; the runtime keeps the terminal in the foreground
    ( bl_watch "$BL_INSTANCE" ) &
    BL_WATCH_PID=$!
    bl_term_handoff
    bl_runtime_run "$@"; bl_rc=$?
    bl_term_release
    kill "$BL_WATCH_PID" 2>/dev/null; wait "$BL_WATCH_PID" 2>/dev/null
    if bl_inst_reported_healthy "$BL_INSTANCE"; then bl_mark_healthy
    elif [ "$(bl_get "$BL_ATTEMPT_FILE" state)" = incomplete ]; then
        if [ ! -e "$BL_ICTL/instance.rec" ] && [ "$bl_rc" = 0 ]; then
            # a runtime that does not speak the integration protocol cannot be judged healthy, and it did not fail
            bl_kv_set "$BL_ATTEMPT_FILE" state unverified
            nx_warn "this Nexdra runtime did not publish an instance record, so the start could not be verified (not counted as a failure, not recorded as known-good)"
        else
            bl_attempt_failure health "the runtime ended (exit $bl_rc) before it reported healthy"
            nx_warn "Nexdra ended before reporting healthy (exit $bl_rc); this was recorded as a failed start"
            return $((bl_rc == 0 ? 1 : bl_rc))
        fi
    fi
    return $bl_rc
}

bl_dispatch() { # runs BL_CMD
    case "$BL_CMD" in
        version) nx_say "Nexdra $BL_VERSION (Bootloader protocol $BL_PROTOCOL, state format $BL_STATE_VERSION, posix-sh)"; return 0 ;;
        doctor) bl_doctor all; return $? ;;
        status) bl_cmd_status; return $? ;;
        build) bl_doctor build >/dev/null || { bl_doctor build; return $BL_EXIT_NOTREADY; }; bl_fpc_begin; bl_build; bl_br=$?; bl_fpc_end; return $bl_br ;;
        startup-report) bl_cmd_startup_report; return $? ;;
        rebuild|repair) bl_doctor build >/dev/null || { bl_doctor build; return $BL_EXIT_NOTREADY; }
            rm -f "$(bl_fp_file rust)" "$(bl_meta_file)" 2>/dev/null   # forget the old record: the next build is not skipped
            bl_fpc_begin; bl_build; bl_rr=$?; bl_fpc_end
            [ "$bl_rr" != 0 ] || { bl_build_state >/dev/null; nx_say "build state: $BL_BUILD_STATE ($BL_BUILD_WHY)"; }
            return $bl_rr ;;
        test) bl_test "$BL_SCOPE"; return $? ;;
        instances) bl_cmd_instances list; return 0 ;;
        stop) bl_cmd_stop; return $? ;;
        drain|resume|maintenance|maintenance-exit|attach) bl_cmd_ctl "$BL_CMD"; return $? ;;
        lkg) bl_cmd_lkg; return $? ;;
        restore) bl_cmd_restore; return $? ;;
        recovery) bl_cmd_recovery; return $? ;;
        clear-lock) nx_say "lock cleanup is automatic only when the owner is verified dead; nothing else is ever removed"; return 0 ;;
        start) bl_start_flow "$@"; return $? ;;
        *) nx_info "unknown command: $BL_CMD (see --help)"; return 2 ;;
    esac
}

bl_start_flow() {
    bl_state_corrupt && { nx_warn "boot.state is damaged; it is kept as boot.state.damaged and rebuilt"; cp "$(bl_state_file)" "$(bl_state_file).damaged" 2>/dev/null; bl_state_write 0 unknown -; }
    bl_reap_attempts
    bl_thr=$(bl_setting recovery_threshold 2)
    if [ "$(bl_failures)" -ge "$bl_thr" ] && [ "$BL_APPROVE" != 1 ]; then
        nx_warn "$(bl_failures) consecutive failed starts (threshold $bl_thr): entering Recovery. Nothing was restored or changed."
        bl_cmd_recovery
        if [ "$NX_TTY" = 1 ] && bl_confirm "Try a normal start anyway?"; then BL_APPROVE=1; else return $BL_EXIT_RECOVERY; fi
    fi
    bl_live=$(bl_live_instances)
    if [ -n "$bl_live" ] && [ "$BL_NEW" != 1 ]; then
        nx_say "Nexdra is already running for this project:"; bl_cmd_instances list
        if [ "$NX_TTY" = 1 ]; then
            nx_say "  1. Open another instance   2. Request graceful shutdown of the existing instance   3. Cancel"
            bl_oc=$(nx_ask "$(nx_msg choose)") || bl_oc=3
            case "$bl_oc" in 1) ;; 2) BL_TARGET=$(printf '%s\n' "$bl_live" | head -n 1); BL_YES=1; bl_cmd_stop || return 1 ;; *) return 0 ;; esac
        else nx_info "not starting a second instance without --new-instance"; return $BL_EXIT_INSTANCE; fi
    fi
    bl_cmd_start "$@"
}

bl_main() {
    bl_parse "$@" || return 2
    shift "$BL_SHIFT"
    [ "$BL_HELP" != 1 ] || { bl_usage; return 0; }
    nx_init_ui
    # Plain `nexdra` on a terminal opens the menu (state-aware: Build / Repair / Start). Not when a command or arguments were
    # given, not without a terminal, and NEXDRA_START_DIRECT=1 restores starting straight away.
    if [ "$BL_CMD_SET" != 1 ] && [ "$NX_TTY" = 1 ] && [ $# -eq 0 ] && [ "${NEXDRA_START_DIRECT:-}" != 1 ]; then BL_CMD=menu; fi
    nx_detect_platform
    case "$NX_OS" in linux|macos|termux) ;; *) nx_fail BOOT-001 "$NX_ENV"; return $? ;; esac
    nx_detect_interpreter >/dev/null 2>&1 || true
    NX_DIST_ROOT=${BL_DIST_OPT:-$BL_DIST_ROOT}
    NX_STATE_DIR=${BL_STATE_OPT:-$(nx_default_state_dir)}
    nx_pick_lang "$BL_LANG_OPT"
    BL_VERSION=$(nx_kv_get "$BL_DIST_ROOT/manifests/distribution.manifest" version 2>/dev/null || echo unknown)
    mkdir -p "$NX_STATE_DIR" 2>/dev/null || { nx_fail BOOT-008 "state directory not writable: $NX_STATE_DIR"; return $?; }
    NX_LAUNCHER_MODE=0; NX_OPT_PROJECT=$BL_PROJECT_OPT
    if ! nx_discover_project; then nx_fail BOOT-006 "${NX_DISCOVERY_DETAIL:-no project found}"; return $?; fi
    BL_PROJECT_ROOT=$NX_PJ_ROOT; BL_PROJECT_ID=$NX_PJ_ID; BL_PROJECT_NAME=$NX_PJ_NAME
    bl_state_init || { nx_fail BOOT-008 "cannot create the state directory for the project"; return $?; }
    NX_LOG_FILE="$(bl_pdir)/logs/boot-$(date -u +%Y%m%dT%H%M%SZ 2>/dev/null || echo now)-$$.log"; : >"$NX_LOG_FILE" 2>/dev/null; chmod 600 "$NX_LOG_FILE" 2>/dev/null
    nx_log bootloader "posix-sh project=$BL_PROJECT_ID env=$NX_ENV command=$BL_CMD"
    case "$BL_CMD" in
        start|build|test|restore|stop)
            bl_lock "$BL_CMD"; bl_lr=$?
            if [ "$bl_lr" = 2 ]; then nx_warn "a lock was left by process $BL_LOCK_OWNER which no longer exists on this host; removing it"; bl_lock_break_stale || bl_lr=1; fi
            if [ "$bl_lr" != 0 ] && [ "${BL_HAVE_LOCK:-0}" != 1 ]; then nx_fail BOOT-009 "another Bootloader operation ($BL_LOCK_OP, pid $BL_LOCK_OWNER) holds this project's lock"; return $?; fi
            trap 'bl_unlock' EXIT INT TERM
            ;;
    esac
    case "$BL_CMD" in menu) bl_menu "$@"; bl_rc=$? ;; *) bl_dispatch "$@"; bl_rc=$? ;; esac
    bl_unlock
    return $bl_rc
}
bl_main "$@"
exit $?
