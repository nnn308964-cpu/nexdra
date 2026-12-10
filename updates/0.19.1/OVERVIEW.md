# Nexdra 0.19.1 (Alpha) — what this update does

This page is shown to you while the update installs. You can scroll it (Up/Down, PageUp/PageDown, Home/End).

## In one paragraph

0.19.1 makes the web interface open your browser by itself when you type /web (or run nexdra web). If no browser can be opened it prints the address instead. After an update, the hand-over to the Bootloader is now clean: the web interface is closed and the terminal is given back first, so the rebuild and the new start run in an ordinary terminal. Nothing else changes; your settings, conversations, memory and projects are not touched.

## What changed

- /web and nexdra web open the browser automatically; /web no-open and --no-open only print the address. On Termux it uses termux-open-url (install the Termux:API app and package for that). After /update apply, Nexdra continues in the new version through the Bootloader by itself (turn off with after_update.start=false in update.json).

## What it does not do yet

See docs/DEVELOPMENT_REQUEST_STATUS.md.
