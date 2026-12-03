# Nexdra 0.15.7 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.7 changes how `/compact` (and the automatic compaction at 95% of the model's context window) shortens a long conversation: the summary is now
written by the model in one separate request, instead of by cutting the old messages mechanically. If that request fails, the mechanical summary is
used and you are told. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- **The model writes the summary.** `/compact` sends one extra request on your conversation: the model sees all of it, may not use tools, and
  answers with a summary of at most about 600 words. Everything older than the last two exchanges is replaced by that summary; the last two exchanges
  stay word for word. The request itself is not kept in your conversation, nothing is added to memory, and an unfinished task is neither recorded nor
  cleared.
- **It costs tokens.** The whole conversation is sent once to your provider for the summary, like any request. The automatic compaction does this only
  when the conversation has reached the limit (95% of the model's window by default; `/compact auto <1-100>` or `/compact auto off` changes that).
- **A safe fallback.** If the model request fails or returns nothing usable, the older messages are replaced by a mechanical summary (shortened
  questions and answers) and the message says why.
- **Waiting no longer freezes the screen**; the request runs in the background of the interface.
- The command menu description, `/compact auto` and the environment variables are unchanged.

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you must do afterwards

1. Restart other open Nexdra windows.
2. Rust code changed: the runtime must be rebuilt. Opening Nexdra rebuilds it on Linux, macOS and Termux; on Windows the update rebuilds it when Rust is installed.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- A model's summary can leave out or distort details, and details of old messages are not kept. The latest two exchanges and your saved memory are the reliable sources.
- The size that triggers the automatic step is an estimate of the saved conversation only (not the system prompt or tool descriptions).
- The new code was tested with a scripted model on GitHub's Linux runners, not with a real provider and not on an Android device; the Rust parts were compiled for ARM as a check only.
