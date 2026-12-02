# Migrations

Durable formats and their versions today:

| Format | Version marker | Location | Migration policy |
|---|---|---|---|
| Event envelope | `schema_version` (1) | event log lines | readers must accept older versions |
| Event log segment | line checksum (CRC-32 per record) | `event_log/events-NNNNNN.log` | new format = new segment prefix + reader for both |
| Snapshot | checksummed file, `log_seq` | `snapshots/<name>.<seq>.snap` | same |
| Module protocol | `protocol_version` (1) | stdio JSON Lines | additive changes only within v1 |
| Module manifest / extension manifest | `contract_version` ("1") | `*.json` | host refuses unknown contract versions |

There are no migrations yet because there has been only one version of each format. The golden-file test
`state/tests/format_v1.rs` (fixtures in `state/tests/fixtures/v1`) fails if code stops reading the version-1 files.
When a format must change: keep reading v1, add a v2 writer, add a `fixtures/v2` set and a test, and document the
step here. Never edit the v1 fixtures. There is no automatic migration runner; that is a planned item (see ROADMAP.md).
