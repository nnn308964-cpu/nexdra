# Nexdra 0.15.0 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End). Nothing here needs to be
memorised: it says what changes, what stays yours, and what you may have to do afterwards.

## In one paragraph

0.15.0 adds a proper **update system** to Nexdra (`nexdra update`), a better terminal workspace, a manager for MCP servers, skills and
extensions, and many reliability fixes for weaker AI models and for providers whose model lists are large. Your settings, conversations,
memory, providers, API keys and projects are **not** touched by any update.

## What is new

- **Updates**: the update system compares what was installed, what is on disk and what the repository now contains, then adds, changes
  and deletes only Nexdra's own files. It refuses to run if you changed one of those files, makes a backup before it changes anything,
  can undo the update (`nexdra update rollback`) and can update itself safely.
- **Update mode**: while an update installs, Nexdra accepts no new requests and shows this screen. When it ends it checks that
  everything is in place and, if anything is wrong, undoes the whole update by itself.
- **Every update explains itself**: each release carries a folder `updates/<version>/` that is shown here. An update without it is refused.
- **Workspace**: a scrollable interface with tabs, a status bar, an execution panel, a permission box and a diff viewer.
- **Extensions**: `/mcp`, `/extensions` and `/skills` to find, add and create MCP servers, skills and extensions; GitHub is in the catalog.
- **Reliability**: continuation after cut-off answers, repair of weak models' tool arguments, adaptive output limits, model discovery
  that no longer fails on large catalogues such as OpenRouter's.

## What stays yours

- Your configuration folder and data folder (providers, rules, memory, conversations): untouched.
- The `local/` folder next to Nexdra and `.nexdra-portable/` in portable mode: untouched.
- Your projects (the folders you run Nexdra on): untouched.

## What you may need to do after it finishes

1. Restart every other Nexdra window you have open: it still runs the old code.
2. If Rust source files changed, the runtime must be rebuilt. On Linux, macOS and Termux, opening Nexdra does it for you (the Bootloader
   rebuilds first); on Windows the update rebuilds it itself when Rust is installed. A rebuild can take several minutes.
3. Nothing else. No setting needs to be changed.

## If something goes wrong

- Run `nexdra update rollback` to undo this update.
- Run `nexdra update status` to see what is waiting for you and whether any file differs from what was installed.
- Run `nexdra update recover` if an update was cut off by a power loss.

## Known limits of this release

- The update system has been tested with local archives, a mock GitHub API and one real run against the public repository on Windows.
  It has not been verified on Termux or Linux by the maintainers.
- Updates are not signed by the project yet; they are as trustworthy as GitHub's HTTPS and the repository you chose.
