# Bootloader operations (POSIX): Environment Doctor, incremental Build Manager, Test Manager, starting Nexdra.
# Nothing here installs software, escalates privilege, or deletes user data. A missing requirement stops only the
# operations that need it.

# ---------------------------------------------------------------- Environment Doctor
# bl_req NAME STATUS DETECTED NEEDED WHY SOLUTION OPTIONAL   (STATUS: valid|missing|unsupported)
BL_DOCTOR_BLOCK=0
bl_req() {
    printf '  %-12s %-11s %s\n' "$1" "[$(printf '%s' "$2" | tr 'a-z' 'A-Z')]" "$3"
    if [ "$2" != valid ]; then
        printf '      needed: %s\n      why:    %s\n      fix:    %s\n      continue without it: %s\n' "$4" "$5" "$6" "$7"
        [ "$7" = yes ] || BL_DOCTOR_BLOCK=$((BL_DOCTOR_BLOCK + 1))
    fi
}
bl_tool_version() { # CMD [arg] -> first version-like token
    "$1" ${2:---version} 2>&1 | head -n 1 | sed -n 's/[^0-9]*\([0-9][0-9]*\(\.[0-9][0-9]*\)*\).*/\1/p'
}
bl_major() { printf '%s' "${1%%.*}"; }
# bl_ver_ge FOUND WANTED: numeric comparison of dotted versions (1.9 < 1.75 is handled per component, never as text).
bl_ver_ge() {
    bl_f=$1; bl_w=$2
    case "$bl_f" in ''|*[!0-9.]*) return 1 ;; esac
    while [ -n "$bl_w" ]; do
        bl_wc=${bl_w%%.*}; case "$bl_w" in *.*) bl_w=${bl_w#*.} ;; *) bl_w= ;; esac
        bl_fc=${bl_f%%.*}; case "$bl_f" in *.*) bl_f=${bl_f#*.} ;; *) bl_f=0 ;; esac
        [ "${bl_fc:-0}" -gt "$bl_wc" ] && return 0
        [ "${bl_fc:-0}" -lt "$bl_wc" ] && return 1
    done
    return 0
}

# bl_doctor OPERATION: start | build | test | all
bl_doctor() {
    bl_op=${1:-all}; BL_DOCTOR_BLOCK=0
    nx_say "Environment Doctor (operation: $bl_op)"
    nx_kv platform "$NX_PLATFORM_TEXT"
    nx_kv environment "$NX_ENV"
    nx_kv shell "$NX_SHELL_NAME $NX_SHELL_VERSION"
    nx_kv hash-tool "$NX_HASH_TOOL"
    nx_kv project "$BL_PROJECT_NAME ($BL_PROJECT_ID)"
    nx_arch_crosscheck
    nx_kv architecture "$NX_ARCH_STATUS${NX_ARCH_CONFLICTS:+ - $NX_ARCH_CONFLICTS}"
    # node: required to run the Nexdra command line
    if [ "$bl_op" = start ] || [ "$bl_op" = all ] || [ "$bl_op" = test ]; then
        if [ -n "${NEXDRA_RUNTIME:-}" ]; then
            if [ -x "$NEXDRA_RUNTIME" ]; then bl_req runtime valid "NEXDRA_RUNTIME=$NEXDRA_RUNTIME" - - - -
            else bl_req runtime missing "NEXDRA_RUNTIME is not an executable file" "an executable file" "chosen by NEXDRA_RUNTIME" "unset NEXDRA_RUNTIME or point it to the runtime" no; fi
        elif command -v node >/dev/null 2>&1; then
            bl_nv=$(bl_tool_version node)
            if [ "$(bl_major "${bl_nv:-0}")" -ge 22 ] 2>/dev/null; then bl_req node valid "$bl_nv" ">= 22" - - -
            else bl_req node unsupported "${bl_nv:-unknown}" ">= 22" "runs the Nexdra command line" "install Node.js 22 or newer yourself" no; fi
            [ -f "$BL_PROJECT_ROOT/interfaces/cli_typescript/nexdra.ts" ] || bl_req cli missing "interfaces/cli_typescript/nexdra.ts not found" "the command line source" "starts Nexdra" "re-extract the package" no
        else
            bl_req node missing "not found on PATH" ">= 22" "runs the Nexdra command line" "install Node.js 22 or newer (Termux: pkg install nodejs; the Bootloader never installs it)" no
        fi
        if command -v python3 >/dev/null 2>&1; then
            bl_pv=$(bl_tool_version python3)
            if bl_ver_ge "$bl_pv" 3.9; then bl_req python3 valid "$bl_pv" ">= 3.9" - - -
            else bl_req python3 unsupported "${bl_pv:-unknown}" ">= 3.9" "runs the intelligence service" "install Python 3.9 or newer yourself" no; fi
        else bl_req python3 missing "not found on PATH" ">= 3.9" "runs the intelligence service" "install Python 3 yourself" no; fi
        if [ -x "$(bl_target_dir)/release/nexdra-host" ] || [ -x "$(command -v nexdra-host 2>/dev/null)" ]; then bl_req host valid "built host binary present" - - - -
        elif [ -n "${NEXDRA_RUNTIME:-}" ]; then :
        elif [ "$bl_op" != test ]; then
            if command -v cargo >/dev/null 2>&1; then bl_req host missing "$(bl_target_dir)/release/nexdra-host not built yet" "a built host" "the Nexdra core" "run the build step (it is part of a normal start)" yes
            else bl_req host missing "no built host and no Rust toolchain" "a built host or cargo" "the Nexdra core" "build elsewhere for this CPU, or install Rust (rustup) yourself" no; fi
        fi
    fi
    if [ "$bl_op" = build ] || [ "$bl_op" = all ] || [ "$bl_op" = test ]; then
        if command -v cargo >/dev/null 2>&1 && bl_ver_ge "$(bl_tool_version cargo)" 1.75; then bl_req cargo valid "$(bl_tool_version cargo)" ">= 1.75" - - -
        elif command -v cargo >/dev/null 2>&1; then bl_req cargo unsupported "$(bl_tool_version cargo)" ">= 1.75" "builds the Nexdra core" "update the Rust toolchain yourself (rustup update, or your package manager)" no
        else bl_req cargo missing "not found on PATH" ">= 1.75" "builds the Nexdra core" "install the Rust toolchain yourself (rustup, or your package manager)" $([ "$bl_op" = all ] && echo yes || echo no); fi
    fi
    if [ "$BL_DOCTOR_BLOCK" = 0 ]; then nx_ok "every requirement of '$bl_op' is satisfied"; return 0; fi
    nx_warn "$BL_DOCTOR_BLOCK requirement(s) of '$bl_op' are not satisfied; nothing was installed or changed"
    return 1
}

