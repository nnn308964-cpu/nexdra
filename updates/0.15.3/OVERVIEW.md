# Nexdra 0.15.3 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.3 fixes a startup failure introduced in 0.15.1 and 0.15.2: the list of file fingerprints (`manifests/files.sha256`) was published in a
wrong format and with fingerprints of Windows-style copies of the files, so Nexdra stopped with `BOOT-005` and Rescue called 20 healthy files
"changed". Your settings, conversations, memory, providers, API keys and projects are not touched.

## What was wrong, and what is fixed

- **The list is now written in one fixed format** (64 lowercase hex digits, two spaces, the path) and its fingerprints are those of the files
  everyone receives. The generator never copies the checksum tool's own output any more.
- **Every reader accepts the same format**: the POSIX Bootstrap, Rescue, the PowerShell Bootstrap and the updater. The old ` *name` form is read
  the same way everywhere; anything else is reported as a *syntax problem of the list*, not as missing files.
- **Rescue tells the causes apart**: list syntax, missing files, changed files. A broken list no longer makes healthy files look damaged.
- **The updater checks a release against its own list** before it writes anything, and checks the installed files against it afterwards. A
  release whose list does not match its files is refused; a mismatch after the install undoes the update.
- **One place states the version**: the `VERSION` file. Documents no longer repeat it and the crates inherit it, so a release changes a few
  files instead of nearly all of them (`scripts/set_version.sh`).

## If your installation already shows BOOT-005

The files themselves are fine; only the list is wrong. Update from the folder where Nexdra is installed (this does not need Nexdra to start):

    python3 update/nexdra_update.py apply

If you also edited or deleted Nexdra's own files and the updater refuses, `python3 update/nexdra_update.py apply --discard-changes` replaces
them with the release's copies after backing yours up (`update rollback` brings them back). Your data folders are never touched.

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you may need to do afterwards

1. Restart other open Nexdra windows.
2. No Rust logic changed; a rebuild is only requested because crate version numbers are now inherited.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or run Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- The Bootstrap's own check was exercised on Linux-style paths by tests; it has not been run by the maintainers on Android/Termux ARM32.
