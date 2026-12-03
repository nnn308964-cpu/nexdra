# Nexdra 0.15.4 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.4 gives the project one single source of truth for its identity: the new file `release.conf` (product name, slug, version, channel and
repository). Nothing about how Nexdra works changes. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What is new

- **`release.conf`** is the only file that states the product name and version. The `VERSION` file, the Cargo workspace version,
  `Cargo.lock`, the distribution manifest, the SBOM, the file list, the user agent sent to AI providers and the names of the release
  archives are all derived from it by `sh scripts/set_version.sh`, and the release check refuses a release where one of them disagrees.
- **Release archives** are named from it (`<slug>-<version>.zip`), so a name can no longer drift from the version.
- The data folders Nexdra uses on your machine are deliberately **not** derived from the product name, so renaming the product can never
  orphan your settings.

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you may need to do afterwards

1. Restart other open Nexdra windows.
2. No program logic changed; a rebuild is only requested because the version number changed.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or run Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- Not yet run by the maintainers on Android/Termux ARM32.
