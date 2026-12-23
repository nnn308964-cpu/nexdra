# Creating MCP servers, skills, tools and hooks

Status: Alpha. This guide is the step-by-step companion to [EXTENDING_NEXDRA.md](EXTENDING_NEXDRA.md) (which lists every
schema). Everything here was written from the code; each section says what was tested and what was not.

Nothing an extension ships can grant permissions. Every call, from any source, passes the permission engine
([MODES.md](MODES.md)). A server or tool that wants more access than you declared is refused.

## 0. Where things live

Nexdra reads your own extensions from its **configuration directory** (the same folder as `ui.json` and `network.json`):

| Linux / Termux | `~/.config/nexdra` (or `$XDG_CONFIG_HOME/nexdra`) |
|---|---|
| Windows | `%USERPROFILE%\.config\nexdra` (or the folder in `NEXDRA_CONFIG_DIR`) |

| What | Folder | Needs a restart |
|---|---|---|
| MCP servers, tool extensions, hook extensions | `<config>/extensions/<id>/extension.json` | yes |
| Skills | `<config>/skills/<name>/skill.json` + `SKILL.md` | yes |
| Workflows, agent cards | `<config>/workflows/…`, `<config>/agents/…` | yes |

`--extensions DIR` still works and replaces the extensions folder for one run. Extensions that ship with Nexdra live in
`capabilities/extensions/bundled/` and are **off by default**, because starting any program is a permission decision and nothing should ask on
every start. Turn them on once with `/extensions bundled on` (it writes `bundled: true` to `extensions.json` in your configuration
directory; `NEXDRA_BUNDLED=1` does the same for one run), restart, and approve starting the program.

Inside Nexdra:

