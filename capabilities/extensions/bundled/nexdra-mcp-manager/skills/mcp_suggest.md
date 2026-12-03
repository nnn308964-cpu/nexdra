# mcp_suggest

Use when the person's task would be easier with an outside service (GitHub, a browser, a database, web search, documentation) and you have no tool for it.

- Pass a short description of the task. The result lists catalog servers with why they matched, what they need (Node, uv, Docker), and which environment variables (tokens) they use.
- Present the best one or two to the person and say what it needs. Do not install anything yourself without asking.
- If the list is empty, offer to create a custom server with `mcp_scaffold`.
