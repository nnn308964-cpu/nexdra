# Nexdra 0.20.0 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.20.0 lets you see and take away what Nexdra made. In the web interface a conversation's project folder has a Files button: list, preview (text, Markdown, web pages) and download everything as one ZIP. Other programs can now talk to Nexdra over WebSocket and from Rust too, besides HTTP and Python. Your settings, conversations, memory, providers and projects are not touched.

## What changed

- **Files in the web interface:** list, preview and ZIP download of a conversation's project; only files Nexdra listed can be read.
- **WebSocket** at /v1/ws on the local bridge, with the same access key and replay of missed messages.
- **Rust client** (protocols/sdk/rust).
- **Status document** (docs/DEVELOPMENT_REQUEST_STATUS.md) says exactly what is done, partial and open.

## What it does not do yet

Per-destination network permissions for the agent, more compression engines and history compression, image previews, an in-process transport, and fixed files/artifacts/temp folders inside a project.
