# Updating Nexdra

Applies to Nexdra (Alpha). The snapshot updater was introduced in 0.14.0. Historical platform testing is recorded in [TEST_REPORT.md](../TEST_REPORT.md).
The unified Git/snapshot routing and cleanup changes have been exercised in the Linux sandbox; Windows, macOS, Android/Termux ARM64, and
Android/Termux ARM32 have **not** been tested for this change. This statement is not a claim of support on those platforms.
The design is explained in [architecture/UPDATE_SYSTEM.md](architecture/UPDATE_SYSTEM.md).

## The rule

> **Nexdra's own files are not yours to edit. Your files live elsewhere.**
> If you want the update system to keep working, never change a *system file*. Put everything of your own in the places below.
> If you must change the system, keep the changes in your own repository (a fork) and point the updater at it.

| What | Where | Touched by updates? |
|---|---|---|
| **System files**: the program, scripts, prompts, documentation | the install folder (everything not listed below) | **Yes**: added, changed and deleted to match the repository |
| Your settings, providers, rules, extensions, skills, workflows, agents, `update.json` | the **configuration directory** (`NEXDRA_CONFIG_DIR`, default `~/.config/nexdra`) | Never |
| Conversations, memory, checkpoints, registry, audit logs | the **data directory** (`NEXDRA_DATA_DIR`, default `~/.local/share/nexdra`, Windows `%LOCALAPPDATA%\Nexdra`) | Never |
| Portable-mode data | `.nexdra-portable/` in the install folder | Never |
| Your own files next to the program (scripts, notes, overrides) | `local/` in the install folder | Never |
| Build output | `target/` | Never (rebuild after an update that changed source files) |
| The updater's own records and backups | `.nexdra-install/` | Managed by the updater only |
| Your projects (the workspace you run Nexdra on) | anywhere else | Never |

The full list of protected paths is `update/ownership.json`. Anything not matched there is a system file.

Why this works: the updater remembers exactly what it installed (a SHA-256 for every system file). On each update it compares three
things for every file, the way git merges do:

| Installed (base) | On disk (yours) | Upstream (new) | What happens |
|---|---|---|---|
| = upstream | = installed | = installed | nothing to do |
| differs from upstream | = installed | new | **applied**: file added, replaced or deleted |
| any | **edited or deleted by you** | any | **the whole update is refused**: nothing is changed, you are told which files, and how to proceed |

### If you changed a system file, the update stops

The updater checks **every** system file before it does anything. If even one was edited, deleted, replaced by a link, had its executable
bit changed, or collides with a file upstream adds, **the update is refused completely**, not just for that file, and you see:

```
UPDATE REFUSED. 2 Nexdra system file(s) were changed on this computer, so nothing was updated.
  edited:                    kernel/src/lib.rs
  deleted:                   docs/USER_GUIDE.md

Choose one:
  1. Undo your changes, then update:   nexdra update restore --all     (then run update apply again)
  2. Keep your changes the right way:  move them to local/ or into your own fork, then `nexdra update source set you/fork`
  3. Stop updating this install:       nexdra update detach
  4. For portable/standalone installs only, replace changed system files: `nexdra update apply --discard-changes` (backed up first; `update rollback` restores them)
```

You are told before you try: `update status`, `update verify` and `update check` all list or warn about changed system files, and with
`update notify on` so does the line printed at start. Files you only *add* in system folders are listed as "extra" and do not block
(a new file that **collides** with one upstream adds does block). Because the check looks at every file, a half-customised system is
never produced by an update.

The record of what was installed is sealed with a checksum: if `.nexdra-install/state.json` is edited to hide a change, the updater
notices and refuses to continue (this guards against accidents and casual edits; it is not a lock against someone who can delete the
whole folder and re-adopt).

## Everyday use

```
nexdra update status        # version, detected installation type, source, and local changes
nexdra update check         # is there something newer upstream?
nexdra update diff          # exactly which files/commits would change
nexdra update apply         # selects Git or snapshot engine automatically
nexdra update rollback      # undo the last update
nexdra update recover       # safely resolve an interrupted update or rollback
nexdra update cleanup --dry-run --verbose  # preview conservative post-update cleanup
```

