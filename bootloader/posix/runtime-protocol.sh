# Bootloader side of the Nexdra integration contract v1 (docs/contracts/bootloader-runtime-protocol.v1.md).
# Transport: files in a per-instance directory owned by the user (mode 700). There are no sockets in sh or PowerShell, so
# a request is a file, a response is a file, and nothing is believed until the runtime has written its answer.
BL_PROTOCOL=1
BL_REC_KEYS='protocol instance_id project_id pid started heartbeat health healthy_since state version capabilities'
BL_SLEEP=1
sleep 0.1 2>/dev/null && BL_SLEEP=0.1

bl_inst_root() { printf '%s/instances' "$(bl_pdir)"; }

# bl_inst_validate ID: 0 valid and live; 1 invalid/foreign; 2 stale (process gone or heartbeat too old). Sets BL_I_* values.
bl_inst_validate() {
    bl_ir="$(bl_inst_root)/$1/instance.rec"
    [ -r "$bl_ir" ] || return 1
    bl_why=$(nx_kv_strict "$bl_ir" "$BL_REC_KEYS") || return 1
    [ "$(bl_get "$bl_ir" protocol)" = "$BL_PROTOCOL" ] || return 1
    [ "$(bl_get "$bl_ir" instance_id)" = "$1" ] || return 1
    [ "$(bl_get "$bl_ir" project_id)" = "$BL_PROJECT_ID" ] || return 1
    BL_I_PID=$(bl_get "$bl_ir" pid); BL_I_HEALTH=$(bl_get "$bl_ir" health); BL_I_STATE=$(bl_get "$bl_ir" state)
    BL_I_CAPS=$(bl_get "$bl_ir" capabilities); BL_I_VERSION=$(bl_get "$bl_ir" version)
    bl_hb=$(bl_get "$bl_ir" heartbeat); case "$bl_hb" in ''|*[!0-9]*) return 1 ;; esac
    bl_pid_alive "$BL_I_PID" || return 2
    [ $(( $(bl_now) - bl_hb )) -le "$(bl_setting heartbeat_timeout 15)" ] || return 2
    return 0
}
bl_inst_ids() { for bl_d in "$(bl_inst_root)"/*/; do [ -d "$bl_d" ] && basename "$bl_d"; done; }
bl_has_cap() { case ",$BL_I_CAPS," in *",$1,"*) return 0 ;; esac; return 1; }

# bl_inst_request ID TYPE [TIMEOUT]: sends one request and returns the runtime's own answer in BL_R_STATUS/BL_R_CODE/BL_R_MESSAGE.
# Returns 0 only for status=ok. A timeout is reported as such: it is neither success nor proof of failure.
bl_inst_request() {
    bl_id=$1; bl_type=$2; bl_to=${3:-$(bl_setting request_timeout 10)}
    BL_R_STATUS=; BL_R_CODE=; BL_R_MESSAGE=
    bl_dir="$(bl_inst_root)/$bl_id"
    bl_req="$(bl_now)-$$-$bl_type"
    mkdir -p "$bl_dir/requests" "$bl_dir/responses" 2>/dev/null || { BL_R_STATUS=failed; BL_R_CODE=BL-CTL-1; BL_R_MESSAGE="control directory unavailable"; return 1; }
    bl_kv_write "$bl_dir/requests/$bl_req.req" "protocol=$BL_PROTOCOL" "request_id=$bl_req" "type=$bl_type" "instance_id=$bl_id" "created=$(bl_now)" ||
        { BL_R_STATUS=failed; BL_R_CODE=BL-CTL-2; BL_R_MESSAGE="cannot write the request"; return 1; }
    bl_t0=$(bl_now)
    while :; do
        bl_rf="$bl_dir/responses/$bl_req.res"
        if [ -r "$bl_rf" ]; then
            if [ "$(bl_get "$bl_rf" request_id)" != "$bl_req" ] || [ "$(bl_get "$bl_rf" instance_id)" != "$bl_id" ] || [ "$(bl_get "$bl_rf" protocol)" != "$BL_PROTOCOL" ]; then
                BL_R_STATUS=failed; BL_R_CODE=BL-CTL-3; BL_R_MESSAGE="the answer does not match the request"; return 1
            fi
            BL_R_STATUS=$(bl_get "$bl_rf" status); BL_R_CODE=$(bl_get "$bl_rf" code); BL_R_MESSAGE=$(bl_get "$bl_rf" message)
            BL_R_FILE=$bl_rf
            [ "$BL_R_STATUS" = ok ]; return $?
        fi
        bl_pid_alive "$(bl_get "$bl_dir/instance.rec" pid)" || { BL_R_STATUS=failed; BL_R_CODE=BL-CTL-4; BL_R_MESSAGE="the instance ended before answering"; return 1; }
        [ $(( $(bl_now) - bl_t0 )) -lt "$bl_to" ] || { BL_R_STATUS=timeout; BL_R_CODE=BL-CTL-5; BL_R_MESSAGE="no answer within ${bl_to}s (the request may still be pending)"; return 1; }
        sleep "$BL_SLEEP"
    done
}

# bl_inst_stop ID: graceful shutdown requested and verified: success only when the process is really gone.
bl_inst_stop() {
    bl_validate_ok=0; bl_inst_validate "$1"; bl_vr=$?
    [ "$bl_vr" = 0 ] || { BL_R_MESSAGE="instance $1 is not a live, valid instance of this project"; return 1; }
    bl_has_cap shutdown || { BL_R_MESSAGE="this Nexdra runtime does not support graceful shutdown requests (capability 'shutdown' not published)"; return 3; }
    bl_sp=$BL_I_PID
    bl_inst_request "$1" shutdown || return 1
    bl_t0=$(bl_now)
    while bl_pid_alive "$bl_sp"; do
        [ $(( $(bl_now) - bl_t0 )) -lt "$(bl_setting shutdown_timeout 20)" ] || { BL_R_MESSAGE="the runtime acknowledged shutdown but process $bl_sp is still running; it was not killed"; return 2; }
        sleep "$BL_SLEEP"
    done
    return 0
}
