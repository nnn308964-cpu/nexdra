# Platform and interpreter detection. Several indicators are combined; nothing is guessed.

NX_OS=unknown        # linux | macos | termux | windows-posix-layer | unknown
NX_ENV=              # human text: Standard Linux, Termux, ...
NX_CPU=unknown       # x86_64 | x86 | arm64 | arm32 | other raw value
NX_CPU_RAW=
NX_USER_BITS=
NX_SHELL_NAME=sh
NX_SHELL_VERSION=

nx_detect_platform() {
    NX_UNAME_S=$(uname -s 2>/dev/null || echo unknown)
    NX_CPU_RAW=$(uname -m 2>/dev/null || echo unknown)
    nx_uname_o=$(uname -o 2>/dev/null || echo)
    case "$NX_UNAME_S" in
        Linux)
            NX_OS=linux; NX_ENV='Standard Linux'
            # Termux is recognised before generic Linux and only when the indicators agree with the filesystem.
            nx_prefix=${PREFIX:-}
            case "$nx_prefix" in
                */com.termux/*|*/com.termux)
                    if [ -d "$nx_prefix/bin" ] && { [ -n "${TERMUX_VERSION:-}" ] || [ "$nx_uname_o" = Android ]; }; then
                        NX_OS=termux; NX_ENV="Termux${TERMUX_VERSION:+ $TERMUX_VERSION}"
                    fi ;;
            esac
            if [ "$NX_OS" = linux ] && [ -n "${TERMUX_VERSION:-}" ]; then
                NX_ENV='Linux (TERMUX_VERSION is set but the Termux prefix could not be validated)'
            fi
            if [ "$NX_OS" = linux ] && [ -r /proc/version ] && grep -qi microsoft /proc/version 2>/dev/null; then NX_ENV='Linux (WSL)'; fi ;;
        Darwin) NX_OS=macos; NX_ENV=macOS ;;
        MINGW*|MSYS*|CYGWIN*) NX_OS=windows-posix-layer; NX_ENV="$NX_UNAME_S (a POSIX layer on Windows)" ;;
        *) NX_OS=unknown; NX_ENV=$NX_UNAME_S ;;
    esac
    case "$NX_CPU_RAW" in
        x86_64|amd64) NX_CPU=x86_64 ;;
        i386|i486|i586|i686|x86) NX_CPU=x86 ;;
        aarch64|arm64) NX_CPU=arm64 ;;
        armv*|arm) NX_CPU=arm32 ;;
        *) NX_CPU=$NX_CPU_RAW ;;
    esac
    NX_USER_BITS=$(getconf LONG_BIT 2>/dev/null || echo)
    case "$NX_USER_BITS" in 32|64) ;; *) case "$NX_CPU" in x86_64|arm64) NX_USER_BITS=64 ;; x86|arm32) NX_USER_BITS=32 ;; *) NX_USER_BITS=unknown ;; esac ;; esac
    # The CPU and the userspace are different questions: a 64-bit phone can run a 32-bit userspace.
    NX_USERSPACE=$NX_CPU
    if [ "$NX_CPU" = arm64 ] && [ "$NX_USER_BITS" = 32 ]; then NX_USERSPACE=arm32; fi
    if [ "$NX_CPU" = x86_64 ] && [ "$NX_USER_BITS" = 32 ]; then NX_USERSPACE=x86; fi
    case "$NX_OS" in
        linux) NX_OS_LABEL=Linux ;; macos) NX_OS_LABEL=macOS ;; termux) NX_OS_LABEL='Android (Termux)' ;;
        windows-posix-layer) NX_OS_LABEL=Windows ;; *) NX_OS_LABEL=$NX_UNAME_S ;;
    esac
    NX_PLATFORM_TEXT="$NX_OS_LABEL $NX_USERSPACE"
    [ "$NX_USERSPACE" = "$NX_CPU" ] || NX_PLATFORM_TEXT="$NX_PLATFORM_TEXT (CPU reports $NX_CPU_RAW)"
    nx_log platform "$NX_OS cpu=$NX_CPU_RAW userspace=$NX_USERSPACE bits=$NX_USER_BITS"
}

