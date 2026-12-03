# ACS: the Autonomous Capability System (introduced in 0.11.0)

ACS is a **permission mode of the existing Permission Engine**, not a second engine. Every tool call, module launch and
sub-agent action still reaches the single choke point `PermissionEngine::authorize_tool` (`kernel/src/permissions.rs`),
which reads the agent's mode and decides. The Traditional system is unchanged and remains available.

## 1. Modes (per agent, persistent, selectable independently)

| Mode | Who decides | Notes |
|---|---|---|
| **ACS Only** (default for a *new* agent) | The model asks for capabilities; the engine grants scoped, temporary, revocable delegations inside the person's policy; every operation is checked again when it runs. | `--allow`, `--ask`, `--mode` do not apply (the host says so). |
| **Traditional Only** | Categories, requestable categories, rules, Dynamic Mode and approvals, exactly as before v0.11.0. | An agent that existed before ACS keeps this mode (migration). |
| **Hybrid** | Both must allow. An explicit denial in either wins. ACS never waives a Traditional approval, and a Traditional allow never supplies a missing delegation. | Strictest. |

The mode is stored per agent profile in `acs.json` (configuration directory), is shown at session start (`permission_mode`
UI event, `session.started`, the result line, the system prompt) and is changed only by the person (`nexdra acs mode`,
`/permission`). `--permission-mode` pins a mode for one run and is never written.

## 2. Permission Flow Map (what happens to one call)

```
tool call ──► Stage 0 (agent loop: tool availability, repeat limits, causal rule, plan gate)   [unchanged, never grants]
          └─► PermissionEngine::authorize_tool(principal, tool, category, target, cwd)
                │
                ├─ host principal ........................ exempt from rules (unchanged), still audited
                ├─ Traditional ........................... evaluate → rules → approval  (unchanged path)
                ├─ ACS Only
                │    1. Invariants (outside roots, secrets, un-analysable command) ... Deny / needs person, never delegable
                │    2. Rules: explicit DENY, then PROMPT apply; ALLOW-relax is off ... explicit denial wins
                │    3. Coverage gate: is every needed (category, scope, tool) covered by an ACTIVE delegation?
                │         yes → allow; consume one use; log delegations used
                │         no  → Deny(kind = Missing): "capability not granted … next: call request_capability"
                │    4. A covering delegation waives only a *relaxable* approval, never a rule's PROMPT
                └─ Hybrid ................................ Traditional decision first (Deny wins), then ACS coverage
                                                           (Missing is reported before the person is asked)
```

Commands are split per segment (`;`, `&&`, `|`, …). Each segment's own category (the highest category it implies, else
EXECUTE) must be covered, so `ls; rm x` needs DELETE as well. A tool-restricted delegation is only valid through the tools it names.

`DenialKind` (wire names in parentheses) separates *absence of a grant* from every other refusal: `Explicit` (`explicit_deny`, a DENY rule), `Invariant`,
`Missing` (`missing_capability`: no delegation; the model may ask), `ApprovalDeclined`, `ApprovalRequired`, `Failure` (ACS itself failed; denies),
`Unavailable` (ACS not active). The model sees which one it got and what to do next; only `Missing` invites `request_capability`.

## 3. Delegations

A delegation is `{id, principal, session, kind, category, scope, tools?, reason, source, status, issued_at, expires_at,
max_uses?, uses, parent?}`.

* **Kinds** are an open catalogue (`register_kind`): `filesystem.read|write|delete`, `shell.execute`, `network.access`,
  `package.install`, `external.side_effect`, the bundle `project.operations` (read + write + execute), plus kinds added by extensions.
  The model asks for *what it needs*, not for a tool name, so ACS is general rather than Read/Write-only.
* **Scope**: `Workspace`, `Path(prefix)` (component-wise, after normalisation and symlink resolution) or `Pattern(glob)`.
  The scope is checked against the *resolved* target at execution time, so names, `..`, symlinks and tool choice cannot widen it.
* **Sources**: `Baseline` (policy: READ by default), `Policy` (granted automatically within policy) and `User` (the person approved it).
* **Lifetime**: default 900 s, maximum 3600 s, optional `max_uses`. The ledger keeps a monotonic high-water clock, so setting the
  system clock back cannot revive an expired grant. Expired and revoked delegations are never reused; a new request creates a new one
  (or extends a covering one within the policy maximum).
* **Revocation**: by the person (`acs revoke`, `revoke-all`), by the agent for its own grants (`request_capability action=revoke`),
  at session end, on mode change/start, on policy tightening (policy-sourced grants that are no longer allowed), and by cascade to
  child delegations. Out-of-process revocation reaches a running session through the profile's `revoke_epoch`/`revoked_ids` in `acs.json`.
* **Sub-agents** are derived with the existing subset invariant: a child can never hold more than its parent's *current* delegations.

## 4. Automatic delegation and when the person is involved

Within policy (`auto_delegation`, `temporary_capabilities`, `auto_categories` default READ, WRITE, EXECUTE, `auto_max_risk` default YELLOW (a category is granted automatically only when it is listed AND its risk tier is not above this), duration limits,
`max_active`) the engine grants without asking and the agent continues with no per-step approval. The person is involved only when:
the request is outside the policy bounds (e.g. DELETE, NETWORK, INSTALL, EXTERNAL_SIDE_EFFECT with no approver → `ApprovalRequired`),
the capability is never delegable (ADMINISTRATION, ACCESS_SECRET), a rule explicitly denies or prompts, a scope cannot be established, or
policy requires human approval. With nobody to ask, the answer is denial, never approval.

