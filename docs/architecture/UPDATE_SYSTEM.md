# Update system architecture

Status: Alpha. Implemented in `update/nexdra_update.py` (Python standard library only), configured by `update/ownership.json`
and `update/source.json`. User guide: [../UPDATES.md](../UPDATES.md).

## Goals and decisions

| Goal | Decision |
|---|---|
| Give every install one update interface | `InstallationDetector` selects a validated Git engine for working trees and the existing snapshot engine for portable/standalone installs; unknown/conflicted roots fail closed |
| Update without requiring Git on snapshot platforms | Download GitHub's snapshot (`zipball`) of an exact commit and compare file contents |
| See what changed and apply exactly that | A three-way comparison of SHA-256 hashes: base, local, remote (the same idea as a git merge, without history) |
| Never lose a user's files | Strict separation of ownership: system files vs user zones (below); everything the updater replaces is backed up first |
| Stop users editing system files by accident | A written rule, `status`/`verify` that name modified files, conflicts that block, optional read-only protection |
| Let a user follow their own fork | `source set`, stored in the user's configuration directory, validated before saving |
| Be safe on a flaky phone | Staging, backup-then-change, a journal, rollback, automatic restore on failure, `recover` after a crash |
| Not depend on the software being updated | The updater is one Python file with no imports from Nexdra; it can update itself (it is replaced last in the same pass; the running copy is already loaded) |

Not chosen, on purpose: automatic background updates (the user decides when code on their machine changes); unconstrained `git pull`
(the Git engine fetches a configured upstream and permits only a clean fast-forward); a binary diff format (a snapshot per commit is simple and verifiable, and the project is small);
trusting every snapshot by default (signatures are supported and, once a trusted key exists, mandatory; see below; the project has not published a signing key yet).

## Ownership: who may change what

```
Install folder  (the system)                        Outside the folder  (the user)
  kernel/, runtime/, host/, interfaces/ ...  ->      configuration directory   providers, rules, update.json, extensions, skills
  prompts/, docs/, scripts/, update/         ->      data directory            conversations, memory, checkpoints, audit
  VERSION, CHANGELOG.md ...                           workspaces                the user's projects
  -- user zones inside the folder (never touched) --
  local/   .nexdra-portable/   target/   .nexdra-install/   .nexdra/   node_modules/   __pycache__/   *.local   .env*
```

`update/ownership.json` defines `user_zones` (never read or changed), `not_installed` (repository metadata such as `.github/`),
and `rebuild_triggers` (changes that need a rebuild). When an update ships a newer policy, the union of old and new user zones is
used, so a protection can be added but is never lost. Nexdra itself already keeps user data outside the install folder; this document
makes that a rule, and `local/` gives users a place inside it.

## State

`.nexdra-install/` (inside the install folder, in the zone the updater alone manages):

| File | Content |
|---|---|
| `state.json` | `files`: for every system file `[sha256, executable]` as installed; `installed`: version, commit, repository, time; flags `detached`, `protected`; the last 50 updates |
| `journal.json` | The plan being applied and its status (`applying`, `done`, `rolled_back`) |
| `backups/<id>/` | `files/` (originals of every replaced or deleted file), `state-before.json`, `meta.json` (what was added) |
| `cache/<sha>.zip` | The snapshot of the commit being applied; removed after success |
| `cache/<sha>.zip.sha256` | SHA-256 integrity record required before cleanup may remove a cached archive |
| `git-updates.json` | Git-engine transaction history, including compatible `at`, `from`, `to`, `changed`, and `changed_paths` fields |
| `git-journal.json` | Git fast-forward or rollback intent and recovery state |
| `cleanup-journal.json`, `cleanup.json` | Resumable cleanup operation and latest result report |
| `cleanup-trash/` | Isolated old backup directory while an authorized recursive deletion is in progress |
| `last_check.json` | The newest answer of `check` |
| `lock` | A lock file (process id and time); stale locks from dead processes are cleared |

The user's own setting (`update.json`) is in the configuration directory, not here, so reinstalling the system does not forget it.

## The algorithm

For each path `p`, with `b` = installed hash, `l` = hash on disk, `r` = hash upstream (a missing file is `None`):

```
r == b                       no upstream change; if l != b it is `modified` / `missing`
r != b and l == b            apply:  b None -> add,  r None -> delete,  else update
r != b and l == r            already the new content: record only
r != b and l != b and l != r conflict
```