# Cross-validate the architecture against every source that can speak about it. Facts are normalised to arm64 | arm32 |
# x86_64 | x86. Two kinds of source exist and are never mixed: CPU/ABI sources (uname -m, Android ro.product.cpu.abi) say what
# the hardware can run; USERSPACE sources (dpkg, rustc host triple, node, python pointer size, getconf) say what programs in
# this environment really are. A conflict between userspace sources is reported with every source named and the userspace
# stays what getconf/uname verified: no description from a model or a person's note is ever consulted here.
nx_arch_norm() {
    case "$1" in
        x86_64|amd64|x64|x86_64-*) echo x86_64 ;;
        i386|i486|i586|i686|x86|ia32|i686-*|i586-*) echo x86 ;;
        aarch64|arm64|arm64-v8a|aarch64-*) echo arm64 ;;
        armv7l|armv8l|armv7|armv6l|arm|armhf|armel|armeabi-v7a|armeabi|armv7-*|arm-*|armv7a*) echo arm32 ;;
        *) echo "$1" ;;
    esac
}
nx_arch_crosscheck() {
    NX_ARCH_FACTS=; NX_ARCH_CONFLICTS=; nx_ac_user=
    nx_ac_add() { # kind source raw
        [ -n "$3" ] || return 0
        nx_ac_n=$(nx_arch_norm "$3"); NX_ARCH_FACTS="$NX_ARCH_FACTS $2=$nx_ac_n"
        [ "$1" = user ] && nx_ac_user="$nx_ac_user $2=$nx_ac_n"
        return 0
    }
    nx_ac_add cpu uname "$(uname -m 2>/dev/null)"
    command -v getprop >/dev/null 2>&1 && nx_ac_add cpu getprop "$(getprop ro.product.cpu.abi 2>/dev/null)"
    command -v dpkg >/dev/null 2>&1 && nx_ac_add user dpkg "$(dpkg --print-architecture 2>/dev/null)"
    if command -v rustc >/dev/null 2>&1; then
        nx_ac_add user rustc "$(rustc -vV 2>/dev/null | sed -n 's/^host: *\([^-]*\)-.*/\1/p' | head -n 1)"
    fi
    command -v node >/dev/null 2>&1 && nx_ac_add user node "$(node -p 'process.arch' 2>/dev/null)"
    if command -v python3 >/dev/null 2>&1; then
        nx_ac_pb=$(python3 -c 'import struct;print(struct.calcsize("P")*8)' 2>/dev/null)
        nx_ac_pm=$(python3 -c 'import platform;print(platform.machine())' 2>/dev/null)
        # the pointer size is what Python really is; platform.machine() repeats the kernel's word
        case "$nx_ac_pb:$(nx_arch_norm "$nx_ac_pm")" in
            32:arm64) nx_ac_add user python arm32 ;;
            32:x86_64) nx_ac_add user python x86 ;;
            *) nx_ac_add user python "$nx_ac_pm" ;;
        esac
    fi
    nx_ac_first=; nx_ac_bad=
    for nx_ac_f in $nx_ac_user; do
        nx_ac_v=${nx_ac_f#*=}
        if [ -z "$nx_ac_first" ]; then nx_ac_first=$nx_ac_v; elif [ "$nx_ac_v" != "$nx_ac_first" ]; then nx_ac_bad=1; fi
    done
    nx_ac_agree=
    [ -z "$nx_ac_first" ] || [ "$nx_ac_first" = "$NX_USERSPACE" ] || nx_ac_agree=0
    if [ -n "$nx_ac_bad" ]; then
        NX_ARCH_STATUS=conflict; NX_ARCH_CONFLICTS="userspace sources disagree:$nx_ac_user (verified userspace stays $NX_USERSPACE)"
    elif [ "$nx_ac_agree" = 0 ]; then
        NX_ARCH_STATUS=conflict; NX_ARCH_CONFLICTS="userspace tools say $nx_ac_first but the verified userspace is $NX_USERSPACE:$nx_ac_user"
    elif [ -n "$nx_ac_user" ]; then NX_ARCH_STATUS="consistent ($NX_USERSPACE)"
    else NX_ARCH_STATUS="unconfirmed ($NX_USERSPACE; no toolchain to cross-check)"; fi
    nx_log arch "$NX_ARCH_STATUS facts=[$NX_ARCH_FACTS ]"
}

# The user's own state directory (never inside the project, never system-wide).
nx_default_state_dir() {
    if [ -n "${NEXDRA_STATE_DIR:-}" ]; then printf '%s' "$NEXDRA_STATE_DIR"; return; fi
    case "$NX_OS" in
        macos) printf '%s' "${HOME:-/tmp}/Library/Application Support/Nexdra" ;;
        *) printf '%s' "${XDG_STATE_HOME:-${HOME:-/tmp}/.local/state}/nexdra" ;;
    esac
}

# Which interpreter is running this script, and are the commands it will need present? Missing optional tools only
# narrow what is offered; missing required tools stop here with their names.
nx_detect_interpreter() {
    if [ -n "${BASH_VERSION:-}" ]; then NX_SHELL_NAME=bash; NX_SHELL_VERSION=$BASH_VERSION
    elif [ -n "${ZSH_VERSION:-}" ]; then NX_SHELL_NAME=zsh; NX_SHELL_VERSION=$ZSH_VERSION
    elif [ -n "${KSH_VERSION:-}" ]; then NX_SHELL_NAME=ksh; NX_SHELL_VERSION=$KSH_VERSION
    else NX_SHELL_NAME=sh; NX_SHELL_VERSION=posix; fi
    NX_MISSING=
    for nx_cmd in uname cat mkdir mv rm sed tr date find cut grep wc head awk; do
        command -v "$nx_cmd" >/dev/null 2>&1 || NX_MISSING="$NX_MISSING $nx_cmd"
    done
    NX_MISSING=${NX_MISSING# }
    NX_HASH_TOOL=$(nx_hash_tool)
    nx_log interpreter "$NX_SHELL_NAME $NX_SHELL_VERSION missing=[$NX_MISSING] hash=$NX_HASH_TOOL"
    [ -z "$NX_MISSING" ]
}
