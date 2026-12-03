# mcp_scaffold

Creates a working custom MCP server (stdio, Python, standard library) in the configuration directory: `server.py` with one example tool, and `extension.json` declaring only the READ permission.

After creating it:
1. Read the generated `server.py`, replace the `echo` tool with the real tools (edit `TOOLS` and `handle`).
2. Test it by hand with `echo '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | python server.py`.
3. Raise `permissions` in `extension.json` only as far as the tools need (NETWORK, WRITE, ...). Say what you changed and why.
4. Tell the person to restart Nexdra and approve starting the server.
