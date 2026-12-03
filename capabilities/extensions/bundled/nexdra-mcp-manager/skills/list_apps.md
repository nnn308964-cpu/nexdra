# list_apps

Lists applications installed on this device (Windows Start menu, macOS application folders, Linux desktop entries, Android packages where allowed) or, with `running: true`, the programs running now.

- Read-only: it cannot open, close or control an application.
- `filter` narrows by name. The result names the method used; if `note` says the system did not allow listing, report that and do not guess.
