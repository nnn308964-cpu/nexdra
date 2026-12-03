# Nexdra Universal Bootstrap (POSIX sh): diagnostics, messages (English/Arabic), error codes, logging.
# Sourced by main.sh after the distribution check. Plain POSIX sh: no `local`, no arrays, no `eval`, no [[ ]].

NX_BOOTSTRAP_PROTOCOL=1
NX_VERSION_FILE_NAME=VERSION

# ---------------------------------------------------------------- error codes (identical in every implementation)
# exit status = 64 + number, so a caller can tell a Bootstrap failure from an ordinary program exit.
nx_code_number() {
    case "$1" in
        BOOT-001) echo 1 ;; BOOT-002) echo 2 ;; BOOT-003) echo 3 ;; BOOT-004) echo 4 ;; BOOT-005) echo 5 ;;
        BOOT-006) echo 6 ;; BOOT-007) echo 7 ;; BOOT-008) echo 8 ;; BOOT-009) echo 9 ;; BOOT-010) echo 10 ;;
        BOOT-011) echo 11 ;; BOOT-012) echo 12 ;; BOOT-013) echo 13 ;; BOOT-014) echo 14 ;; BOOT-015) echo 15 ;;
        *) echo 0 ;;
    esac
}
nx_code_exit() { echo $((64 + $(nx_code_number "$1"))); }

# ---------------------------------------------------------------- language
nx_pick_lang() {
    # explicit argument > NEXDRA_LANG > saved setting > locale; anything unknown is English
    nx_l=$1
    [ -n "$nx_l" ] || nx_l=${NEXDRA_LANG:-}
    if [ -z "$nx_l" ] && [ -n "${NX_STATE_DIR:-}" ] && [ -r "$NX_STATE_DIR/settings" ]; then
        nx_l=$(nx_kv_get "$NX_STATE_DIR/settings" language 2>/dev/null)
    fi
    if [ -z "$nx_l" ]; then
        case "${LC_ALL:-${LANG:-}}" in ar*|AR*) nx_l=ar ;; *) nx_l=en ;; esac
    fi
    case "$nx_l" in ar|AR|arabic) NX_LANG=ar ;; *) NX_LANG=en ;; esac
}