# ---------------------------------------------------------------- Build Monitor
# Shows a build as it happens, from Cargo's actual output only (nothing is invented): a progress board that is updated in
# place on a terminal that can move the cursor, and plain text lines otherwise. Cargo's own exit status decides the result;
# the output is always saved to the log, with or without a terminal. Ctrl-C stops Cargo and is reported as an interruption.
#
# What is counted, and what is not:
#   source files   files the Bootloader fingerprints for a component (bl_comp_sources). Not Cargo's unit of work.
#   build units    Cargo packages. The total is the number of distinct packages in `cargo tree` for the built package, so it
#                  is known only when Cargo can report it. Fresh packages (verbose `Fresh` lines) count as done; a package
#                  is counted as compiled once Cargo has moved on to another one. With parallel jobs this is a lower bound.
#   percentage     completed / total, only when the total is known, and never above 99% until the build has been verified.
#   ETA            seconds per compiled unit from earlier successful builds on this CPU (build-history), or from this build
#                  after two units and five seconds; otherwise "Calculating...". It is an estimate: units differ in size.
bl_fmt_elapsed() { printf '%d:%02d' $(($1 / 60)) $(($1 % 60)); }
bl_fmt_clock() { printf '%02d:%02d' $(($1 / 60)) $(($1 % 60)); }
BL_BOARD_LINES=17
bl_hist_file() { printf '%s/build-history' "$(bl_pdir)"; }
# bl_hist_rate -> hundredths of a second per compiled unit from the last 5 successful builds on this CPU, or nothing
bl_hist_rate() {
    bl_hf=$(bl_hist_file); [ -r "$bl_hf" ] || return 0
    bl_ha=$(uname -m 2>/dev/null || echo unknown)
    bl_hrows=$(grep "^[0-9]*|0|[0-9]*|[0-9]*|$bl_ha\$" "$bl_hf" 2>/dev/null | tail -n 5)
    bl_hs=0; bl_hc=0
    while IFS='|' read -r bl_h1 bl_h2 bl_h3 bl_h4 bl_h5; do
        [ -n "$bl_h4" ] && [ "$bl_h4" -gt 0 ] 2>/dev/null || continue
        bl_hs=$((bl_hs + bl_h3)); bl_hc=$((bl_hc + bl_h4))
    done <<EOT
$bl_hrows
EOT
    [ "$bl_hc" -gt 0 ] && [ "$bl_hs" -gt 0 ] && printf '%s' $((bl_hs * 100 / bl_hc))
    return 0
}
bl_hist_add() { # SECONDS COMPILED : records a successful build (the file is trimmed to its last 50 lines)
    bl_hf=$(bl_hist_file)
    printf '%s|0|%s|%s|%s\n' "$(bl_now)" "$1" "$2" "$(uname -m 2>/dev/null || echo unknown)" >>"$bl_hf" 2>/dev/null || return 0
    bl_ht=$(tail -n 50 "$bl_hf" 2>/dev/null) && printf '%s\n' "$bl_ht" >"$bl_hf.tmp" 2>/dev/null && mv "$bl_hf.tmp" "$bl_hf" 2>/dev/null
    return 0
}
# bl_pkg_total PACKAGE -> number of distinct packages Cargo would build for it, or nothing when Cargo cannot say
bl_pkg_total() {
    bl_pt=$(cargo tree -p "$1" --prefix none -e normal,build --offline 2>/dev/null | sed -n 's/^\([A-Za-z0-9_-][A-Za-z0-9_-]*\) v[0-9].*/\1/p' | LC_ALL=C sort -u | grep -c .)
    case "$bl_pt" in ''|0|*[!0-9]*) return 0 ;; esac
    printf '%s' "$bl_pt"
}
# Source statistics. The list of "component|hash|path" lines of the last good build is kept in fingerprints/files.list.
bl_src_list() { for bl_sc in rust python ts; do bl_comp_sources "$bl_sc" | LC_ALL=C sort | while IFS= read -r bl_sf; do printf '%s|%s|%s\n' "$bl_sc" "$(nx_sha256 "$BL_PROJECT_ROOT/$bl_sf")" "$bl_sf"; done; done; }
bl_src_stats() { # sets BL_SRC_RUST BL_SRC_PY BL_SRC_TS BL_SRC_ALL and BL_SRC_CHANGED (a number, or "unknown")
    BL_SRC_RUST=$(bl_comp_sources rust | grep -c .); BL_SRC_PY=$(bl_comp_sources python | grep -c .); BL_SRC_TS=$(bl_comp_sources ts | grep -c .)
    BL_SRC_ALL=$((BL_SRC_RUST + BL_SRC_PY + BL_SRC_TS)); BL_SRC_CHANGED=unknown
    [ "$NX_HASH_TOOL" != none ] || return 0
    bl_sl="$(bl_pdir)/fingerprints/files.list"; [ -r "$bl_sl" ] || return 0
    bl_src_list | LC_ALL=C sort >"$bl_sl.now" 2>/dev/null || return 0
    BL_SRC_CHANGED=$(LC_ALL=C sort "$bl_sl" | LC_ALL=C comm -13 - "$bl_sl.now" | grep -c .)
    rm -f "$bl_sl.now"
}
bl_src_record() { [ "$NX_HASH_TOOL" != none ] || return 0; bl_src_list >"$(bl_pdir)/fingerprints/files.list" 2>/dev/null || true; }

