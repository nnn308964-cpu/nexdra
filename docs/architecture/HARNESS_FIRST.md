# Harness-first architecture (introduced in 0.7.0)

## Stage A audit: what the code did before 0.7.0 (read from the code, 2026-11-21)
- Tool exposure: `Agent::tool_defs()` sent the schema of EVERY allowed tool on every model request. The environment prompt also listed all tool names.
- Skills: `SkillRegistry`/`SkillTool` was a text-only registry for extension skills; no tool was paired with a skill, and nothing checked that a skill matched a tool version.
- Extension/MCP tools: registered into the executor with a spec and no usage guidance; MCP tool effects are assumed worst-case (unchanged).
- Agents: `prompts/agents/{analyst,coder,researcher}.md` existed as files plus `PromptManager::for_agent`, but session assembly never used them; the `task` tool ran children with a narrowed principal and no role. These three role prompts are removed.
- Identity: `system/main` described "Nexdra" with the full tool manual in the prompt.

## What 0.7.0 does
1. **One discovery mechanism**: `runtime/tool_registry/src/catalog.rs`. Sources implement `CapabilitySource` (kind, list, inspect, load). Built: `tool` (executor tools), `agent` (Agent Cards) and `hook` (extension hooks with skills; discoverable, never callable). Adding another kind (skills, workflows, hooks, MCP servers, features) means adding one source; the meta-tool and the agent loop do not change.
2. **Meta-tool `discover_capabilities`** (search / inspect / load / unload). Bounded: page <= 20, summaries <= 160 chars, skill <= 64 KiB, no schema or skill text in search results. It needs no grants: finding is not running, loading is not authorizing.
3. **Harness-first loop**: a run starts with `discover_capabilities` and `plan` only. Other tools are offered only after `load`; a call to an unloaded tool is refused without running and the refusal says how to load it. `allowed_tools` and the permission engine still apply after loading (tested). `--all-tools` restores the old behavior (escape hatch for models that cannot use discovery).
4. **Tool + skill as one atomic bundle**: `Tool::skill()`; `load` returns schema and skill in one result and activates the tool; a tool with no skill, an empty/oversized skill, a skill for another major version, or a skill that never names the tool is refused and shown as `invalid: <why>`. Built-in tools carry their skills in `*/skills/*.md`; extension tools declare `"skill"` in the manifest; MCP tools get skills from `mcp.skills` in the manifest (the server cannot supply them); a wrapper (hooks) forwards the skill.
5. **Orchestrator**: `system/main` v3 (identity, cognitive method, discovery rules, principles) + `agents/orchestrator` (delegation rules). No specialist exists by default. Agent Cards (`<config>/agents/<id>/agent.json`) are validated (no authority keys, id = directory, prompt confined and <= 16 KiB) and found through the same discovery. A card loaded gives text only and activates nothing.
6. **Stale handles**: loaded tools no longer listed (extension unloaded) are pruned each step and on search.

## Authority rules kept
Skills and cards are text. The decision order (DECISION_ORDER.md) is unchanged; nothing in this layer reads permissions from a skill or card.

# Completion (introduced in 0.8.0)

## Delegation
`task` accepts `agent: "<card id>"`. Resolution uses the discovery validator (`cards::load_card_in`). The child gets the card's instructions, runs as that specialist, and reports to its parent; only a card with `may_speak_to_user` emits `agent.message` (shown as `[agent] text`). `needs_tools` are requirements the delegating task must itself list; the child's permissions are `derive_child(parent)` as before, so no card widens anything. Depth, concurrency, timeouts and cancellation are the task manager's.

## Children use the same discovery rules
`DiscoverTool` is one registered tool; the catalogue it uses is chosen by the caller's principal id (`Bindings`). A child's catalogue is a `ToolSource::restricted` over its allow-list (no `task`, no `discover_capabilities` as a listed tool, no agent kind). It starts with nothing loaded, loads under the same schema+skill rules, and its loads never reach the parent's catalogue.

## Kinds
`tool`, `agent`, `hook`, `skill`, `workflow`, `feature`, `mcp`. Each is a `CapabilitySource`. `Descriptor.requires` (`kind:id`) is resolved centrally in `Catalog::all()`: missing, unavailable or cyclic dependencies mark the capability `invalid` and `load` refuses it. Duplicate `(kind,id)` pairs: first wins, later ones are `invalid`. `load` without `kind` resolves the unique kind or reports the ambiguity.

## Features
`capabilities/features`: `FeatureStore` (state.json + versions/<id>/<ver>/ + staging/ + journal). Commit point = atomic rewrite of state.json. Payload integrity = per-file SHA-256 in `CHECKSUMS`, verified before enable/rollback and by `recover`. Enabled features contribute `skills/`, `workflows/`, `agents/` directories to their sources at every discovery call.

## Hooks
`HookRegistry` reads the user's `hooks.json` (disabled ids and reasons) per call; `report()` gives run order and overlaps; `ExternalHook::probe()` runs at extension load.

## Authority rules kept
Unchanged. Skills, workflows, cards, features and hook skills are text or data. No new code path grants a permission; delegation, feature lifecycle and hook disabling are not reachable by a model.
