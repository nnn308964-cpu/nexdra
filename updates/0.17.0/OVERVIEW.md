# Nexdra 0.17.0 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.17.0 is a security and control release. Everything new is either off by default or only ever acts when you ask: an optional sandbox for
shell commands (with access to your own folders only when you allow it), secrets the model can use without seeing, credentials removed from
saved conversations, undo for what shell commands changed, limits on model requests, a health check, and a set of commands for deciding what
the agent may do. Your settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- **Optional sandbox for shell commands** (`NEXDRA_SANDBOX=auto`, off by default): read-only filesystem, your home hidden, only the workspace
  writable, no network unless you allow it. Linux uses Bubblewrap; macOS uses Seatbelt. **Windows and Android/Termux have no sandbox**, and
  shell commands are refused there while it is on. Check with `nexdra sandbox`.
- **Your own files, only with your yes:** `nexdra access grant PATH` (read-only unless `--write`, ends after 24 hours unless you say
  otherwise), or the agent asks and you decide. When nobody can be asked, the request waits in `nexdra pending`; you approve each one yourself.
- **Secrets the model never sees:** store one with `nexdra secrets set NAME` (typed hidden); a shell command can use `{{secret:NAME}}` and
  the value is removed from its output. Stored provider keys can be encrypted with `nexdra config encrypt-credentials` (your choice).
- **Credentials are removed from saved conversations**; `nexdra redact-saved --apply` cleans older saves.
- **Shell commands can be undone:** the workspace is copied before each command and `nexdra rollback` restores what it changed.
- **Limits and storage:** `nexdra limits` (shared by every Nexdra process), `nexdra storage` (what uses space, optional retention that removes
  nothing until you set it and run `prune --apply`).
- **`nexdra doctor`** checks the running system and says how to fix each problem. **`nexdra trust`**, **`nexdra preset`**, **`nexdra acs style`**
  (seven named permission styles), **`nexdra install-github`** (feature packages from a repository you trust), **`nexdra create`** (draft a skill
  package), **`nexdra help-files`** (short pages the agent can read to learn a feature).
- **Provider traffic is guarded:** a key is never sent over plain http, never follows a redirect to another host, and a name that points to an
  internal address is refused.
- **After a crash,** a plan step that was in progress is checked before it is repeated.
- Releases are now published automatically when a new version reaches `main` and the checks pass.

## What stays yours

Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects. New files this release adds live in your
state and configuration folders (`access.json`, `pending.json`, `retention.json`, `trust.json`, `presets.json`, `help_files.json`); updates never
read, change or delete them.

## What you must do afterwards

Rust code changed, so the runtime is rebuilt on the next start (the Bootloader does it). Restart other open Nexdra windows. Nothing else is
turned on for you: to use the sandbox set `NEXDRA_SANDBOX=auto`.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.
- `NEXDRA_SANDBOX=off` runs shell commands without isolation again; `nexdra help-files off` removes the help tool; `nexdra access clear` closes
  every folder you opened.

## Known limits

- The sandbox is off by default, covers the `sh` shell tool only (not PowerShell, not the Read and Write tools, not extensions), and was
  verified on one Linux and one macOS build server, not on your device.
- Secrets: a command that changes a secret's form (base64, splitting) before printing it defeats the output filter; the vault needs OpenSSL
  and does not open on Windows.
- Credentials removal is pattern based and does not find every possible secret.
- Windows: many tests still fail there (they need `sh` or Unix features); treat Windows as not verified. Android/Termux was not run for this release.
- The release archive is **not signed** (no release signing key is published yet); verify it against `SHA256SUMS`.
- What is still open is listed in `docs/INTEGRATION_STATUS.md`.