# The board: BL_BOARD_LINES lines, always the same count, each clipped to the terminal width.
bl_board_frame() { # uses the bl_b*/bl_m* variables; prints the lines
    bl_bw=$((NX_COLS - 1)); [ "$bl_bw" -ge 20 ] || bl_bw=20
    bl_bbar=$((bl_bw - 22)); [ "$bl_bbar" -le 30 ] || bl_bbar=30; [ "$bl_bbar" -ge 8 ] || bl_bbar=8
    bl_bdn=$bl_bfresh; [ "$bl_bstarted" -le 0 ] || bl_bdn=$((bl_bfresh + bl_bstarted - 1))
    [ "$bl_bfinished" != 1 ] || bl_bdn=$((bl_bfresh + bl_bstarted))
    bl_btot=$bl_btotal; if [ -n "$bl_btot" ] && [ "$bl_bdn" -gt "$bl_btot" ]; then bl_btot=; fi
    if [ -n "$bl_btot" ]; then
        bl_bpc=$((bl_bdn * 100 / bl_btot)); [ "$bl_bstate" = SUCCEEDED ] && bl_bpc=100 || { [ "$bl_bpc" -le 99 ] || bl_bpc=99; }
        bl_bfill=$((bl_bpc * bl_bbar / 100)); bl_brem=$((bl_btot - bl_bdn)); bl_bpct="$bl_bpc%"
    else bl_bfill=0; bl_brem=unknown; bl_bpct="n/a (total unknown)"; fi
    bl_bbars=; bl_bi=0; while [ "$bl_bi" -lt "$bl_bbar" ]; do if [ "$bl_bi" -lt "$bl_bfill" ]; then bl_bbars="$bl_bbars#"; else bl_bbars="$bl_bbars-"; fi; bl_bi=$((bl_bi + 1)); done
    # remaining time: only while building, with a known total, once Cargo has classified every unit (a unit compiling has been seen)
    bl_beta="Calculating..."
    if [ "$bl_bstate" = BUILDING ] && [ -n "$bl_btot" ] && [ "$bl_bstarted" -ge 1 ]; then
        bl_bdone_c=$((bl_bstarted - 1)); bl_brate=; bl_bsrc_t=
        if [ -n "$bl_bhist" ]; then bl_brate=$bl_bhist; bl_bsrc_t="earlier builds"; fi
        if [ "$bl_bdone_c" -ge 3 ] && [ "$bl_mel" -ge 5 ]; then bl_brate=$((bl_mel * 100 / bl_bdone_c)); bl_bsrc_t="this build"
        elif [ -z "$bl_brate" ] && [ "$bl_bdone_c" -ge 2 ] && [ "$bl_mel" -ge 5 ]; then bl_brate=$((bl_mel * 100 / bl_bdone_c)); bl_bsrc_t="this build"; fi
        [ -z "$bl_brate" ] || bl_beta="$(bl_fmt_clock $((bl_brem * bl_brate / 100))) (estimate, $bl_bsrc_t)"
    elif [ "$bl_bstate" = SUCCEEDED ]; then bl_beta="00:00"
    elif [ "$bl_bstate" != BUILDING ]; then bl_beta="-"; fi
    bl_bage=$(( $(bl_now) - bl_blast )); [ "$bl_bage" -ge 0 ] || bl_bage=0
    if [ "$bl_bage" -lt 1 ]; then bl_bagetxt="just now"; elif [ "$bl_bage" = 1 ]; then bl_bagetxt="1 second ago"; else bl_bagetxt="$bl_bage seconds ago"; fi
    case "$BL_SRC_CHANGED" in unknown|'') bl_bchg_t="unknown (no earlier record)" ;; *) bl_bchg_t=$BL_SRC_CHANGED ;; esac
    case "$bl_bstate" in
        BUILDING) bl_rs=building ;; VERIFYING) bl_rs="compiled, verifying" ;; SUCCEEDED) bl_rs=built ;; FAILED) bl_rs=failed ;; INTERRUPTED) bl_rs=interrupted ;; *) bl_rs=- ;;
    esac
    printf 'Nexdra Build Manager\n'
    printf '%s\n' "$bl_bstate"
    printf '%s %s\n' "$bl_bbars" "$bl_bpct"
    printf '\n'
    printf '%-22s %s\n' "Source files detected" "${BL_SRC_ALL:-0}"
    printf '%-22s %s\n' "Source files changed" "$bl_bchg_t"
    printf '%-22s %s\n' "Build units completed" "$bl_bdn"
    printf '%-22s %s\n' "Remaining build units" "$bl_brem"
    printf '%-22s %s\n' "Failed build units" "$bl_bfail"
    printf '%-22s %s warning(s), %s error(s)\n' "Warnings / errors" "$bl_mw" "$bl_me"
    printf '%-22s %s\n' "Elapsed time" "$(bl_fmt_clock "$bl_mel")"
    printf '%-22s %s\n' "Estimated remaining" "$bl_beta"
    printf '%-22s %s\n' "Components" "Rust: $bl_rs ($BL_SRC_RUST files)"
    printf '%-22s %s\n' "" "Python: no build step ($BL_SRC_PY files)"
    printf '%-22s %s\n' "" "TypeScript: no build step ($BL_SRC_TS files)"
    printf '%-22s %s\n' "Current activity" "$(printf '%s' "$bl_ml" | nx_redact)"
    printf 'Last update: %s\n' "$bl_bagetxt"
}
# bl_board_draw: paints the board. The first call prints it; later calls rewrite only the lines that changed, moving the
# cursor relative to the line just below the board, so nothing is ever printed twice.
bl_board_draw() {
    bl_bw=$((NX_COLS - 1)); [ "$bl_bw" -ge 20 ] || bl_bw=20
    bl_board_frame | cut -c1-"$bl_bw" >"$bl_mlog.new"
    if [ "$bl_bdrawn" != 1 ]; then cat "$bl_mlog.new"; bl_bdrawn=1; cp "$bl_mlog.new" "$bl_mlog.old"; return 0; fi
    cmp -s "$bl_mlog.old" "$bl_mlog.new" && return 0
    exec 3<"$bl_mlog.old" 4<"$bl_mlog.new"
    bl_bi=0; bl_brow=$((BL_BOARD_LINES + 1))
    while IFS= read -r bl_ba <&3 && IFS= read -r bl_bb <&4; do
        bl_bi=$((bl_bi + 1)); [ "$bl_ba" != "$bl_bb" ] || continue
        bl_bd=$((bl_brow - bl_bi))
        if [ "$bl_bd" -gt 0 ]; then printf '\033[%dA' "$bl_bd"; elif [ "$bl_bd" -lt 0 ]; then printf '\033[%dB' $((0 - bl_bd)); fi
        printf '\r\033[K%s' "$bl_bb"; bl_brow=$bl_bi
    done
    exec 3<&- 4<&-
    bl_bd=$((BL_BOARD_LINES + 1 - bl_brow)); [ "$bl_bd" -le 0 ] || printf '\033[%dB' "$bl_bd"
    printf '\r'; cp "$bl_mlog.new" "$bl_mlog.old"
}
# After the post-build verification the parent shell repaints the final state of the same board.
bl_board_final() { # STATE (SUCCEEDED|FAILED); needs the values loaded by bl_cargo_monitored
    [ "$bl_mtty" = 1 ] && [ "$bl_bdrawn" = 1 ] || return 0
    bl_bstate=$1; bl_board_draw
}
bl_build_filter() { # stdin: cargo output. Uses bl_mlog (log), bl_mt0 (start), bl_mtty (1 on a live terminal)
    trap '' INT # keep reading until Cargo's output ends, so the log and the summary are complete
    bl_mw=0; bl_me=0; bl_ml="starting cargo"; bl_mshown=0; bl_bstate=BUILDING; bl_bfresh=0; bl_bstarted=0; bl_bfail=0
    bl_bfinished=0; bl_bnames=" "; bl_bdrawn=0; bl_blast=$(bl_now); bl_mel=0; bl_mkind=
    [ "$bl_mtty" != 1 ] || bl_board_draw
    while IFS= read -r bl_mln; do
        bl_mnow=$(bl_now); bl_mel=$((bl_mnow - bl_mt0))
        if [ "$bl_mln" = '@@NX_TICK@@' ]; then bl_mkind=tick
        else
            printf '%s\n' "$bl_mln" >>"$bl_mlog"
            bl_mkind=; bl_mt=${bl_mln#"${bl_mln%%[![:space:]]*}"}; bl_mw1=${bl_mt%% *}; bl_mrest=${bl_mt#* }; bl_mname=${bl_mrest%% *}
            case "$bl_mw1" in
                Compiling|Checking)
                    bl_ml=$bl_mt; bl_mkind=event; bl_blast=$bl_mnow
                    case "$bl_bnames" in *" $bl_mname "*) ;; *) bl_bnames="$bl_bnames$bl_mname "; bl_bstarted=$((bl_bstarted + 1)) ;; esac ;;
                Fresh)
                    bl_ml=$bl_mt; bl_mkind=event; bl_blast=$bl_mnow
                    case "$bl_bnames" in *" $bl_mname "*) ;; *) bl_bnames="$bl_bnames$bl_mname "; bl_bfresh=$((bl_bfresh + 1)) ;; esac ;;
                Finished) bl_ml=$bl_mt; bl_mkind=event; bl_blast=$bl_mnow; bl_bfinished=1 ;;
                Downloading|Downloaded|Updating|Locking|Blocking) bl_ml=$bl_mt; bl_mkind=event; bl_blast=$bl_mnow ;;
                warning:*) case "$bl_mt" in warning:*generated*|warning:*"build failed"*) ;; *) bl_mw=$((bl_mw + 1)); bl_mkind=problem; bl_blast=$bl_mnow ;; esac ;;
                error:*|error\[*)
                    case "$bl_mt" in
                        *"could not compile"*) bl_bfail=$((bl_bfail + 1)); bl_ml=$bl_mt; bl_mkind=event ;;
                        *"aborting due to"*) bl_ml=$bl_mt; bl_mkind=event ;;
                        *) bl_me=$((bl_me + 1)); bl_mkind=problem ;;
                    esac; bl_blast=$bl_mnow ;;
            esac
            [ -n "$bl_mkind" ] || continue
        fi
        if [ "$bl_mtty" = 1 ]; then
            bl_board_draw
        else
            # No terminal: problems at once, and a progress line when something happened, at most every 10 seconds (the log has everything).
            [ "$bl_mkind" != problem ] || printf '  %s\n' "$(nx_shorten "$(printf '%s' "$bl_mln" | nx_redact)" $((NX_COLS - 4)))"
            if [ $((bl_mnow - bl_mshown)) -ge 10 ]; then
                bl_paw=$((NX_COLS - 45)); [ "$bl_paw" -ge 24 ] || bl_paw=24
                printf '  [%s] %s | %s | warn %s err %s\n' "$(bl_fmt_elapsed "$bl_mel")" "$(printf '%s' "$bl_ml" | nx_redact | cut -c1-"$bl_paw")" "$(bl_plain_progress)" "$bl_mw" "$bl_me"; bl_mshown=$bl_mnow
            fi
        fi
    done
    bl_mrc=$(cat "$bl_mlog.status" 2>/dev/null)
    case "$bl_mrc" in 0) bl_bstate=VERIFYING ;; ''|*[!0-9]*) bl_bstate=INTERRUPTED ;; *) if [ "$bl_mrc" -ge 130 ] && [ "$bl_mrc" -le 143 ]; then bl_bstate=INTERRUPTED; else bl_bstate=FAILED; fi ;; esac
    bl_mel=$(( $(bl_now) - bl_mt0 )); [ "$bl_bstate" != VERIFYING ] || bl_bfinished=1
    [ "$bl_mtty" != 1 ] || bl_board_draw
    printf 'warnings=%s\nerrors=%s\nlast=%s\nstarted=%s\nfresh=%s\nfailed=%s\ndrawn=%s\nfinished=%s\n' "$bl_mw" "$bl_me" "$bl_ml" "$bl_bstarted" "$bl_bfresh" "$bl_bfail" "$bl_bdrawn" "$bl_bfinished" >"$bl_mlog.summary"
}
bl_plain_progress() { # one phrase for the plain-text lines; a percentage only when the total is known
    bl_pd=$bl_bfresh; [ "$bl_bstarted" -le 0 ] || bl_pd=$((bl_bfresh + bl_bstarted - 1))
    if [ -n "$bl_btotal" ] && [ "$bl_pd" -le "$bl_btotal" ]; then
        bl_pp=$((bl_pd * 100 / bl_btotal)); [ "$bl_pp" -le 99 ] || bl_pp=99
        printf '%s%% (%s of %s units)' "$bl_pp" "$bl_pd" "$bl_btotal"
    else printf '%s unit(s) done, total unknown' "$bl_pd"; fi
}
# bl_cargo_monitored LOG COMMAND...  : returns Cargo's exit status (130 for an interruption); never hides it
# Optional inputs: BL_BOARD_PKG (package name, to learn the total number of units), BL_BOARD_DEFER=1 (the caller prints the
# success line itself, after its own verification, and calls bl_board_final).
bl_cargo_monitored() {
    bl_mlog=$1; shift
    : >"$bl_mlog"; rm -f "$bl_mlog.status" "$bl_mlog.summary" "$bl_mlog.old" "$bl_mlog.new"
    bl_mt0=$(bl_now); bl_mtty=0; bl_btotal=; bl_bhist=$(bl_hist_rate)
    if [ -t 1 ] && [ "${TERM:-dumb}" != dumb ] && [ -z "${NEXDRA_NO_LIVE:-}" ] && [ "${NEXDRA_BUILD_UI:-}" != plain ]; then
        bl_mrows=$(stty size 2>/dev/null | cut -d ' ' -f 1); case "$bl_mrows" in ''|*[!0-9]*) bl_mrows=24 ;; esac
        [ "$bl_mrows" -ge $((BL_BOARD_LINES + 3)) ] && bl_mtty=1
    fi
    [ -z "${BL_BOARD_PKG:-}" ] || bl_btotal=$(bl_pkg_total "$BL_BOARD_PKG")
    [ -n "${BL_SRC_ALL:-}" ] || bl_src_stats
    nx_kv "build log" "$bl_mlog"
    bl_mmain=$$
    (
        bl_tp=
        ( while kill -0 "$bl_mmain" 2>/dev/null; do sleep 1 >/dev/null 2>&1; printf '@@NX_TICK@@\n'; done ) &
        bl_tp=$!
        trap 'kill "$bl_tp" 2>/dev/null; exit 130' INT TERM
        "$@" 2>&1; bl_rc=$?
        kill "$bl_tp" 2>/dev/null
        echo "$bl_rc" >"$bl_mlog.status"
    ) | bl_build_filter
    # No status file means the build's own process was killed (Ctrl-C or a signal to the whole group) before Cargo finished.
    bl_mrc=$(cat "$bl_mlog.status" 2>/dev/null); case "$bl_mrc" in ''|*[!0-9]*) bl_mrc=130 ;; esac
    bl_mel=$(( $(bl_now) - bl_mt0 ))
    bl_msw=$(sed -n 's/^warnings=//p' "$bl_mlog.summary" 2>/dev/null); bl_mse=$(sed -n 's/^errors=//p' "$bl_mlog.summary" 2>/dev/null)
    bl_mstarted=$(sed -n 's/^started=//p' "$bl_mlog.summary" 2>/dev/null)
    bl_mstat="$(bl_fmt_elapsed "$bl_mel"), ${bl_msw:-0} warning(s), ${bl_mse:-0} error(s)"
    # load the filter's last values so the board can be repainted from this shell
    bl_mw=${bl_msw:-0}; bl_me=${bl_mse:-0}; bl_ml=$(sed -n 's/^last=//p' "$bl_mlog.summary" 2>/dev/null); bl_bstarted=${bl_mstarted:-0}
    bl_bfresh=$(sed -n 's/^fresh=//p' "$bl_mlog.summary" 2>/dev/null); bl_bfresh=${bl_bfresh:-0}
    bl_bfail=$(sed -n 's/^failed=//p' "$bl_mlog.summary" 2>/dev/null); bl_bfail=${bl_bfail:-0}
    bl_bfinished=$(sed -n 's/^finished=//p' "$bl_mlog.summary" 2>/dev/null); bl_bfinished=${bl_bfinished:-0}
    bl_bdrawn=$(sed -n 's/^drawn=//p' "$bl_mlog.summary" 2>/dev/null); bl_bdrawn=${bl_bdrawn:-0}; bl_blast=$(bl_now)
    if [ "$bl_mrc" = 0 ]; then
        [ "${BL_BOARD_DEFER:-0}" = 1 ] || nx_ok "build succeeded in $bl_mstat"
        [ -z "${bl_mstarted:-}" ] || bl_hist_add "$bl_mel" "$bl_mstarted"
    elif [ "$bl_mrc" -ge 130 ] && [ "$bl_mrc" -le 143 ] 2>/dev/null; then nx_warn "build interrupted after $bl_mstat; nothing was marked as built (a later build continues where Cargo stopped). Log: $bl_mlog"; bl_mrc=130
    else
        nx_warn "build FAILED (cargo exit status $bl_mrc) after $bl_mstat. First errors:"
        grep -E -A3 -m3 '^error' "$bl_mlog" 2>/dev/null | nx_redact | while IFS= read -r bl_mf; do printf '    %s\n' "$(nx_shorten "$bl_mf" $((NX_COLS - 6)))"; done >&2
        nx_warn "full log: $bl_mlog"
    fi
    return "$bl_mrc"
}

