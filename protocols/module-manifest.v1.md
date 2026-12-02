# Contract: module-manifest v1

Status: draft. Validation implemented in `kernel/src/registry.rs` (required-field and permission-name checks).

Required fields: `module_id`, `name`, `version`, `type`, `runtime`,
`contract_version`, `permissions`, `entrypoint`.
Optional: `events_published`, `events_subscribed`, `dependencies`.

Allowed `type`: tool, skill, hook, mcp, agent, provider, backend.
Allowed `runtime`: rust, python, typescript.
Allowed permissions: READ, WRITE, EXECUTE, NETWORK, DELETE, INSTALL,
ACCESS_SECRET, EXTERNAL_SIDE_EFFECT, ADMINISTRATION.

Lifecycle: DISCOVERED -> VALIDATING -> REGISTERED -> INITIALIZING -> ACTIVE
-> DRAINING -> STOPPED; any failure -> FAILED.
Discovery never executes a module's files. Activation is a separate, explicit step.