# nx_msg KEY [args...]: the text for KEY in the current language, arguments substituted for %s.
nx_msg() {
    nx_k=$1; shift
    if [ "${NX_LANG:-en}" = ar ]; then
        case "$nx_k" in
            title_first_run) nx_f='إعداد نكسدرا عند أول تشغيل' ;;
            platform) nx_f='المنصة: %s' ;;
            environment) nx_f='البيئة: %s' ;;
            distribution) nx_f='الحزمة: %s' ;;
            project) nx_f='المشروع: %s' ;;
            verified) nx_f='تم التحقق' ;;
            unverified) nx_f='لم يتم التحقق الكامل' ;;
            identified) nx_f='تم التعرّف عليه' ;;
            not_found) nx_f='غير موجود' ;;
            recommended_mode) nx_f='الوضع الموصى به: %s' ;;
            reason) nx_f='السبب:' ;;
            mode_installed) nx_f='مثبّت' ;;
            mode_portable) nx_f='محمول' ;;
            mode_undecided) nx_f='لم يُحدَّد' ;;
            why_internal) nx_f='الحزمة على تخزين محلي للمستخدم.' ;;
            why_removable) nx_f='الحزمة على وسيط قابل للإزالة.' ;;
            why_unknown) nx_f='تعذّر تحديد نوع التخزين بثقة؛ يُعرض الخياران.' ;;
            why_readonly) nx_f='موقع الحزمة للقراءة فقط.' ;;
            why_limited) nx_f='الحزمة على التخزين المشترك (أو وسيط ممنوع التنفيذ): لا يمكن تشغيل البرامج منه. الملفات المبنية وبياناتك تُحفظ في المجلد الرئيسي؛ يُنصح بوضع التثبيت.' ;;
            bad_choice) nx_f='اكتب 1 أو 2 أو 3 أو 4 (q للإلغاء).' ;;
            opt_install) nx_f='1. تثبيت على هذا الجهاز' ;;
            opt_portable) nx_f='2. التشغيل في الوضع المحمول' ;;
            opt_change) nx_f='3. تغيير موقع المشروع' ;;
            opt_cancel) nx_f='4. إلغاء' ;;
            choose) nx_f='اختر رقماً: ' ;;
            cancelled) nx_f='أُلغي الإعداد. لم يتم تغيير أي شيء.' ;;
            no_prompt_mode) nx_f='تشغيل غير تفاعلي: لا تسجيل دائم. استخدم --mode installed أو --mode portable للموافقة.' ;;
            err_BOOT-001) nx_f='نظام تشغيل غير معروف: %s' ;;
            err_BOOT-002) nx_f='مفسّر متوافق غير متاح: %s' ;;
            err_BOOT-003) nx_f='إصدار مفسّر غير مدعوم: %s' ;;
            err_BOOT-004) nx_f='ملف بيان الحزمة غير صالح: %s' ;;
            err_BOOT-005) nx_f='الحزمة غير مكتملة أو متضررة: %s' ;;
            err_BOOT-006) nx_f='لم يُعثر على مشروع نكسدرا: %s' ;;
            err_BOOT-007) nx_f='تعارض في هوية المشروع: %s' ;;
            err_BOOT-008) nx_f='تخزين غير متاح: %s' ;;
            err_BOOT-009) nx_f='فشلت تهيئة الوضع: %s' ;;
            err_BOOT-010) nx_f='فشل تسجيل الأمر: %s' ;;
            err_BOOT-011) nx_f='المشغّل العام غير متاح: %s' ;;
            err_BOOT-012) nx_f='متطلب تشغيل ناقص: %s' ;;
            err_BOOT-013) nx_f='محمّل الإقلاع الأساسي غير متاح: %s' ;;
            err_BOOT-014) nx_f='مدخل الإنقاذ غير متاح: %s' ;;
            err_BOOT-015) nx_f='إصدار بروتوكول غير مدعوم: %s' ;;
            hint_BOOT-001) nx_f='استخدم المدخل المناسب لنظامك. لن نخمّن.' ;;
            hint_BOOT-002) nx_f='ثبّت الأداة المذكورة بنفسك؛ لا تثبّت نكسدرا شيئاً تلقائياً.' ;;
            hint_BOOT-004) nx_f='أعد استخراج الحزمة من النسخة الأصلية.' ;;
            hint_BOOT-005) nx_f='أعد استخراج الحزمة. يمكن تشغيل مدخل الإنقاذ: %s' ;;
            hint_BOOT-006) nx_f='مرّر --project المسار، أو شغّل من داخل المشروع.' ;;
            hint_BOOT-007) nx_f='اختر المشروع صراحةً بـ --project. لن نختار نيابةً عنك.' ;;
            hint_BOOT-013) nx_f='أعد استخراج الحزمة أو شغّل مدخل الإنقاذ.' ;;
            handoff) nx_f='تسليم التحكم إلى محمّل الإقلاع.' ;;
            rescue_offer) nx_f='يمكنك تشغيل الإنقاذ مباشرةً: %s' ;;
            *) nx_f= ;;
        esac
    else
        case "$nx_k" in
            title_first_run) nx_f='NEXDRA FIRST-RUN SETUP' ;;
            platform) nx_f='Platform: %s' ;;
            environment) nx_f='Environment: %s' ;;
            distribution) nx_f='Distribution: %s' ;;
            project) nx_f='Project: %s' ;;
            verified) nx_f='Verified' ;;
            unverified) nx_f='Not fully verified' ;;
            identified) nx_f='Identified' ;;
            not_found) nx_f='Not found' ;;
            recommended_mode) nx_f='Recommended mode: %s' ;;
            reason) nx_f='Reason:' ;;
            mode_installed) nx_f='Installed' ;;
            mode_portable) nx_f='Portable' ;;
            mode_undecided) nx_f='Undecided' ;;
            why_internal) nx_f='The Nexdra package is located on local user storage.' ;;
            why_removable) nx_f='The Nexdra package is located on removable media.' ;;
            why_unknown) nx_f='The storage type could not be identified with confidence; both modes are shown.' ;;
            why_readonly) nx_f='The package location is read-only.' ;;
            why_limited) nx_f="The package folder is on shared storage (or a noexec mount): programs cannot run from it and it has no file locks. Compiled files and your data go to your home directory instead; Installed mode is recommended." ;;
            bad_choice) nx_f='Please type 1, 2, 3 or 4 (q cancels).' ;;
            opt_install) nx_f='1. Install on this device' ;;
            opt_portable) nx_f='2. Run in Portable Mode' ;;
            opt_change) nx_f='3. Change project location' ;;
            opt_cancel) nx_f='4. Cancel' ;;
            choose) nx_f='Choose a number: ' ;;
            cancelled) nx_f='Setup cancelled. Nothing was changed.' ;;
            no_prompt_mode) nx_f='Non-interactive run: nothing is registered permanently. Use --mode installed or --mode portable to approve.' ;;
            err_BOOT-001) nx_f='Unknown operating system: %s' ;;
            err_BOOT-002) nx_f='Compatible interpreter unavailable: %s' ;;
            err_BOOT-003) nx_f='Unsupported interpreter version: %s' ;;
            err_BOOT-004) nx_f='Invalid distribution manifest: %s' ;;
            err_BOOT-005) nx_f='Incomplete or damaged distribution: %s' ;;
            err_BOOT-006) nx_f='Nexdra project not found: %s' ;;
            err_BOOT-007) nx_f='Project identity conflict: %s' ;;
            err_BOOT-008) nx_f='Storage inaccessible: %s' ;;
            err_BOOT-009) nx_f='Mode initialization failed: %s' ;;
            err_BOOT-010) nx_f='Command registration failed: %s' ;;
            err_BOOT-011) nx_f='Global launcher unavailable: %s' ;;
            err_BOOT-012) nx_f='Runtime prerequisite missing: %s' ;;
            err_BOOT-013) nx_f='Primary Bootloader unavailable: %s' ;;
            err_BOOT-014) nx_f='Rescue entry unavailable: %s' ;;
            err_BOOT-015) nx_f='Unsupported protocol version: %s' ;;
            hint_BOOT-001) nx_f='Use the entry point for your system. Nothing is guessed.' ;;
            hint_BOOT-002) nx_f='Install the named tool yourself; Nexdra never installs anything automatically.' ;;
            hint_BOOT-004) nx_f='Extract the package again from the original archive.' ;;
            hint_BOOT-005) nx_f='Extract the package again. The independent Rescue entry can still be run: %s' ;;
            hint_BOOT-006) nx_f='Pass --project PATH, or run from inside the project.' ;;
            hint_BOOT-007) nx_f='Choose the project explicitly with --project. It is never chosen for you.' ;;
            hint_BOOT-013) nx_f='Extract the package again, or run the Rescue entry.' ;;
            handoff) nx_f='Handing control to the Bootloader.' ;;
            rescue_offer) nx_f='You can run Rescue directly: %s' ;;
            *) nx_f= ;;
        esac
    fi
    [ -n "$nx_f" ] || nx_f=$nx_k
    # shellcheck disable=SC2059
    printf "$nx_f" "$@"
}