# ---------------------------------------------------------------- Build Manager (incremental)
# A component's fingerprint is the hash of the hashes of its sources, so a touched-but-unchanged file does not rebuild.
bl_comp_sources() { # component -> file list
    case "$1" in
        rust) ( cd "$BL_PROJECT_ROOT" && find Cargo.toml Cargo.lock kernel capabilities host orchestration platform runtime protocols memory state workspace \( -name '*.rs' -o -name Cargo.toml \) -type f ! -path '*/target/*' 2>/dev/null ) ;;
        python) ( cd "$BL_PROJECT_ROOT" && find intelligence -name '*.py' -type f ! -path '*/__pycache__/*' 2>/dev/null ) ;;
        ts) ( cd "$BL_PROJECT_ROOT" && find interfaces/cli_typescript -name '*.ts' -type f ! -path '*/test/*' 2>/dev/null ) ;;
    esac
}
# A start asks for the same fingerprints many times (state check, plan, stamp). They are computed once per command and kept in a
# private per-process cache directory (BL_FPC); anything that changes sources or the host (a build) clears it first.
bl_fpc_begin() { BL_FPC="$(bl_pdir)/logs/.fpc-$$"; rm -f "$BL_FPC"/* 2>/dev/null; rmdir "$BL_FPC" 2>/dev/null; mkdir -p "$BL_FPC" 2>/dev/null || BL_FPC=; }
bl_fpc_clear() { [ -z "${BL_FPC:-}" ] || rm -f "$BL_FPC"/* 2>/dev/null; }
bl_fpc_end() { [ -z "${BL_FPC:-}" ] || { rm -f "$BL_FPC"/* 2>/dev/null; rmdir "$BL_FPC" 2>/dev/null; }; BL_FPC=; }
bl_fingerprint() { # component -> hex, or nothing when it cannot be computed
    [ "$NX_HASH_TOOL" != none ] || return 1
    if [ -n "${BL_FPC:-}" ] && [ -r "$BL_FPC/fp-$1" ]; then cat "$BL_FPC/fp-$1"; return 0; fi
    bl_fl=$(bl_comp_sources "$1" | LC_ALL=C sort)
    [ -n "$bl_fl" ] || return 1
    # One hashing process for all files (the old loop started one per file, thousands of process starts on a phone). The output lines are
    # exactly "hash  path", so the fingerprint is identical to the per-file loop. Paths with spaces or quotes use the safe loop.
    if [ "$NX_HASH_TOOL" != openssl ] && ! printf '%s\n' "$bl_fl" | grep -q "[[:space:]\"'\\\\]"; then
        bl_fh=$(cd "$BL_PROJECT_ROOT" && printf '%s\n' "$bl_fl" | xargs $([ "$NX_HASH_TOOL" = shasum ] && echo "shasum -a 256" || echo sha256sum) 2>/dev/null | nx_sha256_stdin)
    else
        bl_fh=$(printf '%s\n' "$bl_fl" | while IFS= read -r bl_ff; do printf '%s  %s\n' "$(nx_sha256 "$BL_PROJECT_ROOT/$bl_ff")" "$bl_ff"; done | nx_sha256_stdin)
    fi
    [ -z "${BL_FPC:-}" ] || printf '%s' "$bl_fh" >"$BL_FPC/fp-$1" 2>/dev/null
    printf '%s' "$bl_fh"
}
bl_host_sha() { # the host binary's SHA-256, computed once per command
    if [ -n "${BL_FPC:-}" ] && [ -r "$BL_FPC/hostsha" ]; then cat "$BL_FPC/hostsha"; return 0; fi
    bl_hs=$(nx_sha256 "$(bl_host_exe)")
    [ -z "${BL_FPC:-}" ] || printf '%s' "$bl_hs" >"$BL_FPC/hostsha" 2>/dev/null
    printf '%s' "$bl_hs"
}
nx_sha256_stdin() {
    case "$NX_HASH_TOOL" in
        sha256sum) sha256sum | cut -d ' ' -f 1 ;;
        shasum) shasum -a 256 | cut -d ' ' -f 1 ;;
        openssl) openssl dgst -sha256 | sed 's/^.*= *//' ;;
    esac
}
bl_fp_file() { printf '%s/fingerprints/%s.fp' "$(bl_pdir)" "$1"; }
# bl_component_status C -> prints: unchanged | changed | new | unknown
bl_component_status() {
    bl_cur=$(bl_fingerprint "$1") || { echo unknown; return; }
    bl_old=$(bl_get "$(bl_fp_file "$1")" fingerprint) || bl_old=
    if [ -z "$bl_old" ]; then echo new; elif [ "$bl_old" = "$bl_cur" ]; then echo unchanged; else echo changed; fi
}
bl_target_dir() { printf '%s' "${CARGO_TARGET_DIR:-$BL_PROJECT_ROOT/target}"; }
# A host counts as built only when it is usable on this machine: present, runs, right version and platform (see bl_build_state).
bl_host_built() {
    [ -x "$(bl_target_dir)/release/nexdra-host" ] || return 1
    case "$(bl_build_state)" in corrupted|incompatible|stale) return 1 ;; esac
    return 0
}

