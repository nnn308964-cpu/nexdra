# Nexdra 0.16.0 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.16.0 turns on model assistance by default, adds completion of a command's items after you type its name and a space, adds `/adapters`
to manage adapter declarations from the interface, and adds a way to install Nexdra from a GitHub release with a checksum check. Your
settings, conversations, memory, providers, API keys and projects are not touched.

## What changed

- **Model assistance is on by default.** The model now helps order capability search results and understand what you ask for. It only
  reorders or proposes; it never grants a permission or runs anything, and if it fails or is slow Nexdra uses the deterministic result. It
  sends short capability summaries (names and one-line descriptions) to your model provider and can add cost and latency. The first request
  that uses it shows a one-time notice. **To turn it off:** set `NEXDRA_MODEL_ASSIST=0` (or only one part: `NEXDRA_MODEL_RANKING=0`,
  `NEXDRA_INTENT_MODEL=0`), or run with `--no-model-assist`.
- **Completion after the command name.** Type `/mcp ` and the menu lists the subcommands, your MCP servers and their tools; keep typing to
  narrow it (`/mcp ge`). The same works for `/adapters`, `/skills`, `/hooks`, `/workflows`, `/tools` and the commands with fixed choices
  (`/permission`, `/mode`, `/view`, `/acs`, `/rules`, `/update`...). Something that cannot be used now is listed with the reason, not hidden.
- **`/adapters`**: `list`, `show <id>`, `add` (step by step), `edit <id>` (shows the difference first), `remove <id>`. A declared adapter
  keeps only names of secrets, never their values. It stays a **draft**: declared adapters cannot run yet.
- **`/tools list`** and **`/workflows`** list what is registered.
- **Install from a release**: `scripts/get-nexdra.sh` downloads a release, checks it against the published `SHA256SUMS`, and unpacks it
  without running anything. A GitHub workflow publishes a release when a version tag is pushed.
- **Official source**: `nexdra update status` now says so when updates come from a repository other than the official one.
- The README now describes each feature by the problem it solves and its limit (`docs/problems/`).

## What stays yours

- Your configuration and data folders, the `local/` folder, `.nexdra-portable/`, and your projects.
- New: adapter declarations live in `adapters/` in your configuration folder. Updates never read, change or delete them.

## What you must do afterwards

Rust code changed, so the runtime is rebuilt on the next start (the Bootloader does it). Restart other open Nexdra windows.

## If something goes wrong

- `nexdra update rollback`, `nexdra update status`, `nexdra update recover`; or Rescue: `sh rescue/posix/rescue.sh`.
- If model assistance causes trouble, `NEXDRA_MODEL_ASSIST=0` turns it off without an update.

## Known limits

- No operating-system sandbox; approved commands run with your account's rights. The release archive is not signed.
- Declared adapters have no runtime: none can become ACTIVE, and none is connection-tested.
- Completion marks items that are disabled, need setup or are unsupported here; it does not yet mark items your permission rules deny.
- The release workflow and the installer were tested locally against a fake release; no real release had been published when this was written.
- What is still open from the owner's integration request is listed in `docs/INTEGRATION_STATUS.md`.
