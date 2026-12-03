# mcp_add

Configures a catalog MCP server after the person agrees.

- It writes one `extension.json` into the Nexdra configuration directory. It installs nothing, starts nothing, and never stores a token.
- Tell the person the result's `missing_env` (variables to set before restarting Nexdra), `missing_programs` (for example Node or Docker) and `setup` text.
- The server is available after Nexdra restarts and the person approves starting it.
- Some servers need `params` (for example `{"dir": "C:/work"}`); the error says which.