# ---- Build state: validated, never inferred from "an executable exists" -------------------------------------------------
# bl_build_state sets BL_BUILD_STATE and BL_BUILD_WHY and prints the state word:
#   not-built | corrupted | incompatible | stale | changed | unverified | ok
# It checks that the binary runs, that it reports this distribution's version, that it is the file that was recorded when
# Nexdra built it (SHA-256), that the recorded OS/CPU are this machine's, and that the Rust sources are unchanged.
bl_host_exe() { printf '%s/release/nexdra-host' "$(bl_target_dir)"; }
bl_meta_file() { printf '%s/build.meta' "$(bl_pdir)"; }
bl_host_version() { "$(bl_host_exe)" version 2>/dev/null | sed -n 's/.*"version" *: *"\([^"]*\)".*/\1/p' | head -n 1; }
bl_build_meta_write() { # after a successful build, or when an existing binary has just been verified to run
    bl_hp=$(bl_host_exe); bl_hv=$(bl_host_version)
    [ -n "$bl_hv" ] || return 1
    bl_kv_write "$(bl_meta_file)" "version=$bl_hv" "os=$(uname -s 2>/dev/null)" "arch=$(uname -m 2>/dev/null)" "sha256=$(nx_sha256 "$bl_hp")" "built=$(bl_now)" "target_dir=$(bl_target_dir)"
}
bl_build_state() {
    BL_BUILD_STATE=; BL_BUILD_WHY=; bl_hp=$(bl_host_exe); bl_mf=$(bl_meta_file)
    if [ ! -x "$bl_hp" ]; then BL_BUILD_STATE=not-built; BL_BUILD_WHY="no compiled host at $bl_hp"; printf '%s' "$BL_BUILD_STATE"; return 0; fi
    bl_mos=$(bl_get "$bl_mf" os) || bl_mos=; bl_march=$(bl_get "$bl_mf" arch) || bl_march=
    if [ -n "$bl_march" ] && { [ "$bl_march" != "$(uname -m 2>/dev/null)" ] || [ "$bl_mos" != "$(uname -s 2>/dev/null)" ]; }; then
        BL_BUILD_STATE=incompatible; BL_BUILD_WHY="it was built for $bl_mos/$bl_march, this machine is $(uname -s 2>/dev/null)/$(uname -m 2>/dev/null)"
    elif [ -z "$(bl_host_version)" ]; then
        BL_BUILD_STATE=corrupted; BL_BUILD_WHY="the compiled host does not run or does not report a version"
    elif [ -n "${BL_VERSION:-}" ] && [ "$BL_VERSION" != unknown ] && [ "$(bl_host_version)" != "$BL_VERSION" ]; then
        BL_BUILD_STATE=stale; BL_BUILD_WHY="the compiled host is version $(bl_host_version), this distribution is $BL_VERSION"
    elif [ ! -r "$bl_mf" ]; then
        BL_BUILD_STATE=unverified; BL_BUILD_WHY="it runs and reports version $(bl_host_version), but Nexdra has no record of building it"
    elif [ "$NX_HASH_TOOL" != none ] && [ "$(bl_get "$bl_mf" sha256)" != "$(bl_host_sha)" ]; then
        BL_BUILD_STATE=corrupted; BL_BUILD_WHY="the compiled host is not the file recorded when it was built (checksum differs)"
    elif [ "$(bl_component_status rust)" = changed ]; then
        BL_BUILD_STATE=changed; BL_BUILD_WHY="the Rust sources changed since the last build"
    else
        BL_BUILD_STATE=ok; BL_BUILD_WHY="verified: runs, version $(bl_host_version), checksum and platform match the build record"
    fi
    printf '%s' "$BL_BUILD_STATE"
}

