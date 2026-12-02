#!/bin/sh
# Architecture detection contract: the CPU and the userspace are separate facts; a 64-bit phone with a 32-bit userspace is ARM32.
# Stubs stand in for `uname` and `getconf` so every case runs on any machine. Usage: sh test_arch.sh [shell]
SH=${1:-sh}; HERE=$(cd "$(dirname "$0")" && pwd); PLAT=$HERE/../posix/platform.sh
SHBIN=$(command -v "$SH"); W=$(mktemp -d); trap 'rm -rf "$W"' EXIT; pass=0; fail=0
case_() { # name uname_m long_bit expect_cpu expect_userspace
    rm -rf "$W/b"; mkdir "$W/b"
    printf '#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo %s;; -o) echo Android;; esac\n' "$2" > "$W/b/uname"
    printf '#!/bin/sh\n[ "$1" = LONG_BIT ] && echo %s\n' "$3" > "$W/b/getconf"; chmod +x "$W/b/uname" "$W/b/getconf"
    got=$(PATH="$W/b:$PATH" NX_LOG_FILE=/dev/null $SH -c ". '$PLAT'; nx_log() { :; }; nx_detect_platform; echo \"\$NX_CPU \$NX_USERSPACE \$NX_USER_BITS\"" 2>&1 | tail -n 1)
    if [ "$got" = "$4 $5 $6" ]; then pass=$((pass+1)); else fail=$((fail+1)); echo "FAIL $1: got '$got' want '$4 $5 $6'"; fi
}
case_ "aarch64, 64-bit userspace"          aarch64 64 arm64 arm64 64
case_ "aarch64 kernel, 32-bit userspace"   aarch64 32 arm64 arm32 32
case_ "armv7l"                             armv7l  32 arm32 arm32 32
case_ "armv8l (32-bit mode on 64-bit CPU)" armv8l  32 arm32 arm32 32
case_ "x86_64"                             x86_64  64 x86_64 x86_64 64
case_ "x86_64 kernel, 32-bit userspace"    x86_64  32 x86_64 x86 32
case_ "arm64 spelled arm64"                arm64   64 arm64 arm64 64
case_ "unknown arch is reported, not guessed" riscv64 64 riscv64 riscv64 64
# ---- cross-validation: every source named, userspace and CPU kept apart ----
cross() { # name uname getconf getprop dpkg rustc_arch node python_bits python_machine expect_status_pattern
    rm -rf "$W/b"; mkdir "$W/b"
    printf '#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo %s;; -o) echo Android;; esac\n' "$2" > "$W/b/uname"
    printf '#!/bin/sh\n[ "$1" = LONG_BIT ] && echo %s\n' "$3" > "$W/b/getconf"
    [ "$4" = - ] || printf '#!/bin/sh\necho %s\n' "$4" > "$W/b/getprop"
    [ "$5" = - ] || printf '#!/bin/sh\necho %s\n' "$5" > "$W/b/dpkg"
    [ "$6" = - ] || printf '#!/bin/sh\necho "rustc 1.90.0"; echo "host: %s-unknown-linux-gnu"\n' "$6" > "$W/b/rustc"
    [ "$7" = - ] || printf '#!/bin/sh\necho %s\n' "$7" > "$W/b/node"
    [ "$8" = - ] || printf '#!/bin/sh\ncase "$2" in *struct*) echo %s;; *platform*) echo %s;; esac\n' "$8" "$9" > "$W/b/python3"
    chmod +x "$W/b"/* 2>/dev/null
    # only the stubs and plain utilities are visible: the machine's own node/rustc/python must not leak into a case
    for u in sed head tr cat grep date mkdir rm wc cut awk find mv dirname basename sort printf echo; do
        [ -e "$W/b/$u" ] || { p=$(command -v "$u" 2>/dev/null); case "$p" in /*) ln -s "$p" "$W/b/$u" ;; esac; }
    done
    shift 9
    got=$(PATH="$W/b" $SHBIN -c ". '$PLAT'; nx_log() { :; }; nx_detect_platform; nx_arch_crosscheck; echo \"\$NX_ARCH_STATUS | \$NX_ARCH_CONFLICTS\"" 2>&1 | tail -n 1)
    case "$got" in $1) pass=$((pass+1)) ;; *) fail=$((fail+1)); echo "FAIL cross: got '$got' want '$1'" ;; esac
}
# Termux on a 64-bit phone with a 32-bit userspace: every userspace tool says arm32, the ABI property says arm64
cross x aarch64 32 arm64-v8a armhf armv7 arm 32 aarch64 "consistent (arm32)*"
# genuine 64-bit everything
cross x aarch64 64 arm64-v8a arm64 aarch64 arm64 64 aarch64 "consistent (arm64)*"
# node disagrees with the verified userspace: reported, naming node
cross x aarch64 64 arm64-v8a arm64 aarch64 arm 64 aarch64 "conflict | userspace sources disagree*node=arm32*"
# a toolchain reports 32-bit while getconf says 64-bit
cross x aarch64 64 - - - arm 64 aarch64 "conflict | *node=arm32*"
# nothing to cross-check with
cross x x86_64 64 - - - - - - "unconfirmed (x86_64*"
# Debian armhf userland on an x86_64 box is a conflict with getconf
cross x x86_64 64 - armhf - - - - "conflict | userspace tools say arm32 but the verified userspace is x86_64*"
# ---- doctor version comparison is numeric per component, never textual ----
OPS="$HERE/../../bootloader/posix/ops.sh"
vge() { # found wanted expect(0|1)
    $SHBIN -c ". '$OPS' 2>/dev/null; bl_ver_ge '$1' '$2'"; r=$?
    [ "$r" = "$3" ] && pass=$((pass+1)) || { fail=$((fail+1)); echo "FAIL ver_ge $1 >= $2: got $r want $3"; }
}
vge 1.90.0 1.75 0; vge 1.75 1.75 0; vge 1.74.9 1.75 1; vge 1.9 1.75 1; vge 1.100 1.75 0; vge 3.8.18 3.9 1; vge 3.12 3.9 0; vge 3.9 3.9 0; vge "" 3.9 1; vge abc 3.9 1
echo "$pass passed, $fail failed"; [ "$fail" = 0 ]