A file's identity is its hash **and, where the system has one, its executable bit** (`CHECK_MODE`). `modified`, `missing` and `conflict` are
all *blockers*: snapshot `apply` refuses before any write when the plan contains any of them. For snapshot installs, `blocked_message` names
the ways out (restore, move to `local/` or a fork, `detach`, or explicitly choose `--discard-changes`). That option replaces blockers with
the new snapshot's content after backing them up. Git checkouts use separate clean-working-tree preflight rules and never accept
`--discard-changes`; users must commit, move, or revert local changes themselves. Files that exist only locally (`extra`) are listed but do
not block a snapshot unless they collide with a new upstream file.

`make_plan` is a pure function over three dictionaries, so these rules are unit-tested without a disk.

Snapshot `apply` then runs: refuse if detached, a Git checkout, or an unfinished journal -> take the lock -> resolve the source to an exact
commit -> download (or use `--from-zip`) -> open the archive safely -> compute the plan against the **current** disk -> refuse downgrades
-> handle conflicts per `--on-conflict` -> write the journal -> copy the originals of every file to be replaced or deleted into
the backup -> write each new file to a temporary name and `os.replace` it into place (executable bit from the archive, read-only
when protection is on) -> delete removed files and the folders they leave empty -> write the new state -> mark the journal `done` ->
report what changed, whether a rebuild is needed, and the new CHANGELOG section. Only after post-update health checks succeed does cleanup
prune verified cache entries and complete snapshot backups beyond retention.

For Git installs, the router requires a real Nexdra working tree, clean index/worktree, named branch, HTTPS remote, and matching
remote-tracking upstream. Under a shared install lock it fetches that upstream, refuses ahead/diverged histories and changes in the union of
old/target user zones, then creates a restore ref under `refs/nexdra/update-backups/` and performs
`git merge --ff-only --no-overwrite-ignore`. It verifies the target `VERSION`, release notes, ownership policy, distribution manifest when
present, and the new updater self-test before completing the journal. Git commit signatures are not currently verified; this is disclosed in
check/diff output. The Git backend never stashes, uses `reset --hard`, or invokes `git clean`.

Git rollback writes an intent journal before changing the index/worktree, rechecks the branch and clean state under the lock, then uses
`git reset --merge` to return to the previous update commit. Recovery either verifies/completes the rewind or restores the pre-rollback commit
without overwriting conflicting local edits. The original update commit remains reachable from its restore ref. This avoids creating an
updater rollback commit that would block later fast-forward updates.

Post-update cleanup is deliberately narrower than distribution garbage collection. It considers only updater-owned cache entries and snapshot
backup directories. Cache archives require a matching sidecar SHA-256; partial downloads younger than one hour are retained. Backup pruning
requires valid sealed state and metadata, complete recorded contents, and hash/mode agreement for every rollback file. It keeps the configured
1-50 valid backups (default 5), never removes updater-stage restore points, and never sweeps installed files, `.git`, user zones, unknown paths,
modified/unsealed backups, or the final valid rollback copy. Deletions are journaled one item at a time; a backup moves atomically to
`cleanup-trash/` before recursive removal. On interruption, the next cleanup resumes deletion of that already-approved, isolated item and
reports it. `--dry-run` uses the same install lock and reports candidates/estimated bytes/exclusions without deleting or saving policy.

Any exception after the journal is written calls the same code as `rollback`: restore from the backup, remove added files, restore
`state-before.json`. A hard crash leaves the journal `applying`; every later `apply` refuses until `recover` runs the same rollback.

## Source

`Source` talks to the GitHub REST API (or a compatible one):

* `GET /repos/{repo}/commits/{ref}` resolves a branch, tag or commit to an exact 40-character commit. With channel `release`, the ref is
  first the tag of `GET /repos/{repo}/releases/latest`.
* `GET /repos/{repo}/contents/VERSION?ref={sha}` gives the version cheaply for `check`.
* `GET /repos/{repo}/zipball/{sha}` downloads that exact commit, streamed with a size limit.