bl_build_plan() { # prints the plan; sets BL_NEED_RUST_BUILD
    BL_NEED_RUST_BUILD=0
    nx_say "Build plan"
    for bl_c in rust python ts; do
        bl_s=$(bl_component_status "$bl_c")
        case "$bl_c" in
            rust) if ! bl_host_built; then bl_build_state >/dev/null; bl_act="build ($BL_BUILD_STATE: $BL_BUILD_WHY)"; BL_NEED_RUST_BUILD=1
                  elif [ "$bl_s" = unchanged ]; then bl_act="skip (sources unchanged)"
                  elif [ "$bl_s" = unknown ]; then bl_act="build (cannot fingerprint: no SHA-256 tool, so it is not skipped)"; BL_NEED_RUST_BUILD=1
                  else bl_act="build (sources $bl_s)"; BL_NEED_RUST_BUILD=1; fi ;;
            *) bl_act="nothing to build (interpreted); fingerprint $bl_s" ;;
        esac
        printf '  %-8s %s\n' "$bl_c" "$bl_act"
    done
    bl_src_stats
    case "$BL_SRC_CHANGED" in unknown) bl_sct="unknown (no earlier record of a build)" ;; *) bl_sct="$BL_SRC_CHANGED file(s) since the last recorded build" ;; esac
    printf '  %-8s %s source file(s): rust %s, python %s, typescript %s\n' sources "$BL_SRC_ALL" "$BL_SRC_RUST" "$BL_SRC_PY" "$BL_SRC_TS"
    printf '  %-8s %s\n' changed "$bl_sct"
}
bl_build() { # runs the plan; the fingerprint is stored only after a successful build
    bl_build_plan
    [ "$BL_NEED_RUST_BUILD" = 1 ] || { nx_ok "nothing needs building"; bl_stamp_all; [ -r "$(bl_meta_file)" ] || bl_build_meta_write; return 0; }
    command -v cargo >/dev/null 2>&1 || { nx_warn "the Rust component needs a build but cargo is not available (see: doctor)"; return 1; }
    bl_attempt_stage build
    nx_say "building the Nexdra core (cargo build --release -p nexdra-host) ..."
    bl_bl="$(bl_pdir)/logs/build-$(bl_now).log"
    cd "$BL_PROJECT_ROOT" 2>/dev/null || { nx_warn "cannot enter $BL_PROJECT_ROOT"; return 1; }
    BL_BOARD_PKG=nexdra-host BL_BOARD_DEFER=1 bl_cargo_monitored "$bl_bl" cargo build --release -p nexdra-host -v; bl_brc=$?
    cd "$OLDPWD" 2>/dev/null || true
    [ "$bl_brc" = 0 ] || return "$bl_brc"
    # Cargo's success is not the end: the binary must exist and run before the build counts (and before 100% is shown).
    bl_host_built || { bl_board_final FAILED; nx_warn "cargo reported success but $(bl_target_dir)/release/nexdra-host does not exist"; return 1; }
    [ -n "$(bl_host_version)" ] || { bl_board_final FAILED; nx_warn "the build finished but the compiled host does not run (it did not report a version); it is NOT recorded as a good build"; return 1; }
    bl_board_final SUCCEEDED
    nx_ok "build succeeded in $bl_mstat"
    bl_fpc_clear
    bl_build_meta_write || nx_warn "could not record the build metadata"
    bl_stamp_all; return 0
}
bl_stamp_all() {
    for bl_c in rust python ts; do
        bl_fp=$(bl_fingerprint "$bl_c") || continue
        bl_kv_write "$(bl_fp_file "$bl_c")" "component=$bl_c" "fingerprint=$bl_fp" "recorded=$(bl_now)" || nx_warn "could not record the $bl_c fingerprint"
    done
    bl_src_record
}

