# Bootloader state manager (POSIX): per-project state, atomic writes, locks, boot-attempt records, last-known-good.
# Data files are strict key=value (never executed). Layout under <state-dir>/projects/<project_id>/ :
#   boot.state  attempts/<id>.attempt  lock/  instances/<instance>/  fingerprints/  lkg/  logs/

BL_STATE_VERSION=1

bl_pdir() { printf '%s/projects/%s' "$NX_STATE_DIR" "$BL_PROJECT_ID"; }
bl_state_init() {
    mkdir -p "$(bl_pdir)/attempts" "$(bl_pdir)/instances" "$(bl_pdir)/fingerprints" "$(bl_pdir)/logs" "$(bl_pdir)/lkg" 2>/dev/null || return 1
    chmod 700 "$NX_STATE_DIR" "$NX_STATE_DIR/projects" "$(bl_pdir)" "$(bl_pdir)/instances" 2>/dev/null
    return 0
}
bl_now() { date +%s 2>/dev/null || echo 0; }

# bl_kv_write FILE key=value... : the whole file or nothing (atomic), values restricted to one safe line.
bl_kv_write() {
    bl_kf=$1; shift
    for bl_kv in "$@"; do
        case "$bl_kv" in *"$NX_NL"*|*"$NX_CR"*) return 1 ;; esac
    done
    { for bl_kv in "$@"; do printf '%s\n' "$bl_kv"; done; } | nx_write_atomic "$bl_kf"
}
# bl_kv_set FILE KEY VALUE : change one key, keep the rest (read all pairs, rewrite atomically).
bl_kv_set() {
    bl_sf=$1; bl_sk=$2; bl_sv=$3
    { [ -r "$bl_sf" ] && grep -v "^$bl_sk=" "$bl_sf"; printf '%s=%s\n' "$bl_sk" "$bl_sv"; } 2>/dev/null | nx_write_atomic "$bl_sf"
}
bl_get() { nx_kv_get "$1" "$2" 2>/dev/null; }

# ---- settings (thresholds are configuration, not code)
bl_setting() { # KEY DEFAULT
    bl_sv=
    [ -r "$NX_STATE_DIR/bootloader.settings" ] && bl_sv=$(bl_get "$NX_STATE_DIR/bootloader.settings" "$1")
    case "$bl_sv" in ''|*[!0-9]*) bl_sv=$2 ;; esac
    printf '%s' "$bl_sv"
}

# ---- locks: mkdir is atomic; the owner file names the process so a stale lock can be validated, never guessed.
bl_lock_dir() { printf '%s/lock' "$(bl_pdir)"; }
bl_pid_alive() { case "$1" in ''|*[!0-9]*) return 1 ;; esac; kill -0 "$1" 2>/dev/null; }
bl_lock() { # OPERATION -> 0 acquired; 1 held by a live owner; 2 stale lock that must be removed explicitly
    bl_ld=$(bl_lock_dir)
    if mkdir "$bl_ld" 2>/dev/null; then
        bl_kv_write "$bl_ld/owner" "project_id=$BL_PROJECT_ID" "pid=$$" "operation=$1" "created=$(bl_now)" "host=$(hostname 2>/dev/null || echo unknown)" || { rmdir "$bl_ld" 2>/dev/null; return 1; }
        BL_HAVE_LOCK=1; return 0
    fi
    BL_LOCK_OWNER=$(bl_get "$bl_ld/owner" pid); BL_LOCK_OP=$(bl_get "$bl_ld/owner" operation)
    bl_lh=$(bl_get "$bl_ld/owner" host)
    if [ -n "$BL_LOCK_OWNER" ] && [ "$bl_lh" = "$(hostname 2>/dev/null || echo unknown)" ] && ! bl_pid_alive "$BL_LOCK_OWNER"; then return 2; fi
    return 1
}
bl_unlock() { # only a lock this process created
    [ "${BL_HAVE_LOCK:-0}" = 1 ] || return 0
    [ "$(bl_get "$(bl_lock_dir)/owner" pid)" = "$$" ] || return 0
    rm -f "$(bl_lock_dir)/owner" 2>/dev/null; rmdir "$(bl_lock_dir)" 2>/dev/null; BL_HAVE_LOCK=0
}
# the owner is dead on this host: remove only after that was verified, and only on request
bl_lock_break_stale() {
    bl_lock; bl_r=$?
    case $bl_r in 0) return 0 ;; 2) rm -f "$(bl_lock_dir)/owner"; rmdir "$(bl_lock_dir)" 2>/dev/null; bl_lock ;; *) return 1 ;; esac
}

