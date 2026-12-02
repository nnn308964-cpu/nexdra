#!/usr/bin/env bash
# Nexdra Universal Bootstrap, Bash entry. It exists for systems where /bin/sh is too limited or where the person prefers
# bash: it runs the very same verified POSIX implementation (so behaviour cannot drift) under bash, and refuses to run
# under anything else. Same options as START-NEXDRA-UNIX.sh.
[ -n "${BASH_VERSION:-}" ] || { echo "Nexdra: START-NEXDRA-BASH.sh needs bash; use START-NEXDRA-UNIX.sh" >&2; exit 66; }
here=$(cd -P "$(dirname "${BASH_SOURCE[0]}")" 2>/dev/null && pwd -P) || { echo "Nexdra: cannot enter this script's directory [BOOT-004]" >&2; exit 68; }
[ -r "$here/START-NEXDRA-UNIX.sh" ] || { echo "Nexdra: START-NEXDRA-UNIX.sh is missing; the package is incomplete [BOOT-004]" >&2; exit 68; }
exec "$BASH" "$here/START-NEXDRA-UNIX.sh" "$@"
