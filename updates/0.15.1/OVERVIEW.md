# Nexdra 0.15.1 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End). It says what changes, what stays
yours, and what you may have to do afterwards.

## In one paragraph

0.15.1 makes every update explain itself and gives the terminal workspace a clearer, scrollable layout. Your settings, conversations, memory,
providers, API keys and projects are not touched.

## What is new

- **Every update explains itself.** Each release now carries a folder `updates/<version>/` with a plain-language overview. The updater refuses
  an update that has none, and shows the overview full-screen, scrollable, while the update installs (this page is an example).
- **A new workspace layout.** A tab row (`[1] Home [2] Agents [3] Settings [4] Help`; press the digit when the input line is empty), an
  Execution Details panel on wide screens (progress, checklist, tools used), and a footer bar with version, connection, model, permissions,
  session and the main keys.
- **Scrollable pages.** `/diff` shows each changed file with +/- counts and numbered lines; `/help` lists commands and keys. Both scroll with
  Up/Down, PageUp/PageDown, Home/End or the mouse wheel; Esc closes them. The update screen scrolls too.

## What stays yours

- Your configuration and data folders (providers, rules, memory, conversations).
- The `local/` folder and `.nexdra-portable/` in portable mode, and your projects.

## What you may need to do afterwards

1. Restart other open Nexdra windows: they still run the old code.
2. The version number inside the Rust crates changed (no program logic did), so the updater may ask for a rebuild; it only makes `nexdra version`
   report 0.15.1. Opening Nexdra rebuilds it for you on Linux, macOS and Termux; on Windows the update does it when Rust is installed.

## If something goes wrong

- `nexdra update rollback` undoes this update. `nexdra update status` shows what is waiting. `nexdra update recover` clears a cut-off update.

## Known limits

- The new interface was tested on an in-memory screen, not yet on every real terminal (Termux and Windows consoles may differ in colours).
- Updates are not signed by the project yet; they are as trustworthy as GitHub's HTTPS and the repository you chose.