Inside Nexdra the same commands are `/update status`, `/update check`, `/update retry`, `/update diff`, `/update apply` (it shows what will
change and asks first) and `/update rollback`. `/update` alone does it in one step: it checks, shows the installed and available versions,
and asks before installing.

After `apply` the output tells you whether the Rust runtime must be rebuilt (source files changed: Bootloader `rebuild`, or
`cargo build --release -p nexdra-host`) and to restart Nexdra. The new `CHANGELOG` section is printed so you see what changed.

Nothing happens in the background. Nexdra never downloads or installs an update by itself.

### All commands

| Command | What it does |
|---|---|
| `status` | Detected installation type, installed version/commit, source/upstream, local changes, and pending recovery |
| `check` | Checks the snapshot source or fetches the configured Git upstream; saves the answer. Needs the network |
| `retry` | Checks again, but only when a stored GitHub rate-limit wait is over; before that it shows the time left and sends nothing |
| `diff` | Automatically uses Git commit/path comparison for a Git checkout or downloads a snapshot and lists file changes for portable/standalone installs |
| `apply` | Automatically selects the engine. Git requires a clean checkout with a configured HTTPS remote/upstream and only fast-forwards; snapshot installs use the existing three-way updater. Snapshot-only options include `--discard-changes`, `--from-zip FILE`, `--repo`, `--ref`, and `--channel`; both engines support `--dry-run` |
| `rollback [--id ID]` | Restores the previous snapshot backup or moves a Git checkout back to the pre-update commit, only while the updated Git commit is still at `HEAD` |
| `recover` | Resumes or safely aborts recovery from an interrupted Git/snapshot update or rollback; it never uses `git reset --hard` or `git clean` |
| `verify` | Compares every system file with what was installed; exit code 1 if something differs |
| `restore PATH...` / `restore --all` | Puts changed or deleted system files back to the installed version (from a backup, the installed commit, or the newest snapshot if upstream did not change them) |
| `source show\|set\|reset` | Which repository updates come from (see below) |
| `detach` / `attach` | Switch updates off to keep your own changes / back on |
| `protect` / `unprotect` | Make system files read-only so an accidental edit fails instead of blocking updates |
| `history` | Past update transactions and available restore points |
| `cleanup [--dry-run] [--verbose]` | Conservatively removes only verified updater caches and complete expired snapshot backups after a successful update; never sweeps installed distribution files or Git data |
| `cleanup --status` / `cleanup --policy` | Show the last cleanup report, or the retention policy and protected paths |
| `cleanup --keep-backups N` | Persist a rollback retention setting from 1 to 50 (default 5); `--dry-run` never saves a requested setting |
| `selftest` | Runs the update system's own checks (used automatically before a new updater is trusted) |
| `pending` / `done` | What the last update still asks of you (rebuild, restart) / clear that reminder |
| `notify on\|off` | Opt in to one small check when Nexdra starts (at most every 12 hours); it prints a line if a newer version exists and never installs |
| `keygen --out PREFIX` / `sign --key FILE` | For maintainers: create an Ed25519 key pair and sign a release (see Signatures) |

Add `--json` before the command (`nexdra update --json status`) for machine-readable output.

## When GitHub says "too many requests"

Without a token GitHub allows about 60 requests per hour per address. When it refuses, the updater does not just fail; it says when you can
try again:

```
GitHub API Rate Limit

Status: Rate limited (primary limit)
Limit: 60 requests/hour
Remaining: 0

Retry available in: 42 minutes
Reset time: 21:40 (local time)

Automatic retry: scheduled. ...
```

* **Where the time comes from.** `Retry-After` when GitHub sends it (usual for the secondary limit), otherwise `X-RateLimit-Reset` for the
  primary limit. A few seconds are added so a clock that runs slightly fast does not try too early. If GitHub gave no usable time (missing,
  invalid or absurdly far away) a fallback is used (about an hour for the primary limit, 90 seconds for the secondary one) and the message says
  "an estimate".
