# Nexdra 0.15.8 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.15.8 is a documentation and consistency release. It corrects version statements that had gone stale in the documents, says exactly which release
and environment each test result belongs to, and adds rules for AI assistants that work on the project plus an automatic check for the same mistakes.
Nothing you use day to day changes. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- **Documents no longer claim a wrong version.** Titles and sentences such as "(v0.13.0)" or "this repository is 0.13.0" were replaced by wording that
  says when something was introduced or what an old check was written against. The current version lives only in `release.conf` (shown by `nexdra version`).
- **The test report says what each section covers** (which release, which environment, who ran it) and what was never run.
- **`AGENTS.md` and `CLAUDE.md`**: instructions for AI assistants working on Nexdra. Their first rule is version discipline; they also repeat the rules
  about honest test claims, integrity checks and secrets.
- **A new check** (`python3 scripts/release_check.py --audit`, also part of `scripts/check.sh`): it lists every version string in the documents and
  reports statements that claim a version as "current" or put one in a title.
- The architecture notes now state that the scheduler is used by `nexdra-host serve` (an earlier note said it was not wired).

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.

## What you must do afterwards

Nothing. No Rust files changed in this release, so the runtime does not need to be rebuilt.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.

## Known limits

- The check finds the patterns it knows (a "current" claim or a version in a title); it cannot tell whether a test result in a document is true. That stays a human review.
- Which release the older sections of the test report belong to was not recorded when they were written; the report says so instead of guessing.
