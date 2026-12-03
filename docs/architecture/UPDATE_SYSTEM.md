# Update system architecture

Status: Alpha 0.15.0. Implemented in `update/nexdra_update.py` (Python standard library only), configured by `update/ownership.json`
and `update/source.json`. User guide: [../UPDATES.md](../UPDATES.md).

## Goals and decisions

| Goal | Decision |
|---|---|
| Update the harness without git (git is not installed on Termux by default) | Download GitHub's snapshot (`zipball`) of an exact commit and compare file contents |
| See what changed and apply exactly that | A three-way comparison of SHA-256 hashes: base, local, remote (the same idea as a git merge, without history) |
| Never lose a user's files | Strict separation of ownership: system files vs user zones (below); everything the updater replaces is backed up first |
| Stop users editing system files by accident | A written rule, `status`/`verify` that name modified files, conflicts that block, optional read-only protection |
| Let a user follow their own fork | `source set`, stored in the user's configuration directory, validated before saving |
| Be safe on a flaky phone | Staging, backup-then-change, a journal, rollback, automatic restore on failure, `recover` after a crash |
| Not depend on the software being updated | The updater is one Python file with no imports from Nexdra; it can update itself (it is replaced last in the same pass; the running copy is already loaded) |

Not chosen, on purpose: automatic background updates (the user decides when code on their machine changes); in-place `git pull`
(needs git, overwrites silently); a binary diff format (a snapshot per commit is simple and verifiable, and the project is small);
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
all *blockers*: `apply` refuses the whole update, before any write, when the plan contains any of them, and `blocked_message` names each kind
and the four ways out (restore, move to `local/`/fork, `detach`, `--discard-changes`). With `--discard-changes` each blocker takes the
new snapshot's content (modified and conflicting files are replaced, deleted files are written again), after being backed up. Files that
exist only locally (`extra`) are listed but do not block unless they collide with a new upstream file.

`make_plan` is a pure function over three dictionaries, so these rules are unit-tested without a disk.

`apply` then runs: refuse if detached, a git checkout, or an unfinished journal -> take the lock -> resolve the source to an exact
commit -> download (or use `--from-zip`) -> open the archive safely -> compute the plan against the **current** disk -> refuse downgrades
-> handle conflicts per `--on-conflict` -> write the journal -> copy the originals of every file to be replaced or deleted into
the backup -> write each new file to a temporary name and `os.replace` it into place (executable bit from the archive, read-only
when protection is on) -> delete removed files and the folders they leave empty -> write the new state -> mark the journal `done` ->
prune to the last 5 backups -> report what changed, whether a rebuild is needed, and the new CHANGELOG section.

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

## Safety properties (each has a test in `update/tests/test_update.py`)

* Files in user zones are never in any plan and are never deleted, even if absent from the new snapshot.
* A locally edited, deleted or re-moded system file refuses the whole update unless `--discard-changes`, and then a backup exists.
* The state record carries a checksum (`seal`) over the recorded files and the installed commit; an edited record is refused.
* Unsafe archive paths, case collisions, links, oversize archives and snapshots without `VERSION` are refused before any write.
* A write failure half-way restores every file; a killed process is repaired by `recover`.
* One update at a time; no downgrade without the flag; git checkouts refused by default.
* New requests cannot start while an update replaces files (update mode), and a failed post-update check undoes the update.
* An updater that fails its self-test, or whose hand-over fails, is rolled back; the old updater stays in charge.
* The token is never stored; a wrong repository, a missing repository, a private repository without a token, rate limiting and an
  unreachable network each produce a specific message and change nothing.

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
