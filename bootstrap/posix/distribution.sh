# Distribution validation. Runs before any other file of the distribution is executed.
# manifests/distribution.manifest: product, protocol versions, the files that must exist.
# manifests/files.sha256: `<sha256>  <relative path>` for every file the Bootstrap may execute or hand over to.

NX_DIST_KEYS='format_version product version distribution_id bootstrap_protocol bootloader_protocol require entry_bootloader_posix entry_rescue_posix'

# nx_path_ok REL: a relative path that cannot leave the distribution.
nx_path_ok() {
    case "$1" in
        ''|/*|*..*|*"$NX_NL"*|*"$NX_CR"*|*\\*) return 1 ;;
    esac
    return 0
}

nx_dwhy() { NX_DIST_WHY=$1; }
# nx_dist_validate ROOT: sets NX_DIST_ID, NX_DIST_VERSION and NX_DIST_INTEGRITY (verified | structure-only).
# On failure sets NX_DIST_WHY (reason) and NX_DIST_CODE and returns 1. Runs in the current shell: it sets variables.
nx_dist_validate() {
    nx_root=$1; nx_m="$nx_root/manifests/distribution.manifest"
    NX_DIST_CODE=BOOT-005
    [ -f "$nx_m" ] && [ -r "$nx_m" ] || { NX_DIST_CODE=BOOT-004; nx_dwhy "manifests/distribution.manifest is missing"; return 1; }
    nx_why=$(nx_kv_strict "$nx_m" "$NX_DIST_KEYS") || { NX_DIST_CODE=BOOT-004; nx_dwhy "$nx_why"; return 1; }
    nx_fv=$(nx_kv_get "$nx_m" format_version); [ "$nx_fv" = 1 ] || { NX_DIST_CODE=BOOT-015; nx_dwhy "manifest format_version=${nx_fv:-none}, this Bootstrap reads 1"; return 1; }
    [ "$(nx_kv_get "$nx_m" product)" = Nexdra ] || { NX_DIST_CODE=BOOT-004; nx_dwhy "product is not Nexdra"; return 1; }
    nx_bp=$(nx_kv_get "$nx_m" bootstrap_protocol)
    [ "$nx_bp" = "$NX_BOOTSTRAP_PROTOCOL" ] || { NX_DIST_CODE=BOOT-015; nx_dwhy "bootstrap_protocol=${nx_bp:-none}, this Bootstrap speaks $NX_BOOTSTRAP_PROTOCOL"; return 1; }
    NX_BOOTLOADER_PROTOCOL=$(nx_kv_get "$nx_m" bootloader_protocol)
    case "$NX_BOOTLOADER_PROTOCOL" in 1) ;; *) NX_DIST_CODE=BOOT-015; nx_dwhy "bootloader_protocol=${NX_BOOTLOADER_PROTOCOL:-none} is not supported"; return 1 ;; esac
    NX_DIST_ID=$(nx_kv_get "$nx_m" distribution_id)
    NX_DIST_VERSION=$(nx_kv_get "$nx_m" version)
    case "$NX_DIST_ID" in ''|*[!A-Za-z0-9._-]*) NX_DIST_CODE=BOOT-004; nx_dwhy "distribution_id is missing or has invalid characters"; return 1 ;; esac
    NX_ENTRY_BOOTLOADER=$(nx_kv_get "$nx_m" entry_bootloader_posix)
    NX_ENTRY_RESCUE=$(nx_kv_get "$nx_m" entry_rescue_posix)
    for nx_e in "$NX_ENTRY_BOOTLOADER" "$NX_ENTRY_RESCUE"; do
        nx_path_ok "$nx_e" || { NX_DIST_CODE=BOOT-004; nx_dwhy "an entry path in the manifest is not a safe relative path"; return 1; }
    done
    nx_req=$(nx_kv_all "$nx_m" require)
    while IFS= read -r nx_r; do
        [ -n "$nx_r" ] || continue
        nx_path_ok "$nx_r" || { NX_DIST_CODE=BOOT-004; nx_dwhy "required path '$nx_r' is not a safe relative path"; return 1; }
        [ -e "$nx_root/$nx_r" ] || { NX_DIST_CODE=BOOT-005; nx_dwhy "missing: $nx_r"; return 1; }
    done <<NX_EOF
$nx_req
NX_EOF
    for nx_e in "$NX_ENTRY_BOOTLOADER" "$NX_ENTRY_RESCUE"; do
        [ -f "$nx_root/$nx_e" ] || { NX_DIST_CODE=BOOT-005; nx_dwhy "missing: $nx_e"; return 1; }
    done
    NX_DIST_INTEGRITY=structure-only
    if [ -f "$nx_root/manifests/files.sha256" ] && [ "$NX_HASH_TOOL" != none ]; then
        nx_why=$(nx_files_verify "$nx_root" "") || { NX_DIST_CODE=BOOT-005; nx_dwhy "$nx_why"; return 1; }
        NX_DIST_INTEGRITY=verified
    fi
    return 0
}

# nx_files_verify ROOT PREFIX: every listed file under PREFIX (empty = all) exists and matches its SHA-256.
# `--only` style selection keeps the handoff check small: the Bootloader entry's directory is verified before it runs.
nx_files_verify() {
    nx_vr=$1; nx_vp=$2; nx_vl="$nx_vr/manifests/files.sha256"
    [ -r "$nx_vl" ] || { echo "manifests/files.sha256 is missing"; return 1; }
    nx_count=0
    while IFS= read -r nx_line || [ -n "$nx_line" ]; do
        nx_line=${nx_line%"$(printf '\r')"}
        case "$nx_line" in ''|'#'*) continue ;; esac
        nx_h=${nx_line%% *}; nx_rest=${nx_line#"$nx_h"}
        # canonical: hash, TWO spaces, path. The legacy " *path" form of a binary-mode sha256sum is accepted the same way everywhere.
        case "$nx_rest" in "  "*) nx_f=${nx_rest#"  "} ;; " *"*) nx_f=${nx_rest#" *"} ;; *) echo "malformed line in files.sha256 (expected: hash, two spaces, path)"; return 1 ;; esac
        case "$nx_h" in *[!0-9a-f]*|'') echo "malformed hash in files.sha256 (64 lowercase hex digits expected)"; return 1 ;; esac
        [ ${#nx_h} -eq 64 ] || { echo "malformed hash in files.sha256 (64 lowercase hex digits expected)"; return 1; }
        nx_path_ok "$nx_f" || { echo "unsafe path in files.sha256: $nx_f"; return 1; }
        case "$nx_f" in "$nx_vp"*) ;; *) continue ;; esac
        [ -f "$nx_vr/$nx_f" ] || { echo "missing: $nx_f"; return 1; }
        nx_got=$(nx_sha256 "$nx_vr/$nx_f") || { echo "cannot hash $nx_f"; return 1; }
        [ "$nx_got" = "$nx_h" ] || { echo "damaged or changed: $nx_f"; return 1; }
        nx_count=$((nx_count + 1))
    done <"$nx_vl"
    [ "$nx_count" -gt 0 ] || { echo "no file under '${nx_vp:-.}' is listed in files.sha256"; return 1; }
    return 0
}
