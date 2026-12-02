# Architecture decisions taken for 0.13.x (owner delegated the choices)

1. **Change viewer is built on the rollback journal.** The Write tool already stores the previous content (hash-checked) and
   the hash of what it wrote. `nexdra diff --session ID` reads that journal and computes a bounded line diff in Rust
   (`capabilities/builtin_tools/src/diff.rs`). A diff is shown only while the file is exactly as the agent wrote it; otherwise
   the reason is shown. No second change-tracking mechanism was added. Shell-command changes are not visible to the runtime and
   are not shown. Revert stays `/rollback` (it already refuses to overwrite later work).
2. **UIRE handlers sit on subsystems that already exist (revised).** Tool and Workflow read the existing capability catalogue
   (kinds tool; workflow and skill); Administration maps a short settings request to the existing slash command
   (`/permission`, `/rules`, `/provider`, `/models`, `/allow`, `/deps`). Nothing new is registered, and no handler executes or
   grants anything: a proposal is logged, and an administration request only gets a one-line hint (nothing is changed).
   The first version of this decision left these destinations out to avoid duplication; building them as thin readers of the
   catalogue and the command table avoids it. Matching is deterministic (whole-word id match, availability, a verb and a
   subject for administration); the optional model interpreter only proposes among these candidates. Conversation stays the
   normal chat path.
3. **Capability planning is a prediction, not a grant.** Deterministic, auditable keyword analysis over the real policy and
   mode; the single authorization engine remains the only decider at the moment of use.
4. **One design-token source.** `design/tokens.json` generates marked blocks in `bootstrap/posix/diagnostics.sh` and
   `interfaces/cli_typescript/ui/cell_buffer.ts`; `scripts/check.sh` fails if they drift. Colour is decoration; every status
   keeps a text label. Scope: colours and status labels, not layout.
5. **Plain `nexdra` on a terminal opens the state-aware menu**; `NEXDRA_START_DIRECT=1` or any command/argument starts directly.
6. **Build state is validated, not inferred** (runs, version, platform, checksum against a build record).
