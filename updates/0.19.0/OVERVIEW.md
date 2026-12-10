# Nexdra 0.19.0 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.19.0 adds a web interface and real conversation management. Type /web and Nexdra opens in your browser, on your computer only, in Arabic or
English, on a phone or a large screen. Every conversation now has a title the AI makes from your first message (once; yours always wins) and its
own project folder that comes back when you reopen the conversation. You can rename a conversation and delete one together with everything kept
for it. Your settings, memory, providers, API keys and existing projects are not touched.

## What changed

- **Web interface** (/web, nexdra web): plain HTML, CSS and JavaScript, loopback only, access key in the address after #, conversation list and search, approvals, rename, delete, light/dark, English/Arabic (right-to-left), phone drawer.
- **Project folder per conversation:** the home folder is never a workspace; a conversation gets a folder in ~/nexdra-projects (or NEXDRA_PROJECTS_DIR, /projects) and finds it again when reopened.
- **Automatic title, once:** from the first message, with a plain fallback; /rename sets your own title, which is never replaced.
- **Delete a conversation:** /delete (or nexdra conversations delete ID --yes) removes its messages, memory, rollback copies, attachments and the project folder Nexdra made. It says what cannot be removed (the content-free event log, backups).
- Also since 0.18.0: HTTP bridge with replay and bearer token, Python and TypeScript clients, conversation-scoped fixes.

## What it does not do yet

WebSocket, a Rust client, artifact preview/export, and per-destination network permissions are still open (docs/DEVELOPMENT_REQUEST_STATUS.md).
