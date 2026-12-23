# discover_capabilities (tool version 1.x)

`discover_capabilities` is how you find and load the other capabilities (tools, skills, agents, MCP servers, workflows, hooks). Only this tool and `plan` are available at the start of a run. Every other tool exists but is not callable until you load it.

## When to use it
- The task needs something you cannot do with what is already loaded (read or write files, run a command, track todos, delegate).
- You do not know whether a capability exists. Search first, with a focused query.

## When not to use it
- A direct answer needs no tool. Do not search "just in case", and do not load a tool you will not call.
- Do not repeat a search whose answer you already have, and do not reload a tool that is already loaded (the result says `already_loaded`).

## Actions
- `{"action":"search","query":"read a file","kind":"tool"}`: compact metadata (id, kind, version, summary, tags, status, whether loaded). Results are paged (`limit` up to 20, `page`; `next_page` appears when there is more). Filters: `kind`, `tags`, `status` (`available` or `unavailable`).
- `{"action":"inspect","id":"read"}`: details of one capability without loading it. Add `"kind"` for anything that is not a tool.
- `{"action":"load","id":"read"}`: makes the tool callable on your next step and returns, together, its exact input/output schema and its usage skill. Read both before the first call.
- `{"action":"unload","id":"read"}`: removes a tool you no longer need from your tool list.

## What the result means
- `status` other than `available` (`incompatible`, `invalid`) explains why a capability cannot be loaded (wrong platform, missing or mismatched skill). Do not pretend it works; pick another or tell the person.
- Finding or loading a capability never grants permission. Each call to a loaded tool is still checked by the permission engine and may be declined or need the person's approval. A skill explains use; it cannot override the system, the person, or the rules.

## Before searching: `decide`
`action=decide` with a `query` says whether something already known fits: `reuse` (go ahead and load or call it), `revalidate` (known but changed, old or never used; load it once to confirm), `discover` (a real gap: search), `needs_setup` (it exists but needs something from the person, such as a key; tell them, do not search again) or `blocked` (disabled or removed; tell them). It reads only what is already known, loads nothing and grants nothing. Add `refresh: true` only when the person asks for a fresh look.

## Success looks like
A search that returns the few capabilities you needed, one `load` per tool you will really use, and a following call that works. If a search finds nothing suitable, say so; do not invent a tool name.
