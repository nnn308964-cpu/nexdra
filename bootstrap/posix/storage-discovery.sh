# Storage discovery: what storage is accessible, what kind it is, and a bounded search for projects on it.
# It only reads. It never modifies what it finds, never follows symlinks while searching, never crosses into
# pseudo-filesystems, and never tries to get around an Android permission.

NX_NEED_TERMUX_STORAGE=0

# nx_mounts: `mountpoint<TAB>fstype<TAB>device` per mounted filesystem (Linux only; empty elsewhere).
nx_mounts() {
    [ -r /proc/mounts ] || return 0
    while read -r nx_dev nx_mp nx_fs nx_rest; do
        nx_mp=$(printf '%s' "$nx_mp" | sed 's/\\040/ /g; s/\\011/ /g')
        printf '%s\t%s\t%s\n' "$nx_mp" "$nx_fs" "$nx_dev"
    done </proc/mounts
}

nx_pseudo_fs() {
    case "$1" in
        proc|sysfs|devtmpfs|devpts|tmpfs|cgroup|cgroup2|securityfs|debugfs|tracefs|overlay|squashfs|autofs|mqueue|hugetlbfs|pstore|bpf|configfs|fusectl|binfmt_misc|ramfs|rpc_pipefs|nsfs|efivarfs|selinuxfs|devfs|fdescfs|9p|virtiofs) return 0 ;;
    esac
    return 1
}
nx_network_fs() {
    case "$1" in nfs|nfs4|cifs|smb|smbfs|afpfs|fuse.sshfs|davfs|fuse.rclone) return 0 ;; esac
    return 1
}

