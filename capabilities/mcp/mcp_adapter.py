#!/usr/bin/env python3
"""Adapter between Nexdra module protocol v1 (towards the host) and one MCP server over stdio
(newline-delimited JSON-RPC 2.0, towards the server). Standard library only.

Usage: mcp_adapter.py --id <module_id> -- <server command> [args...]

Methods: tools.list -> {"tools":[{name, description, input_schema}]}
         tool.call  {tool, input} -> {"output": {"text": str, "is_error": bool}}
The adapter claims nothing about what MCP tools do: the host assigns permissions from the user's
declaration, never from the server's own annotations.
"""
import json
import os
import queue
import shutil
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import Module  # noqa: E402

TIMEOUT = 30.0
MAX_TOOLS = 64
MAX_TEXT = 200_000


class McpError(Exception):
    pass


def resolve_command(argv):
    """Finds the program the way a shell would: `npx` is `npx.cmd` on Windows, and `python3` may not exist there."""
    prog = argv[0]
    # A bare python name is the interpreter running this adapter: on Windows `python3` may be a Microsoft Store stub.
    found = sys.executable if prog in ("python", "python3", "py") else shutil.which(prog)
    if found is None:
        raise McpError("cannot find the program '%s' on this system (is it installed and on PATH?)" % prog)
    return [found] + list(argv[1:])


class McpClient:
    def __init__(self, argv):
        self.p = subprocess.Popen(resolve_command(argv), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  text=True, bufsize=1, encoding="utf-8", errors="replace")
        self.next_id = 0
        # A reader thread feeds a queue: select() on a pipe does not work on Windows, a thread works everywhere.
        self.lines = queue.Queue()
        threading.Thread(target=self._pump, daemon=True).start()
        self.call("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                 "clientInfo": {"name": "nexdra", "version": "0.1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _send(self, msg):
        self.p.stdin.write(json.dumps(msg, separators=(",", ":")) + "\n")
        self.p.stdin.flush()

    def _pump(self):
        try:
            for line in self.p.stdout:
                self.lines.put(line)
        except (OSError, ValueError):
            pass
        self.lines.put(None)  # end of output: the server exited

    def _readline(self, deadline):
        while True:
            left = deadline - time.time()
            if left <= 0:
                raise McpError("timeout waiting for MCP server")
            try:
                line = self.lines.get(timeout=min(left, 0.5))
            except queue.Empty:
                continue
            if line is None:
                raise McpError("MCP server exited")
            if line.strip():
                return line

    def call(self, method, params):
        self.next_id += 1
        rid = self.next_id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        deadline = time.time() + TIMEOUT
        while True:
            try:
                msg = json.loads(self._readline(deadline))
            except ValueError:
                continue  # ignore non-JSON noise
            if not isinstance(msg, dict) or msg.get("id") != rid:
                continue  # notifications and unrelated messages are ignored
            if "error" in msg:
                raise McpError("MCP error: %s" % (msg["error"].get("message") if isinstance(msg["error"], dict) else msg["error"]))
            return msg.get("result", {})

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=2)
        except Exception:
            self.p.kill()


def main():
    args = sys.argv[1:]
    if "--" not in args or "--id" not in args:
        sys.stderr.write("usage: mcp_adapter.py --id <id> -- <command> [args]\n")
        return 2
    mid = args[args.index("--id") + 1]
    argv = args[args.index("--") + 1:]
    mod = Module(mid)
    state = {"client": None}

    def client():
        if state["client"] is None:
            state["client"] = McpClient(argv)
        return state["client"]

    @mod.method("tools.list")
    def tools_list(params):
        tools, cursor = [], None
        while len(tools) < MAX_TOOLS:
            res = client().call("tools/list", {"cursor": cursor} if cursor else {})
            for t in res.get("tools", []):
                tools.append({"name": t.get("name", ""), "description": t.get("description") or t.get("name", ""),
                              "input_schema": t.get("inputSchema") or {"type": "object"}})
            cursor = res.get("nextCursor")
            if not cursor:
                break
        return {"tools": tools[:MAX_TOOLS]}

    @mod.method("tool.call")
    def tool_call(params):
        res = client().call("tools/call", {"name": params["tool"], "arguments": params.get("input", {})})
        text = "\n".join(c.get("text", "") for c in res.get("content", []) if isinstance(c, dict) and c.get("type") == "text")
        truncated = len(text) > MAX_TEXT
        out = {"text": text[:MAX_TEXT], "is_error": bool(res.get("isError")), "truncated": truncated}
        if out["is_error"]:
            raise McpError("tool reported an error: " + out["text"][:500])
        return {"output": out}

    try:
        mod.serve()
    finally:
        if state["client"]:
            state["client"].close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
