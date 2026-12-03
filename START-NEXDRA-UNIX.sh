#!/bin/sh
# Nexdra Universal Bootstrap entry for Linux, macOS and Termux (POSIX sh). No root, no installation, no network.
# Before it runs anything else it checks that the Bootstrap's own files match manifests/files.sha256 when a SHA-256
# tool exists; without one it says so and continues on a structure check only. Behaviour: bootstrap/contracts/.
case "$0" in
    */*) NX_ENTRY_DIR=${0%/*} ;;
    *) NX_ENTRY_DIR=. ;;
esac
NX_ENTRY_DIR=$(cd -P "$NX_ENTRY_DIR" 2>/dev/null && pwd -P) || { echo "Nexdra: cannot enter the directory of this script. [BOOT-004]" >&2; exit 68; }
NX_BOOT_DIR=$NX_ENTRY_DIR/bootstrap
for nx_need in posix/main.sh posix/diagnostics.sh posix/platform.sh posix/distribution.sh posix/storage-discovery.sh posix/project-discovery.sh posix/mode-detection.sh installer/posix/register.sh; do
    [ -r "$NX_BOOT_DIR/$nx_need" ] || { echo "Nexdra: bootstrap/$nx_need is missing; this package is incomplete. Rescue: sh rescue/posix/rescue.sh [BOOT-004]" >&2; exit 68; }
done
nx_h() { # SHA-256 of one file, first available tool
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" 2>/dev/null | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" 2>/dev/null | cut -d ' ' -f 1
    elif command -v openssl >/dev/null 2>&1; then openssl dgst -sha256 "$1" 2>/dev/null | sed 's/^.*= *//'
    else return 1; fi
}
if [ -r "$NX_ENTRY_DIR/manifests/files.sha256" ] && nx_h "$NX_ENTRY_DIR/manifests/files.sha256" >/dev/null; then
    while IFS= read -r nx_line || [ -n "$nx_line" ]; do
        case "$nx_line" in ''|'#'*) continue ;; esac
        nx_want=${nx_line%% *}; nx_rest=${nx_line#"$nx_want"}
        case "$nx_rest" in "  "*) nx_rel=${nx_rest#"  "} ;; " *"*) nx_rel=${nx_rest#" *"} ;; *) echo "Nexdra: malformed line in files.sha256 (expected: hash, two spaces, path) [BOOT-005]" >&2; exit 69 ;; esac
        case "$nx_want" in *[!0-9a-f]*|'') echo "Nexdra: malformed hash in files.sha256 [BOOT-005]" >&2; exit 69 ;; esac
        [ ${#nx_want} -eq 64 ] || { echo "Nexdra: malformed hash in files.sha256 [BOOT-005]" >&2; exit 69; }
        case "$nx_rel" in bootstrap/*) ;; *) continue ;; esac
        case "$nx_rel" in *..*) echo "Nexdra: unsafe path in files.sha256 [BOOT-005]" >&2; exit 69 ;; esac
        nx_got=$(nx_h "$NX_ENTRY_DIR/$nx_rel") || nx_got=
        if [ "$nx_got" != "$nx_want" ]; then
            echo "Nexdra: $nx_rel is missing or does not match manifests/files.sha256. Nothing was run. Rescue: sh rescue/posix/rescue.sh [BOOT-005]" >&2
            exit 69
        fi
    done <"$NX_ENTRY_DIR/manifests/files.sha256"
fi
unset nx_need nx_line nx_want nx_rest nx_rel nx_got
# shellcheck disable=SC1091
. "$NX_BOOT_DIR/posix/main.sh"
nx_main "$@"
exit $?
