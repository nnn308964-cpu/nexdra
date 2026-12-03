# Bootstrap protocol 1 (shared by the POSIX, Bash and PowerShell implementations)

Entry → verify the Bootstrap's own files against `manifests/files.sha256` (when a SHA-256 tool exists; otherwise says so and
checks structure only) → platform/interpreter detection → distribution manifest validation → project discovery →
(first run) mode approval → preflight hash check of Bootloader and Rescue entry → `exec` the Bootloader.

**Data files** (`distribution.manifest`, `project.manifest`, `files.sha256`, registry, `first-run.state`) are strict key=value
or TSV and are parsed, never sourced or evaluated; manifest paths must be relative with no `..`.
**Project discovery order:** `--project` (final; never replaced by a guess) → current directory upward → registry default →
registry last-used (needs real launch times) → single registry entry → single candidate; several candidates ⇒ ask at a terminal,
otherwise BOOT-007. Never chooses silently.
**Modes:** installed (user-level `nexdra` command, registry; PATH line only with approval) or portable (state stays with the
package). Without a terminal and without `--mode`, nothing permanent is done.
**Exit codes:** 64 + BOOT number (BOOT-005 → 69). `0` success, `2` usage.
**Handoff:** Bootloader options before `--`, the person's own arguments after it, passed as positional parameters.
Status: implemented for POSIX sh only (Linux/macOS/Termux paths); Bash and PowerShell tracks are not implemented.

## `manifests/files.sha256` format (one contract for every reader)

One entry per line: `<64 lowercase hex SHA-256><two spaces><relative path>`; blank lines and lines starting with `#` are ignored. The
generator (`scripts/gen_manifests.sh`) builds each line itself and never copies the checksum tool's output. Fingerprints are those of the
committed (LF) content, which is what every clone and update archive contains. Readers (POSIX Bootstrap, Rescue, PowerShell Bootstrap, the
updater) accept the canonical form and the legacy `<hash> *<path>` of a binary-mode `sha256sum` identically; any other line is a **syntax
error of the list** (reported as such, never as a missing file); paths must be relative, without `..`, `\`, or a leading `/`. Missing and
changed files are reported separately. Tests: `tests/distribution/test_manifest_contract.py`.
