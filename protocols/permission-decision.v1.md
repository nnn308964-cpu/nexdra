# Contract: permission.decided event v1

Published by the Permission Engine for every authorization, allowed or denied.
Uses the event envelope v1 (`protocols/event-envelope.v1.md`). `correlation_id` links it to the tool call.

Payload fields:
- `principal` (string), `parent_principal` (string, only for delegated principals)
- `category` requested, `effective_category` actually evaluated (for example ACCESS_SECRET for a sensitive path)
- `target`: resolved path or command summary, at most 200 bytes, credentials masked
- `decision`: `allow` or `deny`; `reason`: text; `approved_by_user`: boolean
- `isolation`: always `none` until an OS isolation adapter exists

Never contains file contents or tool input.

Added in v0.11.0 (additive; see `acs-delegation.v1.md`): `permission_mode`, `acs_delegations`, `denial_kind`, `tool`.
