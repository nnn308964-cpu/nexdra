# Nexdra 0.18.0 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.18.0 makes the agent easier to trust and easier to work with. It uses its everyday tools without being coaxed, can check that a service it
started really works, tells Nexdra's own files apart from yours and will not change them by mistake, remembers how you want it to work, and
lets you say once "you may edit files here for the whole session". It also fixes pasting, long pastes, Gemini tool calls and touch scrolling on
Termux. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- **The agent uses its tools.** `read`, `write`, `shell` and two helpers are offered from the first step; before, a model that did not think to
  "discover" them just answered in text. `NEXDRA_CORE_TOOLS=0` goes back to discovery-only.
- **Checks its own work:** `verify_service` confirms a local server is running and answering (this machine only), and every result now ends with
  an honest state: `COMPLETED_VERIFIED`, `COMPLETED_UNVERIFIED`, `PARTIALLY_COMPLETED`, `FAILED` or `CANCELLED`.
- **Nexdra's own files are protected:** the program's files can be read but not changed, deleted or added to by the agent unless you start the run
  with `--allow-system-edit`. **If you develop Nexdra with Nexdra, you need that flag.** `nexdra workspace explain PATH` says who owns a file.
- **Workspaces:** each folder the agent works in has a stable identity and a record of which files the agent created or changed
  (`nexdra workspace`, `/workspace`); `/resume` returns to the folder a conversation used.
- **Rules about how you want it to work:** `nexdra behavior` / `/behavior` (global, per project, per kind of task, or for one conversation), kept
  for future conversations; you can also just say it and approve what the agent proposes. They guide, they never grant permissions.
- **"You may do this for the whole session":** say it in your own words (Arabic or English); you are shown exactly what it covers (read, write,
  delete, run commands, in this folder, this session only) and it starts only after your yes. Network, installs and secrets always ask.
- **Long pastes become attachments** (over 8,000 characters, `NEXDRA_ATTACH_THRESHOLD`); pasting never sends a message by itself.
- **Long tool results are kept whole:** the agent gets a shorter version (every error line kept) and can fetch the rest with `retrieve_output`.
- **Readable output everywhere** (no raw JSON unless you add `--json`), completion for every command, readable `acs show` and `inspect`.
- **Fixes:** Gemini tool calls no longer fail with "missing thought_signature"; Termux touch scrolling no longer recalls old commands
  (on Termux a swipe is a stream of arrow keys, so Up/Down now scroll the conversation smoothly there and the command history is Ctrl+P / Ctrl+N;
  `NEXDRA_ARROWS=history` restores the old keys; `/scroll test` shows what your phone sends).

## What stays yours

Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects. New files live in your state and
configuration folders (`workspaces/`, `attachments/`, `behavior.json`, `delegation-audit.jsonl`); updates never read, change or delete them.

## What you must do afterwards

Rust code changed, so the runtime is rebuilt on the next start (the Bootloader does it). Restart other open Nexdra windows.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.
- `NEXDRA_CORE_TOOLS=0`, `NEXDRA_COMPRESSION=0`, `NEXDRA_MOUSE=0` and `NEXDRA_ATTACH_THRESHOLD=off` switch the new behaviours off one by one.

## Known limits

- **Not run on real devices:** the Termux scrolling fix comes from reading Termux's code and tests of the sequences, and the Gemini fix was
  tested with mocked replies. Please try both and report.
- Long-result shortening (NACL) is a first slice: no input or history compression, no `/compression` command, sizes counted in bytes.
- Workspace conversation folders, `/workspace clean`, per-subagent workspaces and delegation to subagents are not done.
- The system-file guard does not catch a shell command that writes through a script or redirect it cannot analyse.
- Windows: many tests still fail there (they need `sh` or Unix features); treat Windows as not verified. Android/Termux was not run for this release.
- The release archive is **not signed** (no release signing key is published yet); verify it against `SHA256SUMS`.
- What is still open is listed in `docs/INTEGRATION_STATUS.md`.