| Command | Does |
|---|---|
| `/extensions` | Lists installed extensions, MCP servers (and the variables they still need) and skills |
| `/extensions remove <id>` | Deletes an installed extension |
| `/extensions bundled [on\|off]` | Shows or switches the extensions that ship with Nexdra (the model's MCP/apps tools); off by default |
| `/extensions apps [running] [text]` | Lists applications installed on this device (or running now) |
| `/mcp` · `/mcp catalog` | Lists your MCP servers / the servers Nexdra knows how to configure |
| `/mcp suggest <task>` | Finds catalog servers that fit a task |
| `/mcp add <id> [key=value]` | Writes the configuration for a catalog server |
| `/mcp add-url <id> <https://address> [bearer=ENV_NAME]` | Configures a server reached over HTTP; only the variable's NAME is saved |
| `/mcp fetch-catalog <name> <https://address> sha256=<digest>` or `key=<public key file>` | Downloads a catalog of servers and keeps it only if it matches the digest you give or the signature (`<address>.sig`) of the key you give; `/mcp drop-catalog <name>` forgets it. Nothing is installed |
| `/mcp new <id> <purpose>` | Creates a custom MCP server project to fill in |
| `/mcp remove <id>` | Removes it |
| `/skills` · `/skills new <name> <description> -- <text>` | Lists / creates a skill |
| `/hooks list`, `/hooks disable --id ID --reason TEXT`, `/hooks enable --id ID` | Hooks |

With the bundled extensions on, the model has the same abilities as tools (`mcp_suggest`, `mcp_add`, `mcp_scaffold`, `list_extensions`, `list_apps`), so you can
ask it "find an MCP server for my GitHub pull requests" or "make an MCP server that reads my notes". Adding or creating a server
writes a file, so it asks for approval like any other change.

## 1. MCP servers

An MCP server is a separate program that offers tools over the Model Context Protocol (JSON-RPC on standard input and output).
Nexdra starts it through an adapter, asks it for its tools, and offers them to the model. **You decide the permissions**, in the
manifest; the server's own descriptions are never trusted to set them.

### 1.1 Add a server from the catalog

```
/mcp suggest review my github pull requests
/mcp add github
```

`/mcp add` writes `<config>/extensions/github/extension.json`. It installs nothing and starts nothing. The result tells you:

* `missing_env`: environment variables to set **before starting Nexdra**. Nexdra stores only the *names*, never the values.
* `missing_programs`: launchers not found on this system (`npx` needs Node.js, `uvx` needs uv, `docker` needs Docker).
* `setup`: what to do (for example how to create a token).

Restart Nexdra. On the first run it asks for permission to start the server (starting any program is a permission decision).

The catalog (`capabilities/mcp/catalog.json`) was written from public documentation. **None of its servers have been verified by
Nexdra's tests.** Treat an entry as a starting point and read what a server does before approving it.

### 1.2 GitHub

1. Create a GitHub personal access token with only the scopes you need (read-only scopes are enough to read repositories and
   pull requests). Prefer a fine-grained token limited to the repositories you want.
2. Put it in the environment variable `GITHUB_PERSONAL_ACCESS_TOKEN` before starting Nexdra. For example, in PowerShell:
   `$env:GITHUB_PERSONAL_ACCESS_TOKEN = "<your token>"`; in Termux or Linux: `export GITHUB_PERSONAL_ACCESS_TOKEN=<your token>`.
3. `/mcp add github` (needs Node.js for `npx`) or `/mcp add github-official` (GitHub's own server, needs Docker).
4. Restart Nexdra, approve starting the server, then ask for what you need ("list my open pull requests").

The server is declared with `NETWORK` and `EXTERNAL_SIDE_EFFECT`, so every call that can change something on GitHub is treated as
having side effects and goes through your permission rules. Remove the permission from the manifest if you want a read-only setup
that cannot post (it will then be refused).

### 1.3 Write your own server

```
/mcp new weather lookups of the weather
```

This creates `<config>/extensions/weather/` with:

* `server.py`: a working stdio MCP server (standard library only) with one example tool, `echo`.
* `extension.json`: the manifest, with only the `READ` permission.

Steps:

1. Open `server.py`. Replace the `echo` entry in `TOOLS` with your tools (`name`, `description`, `inputSchema` as JSON Schema) and
   handle them in `handle(name, args)`; return text, or raise an exception to report an error to the model.
2. Test it by hand:
   ```
   echo {"jsonrpc":"2.0","id":1,"method":"tools/list"} | python server.py
   ```
3. Raise `permissions` in `extension.json` only as far as the tools need: `NETWORK` for HTTP calls, `WRITE` for files,
   `EXTERNAL_SIDE_EFFECT` for anything that changes an outside system. Both `permissions` lists (top level and under `mcp`) must
   match.
4. Restart Nexdra and approve starting the server.

### 1.4 The manifest, field by field

```json
{
  "module_id": "github",
  "name": "GitHub (npm reference server)",
  "version": "1.0.0",
  "type": "mcp",
  "runtime": "python",
  "contract_version": "1",
  "entrypoint": "unused.py",
  "permissions": ["NETWORK", "EXTERNAL_SIDE_EFFECT"],
  "mcp": {
    "command": "npx",
    "args": ["-y", "@modelcontextprotocol/server-github"],
    "permissions": ["NETWORK", "EXTERNAL_SIDE_EFFECT"],
    "env": ["GITHUB_PERSONAL_ACCESS_TOKEN"]
  }
}
```

A server reached over HTTP (MCP Streamable HTTP) uses `url` instead of `command`. Plain `http://` is accepted only for this machine; any other address must be `https://`, and it may not contain a user name or password. A bearer token is given as the NAME of an environment variable:

```json
"mcp": {
  "url": "https://mcp.example.com/mcp",
  "permissions": ["NETWORK", "EXTERNAL_SIDE_EFFECT"],
  "bearer_env": "MY_REMOTE_TOKEN"
}
```

The token is read from your environment when the server starts and is sent only to that address: a redirect is never followed, and the token is not an argument, not in the manifest and not in error messages. As with a local server, what the server says about its own tools is not trusted: every tool needs the permissions you declared.

* `command` / `args`: what to run. On Windows `npx` resolves to `npx.cmd`; `python` and `python3` mean the interpreter that runs
  the adapter (so the Microsoft Store `python3` stub is never used).
* `permissions`: the categories every tool of this server is assumed to need (`READ WRITE EXECUTE NETWORK DELETE INSTALL
  ACCESS_SECRET EXTERNAL_SIDE_EFFECT ADMINISTRATION`). Each one in `mcp.permissions` must also be in the top-level list.
* `env`: **names** of environment variables the server needs. The values are read from Nexdra's own environment when the
  server starts and are passed only to that server. They are never written to disk by Nexdra. A few variables that launchers need
  to find their caches (home folder, Windows system paths) are passed as well; no credentials are among them.
* `skills` (optional): a map from tool name to a relative file with usage guidance. A tool without a skill is discoverable but
  has to be loaded through `discover_capabilities` first.

What is verified: the adapter and the manifest rules are tested against a mock server, and the adapter was run end to end on
Windows against a scaffolded server (initialize, `tools/list`, `tools/call`). **No real third-party server has been tested.**
Resources (`mcp_list_resources`, `mcp_read_resource`) use a separate file, `<state>/mcp.json`; see the `mcp` skill.

## 2. Tool extensions

A tool extension is your own program that speaks Nexdra's module protocol (JSON over standard input and output). Use it when you
want a tool with Nexdra's own permission handling (declared paths are confined to the workspace) instead of a general MCP server.

1. Create `<config>/extensions/wordcount/` with `extension.json` and `main.py`.
2. `extension.json`:
   ```json
   {
     "module_id": "wordcount", "name": "Word count", "version": "1.0.0", "type": "tool", "runtime": "python",
     "contract_version": "1", "entrypoint": "main.py", "permissions": ["READ"],
     "tools": [{
       "name": "word_count", "description": "Count the words in a file.", "read_only": true,
       "input_schema": {"type": "object", "required": ["path"], "additionalProperties": false,
                        "properties": {"path": {"type": "string"}}},
       "paths": [{"arg": "path", "access": "read"}]
     }]
   }
   ```
3. `main.py` (the SDK is `protocols/sdk/python/nexdra_protocol.py`; put it on `sys.path` or copy it next to your file):
   ```python
   from nexdra_protocol import Module

   m = Module("wordcount")

   @m.method("tool.call")
   def call(p):
       if p["tool"] == "word_count":
           with open(p["input"]["path"], encoding="utf-8") as f:
               return {"output": {"words": len(f.read().split())}}
       raise ValueError("unknown tool " + p["tool"])

   m.serve()
   ```
4. Restart Nexdra. `/extensions` shows the tool. Run with `--permission-mode ask` the first time and read each prompt.

Rules the loader enforces: a tool that reads or writes a path must declare it in `paths`, and the manifest `permissions` must
include what each tool needs (`READ`/`WRITE` for paths, `NETWORK` for `"network": true`, `EXTERNAL_SIDE_EFFECT` for
`"side_effects": true`). A `read_only` tool cannot also declare network, side effects or write paths. Optional per-tool `skill`
(a relative file) and `timeout_ms` (100 to 600000).

The bundled `nexdra-mcp-manager` extension (`capabilities/extensions/bundled/nexdra-mcp-manager`) is a complete real example.

## 3. Hook extensions

A hook runs before (`pre_tool_use`) or after (`post_tool_use`) a tool call and can only **veto**. It fails closed: a hook that
crashes or times out blocks the call.

`extension.json`:
```json
{
  "module_id": "no-secrets", "name": "No secrets", "version": "1.0.0", "type": "hook", "runtime": "python",
  "contract_version": "1", "entrypoint": "main.py", "permissions": [],
  "hooks": [{"event": "pre_tool_use", "name": "block-secrets", "description": "Blocks calls that mention a password.", "tools": ["*"]}]
}
```

`main.py`:
```python
from nexdra_protocol import Module

m = Module("no-secrets")

@m.method("hook.run")
def run(p):
    if p["event"] == "pre_tool_use" and "password" in str(p["input"]).lower():
        return {"allow": False, "reason": "the call mentions a password"}
    return {"allow": True}

m.serve()
```

`hooks[].name` uses `a-z 0-9 - _` (max 40). `tools` names the tools the hook applies to, or `"*"`. List hooks with `/hooks list`;
switch one off with `/hooks disable --id no-secrets:block-secrets --reason "too noisy"` (a reason is required and recorded).
The built-in hook `builtin:secret-in-arguments` blocks calls whose arguments contain a credential from your environment.

## 4. Skills

A skill is guidance text the model can read. It grants nothing and runs nothing.

```
/skills new release-notes How to write release notes for this project -- Group changes by area. Start each line with a verb.
```

creates `<config>/skills/release-notes/skill.json` and `SKILL.md`. Edit `SKILL.md` freely; restart to load it. A skill that fails
validation is reported and skipped. Keep a skill short and concrete: what to do, in which order, what never to do.

## 5. Applications on your device

`/extensions apps` (or the model's `list_apps` tool) lists installed applications; `/extensions apps running` lists running
programs. It is **read-only**: it cannot open, close, type into or look at an application. The method depends on the system:

| System | How |
|---|---|
| Windows | Start menu apps through PowerShell (`Get-StartApps`); running programs through `tasklist` |
| macOS | The `Applications` folders |
| Linux | Desktop entries (`.desktop` files), including Flatpak and Snap exports |
| Android (Termux) | `pm list packages` for user-installed apps, **if Android allows it from Termux**; otherwise it says nothing could be listed |

Seeing the *contents* of an application's window or controlling it (screenshots, clicks, typing) is a different capability and is
**not implemented**. If you want it, the usual route is an MCP server for browser or desktop automation (for example the
`playwright` entry in the catalog for web pages); add it deliberately and keep its permissions narrow.

## 6. Checklist before you rely on an extension

1. Read the manifest `permissions` and the server's code or documentation. Declare the least that works.
2. Run a first session with `--permission-mode ask` and read each prompt.
3. Never put a secret in a manifest, a skill or a prompt. Use `env` names and your own environment.
4. If you contribute it, add a test next to the fixtures ([CONTRIBUTING.md](../CONTRIBUTING.md)).