# ---------------------------------------------------------------- Test Manager
# Scope quick: the components whose sources changed (or never verified); full: everything. Never run implicitly on start.
bl_test() { # scope
    bl_scope=${1:-quick}; bl_fail=0; bl_ran=0
    nx_say "Test plan (scope: $bl_scope)"
    bl_attempt_stage test
    for bl_c in rust python ts; do
        bl_s=$(bl_component_status "$bl_c")
        if [ "$bl_scope" = quick ] && [ "$bl_s" = unchanged ]; then printf '  %-8s skip (unchanged since last verified build)\n' "$bl_c"; continue; fi
        case "$bl_c" in
            rust) command -v cargo >/dev/null 2>&1 || { nx_warn "rust tests need cargo: not available, so they did not run"; bl_fail=1; continue; }
                  nx_say "  rust     cargo test --workspace"; ( cd "$BL_PROJECT_ROOT" && cargo test --workspace ) >"$(bl_pdir)/logs/test-rust.log" 2>&1 && nx_ok "rust tests passed" || { nx_warn "rust tests FAILED (log: $(bl_pdir)/logs/test-rust.log)"; bl_fail=1; } ;;
            python) command -v python3 >/dev/null 2>&1 || { nx_warn "python tests need python3: not available"; bl_fail=1; continue; }
                  nx_say "  python   unittest"; ( cd "$BL_PROJECT_ROOT/intelligence" && PYTHONPATH=. python3 -m unittest discover -s tests -t . ) >"$(bl_pdir)/logs/test-python.log" 2>&1 && nx_ok "python tests passed" || { nx_warn "python tests FAILED (log: $(bl_pdir)/logs/test-python.log)"; bl_fail=1; } ;;
            ts) command -v node >/dev/null 2>&1 || { nx_warn "cli tests need node: not available"; bl_fail=1; continue; }
                  nx_say "  cli      node --test"; ( cd "$BL_PROJECT_ROOT" && node --test interfaces/cli_typescript/test/cli.test.ts interfaces/cli_typescript/test/repl.test.ts ) >"$(bl_pdir)/logs/test-cli.log" 2>&1 && nx_ok "cli tests passed" || { nx_warn "cli tests FAILED (log: $(bl_pdir)/logs/test-cli.log)"; bl_fail=1; } ;;
        esac
        bl_ran=$((bl_ran + 1))
    done
    [ "$bl_fail" = 0 ] || { nx_warn "tests failed or could not run: a build is not reported as healthy"; return 1; }
    nx_ok "$bl_ran component(s) tested"
    return 0
}

