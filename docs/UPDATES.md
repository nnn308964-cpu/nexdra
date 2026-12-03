# Updating Nexdra

Applies to Nexdra 0.14.0 (Alpha). The update system is **new in 0.14.0**. It is tested with local archives and a mock GitHub API, and the author ran
`check`, `diff`, `apply`, `rollback` and a wrong-repository error once against the real public repository on a Windows machine. It has not
been run on Termux or Linux (see [TEST_REPORT.md](../TEST_REPORT.md)).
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
  4. Discard your changes and update:  nexdra update apply --discard-changes   (a backup is made first; `update rollback` brings them back)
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
nexdra update status        # version, source, and any system files you changed
nexdra update check         # is there something newer upstream? (one small request)
nexdra update diff          # exactly which files would be added, changed or removed
nexdra update apply         # install it (asks nothing; use --dry-run first if you like)
nexdra update rollback      # undo the last update
```

Inside Nexdra the same commands are `/update status`, `/update check`, `/update diff`, `/update apply` (it shows what will change
and asks first) and `/update rollback`.

After `apply` the output tells you whether the Rust runtime must be rebuilt (source files changed: Bootloader `rebuild`, or
`cargo build --release -p nexdra-host`) and to restart Nexdra. The new `CHANGELOG` section is printed so you see what changed.

Nothing happens in the background. Nexdra never downloads or installs an update by itself.

### All commands

| Command | What it does |
|---|---|
| `status` | Installed version and commit, the source, whether updates are on, and the system files you changed or removed |
| `check` | Asks the source for its newest commit and `VERSION`; saves the answer. Needs the network |
| `diff` | Downloads the newest snapshot and lists what would change (`add`, `update`, `delete`, `conflict`) |
| `apply` | Installs it, but only if no system file was changed here. Options: `--dry-run` (also refused when files were changed, so a preview never hides the problem), `--discard-changes` (back up and discard your changes, then update), `--allow-downgrade`, `--from-zip FILE`, `--repo`, `--ref`, `--channel` |
| `rollback [--id ID]` | Restores the files the last (or a named) update changed, and removes the files it added |
| `recover` | After an update that was cut off (power loss, killed process): restores the files it had started to change |
| `verify` | Compares every system file with what was installed; exit code 1 if something differs |
| `restore PATH...` / `restore --all` | Puts changed or deleted system files back to the installed version (from a backup, the installed commit, or the newest snapshot if upstream did not change them) |
| `source show\|set\|reset` | Which repository updates come from (see below) |
| `detach` / `attach` | Switch updates off to keep your own changes / back on |
| `protect` / `unprotect` | Make system files read-only so an accidental edit fails instead of blocking updates |
| `history` | Past updates and the backups kept (the last 5) |
| `notify on\|off` | Opt in to one small check when Nexdra starts (at most every 12 hours); it prints a line if a newer version exists and never installs |
| `keygen --out PREFIX` / `sign --key FILE` | For maintainers: create an Ed25519 key pair and sign a release (see Signatures) |

Add `--json` before the command (`nexdra update --json status`) for machine-readable output.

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
* **Any change to a system file stops the update**, completely and before anything is written (see above). The only way past it without
  undoing your changes is `--discard-changes`, which backs yours up first and can be rolled back.
* **Backup first, then change.** Every file an update replaces or deletes is copied to `.nexdra-install/backups/<id>/` before it is
  touched. The last 5 updates are kept. A failure in the middle puts everything back automatically; a crash is repaired by `recover`.
* **Only one update at a time** (a lock file), and no update on top of an unfinished one.
* **Safe archives.** Absolute paths, `..`, backslashes, drive letters, links, names that differ only by letter case, archives that
  are too large or have too many files, and snapshots without a `VERSION` file are refused before anything is written.
* **No downgrade** unless you pass `--allow-downgrade`.
* **Git checkouts are left to git.** If the install folder is a git working tree, the updater refuses (override with `--allow-git`).
* **Your zones are never read, listed or touched**, and the updater cannot be pointed outside the install folder.

## First use

The first time any update command runs, the updater records the files it finds as the starting point ("adopts" the install) and says
so. **Do this on an install you have not edited.** If you edited system files before that moment, the updater cannot know and will
treat your edited version as the original, so a later update may replace it (a backup is always made first, and `rollback` restores
it). If you already customised things, use a fork, or keep the changes in `local/`.

## Limits

* Unless you install a trusted key (see Signatures), the snapshot is trusted as far as GitHub's HTTPS and the commit it names are trusted
  (see [SECURITY.md](../SECURITY.md)). Pin an exact commit with `--ref <40-character sha>` if you want to review it first.
* `restore` takes the original from a backup, from the installed commit, or (for an adopted install with no known commit) from the newest snapshot when upstream has not changed that file since. Where upstream has changed it, use `apply --discard-changes`.
* The updater does not rebuild the runtime or restart Nexdra; it tells you when to.
* Windows and macOS are Not Tested platforms (see [TEST_REPORT.md](../TEST_REPORT.md)); the updater itself was run on Windows during
  development.
