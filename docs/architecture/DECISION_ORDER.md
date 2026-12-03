# Decision order: who decides, in what order, and why

Three mechanisms take part in every tool call: **default deny** (nothing is allowed that was not granted),
**Dynamic Mode** (the host approves safe, bounded work so the person is not asked about everything) and
**rules and causality** (context: what the rules say, what the agent has already read or done). They conflict
only if their order is unclear, so the order is fixed and each stage may only make the answer *stricter* than the
stage before it, except the explicit allow stage, which can only waive an approval the engine marked relaxable.

Each line is a rule followed by its reason.

## Stage 0: contextual refusals (agent loop, before any permission is asked)
Source: `runtime/agent_loop/src/agent.rs`. Applied in this order; each refuses with a message that ends in `next: …`.

1. **Tool not available to this agent.** Reason: an agent must not reach a tool outside its role by naming it.
2. **Repeat limits.** The same call (same tool and arguments) that failed 3 times is not run again; a tool that
   failed 5 times in a row for the *same reason* (same error kind and message ignoring digits, case and spacing)
   is refused until it succeeds once. Reason: a model that changes one character of an input has not changed its
   approach; counting the cause, not the spelling, stops the loop that the literal check missed.
3. **Causal rule.** `write` with `operation: overwrite` on a file that exists and that this run has neither read
   nor created is refused: `next: call read on this path first`. Reason: overwriting what the agent never saw
   discards content it could not have taken into account.
4. **Plan gate.** A tool that changes things is refused until a valid plan exists. Reason: an unplanned change is
   expensive to undo.

A refusal at this stage never asks the person anything and never grants anything; it counts as a failure for the
repeat limits, so the same refused call cannot be retried forever. Causality only restricts.

## Stage 1: the permission engine (`kernel/src/permissions.rs`)
1. **Invariants** (paths outside the authorized roots, sensitive files, commands that cannot be analyzed). They are
   denied, or need the person's own approval; no rule can relax them (`NON_RELAXABLE_MARKERS`). Reason: these
   protect the boundary itself, so a convenience rule must not be able to waive them.
2. **Explicit DENY rules** (any matching DENY wins over every other rule, whatever its priority).
   Reason: a prohibition must not be outvoted by a convenience.
3. **Other rules by priority, then specificity, then the more restrictive action** (PROMPT before ALLOW).
   Reason: when two rules disagree, the safer one is the one that fails less badly.
4. **Explicit ALLOW rule / Dynamic Mode.** An ALLOW rule only waives an approval the engine marks *relaxable*,
   only in a mode that permits relaxing (not ask or read mode), and only for a category it names. It never adds a
   category the session cannot request. Reason: an allow is a convenience for the person, never a source of
   authority.
5. **Approval.** What is not allowed by a rule asks the person. The request carries an id; the answer counts only
   if it names that id, arrives before the timeout (`--approval-timeout`, default 300 s), and is used once
   (or for the session if the person chose that scope). A wrong id, a missing id or an expired request is a
   decline. Reason: a stale or unrelated "yes" must never approve a different action.
6. **Default deny.** Anything that reaches the end without a grant or an approval is denied with the reason.

## Stage 1 under the permission modes (as introduced in 0.11.0)
The stages above describe the **Traditional** mode. The mode is read per agent (`docs/architecture/ACS.md`):
- **ACS Only**: invariants, then explicit DENY and PROMPT rules (ALLOW-relax is off), then the **coverage gate**: every needed
  capability must be covered by an active, in-scope, unexpired delegation or the call is denied as `Missing` (the model may ask with
  `request_capability`). A delegation can waive a relaxable approval; it can never waive a DENY, a PROMPT rule or an invariant.
- **Hybrid**: the Traditional decision (with its approvals) AND the coverage gate. Traditional Deny first; a missing delegation is reported
  before the person is asked. Neither side can supply what the other withholds.
- Failure of the ACS ledger denies. Absence of a grant (`Missing`) is distinct from an explicit denial in every message and event.

## Hot reload
Editing `rules.json` while a session runs takes effect before the next decision, only if the new file validates;
otherwise the rules in force stay. Each outcome (`hot-reload`, `hot-reload-rejected`) is appended to the SHA-256
hash-chained `rules.audit.jsonl` and published as `rules.reloaded` / `rules.reload_failed`. Causality does not
depend on rule contents (it reads the run's own history), so a reload cannot leave it inconsistent with the rules.

## Known differences from the ideal order, stated plainly
- Stage 0 runs before stage 1, so a call that the engine would DENY can be refused first for a causal reason (for
  example an overwrite of `.git/x` that was not read: the person sees "read it first", and after reading it, the DENY).
  Both only restrict and no path turns a DENY into an allow, so the outcome is the same; only which message comes
  first differs. Calling the engine first would cost a permission check (and possibly an approval prompt) for
  calls the loop can refuse for free.
- The causal rule covers the `write` tool's `overwrite` only. A shell command (`> file`, `sed -i`, `mv`) is not
  subject to it: the command is analyzed by the permission engine, not tracked for what it read.
- "Read earlier in this run" is matched by normalized path. A file read through another path to the same file (a
  hard link, a bind mount) is treated as unread: the refusal is the safe direction.
- Approval fatigue: the engine already separates risk (GREEN/YELLOW/RED/CRITICAL, shown on the prompt),
  Dynamic Mode and its default rules waive approvals for bounded workspace writes and build/test commands, and
  "for this session" avoids asking twice. There is no learning of the person's habits and no per-project policy.
