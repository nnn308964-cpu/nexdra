# Contract: event-envelope v1

Status: draft, implemented in `kernel/src/event.rs`.

One JSON object per event (JSON Lines when persisted).

| field | type | required | notes |
|---|---|---|---|
| event_id | string | yes | unique, `evt_<counter>` in-process |
| event_type | string | yes | dotted lowercase, e.g. `system.started` |
| schema_version | integer | yes | currently `1` |
| timestamp | string | yes | Unix seconds with `Z` marker until a calendar formatter is added (see DECISIONS D-004) |
| source | string | yes | emitting component |
| correlation_id | string | no | groups events of one request |
| causation_id | string | no | event_id that caused this one |
| payload | object | yes | event specific, never contains secrets |

Compatibility: adding optional fields is backward compatible. Removing or
retyping a field requires `schema_version` + 1 and a migration note.
