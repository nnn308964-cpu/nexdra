# Contract: ACS delegation v1

Used by the Permission Engine (`kernel/src/acs.rs`), the `request_capability` tool and the host. Additive to
`permission-decision.v1.md`; existing consumers that ignore unknown fields keep working.

## Configuration (`acs.json`, configuration directory)
`{"version":1,"new_agent_mode":"acs|traditional|hybrid","agents":{NAME:{"mode":...,"migrated":bool,"revoke_epoch":N,"revoked_ids":[...],"policy":{...}}}}`
Policy keys: `auto_delegation`, `temporary_capabilities`, `explicit_deny_protection` (always true), `auto_categories`, `auto_max_risk` (GREEN, YELLOW or RED; default YELLOW: a listed category whose risk tier is above it still goes to the person; CRITICAL is never automatic), `baseline`,
`default_duration_secs`, `max_duration_secs`, `max_active_per_principal`. Unknown keys are ignored with a warning; invalid values
are clamped to a safe bound or rejected; an unknown mode is read as `hybrid`.

## Delegation object
`id, principal, session, capability (kind), category, scope{type:workspace} | {type:path,path} | {type:pattern,pattern}, tools (optional list), reason,
source: baseline|policy|user, status: active|expired|revoked, issued_at, expires_at/expires_in_secs, max_uses, uses`.

## Tool `request_capability` (agent side)
Input `action`: `request` (default), `list`, `revoke`, `kinds`. Request fields: `capability`, `reason` (required), `scope`
(exactly one of `path`, `pattern`, `workspace`), `tools`, `duration_seconds` (positive integer), `max_uses` (positive integer).
Output `status`: `granted|denied|revoked|ok`; per item `kind` (a `DenialKind`), `requires_user`, `next`. The tool cannot name another
principal, change policy or change mode.

## Events (envelope v1)
`acs.started`, `acs.requested`, `acs.granted`, `acs.denied`, `acs.expired`, `acs.revoked`, `acs.mode_changed`,
`acs.config_reloaded`, `acs.config_reload_failed`. Never contain file contents or tool input.

## `permission.decided` additions
`permission_mode` (`acs|traditional|hybrid`), `acs_delegations` (ids used), `denial_kind`
(`explicit_deny|invariant|missing_capability|approval_declined|approval_required|failure|unavailable`), `tool` (tool id when known).
`permission.auto_granted` is also emitted when a delegation waives a relaxable approval.

## Audit (`acs.audit.jsonl`)
One JSON object per line, SHA-256 hash-chained (`prev`, `hash`); every administrative change carries `reason` and `cfg` (SHA-256 of `acs.json` after the change, `-` if none). `acs.json` is trusted only when the chain is intact and the last line's `cfg` equals its digest; otherwise it is ignored (last trusted copy, else `hybrid`) and `nexdra acs adopt --reason` is the explicit way to accept it. `nexdra acs audit` verifies the chain and reports `config_matches_record`.

Capability kinds registered by extensions are named `service.<module id with - as _>`, carry `tools` (the only tools a delegation of that kind is valid through) and are EXTERNAL_SIDE_EFFECT.
