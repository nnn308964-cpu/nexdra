# How tools are added to Nexdra (read this before adding any)

Status: written from the code, not run. Nothing in this file changes behaviour. It answers one question: what exists today for
sharing files between the person and the agent, and what would adding another tool involve.

## 1. What exists today for sharing files

| Direction | What exists | Where | Limits |
|---|---|---|---|
| Person to agent | Attachments. The interface saves the text under `<state>/attachments/` and the message names it; the agent reads it with the `read_attachment` tool, in pieces. The terminal does this for long pastes (1,000 characters by default, `NEXDRA_ATTACH_THRESHOLD`); the web workspace does the same for long pastes and long messages and also has an attach button. | `capabilities/builtin_tools/src/attachment.rs`, `interfaces/cli_typescript/attachments.ts`, `host/src/attachments.rs` | Text only (valid UTF-8), read-only, 32 MiB per file for the tool |
| Agent to person | There is no tool whose job is to hand a file to the person. The agent writes files into the project with `write` / `edit` (each needs approval) and the person sees them in the Files view or in their editor. | `write.rs`, the web Files dialog | Nothing marks a file as "for you" |
| Large output | `artifact` and `retrieve_output` let the agent re-read output that was too large for the context, by reference. This is the core's "artifact": stored tool output, read-only. It is not a document the person opens. | `artifact.rs`, `retrieve_output.rs` | Read-only, per session |

The web workspace's Artifacts window (code blocks and files shown in a viewer) is a view over text the agent already produced. It adds no tool and no endpoint.

## 2. Four ways to add a tool, cheapest first

1. **A skill** (text, no code): guidance the model can read. `/skills new NAME DESCRIPTION -- TEXT`. Grants nothing.
2. **A tool extension** (any language, separate process): `extension.json` declares the tools, `main.py` (or TypeScript) answers `tool.call`. Paths you declare are confined to the workspace by the kernel. No Rust build. Guide: `docs/EXTENDING_NEXDRA.md` section 5 and `docs/CREATING_EXTENSIONS.md`.
3. **An MCP server**: an existing program offering tools; you declare the permissions in the manifest. `/mcp add ID`. Experimental (see EXTENDING_NEXDRA.md section 7).
4. **A built-in tool** (Rust, ships with the host): only for things that need the core's own state (attachments, artifacts, behaviour rules). Everything below is about this route.

Choose 2 for a new capability like "send a file to the person" unless it needs state only the host has.

## 3. Anatomy of a built-in tool

A tool implements `Tool` (`runtime/tool_registry/src/tool.rs`):

- `spec()` returns a `ToolSpec`: `id`, `name`, `description`, `version`, `input_schema` and `output_schema` (JSON Schema, validated before the call), `permissions` (every category it may ask for; asking for others is a contract violation), `platforms`, `timeout`, and a `Classification` (`READ_ONLY`, `WRITE` or `EXECUTE`; an inconsistent combination, such as parallel-safe and mutating, is rejected).
- `skill()` returns the tool's usage text (`capabilities/builtin_tools/skills/NAME.md`, compiled in with `include_str!`). Without it the tool cannot be loaded by the model.
- `needs(input)` turns validated input into the authorisations required (`Need { category, target }`). The tool never decides authority.
- `execute(ctx, grants, input)` runs with the `Grant`s the permission engine created for those needs, in order. Act on the grants' resolved paths, not on raw input. Check `ctx.cancel` and `ctx.deadline`.

A call therefore goes: schema validation, `needs`, permission engine (mode, rules, approval), hooks, `execute`.

## 4. Where a built-in tool is wired in

1. Write `capabilities/builtin_tools/src/NAME.rs` and add `mod NAME;` plus a `pub fn register_NAME(exec: &Executor)` in `lib.rs` (see `register_attachments`).
2. Call it where the host builds a run: `host/src/session.rs` (for example attachments are registered only when the conversation has some, and `retrieve_output` only when compression is on).
3. Add `skills/NAME.md` (sections used by the others: Use it for, Not for, Input, Output, Permissions and risk, Errors).
4. Tests in `capabilities/builtin_tools/tests/NAME_tool.rs` (copy `attachment_tool.rs`); a tool with permissions also needs a case in `security.rs`.
5. The web workspace needs nothing for the tool itself: it shows any tool call the host reports. Add a plain-language label only if you want one.
6. Project rules (`AGENTS.md`): no new third-party dependencies, never log or echo secrets, regenerate `manifests/files.sha256` with `sh scripts/gen_manifests.sh`, keep `python3 scripts/release_check.py --audit` clean, and say in the commit which tests you ran.

## 5. A sketch, if you want the agent to hand files to the person (not built)

A `share_file` tool would take `path` (a workspace path, declared like `write` declares its paths, read access only) and an optional `title`. It would copy nothing and grant nothing; it would only record "this file is for the person" so the web workspace can list it in the Artifacts window and the terminal can print its path. Open decisions for you:

- Does the person approve each share, or is it allowed by default because it is read-only?
- Text files only, or also images and other binaries (this changes how the web page may display them)?
- Where is the list kept: with the conversation (like attachments), or per project?
- Should the web page offer a download, and should shared files be removed when the conversation is deleted?

Until those are decided, nothing is added.
