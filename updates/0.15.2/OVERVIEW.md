# Nexdra 0.15.2 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.2 adds one command to the interface: `/update-mode`. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What is new

- **`/update-mode`**: type `/` in the workspace and pick it (or type it). Nexdra shows what the update would change, asks you to confirm, and
  then installs it on the update screen: this explanation, the current phase and a progress bar. When it ends, Nexdra checks that everything is in
  place (and undoes the update by itself if not) and, if you allowed it, opens the updated Nexdra.
- It is the same guarded flow as `/update apply`: nothing is installed without your confirmation, and it refuses if you changed Nexdra's own files.

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/` and your projects.

## What you may need to do afterwards

1. Restart other open Nexdra windows: they still run the old code.
2. The version number inside the Rust crates changed (no program logic did), so a rebuild may be requested; it only makes `nexdra version` report 0.15.2.

## If something goes wrong

- `nexdra update rollback` undoes this update; `nexdra update status` shows what is waiting; `nexdra update recover` clears a cut-off update.

## Known limits

- Updates are not signed by the project yet; they are as trustworthy as GitHub's HTTPS and the repository you chose.