# ---------------------------------------------------------------- terminal
nx_init_ui() {
    NX_TTY=0
    if [ -t 0 ] && [ -t 1 ] && [ "${NX_NO_PROMPT:-0}" != 1 ]; then NX_TTY=1; fi
    NX_COLOR=0
    if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-dumb}" != dumb ]; then NX_COLOR=1; fi
    NX_COLS=${COLUMNS:-}
    if [ -z "$NX_COLS" ] && command -v tput >/dev/null 2>&1 && [ -t 1 ]; then NX_COLS=$(tput cols 2>/dev/null); fi
    case "$NX_COLS" in ''|*[!0-9]*) NX_COLS=80 ;; esac
    [ "$NX_COLS" -ge 1 ] || NX_COLS=80   # 0 means the terminal did not say
    [ "$NX_COLS" -ge 20 ] || NX_COLS=20
}

# nx_shorten TEXT: fits TEXT into the terminal width, keeping the end (the part that tells paths apart).
nx_shorten() {
    nx_s=$1; nx_w=${2:-$((NX_COLS - 4))}
    [ "$nx_w" -ge 8 ] || nx_w=8
    if [ ${#nx_s} -le "$nx_w" ]; then printf '%s' "$nx_s"; return; fi
    nx_keep=$((nx_w - 3))
    nx_cut=$(( ${#nx_s} - nx_keep ))
    printf '...%s' "$(printf '%s' "$nx_s" | cut -c "$((nx_cut + 1))-")"
}

# BEGIN GENERATED TOKENS (design/tokens.json; run scripts/gen_tokens.py)
NX_SGR_DIM='2'
NX_SGR_BOLD='1'
NX_SGR_ACCENT='36'
NX_SGR_OK='32'
NX_SGR_WARN='33'
NX_SGR_ERR='31'
NX_SGR_USER='34;1'
NX_SGR_ASSISTANT='36;1'
NX_SGR_INVERSE='7'
NX_LABEL_OK='[OK]'
NX_LABEL_WARN='[WARNING]'
NX_LABEL_FAILED='[FAILED]'
# END GENERATED TOKENS
nx_c() { # nx_c CODE TEXT: colour only as decoration, the label text always carries the meaning
    if [ "$NX_COLOR" = 1 ]; then printf '\033[%sm%s\033[0m' "$1" "$2"; else printf '%s' "$2"; fi
}
nx_say()  { printf '%s\n' "$*"; }
# Progress notes only: --quiet / NEXDRA_QUIET=1 hides these. Errors, warnings, security and recovery text never use it.
nx_note() { [ "${NEXDRA_QUIET:-0}" = 1 ] || printf '%s\n' "$*"; }
nx_info() { printf '%s\n' "$*" >&2; }
nx_ok()   { printf '%s %s\n' "$(nx_c "$NX_SGR_OK" "$NX_LABEL_OK")" "$*"; }
nx_warn() { printf '%s %s\n' "$(nx_c "$NX_SGR_WARN" "$NX_LABEL_WARN")" "$*" >&2; nx_log "warning" "$*"; }
nx_kv() { printf '  %-14s %s\n' "$1" "$(nx_shorten "$2" $((NX_COLS - 18)))"; }

# ---------------------------------------------------------------- logging
# Lines are buffered until the state directory is writable; only whitelisted structured fields are logged and free
# text is redacted. Nothing here ever dumps the environment.
NX_LOG_BUFFER=
NX_LOG_FILE=
nx_ts() { date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || echo unknown-time; }
nx_redact() {
    sed -E 's/([Aa][Pp][Ii]_?[Kk][Ee][Yy]|[Tt][Oo][Kk][Ee][Nn]|[Ss][Ee][Cc][Rr][Ee][Tt]|[Pp][Aa][Ss][Ss][Ww]([Oo][Rr])?[Dd]|[Aa][Uu][Tt][Hh][Oo][Rr][Ii][Zz][Aa][Tt][Ii][Oo][Nn])([A-Za-z0-9_]*)[=: ]+[^ ]+/\1\3=<redacted>/g; s/(sk-|ghp_|xox[bap]-)[A-Za-z0-9_-]{8,}/<redacted>/g'
}
nx_log() { # nx_log FIELD VALUE
    nx_v=$(printf '%s' "$2" | tr '\n\r' '  ' | nx_redact)
    nx_line="$(nx_ts) $1=$nx_v"
    if [ -n "$NX_LOG_FILE" ]; then printf '%s\n' "$nx_line" >>"$NX_LOG_FILE" 2>/dev/null
    else NX_LOG_BUFFER="$NX_LOG_BUFFER$nx_line
"; fi
}
nx_log_open() { # nx_log_open DIR
    mkdir -p "$1/logs" 2>/dev/null || return 1
    NX_LOG_FILE="$1/logs/bootstrap-$(date -u +%Y%m%dT%H%M%SZ 2>/dev/null || echo now)-$$.log"
    : >"$NX_LOG_FILE" 2>/dev/null || { NX_LOG_FILE=; return 1; }
    chmod 600 "$NX_LOG_FILE" 2>/dev/null
    [ -z "$NX_LOG_BUFFER" ] || printf '%s' "$NX_LOG_BUFFER" >>"$NX_LOG_FILE"
    NX_LOG_BUFFER=
}

# ---------------------------------------------------------------- states
NX_STATE=INITIALIZING
nx_state() {
    case "$1" in
        INITIALIZING|PLATFORM_DETECTION|INTERPRETER_SELECTION|DISTRIBUTION_VALIDATION|PROJECT_DISCOVERY|PROJECT_VALIDATION|STORAGE_INSPECTION|MODE_RECOMMENDATION|AWAITING_APPROVAL|MODE_INITIALIZATION|REGISTRATION|PREFLIGHT|BOOTLOADER_HANDOFF|RESCUE_HANDOFF|FAILED|STOPPED) ;;
        *) nx_log invalid_state "$NX_STATE -> $1"; return 1 ;;
    esac
    case "$NX_STATE" in FAILED|STOPPED) [ "$1" = STOPPED ] || [ "$1" = RESCUE_HANDOFF ] || { nx_log invalid_transition "$NX_STATE -> $1"; return 1; } ;; esac
    nx_log state "$NX_STATE -> $1"
    NX_STATE=$1
}

# ---------------------------------------------------------------- errors
NX_ERROR_CODE=
# nx_fail CODE DETAIL [hint-arg]: prints the failure and the way forward, logs it, sets the state to FAILED.
nx_fail() {
    NX_ERROR_CODE=$1
    nx_state FAILED 2>/dev/null || NX_STATE=FAILED
    nx_log error "$1 $2"
    printf '%s %s: %s\n' "$(nx_c "$NX_SGR_ERR" "$NX_LABEL_FAILED")" "$1" "$(nx_msg "err_$1" "$2")" >&2
    nx_h=$(nx_msg "hint_$1" "$3")
    case "$nx_h" in hint_*) ;; *) printf '  %s\n' "$nx_h" >&2 ;; esac
    return "$(nx_code_exit "$1")"
}

