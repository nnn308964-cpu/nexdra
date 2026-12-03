# Extending Nexdra

Status: Alpha 0.15.2. Every schema below is taken from the code that validates it (`orchestration/src/cards.rs`,
`capabilities/features/src/{manifest,workflow}.rs`, `capabilities/extensions`). Examples marked *from a test fixture* are
files that ship in the repository and are exercised by the test suite. Examples marked *illustrative* follow the schema but
are not shipped or run by the tests.

For a step-by-step guide to creating MCP servers, skills, tools and hooks (and the `/mcp`, `/extensions` and `/skills` commands), see [CREATING_EXTENSIONS.md](CREATING_EXTENSIONS.md).

Nothing an extension ships can grant permissions. Every tool call, from any source, passes the permission engine
([MODES.md](MODES.md), [SECURITY.md](../SECURITY.md)).

| Extension point | Form | Runs code? | Status |
|---|---|---|---|
| Skill | Text (`skill.json` + `SKILL.md`) | No | Implemented, tested |
| Workflow | Data (`workflow.json`) | No | Implemented, tested |
| Agent Card | Data (`agent.json`) | No | Implemented, tested |
| Feature package | Directory with `feature.json` bundling skills, workflows, agents | No | Implemented, tested |
| Tool extension | Process + `extension.json`, protocol v1 | Yes | Implemented, tested (fixtures) |
| Hook extension | Process + `extension.json`, protocol v1 | Yes | Implemented, tested (fixtures) |
| MCP server | Declared in `extension.json` (`type: mcp`) | Yes | Experimental: tested against a mock server and one scaffolded server on Windows |
| Resources (RAL) | Registry, vault, adapters | — | Partially implemented: no adapters ship |

## 1. Skills

A skill is guidance text the model can read. It grants nothing.

Layout: `<config>/skills/<name>/skill.json` and `SKILL.md` (*from a test fixture*, `capabilities/extensions/tests/fixtures/skills/release-notes`):

```json
{"name": "release-notes", "description": "How to write release notes for this project."}
```

`SKILL.md` is free text. Tool extensions can also ship a per-tool skill through the `skill` field of the tool declaration
(for example `skills/word_count.md`). Use `--skills DIR` to point a run at another directory. A skill that fails validation
is reported (the `bad-skill` fixture) and skipped.

## 2. Workflows

A workflow is an ordered procedure for the model to follow. It runs nothing by itself. Keys that suggest authority
(`permissions`, `grants`, `allow`, `command`, ...) are rejected. *Illustrative*:

```json
{
  "id": "release-check",
  "name": "Release check",
  "version": "1.0.0",
  "summary": "Checks a project before a release.",
  "tags": ["release"],
  "steps": [
    {"title": "Read the changelog", "instruction": "Read CHANGELOG.md and list what changed."},
    {"title": "Run the tests", "instruction": "Ask to run the project's test command and report failures.", "uses": "skill:release-notes"}
  ]
}
```

Rules from the validator: `id` uses a-z, 0-9, `-`, `_` (max 40); `version` is `MAJOR.MINOR.PATCH`; 1 to 30 steps, each with
`title` (max 120) and `instruction` (max 1000); `uses` and `requires` entries look like `kind:id`. Location:
`<config>/workflows/<id>/workflow.json`.

## 3. Agent Cards

A card describes a sub-agent so the Orchestrator can choose it. It cannot grant authority; a delegated task runs with the
Orchestrator's permissions at most, narrowed by the task's tool list. *Illustrative*, at `<config>/agents/<id>/agent.json`:

```json
{
  "id": "reviewer",
  "name": "Code reviewer",
  "version": "1.0.0",
  "summary": "Reads code and reports defects.",
  "strengths": ["finding bugs in a diff"],
  "not_for": ["writing new features"],
  "tags": ["review"],
  "needs_tools": ["read"],
  "may_speak_to_user": false,
  "prompt": "prompt.md"
}
```

Required: `id`, `name`, `version` (semver), `summary` (max 600), `strengths`, `not_for`. Optional: `tags`, `needs_tools`,
`requires`, `may_speak_to_user`, `prompt` (a plain relative file path inside the card directory). Use `--agents DIR` to
choose another directory.

## 4. Feature packages

A feature is a directory with `feature.json` plus any of `skills/`, `workflows/`, `agents/` (and README/LICENSE). It is data
only: `permissions`, `command`, `entrypoint`, `extension`, `mcp` and `hooks` keys are rejected, and other top-level entries
are refused. `feature.json` keys: `id`, `name`, `version`, `summary` (required); `tags`, `nexdra` (version requirement,
default `*`), `requires` (list of `{"feature": id, "version": requirement}`). Manage with `nexdra features ...`
([COMMANDS.md](COMMANDS.md)); installs are journaled and can be rolled back, and registries verify SHA-256 digests and,
when a key is registered, an Ed25519 signature on the index.

