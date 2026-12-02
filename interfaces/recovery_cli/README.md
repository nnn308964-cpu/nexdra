# Recovery CLI

The recovery tool is the Rust binary `nexdra-recover` (crate `host`, `src/bin/nexdra-recover.rs`). It depends only on the
state directory: no Python, Node or model provider is needed.

    nexdra-recover report   <state-dir>        # what opening the log repaired, sessions that did not finish
    nexdra-recover sessions <state-dir>
    nexdra-recover session  <state-dir> <id>

Opening the state repairs a torn final log record (reported in `torn_tail_bytes_removed`). Corruption in the middle of the
log is an error, not silently skipped. Sessions are never resumed (`resume_supported: false`) and nothing is deleted.
`nexdra recover` (TypeScript CLI) calls the same binary.
