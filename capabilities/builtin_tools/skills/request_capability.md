# request_capability (tool version 1.x)

`request_capability` is how you obtain, widen, list and release the capabilities you need (ACS, the Autonomous Capability System). You decide what you need and why; the runtime decides whether you get it. It never performs the work itself.

## Use it for
- A call was refused with "capability not granted": request exactly what that refusal names, then repeat the call.
- Planning ahead: ask once for what a whole step needs (for example `project.operations` on one directory) instead of being refused call by call.
- Releasing a capability you no longer need (`action: "revoke"`), or checking what you hold (`action: "list"`).

## Not for
- Getting around a refusal. An `explicit_deny` refusal (a rule or restriction the person set) cannot be granted by asking. An `invariant` refusal (outside the workspace, protected storage, secrets, administration, a dangerous command) cannot either.
- Changing settings, policies or rules. You cannot, and asking is not a way to do it.

## Input
- `action`: `request` (default), `list`, `revoke`, `kinds`.
- `capability` (request): a kind such as `filesystem.read`, `filesystem.write`, `filesystem.delete`, `shell.execute`, `network.access`, `package.install`, `process.control`, `service.access`, or the bundle `project.operations` (read + write + run commands). Use `action: "kinds"` for the current list; extensions can add kinds.
- `scope` (request): ask for the smallest scope that does the job. `{"path":"src"}` (a directory or file inside the workspace), `{"pattern":"cargo *"}` (a command pattern, or a resource label), or `{"workspace":true}`. Default: the workspace.
- `reason` (required): why you need it, in a sentence. It is shown to the person when they are asked.
- `duration_seconds` (optional): how long you need it. The policy maximum applies. It also ends when your task or session ends.
- `tools` (optional): restrict the capability to specific tools, for example `["write"]`.
- `max_uses` (optional): end it after that many uses.
- `delegation_id` (revoke).
- Example: `{"capability":"filesystem.write","scope":{"path":"src"},"reason":"edit the parser module as planned","duration_seconds":600}`.

## Output
`status` is `granted`, `partial` or `denied`, with one entry per capability: the delegation (`id`, scope, `expires_in_secs`) when granted, or `kind` and `reason` when not. `kind` is `explicit_deny`, `invariant`, `approval_declined`, `approval_required`, `unavailable` or `failure`.

## Permissions and risk
Granting is decided by the ACS policy: routine capabilities inside the workspace are granted automatically; others ask the person. Every use is checked again at the moment you act, so a grant outside its scope, after it expired or after it was revoked does nothing.

## Errors
A denied request means you do not have the capability. Say so plainly and do not claim to have done the work. If the person declined, offer what you can do without it. Do not repeat a denied request unchanged.

## Works with
Any tool whose call was refused with "capability not granted". A delegation never replaces the plan requirement.
