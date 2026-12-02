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
# Shows a build as it happens, from Cargo's actual output only (no invented percentages): the latest build event, the
# state, elapsed time, warning and error counts, and where the log is. Cargo's own exit status is what decides the result;
# the output is always saved to the log, with or without a terminal. Ctrl-C stops Cargo and is reported as an interruption.
bl_fmt_elapsed() { printf '%d:%02d' $(($1 / 60)) $(($1 % 60)); }
bl_build_filter() { # stdin: cargo output. Uses bl_mlog (log), bl_mt0 (start), bl_mtty (1 on a live terminal)
    trap '' INT # keep reading until Cargo's output ends, so the log and the summary are complete
    bl_mw=0; bl_me=0; bl_ml="starting cargo"; bl_mshown=0
    while IFS= read -r bl_mln; do
        printf '%s\n' "$bl_mln" >>"$bl_mlog"
        bl_mkind=
        case "$bl_mln" in
            *Compiling*|*Checking*|*Downloading*|*Downloaded*|*Updating*|*Locking*|*Finished*|*Blocking*|*Fresh*) bl_ml=$(printf '%s' "$bl_mln" | sed 's/^[[:space:]]*//'); bl_mkind=event ;;
            warning:*generated*|warning:*"build failed"*) ;;
            warning:*) bl_mw=$((bl_mw + 1)); bl_mkind=problem ;;
            error:*"could not compile"*|error:*"aborting due to"*) bl_ml=$(printf '%s' "$bl_mln" | sed 's/^[[:space:]]*//'); bl_mkind=event ;;
            error*) bl_me=$((bl_me + 1)); bl_mkind=problem ;;
        esac
        [ -n "$bl_mkind" ] || continue
        bl_mnow=$(date +%s); bl_mel=$((bl_mnow - bl_mt0))
        if [ "$bl_mtty" = 1 ]; then
            [ "$bl_mkind" != problem ] || printf '\r\033[K  %s\n' "$(nx_shorten "$(printf '%s' "$bl_mln" | nx_redact)" $((NX_COLS - 4)))"
            printf '\r\033[K  [%s] %s | warn %s err %s' "$(bl_fmt_elapsed "$bl_mel")" "$(nx_shorten "$(printf '%s' "$bl_ml" | nx_redact)" $((NX_COLS - 30)))" "$bl_mw" "$bl_me"
        else
            # No terminal: problems at once, and the latest event at most every 10 seconds (the log has everything).
            [ "$bl_mkind" != problem ] || printf '  %s\n' "$(nx_shorten "$(printf '%s' "$bl_mln" | nx_redact)" $((NX_COLS - 4)))"
            if [ $((bl_mnow - bl_mshown)) -ge 10 ]; then printf '  [%s] %s | warn %s err %s\n' "$(bl_fmt_elapsed "$bl_mel")" "$(nx_shorten "$(printf '%s' "$bl_ml" | nx_redact)" $((NX_COLS - 30)))" "$bl_mw" "$bl_me"; bl_mshown=$bl_mnow; fi
        fi
    done
    [ "$bl_mtty" != 1 ] || printf '\r\033[K'
    printf 'warnings=%s\nerrors=%s\nlast=%s\n' "$bl_mw" "$bl_me" "$bl_ml" >"$bl_mlog.summary"
}
# bl_cargo_monitored LOG COMMAND...  : returns Cargo's exit status (130 for an interruption); never hides it
bl_cargo_monitored() {
    bl_mlog=$1; shift
    : >"$bl_mlog"; rm -f "$bl_mlog.status" "$bl_mlog.summary"
    bl_mt0=$(date +%s); bl_mtty=0
    if [ -t 1 ] && [ "${TERM:-dumb}" != dumb ] && [ -z "${NEXDRA_NO_LIVE:-}" ]; then bl_mtty=1; fi
    nx_kv "build log" "$bl_mlog"
    ( "$@" 2>&1; echo $? >"$bl_mlog.status" ) | bl_build_filter
    # No status file means the build's own process was killed (Ctrl-C or a signal to the whole group) before Cargo finished.
    bl_mrc=$(cat "$bl_mlog.status" 2>/dev/null); case "$bl_mrc" in ''|*[!0-9]*) bl_mrc=130 ;; esac
    bl_mel=$(( $(date +%s) - bl_mt0 ))
    bl_msw=$(sed -n 's/^warnings=//p' "$bl_mlog.summary" 2>/dev/null); bl_mse=$(sed -n 's/^errors=//p' "$bl_mlog.summary" 2>/dev/null)
    bl_mstat="$(bl_fmt_elapsed "$bl_mel"), ${bl_msw:-0} warning(s), ${bl_mse:-0} error(s)"
    if [ "$bl_mrc" = 0 ]; then nx_ok "build succeeded in $bl_mstat"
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
        rust) ( cd "$BL_PROJECT_ROOT" && find Cargo.toml Cargo.lock kernel capabilities host orchestration platform runtime protocols \( -name '*.rs' -o -name Cargo.toml \) -type f ! -path '*/target/*' 2>/dev/null ) ;;
        python) ( cd "$BL_PROJECT_ROOT" && find intelligence -name '*.py' -type f ! -path '*/__pycache__/*' 2>/dev/null ) ;;
        ts) ( cd "$BL_PROJECT_ROOT" && find interfaces/cli_typescript -name '*.ts' -type f ! -path '*/test/*' 2>/dev/null ) ;;
    esac
}
bl_fingerprint() { # component -> hex, or nothing when it cannot be computed
    [ "$NX_HASH_TOOL" != none ] || return 1
    bl_fl=$(bl_comp_sources "$1" | LC_ALL=C sort)
    [ -n "$bl_fl" ] || return 1
    bl_fh=$(printf '%s\n' "$bl_fl" | while IFS= read -r bl_ff; do printf '%s  %s\n' "$(nx_sha256 "$BL_PROJECT_ROOT/$bl_ff")" "$bl_ff"; done | nx_sha256_stdin)
    printf '%s' "$bl_fh"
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
    elif [ "$NX_HASH_TOOL" != none ] && [ "$(bl_get "$bl_mf" sha256)" != "$(nx_sha256 "$bl_hp")" ]; then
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
}
bl_build() { # runs the plan; the fingerprint is stored only after a successful build
    bl_build_plan
    [ "$BL_NEED_RUST_BUILD" = 1 ] || { nx_ok "nothing needs building"; bl_stamp_all; [ -r "$(bl_meta_file)" ] || bl_build_meta_write; return 0; }
    command -v cargo >/dev/null 2>&1 || { nx_warn "the Rust component needs a build but cargo is not available (see: doctor)"; return 1; }
    bl_attempt_stage build
    nx_say "building the Nexdra core (cargo build --release -p nexdra-host) ..."
    bl_bl="$(bl_pdir)/logs/build-$(bl_now).log"
    cd "$BL_PROJECT_ROOT" 2>/dev/null || { nx_warn "cannot enter $BL_PROJECT_ROOT"; return 1; }
    bl_cargo_monitored "$bl_bl" cargo build --release -p nexdra-host; bl_brc=$?
    cd "$OLDPWD" 2>/dev/null || true
    [ "$bl_brc" = 0 ] || return "$bl_brc"
    bl_host_built || { nx_warn "cargo reported success but $(bl_target_dir)/release/nexdra-host does not exist"; return 1; }
    [ -n "$(bl_host_version)" ] || { nx_warn "the build finished but the compiled host does not run (it did not report a version); it is NOT recorded as a good build"; return 1; }
    bl_build_meta_write || nx_warn "could not record the build metadata"
    bl_stamp_all; return 0
}
bl_stamp_all() {
    for bl_c in rust python ts; do
        bl_fp=$(bl_fingerprint "$bl_c") || continue
        bl_kv_write "$(bl_fp_file "$bl_c")" "component=$bl_c" "fingerprint=$bl_fp" "recorded=$(bl_now)" || nx_warn "could not record the $bl_c fingerprint"
    done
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