Settings merge in this order, strongest last: `update/source.json` (system default), `<config>/update.json` (the user's choice),
command-line flags. All fields are validated (`owner/name` shape, no `..` in refs, `https` API or localhost, the token variable *name*
shape) before use or before being saved. The token comes from an environment variable only; the redirect handler drops the
`Authorization` header when GitHub redirects to another host.

## Safety properties (snapshot coverage in `update/tests/test_update.py`; Git routing and cleanup coverage in `update/tests/test_unified_cleanup.py`)

* Files in user zones are never in any plan and are never deleted, even if absent from the new snapshot.
* A locally edited, deleted or re-moded system file blocks a snapshot update unless the user explicitly chooses `--discard-changes`, after which a backup exists. Git updates refuse every dirty index or working tree; no stash, overwrite, or clean is attempted.
* The state record and completed snapshot backup metadata carry checksums (`seal`); rollback verifies metadata and file hashes before restoring.
* Unsafe archive paths, case collisions, links, oversize archives and snapshots without `VERSION` are refused before any write.
* A write failure half-way restores every verified file; a killed process is repaired by `recover`. Snapshot apply estimates backup and staging space before writing, with a 16 MiB reserve.
* One update/cache-cleanup operation at a time; no downgrade without the flag; Git updates are clean, verified fast-forwards only and refuse changed symlink or submodule targets.
* New requests cannot start while an update replaces files (update mode), and a failed post-update check undoes the update.
* An updater that fails its self-test, or whose hand-over fails, is rolled back; the old updater stays in charge.
* The token is never stored; a wrong repository, a missing repository, a private repository without a token, rate limiting and an
  unreachable network each produce a specific message and change nothing.
* Cleanup only removes recognized updater cache entries with valid integrity records and complete, sealed snapshot backups beyond retention; it retains the just-completed transaction and reports deletions resumed after interruption. It never infers stale distribution files from age or manifest absence.

## The explanation folder

`read_notes(archive, version)` runs inside `Install.prepare`, so every path that applies a snapshot (full update, the first stage of a
self-update, a hand-over) refuses a snapshot without `updates/<version>/OVERVIEW.md` (at least 80 non-space characters) before anything is
written. The folder is a system file like any other, so it is added, changed and (for old versions) kept by the normal plan. The screen is
`NotesScreen`: the notes are wrapped by `wrap_notes`, `render_screen` produces exactly `rows` lines (title, scrollable body with ^/v markers
and a "from-to of total" position, phase, progress bar, keys), `apply_key` moves the scroll, and the update itself (`work`) runs in a worker
thread while the main thread reads keys (`KeyReader`: `msvcrt` on Windows, `termios` elsewhere) and redraws only the changed lines in the
terminal's alternate screen, so the scrollback is untouched. The result (or the error) of the worker is delivered after the person presses
Enter. All of it is injectable (keys, output, size), so the whole flow is unit-tested without a terminal; the real key readers are not.

## Update mode

`UpdateMode` (in `nexdra_update.py`) wraps `apply`: it writes `.nexdra-install/update-mode.json` (pid, time, phase), refreshes it at every
phase, draws the screen (plain ASCII, one progress line redrawn in place on a terminal, one line per phase otherwise), and removes the marker
on exit, on error and on Ctrl-C. Consumers: `host/src/session.rs::update_mode_message` (refuses `run_session`; a marker over 30 minutes old is
ignored), `interfaces/cli_typescript/updater.ts::updateModeNotice` (used by the line REPL, the workspace and the start-up banner).
`update_mode_active` (Python) additionally ignores a marker whose process is gone and which is older than two minutes. `recover` removes a
stale marker and refuses while a live update owns it.

After the files are written, and before the journal is closed, `health_check` runs (files equal the new record, `VERSION`, policy JSON, and the
new updater's self-test when the updater changed). A failure calls the same restore as `rollback`. On success the updater writes
`pending.json` (`rebuild` when a file matched `rebuild_triggers`, `restart`), which `pending --ack` (called at every start of the CLI) uses to
remind the person; a rebuild reminder clears when `target/release/nexdra-host` is newer than the update, a restart reminder at the next start.

After verified successful updates, `Install.cleanup` runs under the install lock (Git reacquires it after its fast-forward). It writes an
operation journal and report containing transaction/version/time, scanned/deleted/excluded counts, candidate and freed bytes, exclusion
reasons, and failures. A cleanup failure is reported as `PARTIAL`; it does not roll back a previously verified update. Commands are
`update cleanup --dry-run [--verbose]`, `update cleanup [--verbose]`, `update cleanup --status`, and `update cleanup --policy`. A requested
`--keep-backups N` is persisted to `<config>/update.json` only for a real cleanup. `update cleanup` resumes an interrupted cleanup;
`update recover` handles interrupted update/rollback journals.

## After the update

`finish_after_update` runs inside update mode, after the health check. It is skipped unless the command line asked for it
(`args.auto_after`), so library use and tests never build or launch anything. Settings: `after_update_settings` (flags, then
`update.json`, default on). On POSIX it only records `rebuild.by = bootloader` and `open_nexdra` runs the launcher, because the
Bootloader owns build fingerprints and last-known-good state: a build made behind its back would be repeated at the next start. On Windows
`build_runtime` runs `cargo build --release -p nexdra-host`, streams the lines (a live "compiling X" status, the marker refreshed so it
never goes stale during a long build) and returns `{ok, why, tail}`; a failed build does not roll back the update and blocks the automatic
start. `open_nexdra` runs after update mode has ended and the summary is printed. `UpdateMode` writes `done` / `total` into the marker
(throttled), which `updateModeStatus` / `updateScreenLines` (TypeScript) turn into the overlay of any other full-screen workspace.
Inside Nexdra, `/update apply` runs the updater with `--no-start`, checks the updater's history for a new full update, and hands over to
`relaunchNexdra`.

## Updating the updater

`apply` first runs `prepare` (signature, downgrade, any changed system file). If the snapshot changes `update/nexdra_update.py`, the update
becomes two-stage (`_two_stage`): stage 1 applies only paths under `update/` (`only_prefix`) and leaves the installed version and commit
unchanged (so a failure cannot leave a half-version recorded); the new code must pass `selftest` as a separate process; then the new code is
started as `apply --handoff --from-zip <the same archive>` and does the rest (it does not take the lock or enter update mode again: the parent
holds both). Failure of the self-test or of the child restores stage 1 from its own backup. History records `stage: updater` and `stage: full`.
`migrate_state` upgrades old record formats on read. Break-glass: run the updater from a fresh copy with `--root` pointing at the install (see
[UPDATES.md](../UPDATES.md)).

## Signatures

`update/signature.json` in a snapshot holds `tree_sha256` (a SHA-256 over the sorted `path<TAB>hash` lines of every system file except the
signature file) and an Ed25519 signature of that hex string. Verification recomputes the digest from the downloaded files, then checks the
signature with `openssl pkeyutl -verify -rawin` against each trusted public key (`update/trusted_keys/*.pem`, `<config>/update_keys/*.pem`).
Rules: no keys and `require_signature` off -> unsigned snapshots are allowed and reported; any key (or the setting) -> unsigned, altered, or
foreign-signed snapshots are refused before any write; OpenSSL missing while keys exist -> refused (fail closed). `keygen` and `sign` are the
maintainer's tools and never overwrite a key. No Python crypto library is used: OpenSSL is already the project's one optional external program.

## Interfaces

* `nexdra update ...` -> `interfaces/cli_typescript/updater.ts` runs `update/nexdra_update.py` with the install folder as `--root`.
* `/update` in the REPL and the workspace; `/update apply` previews and asks before installing.
* The Python file is also directly runnable (`python update/nexdra_update.py --root DIR status`), which is how the tests drive it.

## Interaction with the rest of Nexdra

* **Bootstrap / Bootloader**: they verify the distribution against `manifests/files.sha256`. That list is regenerated by
  `scripts/gen_manifests.sh` at release time; after an update that changed those files, `--verify` compares against the new list that
  came with the update.
* **Rebuild**: `rebuild_triggers` mark source and build files. The updater reports `needs_rebuild`; it does not run `cargo`.
* **Extensions, skills, memory, conversations**: all live outside the install folder, so updates cannot reach them.
* **Release process**: `RELEASE.md` now includes keeping `update/ownership.json` correct when new top-level user-facing folders are added.

## Open items (not implemented)

* Publishing a project signing key and signing releases (the mechanism exists; no key is shipped).
* A background scheduler: the only automatic action is the opt-in start-up check (`update notify on`).
* Delta downloads; today a full snapshot is downloaded per update (a few MB).
* Rebuilding and restarting automatically after an update.
