# Nexdra on Android Termux

## Quiet start

`sh START-NEXDRA-UNIX.sh --quiet` (or `NEXDRA_QUIET=1`) hides progress notes such as "starting Nexdra". Errors, warnings,
security text, dependency failures, build failures and recovery messages always show.

## The Termux login banner (optional, not changed by Nexdra)

The documentation, donate and community lines come from Termux, not Nexdra. On shells that honour it you can hide them
yourself with:

    touch ~/.hushlogin

Nexdra never edits your Termux configuration.

## Input diagnostics

`NEXDRA_INPUT_DEBUG=1` records input categories (counts and control bytes only, never typed text) to
`<config dir>/logs/input-debug.log`. Nothing is written to the screen, so the prompt is not disturbed. Set it to a path
to choose the file. Look at it with `cat` from another session.


## Package unpacked into Android's shared folders (Downloads, /sdcard)
- Start it with `sh nexdra` from the package folder (the zip unpacks to a folder named `nexdra-<version>`; if you extract into a folder of the same name you get `nexdra-<version>/nexdra-<version>`: `cd` into the inner one that contains `START-NEXDRA-UNIX.sh`).
- Shared storage cannot run programs or lock files, so Nexdra builds into `$HOME/.nexdra/build/<project-id>` and keeps chats/memory in your home directory. Choose "Install on this device"; afterwards plain `nexdra` works (the command is created in `$PREFIX/bin`).
- `nexdra --diagnose` (or `sh nexdra --diagnose` before installing) shows `location` and `dist-storage`.
- Status: simulated tests only; not run on a real device by me.