## 5. Tool extensions

A tool extension is a separate process that speaks protocol v1 (JSON over stdio). Its `extension.json` declares the tools;
discovery reads the manifest only and never executes code. Use the SDK in `protocols/sdk/python/nexdra_protocol.py` (or
`protocols/sdk/typescript`). *From a test fixture* (`capabilities/extensions/tests/fixtures/textstats`):

```json
{
  "module_id": "textstats", "name": "Text statistics", "version": "1.0.0", "type": "tool", "runtime": "python",
  "contract_version": "1", "entrypoint": "main.py", "permissions": ["READ", "WRITE", "NETWORK"],
  "tools": [
    {"name": "word_count", "description": "Count words in a file.", "read_only": true,
     "input_schema": {"type":"object","required":["path"],"additionalProperties":false,"properties":{"path":{"type":"string"}}},
     "paths": [{"arg":"path","access":"read"}], "skill": "skills/word_count.md"}
  ]
}
```

```python
from nexdra_protocol import Module

m = Module("textstats")

@m.method("tool.call")
def call(p):
    if p["tool"] == "word_count":
        with open(p["input"]["path"], encoding="utf-8") as f:
            return {"output": {"words": len(f.read().split())}}
    raise ValueError("unknown tool " + p["tool"])

m.serve()
```

Tool declaration fields: `name`, `description`, `read_only`, `input_schema`, `paths` (`{arg, access: read|write}`; the
kernel confines these to the workspace and passes resolved paths), `network` (needs approval per call),
`side_effects`, `timeout_ms`, `skill`. Run with `--extensions DIR`. Declared `permissions` are what the extension may need;
the user's policy decides.

## 6. Hook extensions

A hook observes `pre_tool_use` or `post_tool_use` and can only veto. It fails closed. *From a test fixture*
(`capabilities/extensions/tests/fixtures/guard`):

```json
{
  "module_id": "guard", "name": "Guard hook", "version": "1.0.0", "type": "hook", "runtime": "python",
  "contract_version": "1", "entrypoint": "main.py", "permissions": [],
  "hooks": [{"event": "pre_tool_use", "name": "veto", "description": "Vetoes tool calls it dislikes.", "tools": ["*"]}]
}
```

```python
@m.method("hook.run")
def run(p):
    if p["event"] == "pre_tool_use" and "forbidden" in str(p["input"]):
        return {"allow": False, "reason": "input mentions forbidden"}
    return {"allow": True}
```

Inspect with `nexdra hooks list --extensions capabilities/extensions/tests/fixtures`; disable with
`nexdra hooks disable --id EXT:HOOK --reason TEXT --extensions DIR`. A built-in hook, `builtin:secret-in-arguments`, blocks
calls whose arguments contain a credential value from your environment.

## 7. MCP servers

Declared in `extension.json` with `type: mcp` (*from a test fixture*, `mockmcp`):

```json
{"module_id": "mockmcp", "name": "Mock MCP server (test fixture)", "version": "1.0.0", "type": "mcp", "runtime": "python",
 "contract_version": "1", "entrypoint": "unused.py", "permissions": ["EXTERNAL_SIDE_EFFECT"],
 "mcp": {"command": "python3", "args": ["server.py"], "permissions": ["EXTERNAL_SIDE_EFFECT"]}}
```

The host starts the server only after authorisation; its tools are assumed to need the categories you declared and are
assumed worst-case for side effects. An optional `mcp.env` lists the NAMES of environment variables the server needs (values come
from the host environment, never from the manifest). **Tested against a mock server and one scaffolded server; no real third-party
MCP server has been verified.** See [CREATING_EXTENSIONS.md](CREATING_EXTENSIONS.md) for GitHub and the catalog.

## 8. Resources and the capability catalogue

Resources (RAL) provide a registry, an encrypted secret vault and a permission path; no adapters for real external systems
ship. The catalogue (`/catalogue`, `nexdra resource`) lists tools, skills, workflows, agents and hooks in one place and is
read by the UIRE router. See [ARCHITECTURE.md](../ARCHITECTURE.md) and [FEATURES.md](FEATURES.md).

## 9. Checking your extension

1. `nexdra hooks list --extensions DIR` or the extension's tools appear in a run started with `--extensions DIR`.
2. Run it with `--permission-mode ask` first and read each approval prompt.
3. Add a test next to the fixtures if you contribute it ([CONTRIBUTING.md](../CONTRIBUTING.md)).
