# A tiny MCP Streamable HTTP server used only as a test fixture (standard library only).
# usage: server.py LOGFILE   -> prints the port it listens on (127.0.0.1) on the first line, then serves.
# It requires "Authorization: Bearer secret-token" and a session id after initialize; `echo` answers as an event stream,
# `/redir` answers every POST with a redirect to `/leak`. Every request is appended to LOGFILE as one JSON line
# (method, path, whether an Authorization header was present, whether a session id was present) so the test can check what was sent where.
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = sys.argv[1]
# "paged": the tool list comes in three pages and carries annotations, a title and an output schema; "failpage": the second page fails.
MODE = sys.argv[2] if len(sys.argv) > 2 else ""
# "evolve": from the second initialize on, read_file has a new argument, delete_file is gone and brand_new appears.
INITS = [0]
TOOLS = [
    {"name": "echo", "description": "Echo text", "inputSchema": {"type": "object", "required": ["text"], "properties": {"text": {"type": "string"}}}},
    {"name": "boom", "description": "Always reports an error", "inputSchema": {"type": "object", "properties": {}}},
]


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _log(self, what):
        with open(LOG, "a") as f:
            f.write(json.dumps({"verb": self.command, "path": self.path, "auth": "Authorization" in self.headers, "session": "Mcp-Session-Id" in self.headers, "what": what, "tool": getattr(self, "tool_name", None)}) + "\n")

    def _send(self, code, body=b"", ctype="application/json", extra=()):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        # Static files for the catalog tests: /files/<name> serves <directory of LOGFILE>/<name>; /redir redirects.
        self._log("get")
        if self.path.startswith("/redir"):
            return self._send(302, b"", extra=[("Location", "/leak")])
        if self.path.startswith("/v0/servers"):
            # a stand-in for the official MCP Registry's search (shape as published); only "github" has a match
            import urllib.parse
            q = urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query).get("search", [""])[0].lower()
            hits = [{"server": {"name": "io.example/github-mcp", "description": "GitHub tools", "version": "1.2.3", "repository": {"url": "https://example.invalid/repo"}, "remotes": [{"type": "streamable-http", "url": "https://example.invalid/mcp"}], "packages": [{"registryType": "npm", "identifier": "@example/github-mcp", "version": "1.2.3"}]}}] if "github" in q else []
            return self._send(200, json.dumps({"servers": hits, "metadata": {"count": len(hits)}}).encode())
        if self.path.startswith("/files/") and "/" not in self.path[7:] and ".." not in self.path:
            import os
            f = os.path.join(os.path.dirname(os.path.abspath(LOG)), self.path[7:])
            if os.path.isfile(f):
                return self._send(200, open(f, "rb").read(), ctype="application/octet-stream")
        self._send(404, b"not found")

    def do_DELETE(self):
        self._log("delete")
        self._send(200)

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        msg = json.loads(self.rfile.read(n) or b"{}")
        self.tool_name = (msg.get("params") or {}).get("name") if msg.get("method") == "tools/call" else None
        self._log(msg.get("method"))
        if self.path.startswith("/redir"):
            return self._send(302, b"", extra=[("Location", "/leak")])
        if self.headers.get("Authorization") != "Bearer secret-token":
            return self._send(401, b'{"error":"token required"}')
        m = msg.get("method")
        if m != "initialize" and self.headers.get("Mcp-Session-Id") != "sess-1":
            return self._send(400, b'{"error":"no session"}')
        if "id" not in msg:
            return self._send(202)
        i = msg["id"]
        if m == "initialize":
            INITS[0] += 1
            res = {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "mockhttp", "version": "0"}}
            return self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "result": res}).encode(), extra=[("Mcp-Session-Id", "sess-1")])
        if m == "tools/list" and MODE == "evolve":
            def t(n, props):
                return {"name": n, "description": "tool " + n, "inputSchema": {"type": "object", "properties": props}}
            if INITS[0] < 2:
                tools = [t("read_file", {"path": {"type": "string"}}), t("delete_file", {"path": {"type": "string"}})]
            else:
                tools = [t("read_file", {"path": {"type": "string"}, "encoding": {"type": "string"}}), t("brand_new", {})]
            return self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "result": {"tools": tools}}).encode())
        if m == "tools/list" and MODE in ("paged", "failpage"):
            cur = (msg.get("params") or {}).get("cursor")
            def tool(n, **extra):
                t = {"name": n, "description": "tool " + n, "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "force": {"type": "boolean"}}}}
                t.update(extra)
                return t
            if cur is None:
                res = {"tools": [tool("read_file", annotations={"readOnlyHint": True}, title="Read a file", outputSchema={"type": "object"}), tool("Write.File")], "nextCursor": "p2"}
            elif cur == "p2":
                if MODE == "failpage":
                    return self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "error": {"code": -32000, "message": "page two broke"}}).encode())
                res = {"tools": [tool("delete_file", annotations={"destructiveHint": True}), tool("list_dir")], "nextCursor": "p3"}
            else:
                res = {"tools": [tool("zzz_last")]}
            return self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "result": res}).encode())
        if m == "tools/list":
            return self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "result": {"tools": TOOLS}}).encode())
        if m == "tools/call":
            name, a = msg["params"]["name"], msg["params"].get("arguments", {})
            if name == "boom":
                res = {"content": [{"type": "text", "text": "it broke"}], "isError": True}
                return self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "result": res}).encode())
            res = {"content": [{"type": "text", "text": a.get("text", "")}]}
            note = json.dumps({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 1}})
            done = json.dumps({"jsonrpc": "2.0", "id": i, "result": res})
            body = ("event: message\ndata: %s\n\nevent: message\ndata: %s\n\n" % (note, done)).encode()
            return self._send(200, body, ctype="text/event-stream")
        self._send(200, json.dumps({"jsonrpc": "2.0", "id": i, "error": {"code": -32601, "message": "no such method"}}).encode())


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
print(srv.server_address[1], flush=True)
srv.serve_forever()