# nx_storage_roots [with-network]: directories worth searching, in staged order, one per line.
nx_storage_roots() {
    nx_wn=$1
    [ -z "${HOME:-}" ] || [ ! -d "$HOME" ] || printf '%s\n' "$HOME"
    case "$NX_OS" in
        termux)
            if [ -d "$HOME/storage/shared" ] && [ -r "$HOME/storage/shared" ]; then printf '%s\n' "$HOME/storage/shared"
            elif [ -d /storage/emulated/0 ] && [ -r /storage/emulated/0 ] && ls /storage/emulated/0 >/dev/null 2>&1; then printf '%s\n' /storage/emulated/0
            else NX_NEED_TERMUX_STORAGE=1; fi
            for nx_d in /storage/*; do
                case "$nx_d" in /storage/emulated|/storage/self|'/storage/*') continue ;; esac
                [ -d "$nx_d" ] && [ -r "$nx_d" ] && ls "$nx_d" >/dev/null 2>&1 && printf '%s\n' "$nx_d"
            done ;;
        macos)
            for nx_d in /Volumes/*; do
                [ -d "$nx_d" ] && [ ! -L "$nx_d" ] && [ -r "$nx_d" ] && printf '%s\n' "$nx_d"
            done ;;
        linux)
            nx_mounts | while IFS="$(printf '\t')" read -r nx_mp nx_fs nx_dev; do
                nx_pseudo_fs "$nx_fs" && continue
                if nx_network_fs "$nx_fs" && [ "$nx_wn" != with-network ]; then continue; fi
                case "$nx_mp" in
                    /media/*|/mnt/*|/run/media/*|/storage/*|/home/*|/sdcard*) [ -d "$nx_mp" ] && [ -r "$nx_mp" ] && printf '%s\n' "$nx_mp" ;;
                esac
            done ;;
    esac
}

# nx_storage_class PATH -> internal | removable | network | unknown. Only operating-system facts are used; a
# directory called "USB" or "External" proves nothing.
nx_storage_class() {
    nx_sp=$1
    case "$NX_OS" in
        termux)
            case "$nx_sp" in
                /storage/emulated/*|"$HOME"|"$HOME"/*|"${PREFIX:-/nonexistent}"|"${PREFIX:-/nonexistent}"/*) echo internal; return ;;
                /storage/[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]-[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]|/storage/[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]-[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]/*) echo removable; return ;;
            esac
            nx_real=$(cd -P "$nx_sp" 2>/dev/null && pwd -P)
            case "$nx_real" in /storage/emulated/*|"$HOME"|"$HOME"/*) echo internal; return ;; esac
            echo unknown ;;
        macos)
            case "$nx_sp" in
                /Volumes/*)
                    if command -v diskutil >/dev/null 2>&1; then
                        nx_vol=/Volumes/${nx_sp#/Volumes/}; nx_vol=${nx_vol%%/*}; nx_vol=/Volumes/${nx_vol#/Volumes/}
                        nx_info=$(diskutil info "$nx_vol" 2>/dev/null)
                        case "$nx_info" in
                            *"Removable Media:"*Removable*|*"Protocol:"*USB*) echo removable; return ;;
                            *"Internal:"*Yes*) echo internal; return ;;
                        esac
                    fi
                    echo unknown ;;
                *) echo internal ;;
            esac ;;
        linux)
            nx_real=$(cd -P "$nx_sp" 2>/dev/null && pwd -P) || { echo unknown; return; }
            nx_best=; nx_bfs=; nx_bdev=
            nx_tab=$(printf '\t')
            while IFS="$nx_tab" read -r nx_mp nx_fs nx_dev; do
                case "$nx_real/" in "$nx_mp"/*|"$nx_mp") ;; *) [ "$nx_mp" = / ] || continue ;; esac
                if [ ${#nx_mp} -ge ${#nx_best} ]; then nx_best=$nx_mp; nx_bfs=$nx_fs; nx_bdev=$nx_dev; fi
            done <<NX_EOF
$(nx_mounts)
NX_EOF
            [ -n "$nx_best" ] || { echo unknown; return; }
            if nx_network_fs "$nx_bfs"; then echo network; return; fi
            case "$nx_bdev" in
                /dev/*) nx_name=${nx_bdev#/dev/} ;;
                *) echo unknown; return ;;
            esac
            case "$nx_name" in dm-*|mapper/*|loop*|md*|zram*|nbd*) echo unknown; return ;; esac
            nx_sys=/sys/class/block/$nx_name
            [ -e "$nx_sys" ] || { echo unknown; return; }
            nx_link=$(readlink -f "$nx_sys" 2>/dev/null)
            [ -n "$nx_link" ] || { echo unknown; return; }
            # a partition's `removable` flag lives on its parent disk
            nx_rm=; nx_dir=$nx_link
            for nx_try in 1 2; do
                if [ -r "$nx_dir/removable" ]; then nx_rm=$(cat "$nx_dir/removable" 2>/dev/null); break; fi
                nx_dir=${nx_dir%/*}
            done
            case "$nx_link" in */usb[0-9]*) echo removable; return ;; esac
            case "$nx_rm" in 1) echo removable; return ;; 0) ;; *) echo unknown; return ;; esac
            case "$nx_name" in mmcblk*) echo unknown; return ;; esac   # SD card or built-in eMMC: not distinguishable here
            echo internal ;;
        *) echo unknown ;;
    esac
}

nx_is_writable() { [ -d "$1" ] && [ -w "$1" ]; }

# nx_find_projects ROOT DEPTH: directories under ROOT (bounded depth, no symlink following, no other filesystems when
# the platform's find supports it) that hold manifests/project.manifest. At most 50 results.
nx_find_projects() {
    nx_fr=$1; nx_fd=${2:-3}
    [ -d "$nx_fr" ] && [ -r "$nx_fr" ] || return 0
    nx_xdev=
    find "$nx_fr" -maxdepth 0 -xdev >/dev/null 2>&1 && nx_xdev=-xdev
    # shellcheck disable=SC2086
    find "$nx_fr" $nx_xdev -maxdepth "$nx_fd" \( -name node_modules -o -name .git -o -name target -o -name proc -o -name sys -o -name Library -o -name AppData \) -prune -o -type f -name project.manifest -print 2>/dev/null | head -n 50 | while IFS= read -r nx_f; do
        case "$nx_f" in */manifests/project.manifest) nx_d=${nx_f%/manifests/project.manifest}; printf '%s\n' "$nx_d" ;; esac
    done
}

# ---- Shared storage (Android) and other mounts that cannot hold programs or live state -----------------------------
# A package unpacked into the device's shared folders (Downloads, /sdcard, /storage/emulated/0, an SD card) is
# readable, but that storage is mounted without permission to run programs, has no symlinks or file modes and does not
# support the file locks a database needs. Reading the sources from there is fine; building into it or keeping state in
# it is not. The decision uses operating-system facts only (the mount table, well-known Android paths).