## 5. Security properties (each has a test; see TEST_REPORT.md)

1. Explicit denial is never overridden (ACS and Hybrid). 2. The model cannot change policy, mode or settings: the configuration
directory is protected from every tool, and `request_capability` has no such action. 3. No self-grant of administration; a request
for it is denied and `requires_user`. 4. Temporary never becomes permanent (grant expiry, `max_active`, no renewal beyond maximum).
5. Every operation is validated at execution time, not at grant time. 6. Failure never implies approval (ACS error or panic → Deny
`Failure`; approver failure → Deny). 7. Scope cannot be bypassed by path tricks, symlinks, command injection or another tool.
8. Delegations belong to one principal and one session; another session or principal cannot use them. 9. Mode switch revokes everything
(no leakage). 10. Grants, uses, denials, expiries and revocations are events (`acs.*`, `permission.decided`) and administrative
changes go to a SHA-256 hash-chained `acs.audit.jsonl`. 11. Approval text shown to the person is stripped of control characters and of
the escalation marker, so a model cannot forge a request. 12. Reasons are cleaned and length-limited.

## 6. Configuration and migration

`acs.json` (+ `acs.lastgood.json`, `acs.audit.jsonl`) in the configuration directory, written atomically.
`initialize()` runs on first touch: an existing installation (any of the legacy files `providers/selection/rules/credentials/network/hooks.json`)
gets an implicit agent `main` in **Traditional** (`migrated=true`), so behaviour does not change on upgrade; a fresh directory defaults
new agents to ACS. Unknown mode value → **Hybrid** (the strictest known mode). Damaged file → last good copy, else Hybrid. Unknown keys are
ignored with a warning; invalid values are clamped or rejected with a message and never widen anything. A raw `PermissionEngine::new`
(library use, tests) is Traditional; only the host reads the configuration.

## 7. Design decisions and why

* **Mode of the one engine, not a new engine** (spec): one audit trail, one set of invariants, no second place to get a check wrong.
* **Coverage gate after rules**: a DENY or PROMPT rule is stronger than any delegation, so a person's explicit rule cannot be granted around.
* **Hybrid = AND, with Traditional evaluated first**: a Traditional denial wins and is reported as such; Missing is reported before prompting so the person is not asked about something the model can simply request.
* **Delegations are not persisted across restarts**: a grant is bound to a live session and clock; persisting would turn temporary authority into stored authority. Baseline and policy are persisted; the model asks again in a new session.
* **`explicit_deny_protection` is always on** (field exists for the file format, loader forces it): there is no setting that lets a delegation beat a denial.
* **Tamper-evident configuration**: a changed `acs.json` that the commands did not write is not obeyed (section 9); this does not claim to stop a determined same-user forger.
* **Hot reload is the only live control path** (file + epoch) so a CLI in another process can tighten or revoke a running session without a socket.
* **Fail closed**: unknown mode → Hybrid, damaged config → last good or Hybrid, ACS fault → deny.
* **Migration by implicit `main` profile**: resolves "new agents default to ACS" versus "existing behaviour preserved" without a prompt.

## 8b. Extension capabilities
When the Extension Manager loads an extension it offers it to ACS as the capability `service.<id>` (category EXTERNAL_SIDE_EFFECT, so the person
is asked: the engine cannot know what an extension does). The kind is **valid only through that extension's own tools** (`CapabilityKind.tools`):
a request cannot widen it to other tools, and a grant without a tool list is restricted to them automatically. Unloading the extension removes the
kind and revokes every delegation of it. Built-in kinds and `service.access` can never be removed this way.

## 9. Configuration integrity (same operating-system user)
A person-owned process running as the same OS user can write any file the user can. The tools cannot (the configuration directory is closed to
them); the OS user can. What ACS does about it:
* Every write by the permission commands (`save`) first appends a hash-chained audit line carrying the **SHA-256 of the new configuration**.
  `acs.json` is **trusted only if the audit chain is intact and its last line carries that file's digest**.
* A file edited by hand (or by anything else) does not match: it is **ignored** at session start, on hot reload in a running session
  (`acs.config_reload_failed`, the settings in force stay) and by `acs show` (which warns). The last good copy is used if it is still trusted.
* If nothing is trusted (both copies edited, audit record deleted or edited) a run uses **Hybrid**, `acs show` refuses with the reason, and a change
  command refuses too, so an unrelated change cannot silently adopt a forged file. The person inspects the files and runs `acs adopt --reason ...`.
* `acs audit` reports `config_matches_record`.
This is tamper-**evidence and non-obedience**, not prevention: a process that can rewrite the whole audit chain and both files consistently can still
forge it. Stopping that needs a separate account, OS file protection the user cannot lift, or a key outside the user's reach; none of these exists
portably on Android/Termux.

## 8. Known limits (stated plainly)

* **Same-OS-user tampering is detected and not obeyed, but cannot be made impossible.** See section 9.
* Android ARM32/Termux: **not run** (see TEST_REPORT.md); narrowing conversions on user input were made checked (`try_from`) so 32-bit `usize` cannot truncate a value into a valid-looking one, but this is a code review, not a run; `scripts/check.sh` is the procedure to run on the device.
* Delegations are in memory (by design, above).
* A forger who can recompute the audit chain and both files (same OS user) is not stopped (section 9).
