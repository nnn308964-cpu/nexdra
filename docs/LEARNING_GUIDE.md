# Nexdra Learning Guide

Seven levels, each with a goal, prerequisites, steps you can run, what you should see, and limits. Applies to the current Alpha.
Use a throw-away folder for practice.

## Level 1 — Getting Started

**Goal:** install, add a provider, run a first request. **Prerequisites:** [INSTALLATION.md](INSTALLATION.md) done; an API key
(or a local OpenAI-compatible server).

1. `mkdir practice && cd practice && echo "hello nexdra" > notes.txt`
2. `nexdra version` prints the version.
3. `nexdra`, then `/provider`, `/models`.
4. Request: `Read notes.txt and tell me what it says.`

You should see the plan or tool activity, then an answer. **Limits:** results depend on the model and provider; only some
providers were run live ([FEATURES.md](FEATURES.md)).

## Level 2 — Daily Usage

**Goal:** work comfortably. **Prerequisites:** Level 1.

1. Ask for a change: `Add a second line "line two" to notes.txt.` Approve the write when asked.
2. `/diff` to see the change; `/rollback preview` then `/rollback` to undo it.
3. `/new` to start a fresh conversation; `/conversations` and `/resume` to return.
4. `/context` and `/thinking summary` to inspect the run.
5. Non-interactive: `nexdra run "summarise notes.txt" --workspace . --allow READ`.

**Limits:** rollback covers write-tool and shell-command changes to workspace files that could be copied; it does not cover very large or secret-named files, directories, permissions, or anything outside the workspace.

## Level 3 — Skills

**Goal:** give the model reusable guidance. **Prerequisites:** Level 2; [EXTENDING_NEXDRA.md §1](EXTENDING_NEXDRA.md#1-skills).

1. Create `skills/release-notes/skill.json` with `{"name": "release-notes", "description": "How to write release notes."}` and a
   `SKILL.md` with your guidance.
2. `nexdra run "write release notes for this project" --skills skills --workspace .`

**Limits:** a skill is text; it grants nothing. The effect depends on the model.

## Level 4 — Agents

**Goal:** understand sub-agents and Agent Cards. **Prerequisites:** Level 3.

1. Read [EXTENDING_NEXDRA.md §3](EXTENDING_NEXDRA.md#3-agent-cards) and create a card under `agents/<id>/agent.json`.
2. Run with `--agents agents`. A malformed card is reported and ignored.
3. Check how delegated work is limited: `nexdra acs show`.

**Limits:** a card cannot grant authority. Delegation behaviour with live models has had limited verification.

## Level 5 — MCP

**Goal:** see how an MCP server is declared. **Prerequisites:** Level 4; knowledge of the server you want.

1. Read [EXTENDING_NEXDRA.md §7](EXTENDING_NEXDRA.md#7-mcp-servers) and the `mockmcp` fixture.
2. Declare the server in an `extension.json` with `type: mcp` and run with `--extensions DIR`.

**Limits:** Experimental. Tested only against a mock server; real servers are unverified. Declared permission categories are
trusted as written.

## Level 6 — Hooks & Extensions

**Goal:** write a tool and a hook. **Prerequisites:** Python 3.10+; Level 5.

1. Copy `capabilities/extensions/tests/fixtures/textstats` and `guard` somewhere and read their `extension.json` and `main.py`.
2. `nexdra hooks list --extensions capabilities/extensions/tests/fixtures`.
3. Change the `guard` hook's rule and watch a request that triggers it get vetoed.

**Limits:** extension processes are not sandboxed beyond declared path arguments.

## Level 7 — Advanced

**Goal:** control policy, audit and packaging. **Prerequisites:** Levels 1–6; [MODES.md](MODES.md); [SECURITY.md](../SECURITY.md).

1. `nexdra acs policy --reason "tighten" --auto-max-risk GREEN`, then `nexdra acs plan --task "..."` to see the effect.
2. `nexdra acs audit` to read the audit chain.
3. Build a feature package and a local registry: `nexdra features validate|install`, `registry-keygen`, `registry-index`,
   `registry-add` ([COMMANDS.md](COMMANDS.md)).
4. Tune `nexdra network` for slow connections.
5. Contribute: [CONTRIBUTING.md](../CONTRIBUTING.md).

**Limits:** registries are local folders; the archive and registries are not independently reviewed.
