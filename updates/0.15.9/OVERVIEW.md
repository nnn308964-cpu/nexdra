# Nexdra 0.15.9 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.9 is a small fix to how the interface starts the conversation-compaction step (`/compact` and the automatic compaction). The compaction
behaviour you see does not change. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- The interface now starts the compaction request through the same host connection as everything else, instead of starting its own program each
  time. In normal use nothing looks different; the change makes the interface testable with a stand-in host, which two automated tests of
  consecutive requests had been failing on since 0.15.7 (on GitHub's Linux runners, where the real host exists and its start-up delayed the next request).
- No Rust code changed, so the runtime does not need to be rebuilt.

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you must do afterwards

Restart other open Nexdra windows.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- Whether the two tests now pass on GitHub's Linux runners was not known when this was written; check the Actions page for the commit you use.