# ---------------------------------------------------------------- strict key=value files (data, never code)
# nx_kv_get FILE KEY: first value of KEY. Lines: `key=value`, blank, or `#` comment. CR from a Windows extraction is ignored.
nx_kv_get() {
    nx_kf=$1; nx_kk=$2
    [ -r "$nx_kf" ] || return 1
    while IFS= read -r nx_kl || [ -n "$nx_kl" ]; do
        nx_kl=${nx_kl%"$(printf '\r')"}
        case "$nx_kl" in ''|'#'*) continue ;; esac
        if [ "${nx_kl%%=*}" = "$nx_kk" ]; then printf '%s' "${nx_kl#*=}"; return 0; fi
    done <"$nx_kf"
    return 1
}
# nx_kv_all FILE KEY: every value of a repeatable KEY, one per line.
nx_kv_all() {
    nx_kf=$1; nx_kk=$2
    [ -r "$nx_kf" ] || return 1
    while IFS= read -r nx_kl || [ -n "$nx_kl" ]; do
        nx_kl=${nx_kl%"$(printf '\r')"}
        case "$nx_kl" in ''|'#'*) continue ;; esac
        if [ "${nx_kl%%=*}" = "$nx_kk" ]; then printf '%s\n' "${nx_kl#*=}"; fi
    done <"$nx_kf"
    return 0
}
# nx_kv_strict FILE "known keys (space separated)": 0 when every line is well formed and every key is known;
# otherwise prints the first offending line number and returns 1. A key beginning with `optional.` is ignorable.
nx_kv_strict() {
    nx_kf=$1; nx_known=" $2 "; nx_n=0
    [ -r "$nx_kf" ] || { echo "unreadable"; return 1; }
    while IFS= read -r nx_kl || [ -n "$nx_kl" ]; do
        nx_n=$((nx_n + 1))
        nx_kl=${nx_kl%"$(printf '\r')"}
        case "$nx_kl" in ''|'#'*) continue ;; esac
        case "$nx_kl" in *=*) ;; *) echo "line $nx_n is not key=value"; return 1 ;; esac
        nx_kk=${nx_kl%%=*}
        case "$nx_kk" in ''|*[!a-z0-9_.]*) echo "line $nx_n has an invalid key"; return 1 ;; esac
        case "$nx_kk" in optional.*) continue ;; esac
        case "$nx_known" in *" $nx_kk "*) ;; *) echo "line $nx_n: unknown key '$nx_kk'"; return 1 ;; esac
    done <"$nx_kf"
    return 0
}

