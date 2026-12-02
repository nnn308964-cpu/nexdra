#!/bin/sh
# A stand-in Nexdra runtime that speaks the integration protocol v1, for tests only (never shipped in files.sha256).
# FAKE_MODE: healthy (default) | never-healthy | crash-early | no-protocol | ignore-shutdown | slow-health
# Stays alive until it is asked to shut down (or FAKE_LIFETIME seconds pass).
mode=${FAKE_MODE:-healthy}
[ "$mode" != no-protocol ] || { echo "fake runtime (no protocol) args: $*"; exit 0; }
ctl=$NEXDRA_BOOT_CONTROL_DIR; id=$NEXDRA_BOOT_INSTANCE_ID; pj=$NEXDRA_BOOT_PROJECT_ID
rec=$ctl/instance.rec
now() { date +%s; }
write() { # health healthy_since state caps (a test can narrow the capabilities by writing $ctl/caps.override)
    [ ! -f "$ctl/caps.override" ] || set -- "$1" "$2" "$3" "$(cat "$ctl/caps.override")"
    printf 'protocol=1\ninstance_id=%s\nproject_id=%s\npid=%s\nstarted=%s\nheartbeat=%s\nhealth=%s\nhealthy_since=%s\nstate=%s\nversion=fake-1\ncapabilities=%s\n' \
        "$id" "$pj" "$$" "$started" "$(now)" "$1" "$2" "$3" "$4" > "$rec.tmp" && mv "$rec.tmp" "$rec"
}
started=$(now); caps=health,shutdown,service_info,drain,maintenance,attach
echo "fake runtime started args: $*"
case $mode in
    crash-early) write starting - running "$caps"; exit 3 ;;
    never-healthy) write starting - running "$caps" ;;
    slow-health) write starting - running "$caps"; sleep 2; write healthy "$(now)" running "$caps" ;;
    *) write healthy "$(now)" running "$caps" ;;
esac
hs=-; [ "$mode" = never-healthy ] || hs=$(now); [ "$mode" != slow-health ] || hs=$(now)
n=0; max=${FAKE_LIFETIME:-30}
while [ "$n" -lt $((max * 10)) ]; do
    for r in "$ctl"/requests/*.req; do
        [ -f "$r" ] || continue
        rid=$(sed -n 's/^request_id=//p' "$r"); ty=$(sed -n 's/^type=//p' "$r"); rm -f "$r"
        resp=$ctl/responses/$rid.res
        case $ty in
            shutdown)
                printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=shutting down\n' "$rid" "$id" > "$resp"
                [ "$mode" = ignore-shutdown ] && continue
                write healthy "$hs" stopping "$caps"; exit 0 ;;
            drain) cur=draining; write healthy "$hs" draining "$caps"; printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=draining\n' "$rid" "$id" > "$resp" ;;
            resume) cur=running; write healthy "$hs" running "$caps"; printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=accepting again\n' "$rid" "$id" > "$resp" ;;
            maintenance_enter) cur=maintenance; write healthy "$hs" maintenance "$caps"; printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=maintenance\n' "$rid" "$id" > "$resp" ;;
            maintenance_exit) cur=running; write healthy "$hs" running "$caps"; printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=maintenance ended\n' "$rid" "$id" > "$resp" ;;
            attach) printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=pid=%s; terminal=fake\n' "$rid" "$id" "$$" > "$resp" ;;
            health) printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=ok\ncode=OK\nmessage=healthy\n' "$rid" "$id" > "$resp" ;;
            *) printf 'protocol=1\nrequest_id=%s\ninstance_id=%s\nstatus=failed\ncode=BL-RT-UNSUPPORTED\nmessage=request type not supported\n' "$rid" "$id" > "$resp" ;;
        esac
    done
    [ $((n % 10)) -ne 0 ] || { hh=healthy; [ "$mode" != never-healthy ] || hh=starting; write "$hh" "$hs" "${cur:-running}" "$caps"; }
    sleep 0.1; n=$((n + 1))
done