* **It is remembered.** The reset time is saved in `.nexdra-install/rate_limit.json`, so restarting Nexdra does not reset the countdown; the time
  left is always calculated from the saved time. An expired or damaged record is deleted.
* **No requests during the wait.** `check`, `diff` and `apply` stop before sending anything while the wait lasts. "Automatic retry" means that
  the first command after the reset time goes through by itself (`/update retry` does exactly that); Nexdra keeps no timer running in the
  background and the screen does not count down by itself - run `/update status` to see the time left.
* **A token is a separate allowance.** With a token in `NEXDRA_UPDATE_TOKEN` (or the variable named by `update source set --token-env`)
  GitHub allows far more requests; a wait recorded for anonymous access does not block token access, and the other way round.
* **Other failures are told apart.** A rejected token (401), a refused request that is not a rate limit (403), a GitHub server error (5xx) and a
  network problem each give their own message; a 403 or 429 is only treated as a rate limit when GitHub's answer says so.

## Choosing the repository (your own fork)

By default updates come from the repository named in `update/source.json` (the project's GitHub repository, branch `main`).
To follow your own fork or branch:

```
nexdra update source set yourname/nexdra-fork
nexdra update source set yourname/nexdra-fork --ref my-branch
nexdra update source set yourname/nexdra-fork --channel release     # newest published GitHub release instead of a branch
nexdra update source show
nexdra update source reset                                           # back to the project default
```

The choice is saved in `update.json` in your **configuration directory**, so it survives updates. `diff` right after `source set`
shows what switching to that repository would change before anything is applied.

A private repository needs a token: put it in an environment variable (default `NEXDRA_UPDATE_TOKEN`, or the name you give with
`--token-env`). The token is read when you run a command and is **never written to disk**. It is sent only to the configured API
host and is dropped if GitHub redirects the download to another host. A custom `--api-base` (GitHub Enterprise) must be `https`
(`http` only for localhost).

### Keeping your own changes

Two honest options:

1. **Fork.** Make your changes in your fork, then `update source set you/fork`. Updates merge your fork's files in; to get the
   project's newer work, merge upstream into your fork with git first.
2. **Detach.** `nexdra update detach` turns updates off and leaves everything as it is. `nexdra update attach` turns them back on;
   it refuses while system files differ unless you restore them, point at your fork, or accept your files as the new starting point
   with `attach --adopt-local`.

## What every update must contain

Every release carries a folder **`updates/<version>/`** with at least **`OVERVIEW.md`**, written for the person who is updating: what the
update does, what changes for them, what stays theirs, what they must do afterwards, how to undo it, and the known limits. Other `*.md`
files in the folder (for example `UPGRADE.md`) are shown after it.

* **It is mandatory.** The updater checks the downloaded snapshot before it changes anything. A snapshot without
  `updates/<its VERSION>/OVERVIEW.md`, or whose overview is empty or a few words, is **refused**: *UPDATE REFUSED. This update comes with no
  explanation.* There is no flag to skip it. If you maintain your own fork, add the folder to it.
* **It is shown during the update.** On a terminal the explanation fills the screen while the update installs, in a scrollable view
  (Up/Down, PageUp/PageDown, Home/End), with the phase and the progress bar underneath. When the update finishes the screen stays, so you can
  keep reading, until you press **Enter**. Without a terminal (a script, a pipe) the text is printed before the update starts. Use
  `--no-pager` to print it instead of the full-screen view.
* `update diff` lists the explanation files (or says `MISSING`), so you know before you apply.
* `update notes` shows the explanation of the installed version again; `update notes --version X` shows another version's.
* Maintainers: create the folder before a release; `scripts/release_check.py` and the update tests fail without it
  (see `updates/README.md` and `RELEASE.md`).

## Update mode

While an update replaces files, Nexdra is in **update mode**. It exists because an update that is half done is half old code and half new
code, and nothing should run on that.

What you see (`nexdra update apply`, or `/update apply` inside Nexdra):

```
====================================================================
 NEXDRA UPDATE MODE
 Do not close this window or turn the device off.
 Nexdra accepts no new requests until this ends.
====================================================================
  [ok] Checking what changes
  [ok] Backing up the files that will change
  [..] Installing the new files
       [##########----------]  52%  118/226
  [..] Checking that everything is in place
====================================================================
 UPDATE MODE ENDED  (14s)
====================================================================
```

What it does:

* **Starts** by writing a marker (`.nexdra-install/update-mode.json`) and refreshing it at every step.
* **While active**, the host (`nexdra-host`), the line interface and the full-screen workspace refuse to start a request and say why. A
  request that was already running is not interrupted by the marker (it only blocks new ones); finish or cancel it before updating.
* **Ends** when the update finishes, fails, is cancelled with Ctrl-C, or is refused. A marker left behind by a crash is ignored once it is
  older than half an hour, and `nexdra update recover` removes it at once (and refuses if an update really is running).
* `update apply --dry-run`, `check`, `diff` and `status` do **not** enter update mode: they change nothing.
* `--json` prints one JSON line instead of the screen.

### What happens when it finishes

1. **A health check runs first.** Every system file must be exactly what the new record says, `VERSION` must be the new version, the
   policy files must parse, and, if the update system itself changed, the new updater must pass its own self-test. If anything fails, the
   **whole update is undone automatically** and you are told; you are never left with a half-working install.
2. **Update mode ends** and Nexdra accepts requests again.
3. **You get a "WHAT HAPPENS NEXT" list**: restart every open Nexdra window (they still run the old code); rebuild the runtime if source
   files changed (the screen says so and gives the command); how to undo (`nexdra update rollback`); and what is new (the top section of
   the new `CHANGELOG`).
4. **Reminders survive.** The updater writes `.nexdra-install/pending.json`. Next time Nexdra starts it says so if a rebuild is still
   needed: the reminder clears itself once `target/release/nexdra-host` is newer than the update. A plain "restart" reminder ends with the
   start that you made after updating. `nexdra update status` shows what is waiting; `nexdra update done` clears it by hand.
5. **Cleanup.** Only after update verification succeeds, the updater removes verified cached snapshots and complete, unmodified snapshot backups beyond retention. It records `.nexdra-install/cleanup.json`; use `nexdra update cleanup --status` to inspect it. The default keeps 5 rollback backups (configurable from 1 to 50). Updater-stage backups, the final retained backup, Git history/refs, unknown data, and modified or unverified backups are preserved. Cleanup failures are reported as `PARTIAL` and do not undo a successful update.

## One update interface, two safe engines

All standard update commands first classify the install. A validated Git working tree routes to the Git engine; portable and standalone
snapshot installs route to the existing snapshot engine. An unknown or conflicted root is reported without choosing an engine. The Git engine
requires Git, a named branch, a configured HTTPS remote-tracking upstream, a clean index/worktree, and a fast-forward-only update. Dirty trees,
diverged/ahead branches, unsafe remotes, changed target symlinks or submodules, changes in `update/ownership.json` user zones, missing release notes, and failed post-update checks
stop the operation. Git commit signatures are not currently verified by this engine; status/diff say so. No automatic stash, `reset --hard`,
or `git clean` is used. Git rollback is available only before the branch moves again; it retains the original Git commit as a restore point.

## Post-update cleanup policy

Cleanup manages only `.nexdra-install/cache/`, `.nexdra-install/backups/`, and its own interrupted-deletion staging directory. Snapshot cache
archives are removed only when their SHA-256 integrity record matches; partial downloads are preserved for one hour and active updater work
is serialized with cleanup. Old snapshot backups are removed only when the updater can validate their sealed metadata, complete file list, and
backup contents; backups modified by hand, in legacy/incomplete formats, containing links/special files, or created for updater hand-off are
preserved. The newest configured number of valid restore points remains, and cleanup always retains the transaction that just succeeded. The final valid restore point is never pruned. Cleanup does not try to
infer obsolete distribution files from age or absence in the manifest, and does not touch user zones, `.git`, or arbitrary files.

The cleanup journal lets a later `nexdra update cleanup` resume an already-authorized deletion after interruption. A dry run reports candidates,
estimated bytes, scanned items, and exclusion reasons without deleting or changing the requested retention setting. `--verbose` lists all
exclusion reasons; `--status` shows the latest recorded report (status, failures, and bytes freed).

Snapshot updates also check available space before creating a journal or touching installed files. The estimate covers the files to back up,
the new files to stage, and a 16 MiB reserve. Rollback verifies the sealed transaction metadata and file hashes before restoring any backup.

Nexdra does not rebuild or restart itself: a rebuild takes minutes (on a phone, more than ten) and a restart would close your session, so
both stay your decision.

## Updating the update system itself

The updater is a system file like the others, so a release can change it. The risk is that an **old updater applies a new release with old
rules**, or that a **broken new updater leaves you unable to update again**. Nexdra handles this with a two-stage update, automatically:

1. The old updater notices that the snapshot contains a new `update/nexdra_update.py`. It first checks everything it normally checks
   (signature, downgrade, changed system files). If any of that refuses, nothing is touched.
2. **Stage 1:** it installs only the files under `update/` (with a backup).
3. The **new** updater must pass its **self-test** (`nexdra update selftest`: line-ending hashing, safe paths, the three-way rules, zones,
   and a whole mini update with rollback in a temporary folder). If it fails, stage 1 is undone and the old updater stays. Nothing else
   was changed.
4. **Hand-over:** the new updater, in a separate process, performs the rest of the update with its own rules.
5. If the hand-over fails for any reason, stage 1 is undone as well: the previous updater is back and the install is as it was.

You will see "Updating the update system itself first" and "Handing over to the new update system" on the update-mode screen. `update
rollback` undoes the last stage; run it twice to undo both.

The record format is versioned (`format`), and the updater upgrades an older record when it reads it, so a new updater can always read what
an old one wrote.

**If the installed updater is broken** (it cannot even start, or it refuses a fix that repairs it), use the new updater from a fresh copy
instead of the installed one. This always works because it needs nothing from the broken one:

```
# 1. Download the repository as a zip (GitHub: Code -> Download ZIP) and unzip it somewhere else, e.g. ~/nexdra-new
# 2. Run THAT updater against your install:
python ~/nexdra-new/update/nexdra_update.py --root /path/to/your/nexdra apply --from-zip ~/nexdra-main.zip
```

If it says system files were changed on a portable or standalone install, add `--discard-changes` (your changes are backed up first). Git checkouts do not support this option; commit, move, or revert local changes yourself before retrying. Your configuration, data, `local/` and
projects are never touched, whichever updater runs.

## After the update: rebuild, then open Nexdra

By default `nexdra update apply` finishes the job instead of leaving you with a to-do list:

1. **Rebuild what changed.** On Linux, macOS and Termux the update does not run `cargo` itself: it opens Nexdra through the package launcher
   (`sh nexdra`), and the **Bootloader** notices that the sources changed, rebuilds with its own progress board, keeps its build record
   consistent, and then starts Nexdra. On Windows (no Bootloader) the updater runs `cargo build --release -p nexdra-host` itself inside
   update mode, showing what is compiling. If `cargo` is missing or the build fails, the update **stays installed**, Nexdra is **not**
   opened, and you are told exactly what failed and what to run; the reminder stays until the runtime is rebuilt.
2. **Open Nexdra** in the same terminal, when the update ran on a terminal. The update-mode screen ends first, then
   `Opening the updated Nexdra...`. When you type `/update apply` *inside* Nexdra, this window hands over to the new one (the old process
   exits when the new Nexdra exits).
3. Nothing is opened for `--json`, in scripts, without a terminal, during a hand-over between two updaters, or after a failed build.

Turn either off for one run with `--no-rebuild` or `--no-start`, or for good in your configuration directory's `update.json`:

```json
{ "after_update": { "rebuild": false, "start": false } }
```

### The progress bar in other windows

The marker file that defines update mode also carries the phase and the progress (`done` / `total`). A **full-screen workspace** that is open
in another window while an update runs shows an "UPDATE MODE" box with the phase and a bar, and tells you when it has ended, so no window
sits silently refusing requests. (A request that was already running is not interrupted.)

## Updating without the network

Download the snapshot yourself (for example **Code → Download ZIP** on GitHub, or a release archive) and apply it from the file:

```
nexdra update diff  --from-zip nexdra-main.zip
nexdra update apply --from-zip nexdra-main.zip
```

The file is checked exactly like a download. Because no commit is known for a local file, `check` cannot tell later whether it is
current; use `diff`.

## Signatures (optional)

A snapshot can be signed. Without any trusted key the updater works as before and reports `signature: unsigned`. Once a trusted key
exists, **only a snapshot signed by one of your trusted keys is applied**; an unsigned, altered or wrongly signed snapshot is refused
before anything is written.

* Trusted keys are public keys (`*.pem`) in `update/trusted_keys/` (shipped with the install) and `<config>/update_keys/` (yours, for a fork
  you sign yourself).
* `nexdra update source set you/fork --require-signature on` refuses unsigned snapshots even when no key is installed yet.
* A maintainer signs a release like this, on a clean checkout of the exact commit:
  ```
  nexdra update keygen --out keys/release          # once; keep keys/release-private.pem secret
  nexdra update sign   --key keys/release-private.pem   # writes update/signature.json; commit it
  ```
  and commits `keys/release-public.pem` as `update/trusted_keys/release-public.pem`.
* The signature covers one SHA-256 over the path and hash of every system file (line endings ignored). Any later change to a system file
  invalidates it. It needs the **OpenSSL 3 command-line tool** (Termux: `pkg install openssl-tool`); if keys are trusted and OpenSSL is
  missing, updates are refused rather than skipped.
* The project does not sign its own commits yet, so the shipped `trusted_keys` folder is empty. Signing protects you only after a key you
  trust has been installed from a source you trust.

## What protects you

* **Nothing changes until `apply`**, and `--dry-run` shows the full plan first.
* **Any change to a system file stops the update**, completely and before anything is written (see above). On snapshot installs, `--discard-changes` backs up changed system files before replacing them. Git checkouts refuse all dirty working trees; preserve your changes yourself before retrying.
* **Backup first, then change.** Every file an update replaces or deletes is copied to `.nexdra-install/backups/<id>/` before it is
  touched. The last 5 updates are kept. A failure in the middle puts everything back automatically; a crash is repaired by `recover`.
* **Only one update at a time** (a lock file), and no update on top of an unfinished one.
* **Safe archives.** Absolute paths, `..`, backslashes, drive letters, links, names that differ only by letter case, archives that
  are too large or have too many files, and snapshots without a `VERSION` file are refused before anything is written.
* **No downgrade** unless you pass `--allow-downgrade`.
* **Git checkouts are routed automatically.** The Git engine uses a verified fast-forward only and blocks dirty/diverged trees; snapshot installs use the manifest/three-way updater. The legacy `--allow-git` flag does not bypass routing or safety checks.
* **Your zones are never read, listed or touched**, and the updater cannot be pointed outside the install folder.

## First use

The first time any update command runs, the updater records the files it finds as the starting point ("adopts" the install) and says
so. **Do this on an install you have not edited.** If you edited system files before that moment, the updater cannot know and will
treat your edited version as the original, so a later update may replace it (a backup is always made first, and `rollback` restores
it). If you already customised things, use a fork, or keep the changes in `local/`.

## Limits

* Unless you install a trusted key (see Signatures), the snapshot is trusted as far as GitHub's HTTPS and the commit it names are trusted
  (see [SECURITY.md](../SECURITY.md)). Pin an exact commit with `--ref <40-character sha>` if you want to review it first.
* `restore` takes the original from a backup, from the installed commit, or (for an adopted install with no known commit) from the newest snapshot when upstream has not changed that file since. Where upstream has changed it, portable/standalone installs can use `apply --discard-changes`; Git checkouts must resolve local changes manually.
* The updater does not rebuild the runtime or restart Nexdra; it tells you when to.
* For the unified routing and cleanup change, only the Linux sandbox test run was performed. Windows, macOS, Android/Termux ARM64 and
  Android/Termux ARM32 were not run here. In particular, Termux ARM32 compatibility is **not established**; do not infer support from the
  standard-library design.