# ---- boot state and attempts
bl_state_file() { printf '%s/boot.state' "$(bl_pdir)"; }
bl_failures() { bl_f=$(bl_get "$(bl_state_file)" consecutive_failures); case "$bl_f" in ''|*[!0-9]*) bl_f=0 ;; esac; printf '%s' "$bl_f"; }
bl_state_write() { # failures last_result last_success
    bl_kv_write "$(bl_state_file)" "format_version=$BL_STATE_VERSION" "project_id=$BL_PROJECT_ID" "consecutive_failures=$1" "last_result=$2" "last_success=$3" "updated=$(bl_now)"
}
bl_state_corrupt() { [ -f "$(bl_state_file)" ] && ! nx_kv_strict "$(bl_state_file)" 'format_version project_id consecutive_failures last_result last_success updated' >/dev/null; }

# Attempts that never reached success or failure (the process was killed, the power went) count as failures once.
bl_reap_attempts() {
    bl_fl=$(bl_failures); bl_reaped=0
    for bl_a in "$(bl_pdir)"/attempts/*.attempt; do
        [ -f "$bl_a" ] || continue
        [ "$(bl_get "$bl_a" state)" = incomplete ] || continue
        bl_pid_alive "$(bl_get "$bl_a" pid)" && continue
        bl_kv_set "$bl_a" state abandoned; bl_kv_set "$bl_a" failure_stage "$(bl_get "$bl_a" stage)"
        bl_fl=$((bl_fl + 1)); bl_reaped=$((bl_reaped + 1))
        nx_log attempt_abandoned "$(basename "$bl_a")"
    done
    if [ "$bl_reaped" -gt 0 ]; then bl_state_write "$bl_fl" abandoned "$(bl_get "$(bl_state_file)" last_success)"; fi
    return 0
}
bl_attempt_begin() {
    BL_ATTEMPT=$(bl_now)-$$
    BL_ATTEMPT_FILE=$(bl_pdir)/attempts/$BL_ATTEMPT.attempt
    bl_kv_write "$BL_ATTEMPT_FILE" "attempt=$BL_ATTEMPT" "project_id=$BL_PROJECT_ID" "state=incomplete" "stage=started" "pid=$$" "started=$(bl_now)" "implementation=posix-sh" "environment=$NX_ENV" "log=$NX_LOG_FILE"
}
bl_attempt_stage() { [ -z "${BL_ATTEMPT_FILE:-}" ] || bl_kv_set "$BL_ATTEMPT_FILE" stage "$1"; nx_log stage "$1"; }
bl_attempt_success() {
    [ -n "${BL_ATTEMPT_FILE:-}" ] || return 0
    [ "$(bl_get "$BL_ATTEMPT_FILE" state)" = incomplete ] || return 0
    bl_kv_set "$BL_ATTEMPT_FILE" state success; bl_kv_set "$BL_ATTEMPT_FILE" finished "$(bl_now)"
    bl_state_write 0 success "$(bl_now)"
}
bl_attempt_failure() { # STAGE ERROR
    [ -n "${BL_ATTEMPT_FILE:-}" ] || return 0
    [ "$(bl_get "$BL_ATTEMPT_FILE" state)" = incomplete ] || return 0
    bl_kv_set "$BL_ATTEMPT_FILE" state failed; bl_kv_set "$BL_ATTEMPT_FILE" failure_stage "$1"; bl_kv_set "$BL_ATTEMPT_FILE" error "$(printf '%s' "$2" | tr '\n' ' ' | nx_redact)"
    bl_kv_set "$BL_ATTEMPT_FILE" finished "$(bl_now)"
    bl_state_write $(( $(bl_failures) + 1 )) failed "$(bl_get "$(bl_state_file)" last_success)"
}
bl_last_attempt() { ls -1 "$(bl_pdir)/attempts" 2>/dev/null | sort | tail -n 1; }

# ---- last known-good: only a verified healthy runtime qualifies; the host binary is kept so recovery has real material
bl_lkg_file() { printf '%s/lkg/lkg.state' "$(bl_pdir)"; }
bl_lkg_record() { # HOST_BINARY_PATH_OR_EMPTY
    bl_lb=$1; bl_lh=-
    if [ -n "$bl_lb" ] && [ -f "$bl_lb" ]; then
        cp "$bl_lb" "$(bl_pdir)/lkg/nexdra-host.tmp" 2>/dev/null && bl_lh=$(nx_sha256 "$(bl_pdir)/lkg/nexdra-host.tmp") &&
            mv -f "$(bl_pdir)/lkg/nexdra-host.tmp" "$(bl_pdir)/lkg/nexdra-host" 2>/dev/null || { rm -f "$(bl_pdir)/lkg/nexdra-host.tmp"; bl_lh=-; }
    fi
    bl_kv_write "$(bl_lkg_file)" "format_version=1" "project_id=$BL_PROJECT_ID" "version=$BL_VERSION" "attempt=$BL_ATTEMPT" "verified=$(bl_now)" \
        "health=healthy" "host_sha256=${bl_lh:--}" "source_fingerprint=$(bl_get "$(bl_pdir)/fingerprints/rust.fp" fingerprint)" "runtime=${BL_RUNTIME_NOTE:-runtime health report}"
}
