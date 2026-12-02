# Operations runbook

For the person running Nexdra. Each entry: symptom, check, fix. Everything below was exercised on Linux x64 unless
marked "untested here".

## Health check
```
scripts/check.sh              # every automated check; exit 0 only if all pass
nexdra-host version           # the installed version (single source: the VERSION file)
python3 scripts/sbom.py --check   # confirms there are still no third-party dependencies
```

## A session was interrupted (crash, power loss, killed terminal)
```
nexdra-recover report ./.nexdra          # what was repaired, which sessions did not finish
nexdra-recover sessions ./.nexdra
nexdra-recover session ./.nexdra <id>    # one session's record
```
It needs only the state folder (no Python/Node/model) and never deletes anything. A torn last log line is repaired when the
state is opened. An unfinished session is **not resumed**; start a new request. `/conversations` lists finished sessions only.

## "state directory is in use by process N" / "could not acquire the state lock"
Only one host runs per state folder. A lock whose owner process is gone is replaced automatically on Linux (it checks
`/proc`). On other systems a stale lock is never taken over: confirm no `nexdra-host` is running, then delete
`<state>/LOCK` by hand (untested here).

## "could not lock the model registry"
Another process held the registry file for over 15 s (normally milliseconds). Check for a hung `nexdra-host`; the lock is
released by the OS when the process dies. If your filesystem does not support `flock` (some network mounts), Nexdra
falls back to a lock file that is taken over after 60 s (the fallback path is not covered by a test).

## A provider returns errors
- 401/403 or "API key not valid": the key is wrong or expired. Re-run `/provider` (or `nexdra-host provider add ... --key-stdin`). Keys are never shown.
- 429 / "rate limited": including errors that arrive inside an otherwise successful reply; the request is retried with backoff and may fall back to `NEXDRA_FALLBACK_*` if configured.
- `context_length_exceeded`: lower the budget (`--context-tokens 12000`) or start `/new`.
- A model that ignores tools or answers with plain text only: it may not support tool calling; pick another with `/models`.
**If a key was ever shown in a chat, log, terminal recording or file: revoke it at the provider and make a new one.**

## The agent keeps asking for permission
In `dynamic` mode it asks for deletion, network, installs, unanalyzable commands (e.g. substitutions, `python -c`, shell
redirections `>`) and anything outside the workspace; that is by design. Answer once, or give the agent a different way
(it may use its write tool instead of `>`). To stop all questions use `--mode read`, not `--yes`.

## Termux / Android
- `Permission denied` running tests: the project is on shared storage mounted noexec. Copy it to `~/`.
- `libicui18n.so` not found: node is out of step with its libraries; `pkg upgrade`.
- clippy errors on a newer Rust than `TESTED_RUST_VERSION`: `scripts/check.sh` reports them without failing unless `NEXDRA_STRICT_CLIPPY=1`.
- Untested by the maintainer on ARM32/Termux for versions after 0.2.2; the project owner's Termux runs are the evidence.

## Old binary running after a rebuild
The CLI uses the newest of `target/release` and `target/debug`. After `cargo build` of only one profile, rebuild the other
(or run `scripts/check.sh`, which rebuilds release) so tests and runs use the code you edited.

## Backing up and cleaning up
Conversations and audit events live in `<state>` (default `./.nexdra`); copy that folder to back it up. Deleting a
conversation is not a feature: delete the `session-*` snapshots by hand (their events remain in the log).
Config and keys: `~/.config/nexdra` (back up with care: it contains API keys, owner-only).

## Releasing
`scripts/release_build.sh` (clean git tree required) writes `dist/` with tar.gz, zip, git bundle and `SHA256SUMS`.
Releases are unsigned (no signing key exists) and are not published anywhere by this script.
