# Nexdra 0.15.5 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.5 fixes a leaked internal message and a duplicated greeting, a "memory store is already open" error after a cancelled request, and adds a
request journal, a model-registry status and a one-step `/update`. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- **A greeting is answered once and quietly.** The memory curator (a second model call after an answer) used to share the answer's stream, so its
  internal text ("Nothing to store ...") appeared after your greeting and made the interface print the answer twice. It now works silently, and
  greetings ("hello", "thanks", ...) also skip the long working manual, tools, memory lookup and the curator, so they cost far fewer tokens.
- **No more "store is already open".** There is one shared memory store per folder in a running Nexdra; the next request after a cancel starts at once.
- **Requests have a lifecycle and a journal.** Every request moves through defined states and is recorded on disk. If a request was running when
  Nexdra stopped, the next start tells you (it is never run again by itself, because its tools may already have had effects).
- **Models**: `/models status` shows per provider how many models are cached and when the last successful refresh was; a refresh runs in the
  background at start (every 15 minutes at most; `NEXDRA_MODELS_REFRESH_MINUTES=0` turns it off) and you are told once about meaningful changes.
  Your selected model is never changed: if its provider stops listing it you are told.
- **`/update`** alone now checks, shows installed and available versions and asks before installing.
- Repeated "request is still running" and cancellation notices are shown once with a count.

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you must do afterwards

1. Restart other open Nexdra windows.
2. Rust code changed: the runtime must be rebuilt. Opening Nexdra rebuilds it on Linux, macOS and Termux; on Windows the update rebuilds it when Rust is installed.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- This release was assembled without a local Rust compiler: the build was checked by GitHub's compilers (including ARM) but the new Rust code has not been
  run on Android/Termux ARM32 by the maintainers. If the rebuild fails, run `nexdra update rollback` and report the error.
