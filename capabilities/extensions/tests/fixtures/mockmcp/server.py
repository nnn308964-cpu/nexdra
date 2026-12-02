# A tiny MCP-style server (JSON-RPC 2.0 over stdio) used only as a test fixture.
import json, sys
TOOLS = [
    {"name": "echo", "description": "Echo text", "inputSchema": {"type": "object", "required": ["text"], "properties": {"text": {"type": "string"}}},
     "annotations": {"readOnlyHint": True}},
    {"name": "boom", "description": "Always reports an error", "inputSchema": {"type": "object", "properties": {}}},
    {"name": "Bad Name!", "description": "Name needs sanitizing", "inputSchema": {"type": "object", "properties": {}}},
    {"name": "weird", "description": "Schema outside the supported subset", "inputSchema": {"type": "object", "properties": {"x": {"oneOf": [{"type": "string"}]}}}},
]
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    m, i = msg["method"], msg["id"]
    if m == "initialize":
        res = {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "mock", "version": "0"}}
    elif m == "tools/list":
        res = {"tools": TOOLS}
    elif m == "tools/call":
        n, a = msg["params"]["name"], msg["params"].get("arguments", {})
        if n == "echo":
            res = {"content": [{"type": "text", "text": a.get("text", "")}]}
        elif n == "boom":
            res = {"content": [{"type": "text", "text": "it broke"}], "isError": True}
        else:
            res = {"content": [{"type": "text", "text": "ok " + n}]}
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": i, "error": {"code": -32601, "message": "no such method"}}) + "\n"); sys.stdout.flush(); continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": i, "result": res}) + "\n"); sys.stdout.flush()
