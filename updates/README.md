# updates/

Every Nexdra release carries its own explanation: a folder `updates/<VERSION>/` (for example `updates/0.15.0/`).

* `OVERVIEW.md` is **required**. It says, for a person and not for a developer: what the update does, what changes for them, what stays
  theirs, what they must do afterwards, how to undo it, and the known limits. It must contain real text (the updater refuses an empty or
  token one).
* Any other `*.md` file in the folder (for example `UPGRADE.md`) is shown after the overview, in alphabetical order.
* While the update installs, the updater shows these files full-screen and scrollable. **An update whose snapshot has no
  `updates/<its VERSION>/OVERVIEW.md` is refused before anything is changed.**
* Older folders stay, so `nexdra update notes --version X` can show what any installed version said.

Maintainers: create the folder before you release (see `RELEASE.md`); `scripts/release_check.py` and the update tests fail without it.