# ---------------------------------------------------------------- starting Nexdra
bl_runtime_run() { # runs the runtime in the foreground with the instance contract in its environment
    if [ -n "${NEXDRA_RUNTIME:-}" ]; then "$NEXDRA_RUNTIME" "$@"; else node "$BL_PROJECT_ROOT/interfaces/cli_typescript/nexdra.ts" "$@"; fi
}
bl_host_path() { if [ -x "$(bl_host_exe)" ]; then bl_host_exe; fi; }

# bl_inst_reported_healthy ID: the runtime's own record says health=healthy (shape and identity validated; liveness is not
# required here because a runtime that reported healthy and then ended is still a start that worked).
bl_inst_reported_healthy() {
    bl_hr="$(bl_inst_root)/$1/instance.rec"
    [ -r "$bl_hr" ] || return 1
    nx_kv_strict "$bl_hr" "$BL_REC_KEYS" >/dev/null || return 1
    [ "$(bl_get "$bl_hr" protocol)" = "$BL_PROTOCOL" ] && [ "$(bl_get "$bl_hr" instance_id)" = "$1" ] && [ "$(bl_get "$bl_hr" project_id)" = "$BL_PROJECT_ID" ] || return 1
    BL_I_VERSION=$(bl_get "$bl_hr" version)
    bl_hs=$(bl_get "$bl_hr" healthy_since)
    case "$bl_hs" in ''|*[!0-9]*) return 1 ;; esac   # `-` (never healthy) and anything else non-numeric do not count
}
bl_mark_healthy() { # idempotent: the first call records success and the known-good state
    [ "$(bl_get "$BL_ATTEMPT_FILE" state)" = incomplete ] || return 0
    bl_attempt_success && bl_lkg_record "$(bl_host_path)"
}
# bl_watch ID: a background poller. It marks the attempt successful as soon as the runtime itself reports healthy, so a
# runtime killed later still leaves an honest history. A finished build or a live process proves nothing by itself.
bl_watch() {
    bl_wt0=$(bl_now); bl_wmax=$(bl_setting health_timeout 60)
    while :; do
        if bl_inst_reported_healthy "$1"; then bl_mark_healthy; return 0; fi
        [ $(( $(bl_now) - bl_wt0 )) -lt "$bl_wmax" ] || return 1
        sleep "$BL_SLEEP"
    done
}

# ---------------------------------------------------------------- startup timing (no secrets; local file only)
bl_ms() { # milliseconds since the epoch; whole seconds x1000 where the date tool has no sub-second field
    bl_m=$(date +%s%N 2>/dev/null)
    case "$bl_m" in ''|*[!0-9]*) printf '%s000' "$(date +%s)" ;; *) printf '%s' "$((bl_m / 1000000))" ;; esac
}
bl_timing_record() { # env_start state_done before_launch
    bl_tf="$(bl_pdir)/startup-timing.jsonl"
    printf '{"env_state_ms":%s,"launch_prep_ms":%s,"total_ms":%s}\n' "$(( $2 - $1 ))" "$(( $3 - $2 ))" "$(( $3 - $1 ))" >>"$bl_tf" 2>/dev/null || return 0
    # keep the last 200 records
    bl_n=$(wc -l <"$bl_tf" 2>/dev/null | tr -d ' ')
    [ "${bl_n:-0}" -le 400 ] || { tail -n 200 "$bl_tf" >"$bl_tf.tmp" 2>/dev/null && mv "$bl_tf.tmp" "$bl_tf"; }
}
bl_cmd_startup_report() {
    bl_tf="$(bl_pdir)/startup-timing.jsonl"
    [ -s "$bl_tf" ] || { nx_say "no startup timings recorded yet (they are recorded on each start)"; return 0; }
    sed -n 's/.*"total_ms":\([0-9]*\).*/\1/p' "$bl_tf" | sort -n | awk '{a[NR]=$1} END{
        p95=int(NR*0.95); if (p95 < NR*0.95) p95++; if (p95 < 1) p95=1; if (p95 > NR) p95=NR
        printf "launch-preparation time (to the moment the runtime is handed the terminal), %d start(s)\n", NR
        printf "  p50 %d ms, p95 %d ms, max %d ms\n", a[int((NR+1)/2)], a[p95], a[NR]
        print "  This measures this machine only; it excludes the runtime'"'"'s own startup."}'
}