# ---------------------------------------------------------------- hashing, atomic writes
nx_hash_tool() {
    if command -v sha256sum >/dev/null 2>&1; then echo sha256sum
    elif command -v shasum >/dev/null 2>&1; then echo shasum
    elif command -v openssl >/dev/null 2>&1; then echo openssl
    else echo none; fi
}
nx_sha256() { # nx_sha256 FILE -> hex digest
    case "$(nx_hash_tool)" in
        sha256sum) sha256sum "$1" 2>/dev/null | cut -d ' ' -f 1 ;;
        shasum) shasum -a 256 "$1" 2>/dev/null | cut -d ' ' -f 1 ;;
        openssl) openssl dgst -sha256 "$1" 2>/dev/null | sed 's/^.*= *//' ;;
        *) return 1 ;;
    esac
}
# nx_write_atomic PATH: stdin becomes PATH completely or not at all (temp file in the same directory, then rename).
nx_write_atomic() {
    nx_wp=$1; nx_wt="$nx_wp.tmp.$$"
    cat >"$nx_wt" 2>/dev/null || { rm -f "$nx_wt"; return 1; }
    chmod 600 "$nx_wt" 2>/dev/null
    mv -f "$nx_wt" "$nx_wp" 2>/dev/null || { rm -f "$nx_wt"; return 1; }
}
# literal newline / carriage return / tab (a command substitution would strip a trailing newline, so never $(printf '\n'))
NX_NL='
'
NX_CR=$(printf '\r')
NX_TAB=$(printf '\t')
# nx_safe_text VALUE: a path or name fit for the registry (no control characters, tab or newline).
nx_safe_text() {
    case "$1" in
        '') return 1 ;;
        *"$NX_TAB"*|*"$NX_NL"*|*"$NX_CR"*) return 1 ;;
    esac
    return 0
}
