# Upgrade policy (0.x)

Nothing here is automated; there is no migration runner. This is what is true today and what to do.

1. **Back up before upgrading**: copy your state folder (default `./.nexdra`) and config folder (`~/.config/nexdra`; it holds keys, keep it private).
2. **Formats carry versions**: the model registry has `"version": 1`, the event log and snapshots use version-1 formats pinned by a golden-file test (`tests`, run by `scripts/check.sh`). Readers ignore unknown registry fields, so newer fields do not break an older reader; this has been tested only for the registry.
3. **Compatible changes** (new fields, new event types) appear in `CHANGELOG.md` under the version. **Incompatible changes** would be flagged there as "BREAKING" together with manual steps; none has happened so far, and `migrations/` contains no migration.
4. Older snapshots without `conversation_id` (pre-0.3.0) are shown as one-request conversations; they still open.
5. Downgrading is not supported or tested. Never run two versions against one state folder at the same time (a lock file prevents concurrent hosts on Linux).
6. After upgrading run `nexdra-host version` and `scripts/check.sh`.
The policy is an intention for a 0.x project, not a guarantee; it has not been exercised across a breaking change.
