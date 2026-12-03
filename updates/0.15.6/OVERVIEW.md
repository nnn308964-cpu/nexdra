# Nexdra 0.15.6 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.6 adds two things: a `/compact` command that shrinks a long conversation (Nexdra also does it by itself before the context fills up), and a
clear message when GitHub makes the updater wait ("GitHub API Rate Limit": how long, until when, and no useless requests meanwhile). Your settings,
conversations, memory, providers, API keys and projects are not touched.

## What changed

- **`/compact`.** Older messages of the current conversation become one short summary; the latest two exchanges stay word for word. It runs on
  your device without calling any model, so it costs nothing. Memory, files and settings are not changed, and nothing new is stored.
- **Automatic compaction.** Before a request, if the saved conversation has reached 95% of the selected model's context window (from the model
  registry), Nexdra compacts it and tells you in one line. You control it: `/compact auto 90` (any 1-100), `/compact auto off`, `/compact auto on`
  (saved); or the environment: `NEXDRA_COMPACT_PERCENT` and, for an exact number of tokens, `NEXDRA_COMPACT_AT_TOKENS` (`0` = off). If the
  model's window is not known, 16,000 tokens is used. `/compact` still works when the automatic step is off.
- **GitHub rate limit, explained.** When GitHub refuses requests because too many were made, the updater now says which kind of limit it is, how
  many requests are allowed, the time left, and the clock time when it ends. That time is saved on disk, so restarting Nexdra does not reset it,
  and no request is sent to GitHub before it. Without a reset time from GitHub, an estimate is used and labelled as an estimate. A token in
  `NEXDRA_UPDATE_TOKEN` gives a larger allowance.
- **`/update status`** shows the wait (if any); **`/update retry`** checks again once the wait is over (before that it only shows the time left);
  **`/update check`** works as before and stops early during a wait. Other failures are told apart: a rejected token, a refused request,
  GitHub's own errors and network problems no longer all read as "rate limit".

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you must do afterwards

1. Restart other open Nexdra windows.
2. Rust code changed (the `compact` command): the runtime must be rebuilt. Opening Nexdra rebuilds it on Linux, macOS and Termux; on Windows the update rebuilds it when Rust is installed.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- The size is an estimate of the saved conversation only (not the system prompt or tool descriptions), so 95% of the window is approximate. Each request is also trimmed by the agent's own context budget, independent of this step.
- The summary is mechanical (shortened questions and answers), not written by a model; details of old messages are not kept in it. The latest two exchanges and your saved memory are the reliable sources.
- The wait time is calculated from the stored time whenever you look; the screen does not tick by itself. The first check after the wait runs when you ask for it (or at the next automatic check); Nexdra does not keep a timer running in the background.
- The new Rust code was not compiled or run on the machine this release was prepared on; GitHub's build checks it. If the rebuild fails, run `nexdra update rollback` and report the error.
