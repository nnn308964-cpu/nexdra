# A mock OAuth 2.1 provider and MCP server in one process (test fixture only, standard library only).
# usage: server.py LOGFILE EXPIRES_IN   -> prints its port first. Every provider event is appended to LOGFILE as one JSON line.
import base64, hashlib, json, sys, urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG, EXPIRES = sys.argv[1], int(sys.argv[2])
codes, regs, state = {}, {}, {"n": 0, "valid": set(), "refresh": "rt-1"}


def log(**kw):
    with open(LOG, "a") as f:
        f.write(json.dumps(kw) + "\n")


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def send(self, code, obj=None, extra=()):
        body = json.dumps(obj if obj is not None else {}).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def base(self):
        return "http://127.0.0.1:%d" % self.server.server_address[1]

    def do_GET(self):
        u = urllib.parse.urlparse(self.path)
        if u.path == "/.well-known/oauth-protected-resource":
            return self.send(200, {"resource": self.base() + "/mcp", "authorization_servers": [self.base()]})
        if u.path == "/.well-known/oauth-authorization-server":
            b = self.base()
            return self.send(200, {"issuer": b, "authorization_endpoint": b + "/authorize", "token_endpoint": b + "/token", "registration_endpoint": b + "/register", "revocation_endpoint": b + "/revoke", "code_challenge_methods_supported": ["S256"]})
        if u.path == "/authorize":
            q = {k: v[0] for k, v in urllib.parse.parse_qs(u.query).items()}
            reg = regs.get(q.get("client_id"))
            if not reg or q.get("redirect_uri") not in reg or q.get("code_challenge_method") != "S256" or not q.get("state"):
                log(ev="authorize_refused", q=sorted(q))
                return self.send(400, {"error": "invalid_request"})
            code = "code-%d" % (len(codes) + 1)
            codes[code] = {"challenge": q["code_challenge"], "redirect": q["redirect_uri"]}
            log(ev="authorize_ok")
            return self.send(302, None, [("Location", q["redirect_uri"] + "?code=" + code + "&state=" + urllib.parse.quote(q["state"]))])
        self.send(404)

    def form(self):
        n = int(self.headers.get("Content-Length", "0"))
        return {k: v[0] for k, v in urllib.parse.parse_qs(self.rfile.read(n).decode()).items()}

    def do_POST(self):
        u = urllib.parse.urlparse(self.path)
        if u.path == "/register":
            n = int(self.headers.get("Content-Length", "0"))
            body = json.loads(self.rfile.read(n))
            regs["c1"] = body["redirect_uris"]
            log(ev="registered", auth_method=body.get("token_endpoint_auth_method"))
            return self.send(201, {"client_id": "c1"})
        if u.path == "/token":
            f = self.form()
            if f.get("grant_type") == "authorization_code":
                c = codes.pop(f.get("code"), None)
                ok = c and c["redirect"] == f.get("redirect_uri") and base64.urlsafe_b64encode(hashlib.sha256(f.get("code_verifier", "").encode()).digest()).rstrip(b"=").decode() == c["challenge"]
                if not ok:
                    log(ev="token_refused", why="code or verifier")
                    return self.send(400, {"error": "invalid_grant"})
            elif f.get("grant_type") == "refresh_token":
                if f.get("refresh_token") != state["refresh"]:
                    log(ev="refresh_refused")
                    return self.send(400, {"error": "invalid_grant"})
                log(ev="refreshed")
            else:
                return self.send(400, {"error": "unsupported_grant_type"})
            state["n"] += 1
            tok = "at-%d" % state["n"]
            state["valid"] = {tok}
            state["refresh"] = "rt-%d" % (state["n"] + 1)
            log(ev="token_issued", n=state["n"])
            return self.send(200, {"access_token": tok, "refresh_token": state["refresh"], "expires_in": EXPIRES, "token_type": "Bearer"})
        if u.path == "/revoke":
            self.form()
            state["valid"] = set()
            log(ev="revoked")
            return self.send(200)
        if u.path == "/mcp":
            n = int(self.headers.get("Content-Length", "0"))
            msg = json.loads(self.rfile.read(n) or b"{}")
            tok = (self.headers.get("Authorization") or "").replace("Bearer ", "")
            if tok not in state["valid"]:
                log(ev="mcp_unauthorized", method=msg.get("method"))
                return self.send(401, {"error": "bad token"}, [("WWW-Authenticate", 'Bearer resource_metadata="%s/.well-known/oauth-protected-resource"' % self.base())])
            log(ev="mcp", method=msg.get("method"), token=tok)
            if "id" not in msg:
                return self.send(202)
            m = msg["method"]
            if m == "initialize":
                res = {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "mockoauth", "version": "0"}}
                return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": res}, [("Mcp-Session-Id", "s1")])
            if m == "tools/list":
                res = {"tools": [{"name": "whoami", "description": "who", "inputSchema": {"type": "object", "properties": {}}}]}
            elif m == "tools/call":
                res = {"content": [{"type": "text", "text": "you are signed in"}]}
            else:
                return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "no"}})
            return self.send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": res})
        self.send(404)

    def do_DELETE(self):
        self.send(200)


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
print(srv.server_address[1], flush=True)
srv.serve_forever()
