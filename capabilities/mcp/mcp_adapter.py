#!/usr/bin/env python3
"""Adapter between Nexdra module protocol v1 (towards the host) and one MCP server over stdio
(newline-delimited JSON-RPC 2.0, towards the server). Standard library only.

Usage: mcp_adapter.py --id <module_id> -- <server command> [args...]
       mcp_adapter.py --id <module_id> --url <https://server/mcp> [--bearer-env NAME]

With --url the server is reached over MCP Streamable HTTP (one POST per message; the reply is JSON or a text/event-stream).
A bearer token is read from the environment variable NAME, never from an argument, and is sent only to the URL given
(redirects are not followed, so it cannot be handed to another address).

Methods: tools.list -> {"tools":[{name, description, input_schema, annotations, title?, output_schema?}], "complete", "pages", "incomplete_reason"?}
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
import urllib.error
import urllib.request

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import Module  # noqa: E402

TIMEOUT = 30.0
MAX_PAGES = 200
MAX_TEXT = 200_000
MAX_HTTP_BODY = 4_000_000
PROTOCOL = "2024-11-05"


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


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None  # a redirect is an error, never followed: the token stays with the address the person declared


class HttpMcpClient:
    """MCP Streamable HTTP client with the same `call` interface as McpClient."""

    def __init__(self, url, bearer=None):
        if not (url.startswith("https://") or url.startswith("http://")):
            raise McpError("the MCP address must start with https:// or http://")
        self.url = url
        self.bearer = bearer
        self.session = None
        self.next_id = 0
        self.opener = urllib.request.build_opener(_NoRedirect)
        self.call("initialize", {"protocolVersion": PROTOCOL, "capabilities": {},
                                 "clientInfo": {"name": "nexdra", "version": "0.1"}})
        self._post({"jsonrpc": "2.0", "method": "notifications/initialized"}, want=None)

    def _token(self):
        """The bearer token for this request. A callable (OAuth sign-in) is asked every time, so a renewed token is picked up."""
        if callable(self.bearer):
            try:
                return self.bearer()
            except Exception as e:
                raise McpError("the sign-in cannot be used: %s" % e)
        return self.bearer

    def _post(self, msg, want):
        headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
        if self.session:
            headers["Mcp-Session-Id"] = self.session
            headers["MCP-Protocol-Version"] = PROTOCOL
        tok = self._token()
        if tok:
            headers["Authorization"] = "Bearer " + tok
        req = urllib.request.Request(self.url, data=json.dumps(msg, separators=(",", ":")).encode("utf-8"), headers=headers, method="POST")
        try:
            resp = self.opener.open(req, timeout=TIMEOUT)
        except urllib.error.HTTPError as e:
            if 300 <= e.code < 400:
                raise McpError("the MCP server redirected the request; redirects are not followed")
            raise McpError("MCP server answered HTTP %d" % e.code)
        except (urllib.error.URLError, OSError) as e:
            raise McpError("cannot reach the MCP server: %s" % getattr(e, "reason", e))
        with resp:
            sid = resp.headers.get("Mcp-Session-Id")
            if sid and not self.session:
                self.session = sid
            if want is None:
                return None  # a notification: the answer (usually 202 with no body) is not needed
            ctype = (resp.headers.get("Content-Type") or "").split(";")[0].strip().lower()
            if ctype == "text/event-stream":
                return self._from_stream(resp, want)
            body = resp.read(MAX_HTTP_BODY + 1)
            if len(body) > MAX_HTTP_BODY:
                raise McpError("MCP reply is too large")
            try:
                data = json.loads(body.decode("utf-8", "replace"))
            except ValueError:
                raise McpError("MCP server sent a reply that is not JSON")
            for m in (data if isinstance(data, list) else [data]):
                if isinstance(m, dict) and m.get("id") == want:
                    return m
            raise McpError("MCP server did not answer this request")

    def _from_stream(self, resp, want):
        deadline = time.time() + TIMEOUT
        data, total = [], 0
        while time.time() < deadline:
            line = resp.readline()
            if not line:
                break
            total += len(line)
            if total > MAX_HTTP_BODY:
                raise McpError("MCP reply is too large")
            line = line.decode("utf-8", "replace").rstrip("\r\n")
            if line.startswith("data:"):
                data.append(line[5:].lstrip())
            elif line == "" and data:
                try:
                    m = json.loads("\n".join(data))
                except ValueError:
                    m = None
                data = []
                if isinstance(m, dict) and m.get("id") == want:
                    return m  # other events (progress, notifications) are ignored
        raise McpError("timeout waiting for MCP server")

    def call(self, method, params):
        self.next_id += 1
        rid = self.next_id
        msg = self._post({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}, want=rid)
        if "error" in msg:
            raise McpError("MCP error: %s" % (msg["error"].get("message") if isinstance(msg["error"], dict) else msg["error"]))
        return msg.get("result", {})

    def close(self):
        if not self.session:
            return
        try:
            req = urllib.request.Request(self.url, headers={"Mcp-Session-Id": self.session, **({"Authorization": "Bearer " + self._token()} if self.bearer else {})}, method="DELETE")
            self.opener.open(req, timeout=3).close()
        except Exception:
            pass


def main():
    args = sys.argv[1:]
    if "--id" not in args or ("--" not in args and "--url" not in args):
        sys.stderr.write("usage: mcp_adapter.py --id <id> -- <command> [args]   or   --id <id> --url <https://...> [--bearer-env NAME | --oauth-dir DIR --oauth-id ID]\n")
        return 2
    mid = args[args.index("--id") + 1]
    url = args[args.index("--url") + 1] if "--url" in args else None
    argv = args[args.index("--") + 1:] if "--" in args else []
    bearer_name = args[args.index("--bearer-env") + 1] if "--bearer-env" in args else None
    bearer = os.environ.get(bearer_name) if bearer_name else None
    if "--oauth-dir" in args and "--oauth-id" in args:
        # OAuth sign-in: the token comes from the 0600 file the sign-in wrote (renewed when it is about to expire); never from an argument or the environment
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import mcp_oauth
        o_dir, o_id = args[args.index("--oauth-dir") + 1], args[args.index("--oauth-id") + 1]
        bearer = lambda: mcp_oauth.token(o_dir, o_id)
    if bearer_name and not bearer:
        sys.stderr.write("the environment variable %s (the server's bearer token) is not set\n" % bearer_name)
        return 2
    mod = Module(mid)
    state = {"client": None}

    def client():
        if state["client"] is None:
            state["client"] = HttpMcpClient(url, bearer) if url else McpClient(argv)
        return state["client"]

    @mod.method("tools.list")
    def tools_list(params):
        # Every page, every tool, every declared field. Never truncated silently: if the listing cannot be read to the end
        # (a failing page, a repeated cursor, the page limit) the answer says so with complete=false and the reason.
        tools, cursor, pages, seen = [], None, 0, set()
        complete, reason = True, None
        while True:
            if pages >= MAX_PAGES:
                complete, reason = False, "stopped after %d pages; the server still offered more" % MAX_PAGES
                break
            try:
                res = client().call("tools/list", {"cursor": cursor} if cursor else {})
            except Exception as e:
                if pages == 0:
                    raise
                complete, reason = False, "page %d could not be read: %s" % (pages + 1, str(e)[:200])
                break
            pages += 1
            for t in res.get("tools", []):
                rec = {"name": t.get("name", ""), "description": t.get("description") or t.get("name", ""),
                       "input_schema": t.get("inputSchema") or {"type": "object"},
                       "annotations": t.get("annotations") if isinstance(t.get("annotations"), dict) else {}}
                if t.get("title"):
                    rec["title"] = t["title"]
                if isinstance(t.get("outputSchema"), dict):
                    rec["output_schema"] = t["outputSchema"]
                tools.append(rec)
            cursor = res.get("nextCursor")
            if not cursor:
                break
            if cursor in seen:
                complete, reason = False, "the server repeated a page cursor"
                break
            seen.add(cursor)
        out = {"tools": tools, "complete": complete, "pages": pages}
        if reason:
            out["incomplete_reason"] = reason
        return out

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