NX_PROC_MOUNTS=${NX_PROC_MOUNTS:-/proc/mounts}

# nx_path_real PATH: the physical path when it can be resolved, else PATH as given.
nx_path_real() { nx_pr=$(cd -P "$1" 2>/dev/null && pwd -P) && printf '%s' "$nx_pr" || printf '%s' "$1"; }

# nx_shared_storage_path PATH: 0 when PATH is under Android shared/removable storage.
nx_shared_storage_path() {
    for nx_pp in "$1" "$(nx_path_real "$1")"; do
        case "$nx_pp" in
            /storage/*|/sdcard|/sdcard/*|/mnt/sdcard|/mnt/sdcard/*|/mnt/media_rw/*|/mnt/user/*|/data/media/*|/mnt/runtime/*|/mnt/pass_through/*) return 0 ;;
        esac
    done
    return 1
}

# nx_mount_noexec PATH: 0 = the mount holding PATH is noexec, 1 = it is not, 2 = cannot tell (no readable mount table).
nx_mount_noexec() {
    [ -r "$NX_PROC_MOUNTS" ] || return 2
    nx_mp=$(nx_path_real "$1")
    nx_res=$(awk -v p="$nx_mp" '
        { mp=$2; gsub(/\\040/, " ", mp)
          if ((p == mp || index(p, (mp == "/" ? "/" : mp "/")) == 1) && length(mp) >= best) { best=length(mp); opts=$4 } }
        END { if (best == 0) print "unknown"; else if (("," opts ",") ~ /,noexec,/) print "noexec"; else print "exec" }' "$NX_PROC_MOUNTS" 2>/dev/null)
    case "$nx_res" in noexec) return 0 ;; exec) return 1 ;; *) return 2 ;; esac
}

# nx_limited_storage PATH: 0 when programs/state must not live under PATH. NX_LIMITED_WHY says why.
nx_limited_storage() {
    NX_LIMITED_WHY=
    if nx_shared_storage_path "$1"; then NX_LIMITED_WHY="it is on the device's shared storage (no permission to run programs, no file locks)"; return 0; fi
    if nx_mount_noexec "$1"; then NX_LIMITED_WHY="its file system is mounted noexec (programs cannot run from it)"; return 0; fi
    return 1
}

# nx_prepare_build_location: where compiled output goes. In the project folder normally; in a private user directory
# when the project folder cannot run programs. NEXDRA_BUILD_DIR chooses the place; NEXDRA_BUILD_IN_TREE=1 forces the
# project folder. Exports CARGO_TARGET_DIR/NEXDRA_TARGET_DIR (the build, the Bootloader and the CLI all honour them).
# Sets NX_BUILD_DIR (empty = in the project folder) and NX_BUILD_NOTE.
nx_prepare_build_location() {
    NX_BUILD_DIR=; NX_BUILD_NOTE=
    if [ -n "${NEXDRA_BUILD_DIR:-}" ]; then NX_BUILD_DIR=$NEXDRA_BUILD_DIR; NX_BUILD_NOTE="chosen with NEXDRA_BUILD_DIR"
    elif [ "${NEXDRA_BUILD_IN_TREE:-}" = 1 ]; then return 0
    elif nx_limited_storage "${NX_PROJECT_ROOT:-$NX_DIST_ROOT}"; then
        [ -n "${HOME:-}" ] || return 0
        NX_BUILD_DIR=$HOME/.nexdra/build/${NX_PROJECT_ID:-project}
        NX_BUILD_NOTE="the project folder $NX_LIMITED_WHY, so compiled files go to $NX_BUILD_DIR (sources are still read from the project folder)"
    else return 0; fi
    mkdir -p "$NX_BUILD_DIR" 2>/dev/null || { NX_BUILD_NOTE="cannot create $NX_BUILD_DIR"; NX_BUILD_DIR=; return 1; }
    CARGO_TARGET_DIR=$NX_BUILD_DIR/target; NEXDRA_TARGET_DIR=$CARGO_TARGET_DIR
    export CARGO_TARGET_DIR NEXDRA_TARGET_DIR
    nx_log build_location "$NX_BUILD_DIR ($NX_BUILD_NOTE)"
    return 0
}
