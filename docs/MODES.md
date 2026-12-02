# Modes

Nexdra has several independent mode families. Each is chosen separately.

| Family | Values | Chosen with | Scope |
|---|---|---|---|
| Permission mode | `acs`, `traditional`, `hybrid` | `nexdra acs mode`, `/permission`, `nexdra run --permission-mode` | per agent (persistent) or one run |
| Traditional mode | `dynamic`, `ask`, `read` | `/mode`, `--mode` | applies when the permission mode is `traditional` or `hybrid` |
| Installation mode | `portable`, `installed` | Bootstrap prompt or `--mode` | the package |
| Interface | workspace, classic | `nexdra ui`, `nexdra classic` | the terminal session |
| View | standard, developer | `--standard`, `--developer`, `NEXDRA_VIEW` | the output |
| Bootloader operating states | maintenance, drain | Bootloader commands | the running instance |

Status of every mode: **Implemented and Tested** (automated tests), unless a limitation says otherwise.

## 1. Permission modes

### ACS (Adaptive Capability System) — default for new agents

- **Purpose.** Let the agent work without being asked about every action while the user keeps a bounded, auditable policy.
- **How it works.** The agent has a **Read baseline**. When it needs more it asks for a capability (`request_capability`;
  by default the host also acquires a capability automatically when a tool call needs one; `NEXDRA_ACS_AUTO_ACQUIRE=0`
  keeps the strict behaviour where the model must ask itself). Within the user's *policy* a **scoped, temporary, revocable
  delegation** is granted automatically. Beyond the policy the user is asked. Every grant, expansion, revocation and expiry is
  audited in a hash-chained log.
- **Policy** (`nexdra acs policy`): `auto_delegation` (on/off), `temporary_capabilities`, `auto_categories` (default READ,
  WRITE, EXECUTE), `auto_max_risk` (highest tier granted automatically: GREEN, YELLOW or RED; default YELLOW; CRITICAL never),
  `baseline` (default READ), `default_duration_secs` (default 900), `max_duration_secs` (3600), `max_active_per_principal` (64).
  A category is automatic only when it is listed **and** its risk tier is not above `auto_max_risk`.
- **Never delegable:** Administration and AccessSecret. Explicit DENY rules always win.
- **Activate.** `nexdra acs mode --to acs --reason "why"` or `/permission acs -- why`. Changing the mode revokes earlier grants.
- **Capability plan.** `nexdra acs plan --task "..."` / `/capabilities <task>` predicts which capabilities a task will need and
  how each would be handled (baseline, automatic, approval required, never delegable). It is keyword analysis, grants nothing,
  and is not a guarantee.
- **Use when** you want fewer interruptions with a clear ceiling.
- **Limitations.** No OS sandbox: a granted EXECUTE capability runs commands with your user's rights. If `acs.json` is
  edited outside the permission commands, the edit is ignored until `nexdra acs adopt`.

### Traditional

- **Purpose.** The original category-and-approval model, kept for agents created before ACS (they stay in it until changed).
- **How it works.** A fixed set of allowed categories (`--allow`, `/allow`) plus one of the traditional modes below and the rules.
- **Activate.** `nexdra acs mode --to traditional --reason "..."`.
- **Use when** you want the explicit three-mode behaviour.

### Hybrid

- **Purpose.** Defence in depth: both ACS and Traditional must allow; an explicit denial in either wins.
- **Activate.** `nexdra acs mode --to hybrid --reason "..."`.
- **Use when** you want ACS convenience but never more than the traditional categories allow.

## 2. Traditional modes (`dynamic`, `ask`, `read`)

| Mode | Without asking | Asks you |
|---|---|---|
| `dynamic` (default) | Read; write inside the workspace; run build/test tools (cargo, python3, node, make, …) whose arguments stay inside the workspace. Each automatic approval is shown and logged with its rule and reason | Deleting, network, installs, commands that cannot be analysed, anything outside the workspace. Secrets and administration are never available |
| `ask` | Read | Every write and every command |
| `read` | Read | Nothing can be requested |

`dynamic` is **not a sandbox**: build tools run project code with your rights. Use `ask` for projects you did not write.
Activate with `/mode ask` or `--mode ask`; applies to the next request. In ACS mode `/mode` and `--allow` have no effect.

## 3. Installation modes

- **Portable.** State (chats, memory, configuration of the Bootstrap) stays with the package. Nothing is registered system-wide.
- **Installed.** A `nexdra` command is created for the user (in `$PREFIX/bin` on Termux, otherwise a user-level bin directory;
  `--add-path` also appends a PATH line to your shell profile). State goes to user-level directories.
- On **limited storage** (Android shared storage) portable state is skipped with a warning and installed mode is recommended
  with the reason shown. A portable state that already exists on shared storage is still read, not migrated.
- Choose with the Bootstrap prompt or `--mode installed|portable` (the only way to approve when not interactive).

## 4. Interface and view

- **Workspace** (default on a terminal that supports it) and **classic** (`nexdra classic`, `--classic`, `NEXDRA_UI=0`,
  `NEXDRA_CLASSIC=1`). The workspace falls back to classic by itself when the output is not a terminal, `TERM=dumb` or
  unset. `--json` and `nexdra run` never use the workspace.
- **Standard** (default) and **developer** view (`--developer`, `NEXDRA_VIEW=developer`) add engine lines (for example
  synthesised-final-answer notices, gate events). The developer view changes only what is displayed; permissions and defaults
  are unchanged.

## 5. Bootloader states

`maintenance` / `maintenance-exit` and `drain` / `resume` are Bootloader commands for an instance (see
[COMMANDS.md](COMMANDS.md)); `status` shows the build state. They are tested at the shell level with a stand-in host.

## 6. Differences at a glance

| | ACS | Traditional | Hybrid |
|---|---|---|---|
| Who grants | Policy, automatically, scoped and temporary | Fixed categories and the traditional mode | Both |
| Questions to you | Only beyond policy | Per mode | Union |
| `/mode`, `--allow` | No effect | Apply | Apply |
| Audit | Hash-chained delegation log | Decision events | Both |
