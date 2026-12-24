#!/usr/bin/env python3
"""OAuth 2.1 sign-in for remote MCP servers (authorization code + PKCE S256), standard library only.

What it does, in order (RFC 9728 / 8414 / 7591 / 7636 / 8252):
  begin   find the server's authorization server from the MCP address (protected-resource metadata, then authorization-server
          metadata), register a client when the server allows it (dynamic registration) or use the client id given, make the PKCE
          verifier and state, start a one-shot listener on 127.0.0.1 that waits for the browser's redirect, and print the address
          the person opens. Nothing secret is printed.
  serve   (the listener, started by `begin`) checks the state, exchanges the code with the verifier at the token endpoint and writes
          the tokens to <cfg>/oauth/<id>.token.json, mode 0600. It exits after one callback or after the timeout.
  status  none | pending | signed_in (never prints a token)
  token   the access token for the adapter; refreshes it first when it is about to expire
  forget  delete the stored tokens (and the pending sign-in); revokes at the provider when it offers a revocation endpoint

Tokens live only in that file: never in the manifest, the chat, the policy files, the audit log or a command line.
Endpoints must be https (http only for localhost / 127.0.0.1 / ::1, as for the MCP address itself) and redirects are not followed.
NOT built: provider-specific flows that are not standard OAuth, client secrets, device-code flow. Tested only against a local mock provider.
"""
import base64, hashlib, json, os, secrets, socket, sys, time, urllib.error, urllib.parse, urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

TIMEOUT_SECONDS = 600
SKEW = 60


class OAuthError(Exception):
    pass


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


_opener = urllib.request.build_opener(_NoRedirect)


def _check(url, what):
    u = urllib.parse.urlparse(url)
    local = u.hostname in ("localhost", "127.0.0.1", "::1")
    if u.scheme != "https" and not (u.scheme == "http" and local):
        raise OAuthError("%s must be https (or http on this computer): %s" % (what, url))
    if u.username or u.password or not u.hostname:
        raise OAuthError("%s must be a plain address" % what)
    return url


def _http(url, data=None, headers=None, method=None, timeout=20):
    _check(url, "an OAuth address")
    req = urllib.request.Request(url, data=data, headers=headers or {}, method=method)
    try:
        with _opener.open(req, timeout=timeout) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except (urllib.error.URLError, OSError) as e:
        raise OAuthError("cannot reach %s: %s" % (urllib.parse.urlparse(url).netloc, getattr(e, "reason", e)))


def _get_json(url):
    code, body = _http(url, headers={"Accept": "application/json"})
    if code != 200:
        raise OAuthError("%s answered %d" % (url, code))
    try:
        return json.loads(body)
    except ValueError:
        raise OAuthError("%s did not return JSON" % url)


def _post_form(url, fields):
    code, body = _http(url, data=urllib.parse.urlencode(fields).encode(), headers={"Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"}, method="POST")
    try:
        j = json.loads(body)
    except ValueError:
        j = {}
    return code, j


def oauth_dir(cfg):
    d = os.path.join(cfg, "oauth")
    os.makedirs(d, mode=0o700, exist_ok=True)
    os.chmod(d, 0o700)
    return d


def _path(cfg, sid, kind):
    if not sid or not all(c.isalnum() or c in "-_" for c in sid):
        raise OAuthError("not a server id")
    return os.path.join(oauth_dir(cfg), "%s.%s.json" % (sid, kind))


def _write_private(path, obj):
    tmp = path + ".tmp"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(obj, f)
    os.replace(tmp, path)
    os.chmod(path, 0o600)


def _read(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def discover(mcp_url):
    """(authorization_endpoint, token_endpoint, registration_endpoint|None, revocation_endpoint|None, scopes)"""
    u = urllib.parse.urlparse(mcp_url)
    origin = "%s://%s" % (u.scheme, u.netloc)
    as_url = origin
    try:
        pr = _get_json(origin + "/.well-known/oauth-protected-resource")
        if pr.get("authorization_servers"):
            as_url = pr["authorization_servers"][0].rstrip("/")
    except OAuthError:
        pass  # a server without protected-resource metadata is its own authorization server
    meta = _get_json(as_url + "/.well-known/oauth-authorization-server")
    for k in ("authorization_endpoint", "token_endpoint"):
        if not meta.get(k):
            raise OAuthError("the authorization server does not publish %s" % k)
        _check(meta[k], k)
    if "S256" not in meta.get("code_challenge_methods_supported", ["S256"]):
        raise OAuthError("the authorization server does not support PKCE S256, so it is not used")
    return meta


def _free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def begin(cfg, sid, mcp_url, client_id=None, scope=None):
    meta = discover(mcp_url)
    port = _free_port()
    redirect = "http://127.0.0.1:%d/callback" % port
    if not client_id:
        if not meta.get("registration_endpoint"):
            raise OAuthError("this server does not allow automatic client registration; its client id is needed (configure it with the server's own page)")
        code, reg = _http(meta["registration_endpoint"], data=json.dumps({"client_name": "Nexdra", "redirect_uris": [redirect], "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"], "token_endpoint_auth_method": "none"}).encode(), headers={"Content-Type": "application/json", "Accept": "application/json"}, method="POST")
        try:
            reg = json.loads(reg)
        except ValueError:
            reg = {}
        if code not in (200, 201) or not reg.get("client_id"):
            raise OAuthError("client registration was refused (%d)" % code)
        client_id = reg["client_id"]
    verifier = base64.urlsafe_b64encode(secrets.token_bytes(48)).rstrip(b"=").decode()
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
    state = secrets.token_urlsafe(24)
    q = {"response_type": "code", "client_id": client_id, "redirect_uri": redirect, "code_challenge": challenge, "code_challenge_method": "S256", "state": state}
    if scope:
        q["scope"] = scope
    sep = "&" if "?" in meta["authorization_endpoint"] else "?"
    url = meta["authorization_endpoint"] + sep + urllib.parse.urlencode(q)
    _write_private(_path(cfg, sid, "pending"), {"verifier": verifier, "state": state, "client_id": client_id, "redirect": redirect, "port": port, "token_endpoint": meta["token_endpoint"], "revocation_endpoint": meta.get("revocation_endpoint"), "started": int(time.time())})
    return url, port


def _exchange(cfg, sid, code):
    p = _read(_path(cfg, sid, "pending"))
    if not p:
        raise OAuthError("no sign-in is pending")
    status, tok = _post_form(p["token_endpoint"], {"grant_type": "authorization_code", "code": code, "redirect_uri": p["redirect"], "client_id": p["client_id"], "code_verifier": p["verifier"]})
    if status != 200 or not tok.get("access_token"):
        raise OAuthError("the provider refused the code (%d %s)" % (status, str(tok.get("error", ""))[:60]))
    _write_private(_path(cfg, sid, "token"), {"access_token": tok["access_token"], "refresh_token": tok.get("refresh_token"), "expires_at": int(time.time()) + int(tok.get("expires_in", 3600)), "token_endpoint": p["token_endpoint"], "revocation_endpoint": p.get("revocation_endpoint"), "client_id": p["client_id"]})
    try:
        os.remove(_path(cfg, sid, "pending"))
    except OSError:
        pass


def serve(cfg, sid):
    p = _read(_path(cfg, sid, "pending"))
    if not p:
        return 1
    result = {"done": False}

    class H(BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_GET(self):
            u = urllib.parse.urlparse(self.path)
            q = urllib.parse.parse_qs(u.query)
            if u.path != "/callback":
                self.send_response(404); self.end_headers(); return
            ok, msg = False, "The sign-in could not be completed. You can close this page and try again."
            if q.get("state", [""])[0] == p["state"] and q.get("code"):
                try:
                    _exchange(cfg, sid, q["code"][0])
                    ok, msg = True, "Signed in. You can close this page and go back to Nexdra."
                except OAuthError:
                    pass
            body = ("<html><body>%s</body></html>" % msg).encode()
            self.send_response(200 if ok else 400)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            result["done"] = ok  # a wrong state leaves the listener waiting for the real redirect

    srv = HTTPServer(("127.0.0.1", p["port"]), H)
    srv.timeout = 1
    end = time.time() + TIMEOUT_SECONDS
    while time.time() < end and not result["done"]:
        srv.handle_request()
    srv.server_close()
    if not result["done"]:
        try:
            os.remove(_path(cfg, sid, "pending"))
        except OSError:
            pass
    return 0 if result["done"] else 1


def status(cfg, sid):
    t = _read(_path(cfg, sid, "token"))
    if t:
        return {"state": "signed_in", "expires_in": t["expires_at"] - int(time.time()), "can_refresh": bool(t.get("refresh_token"))}
    p = _read(_path(cfg, sid, "pending"))
    if p and time.time() - p["started"] < TIMEOUT_SECONDS:
        return {"state": "pending"}
    return {"state": "none"}


def token(cfg, sid):
    """The access token, refreshed first when it expires within a minute. Raises OAuthError when the person must sign in again."""
    path = _path(cfg, sid, "token")
    t = _read(path)
    if not t:
        raise OAuthError("not signed in")
    if t["expires_at"] - SKEW > time.time():
        return t["access_token"]
    if not t.get("refresh_token"):
        raise OAuthError("the sign-in expired and cannot be renewed; sign in again")
    status_code, new = _post_form(t["token_endpoint"], {"grant_type": "refresh_token", "refresh_token": t["refresh_token"], "client_id": t["client_id"]})
    if status_code != 200 or not new.get("access_token"):
        raise OAuthError("the provider refused to renew the sign-in (%d); sign in again" % status_code)
    t["access_token"] = new["access_token"]
    t["refresh_token"] = new.get("refresh_token", t["refresh_token"])
    t["expires_at"] = int(time.time()) + int(new.get("expires_in", 3600))
    _write_private(path, t)
    return t["access_token"]


def forget(cfg, sid):
    t = _read(_path(cfg, sid, "token"))
    revoked = False
    if t and t.get("revocation_endpoint"):
        try:
            c, _ = _http(t["revocation_endpoint"], data=urllib.parse.urlencode({"token": t.get("refresh_token") or t["access_token"], "client_id": t["client_id"]}).encode(), headers={"Content-Type": "application/x-www-form-urlencoded"}, method="POST")
            revoked = c == 200
        except OAuthError:
            pass
    gone = False
    for kind in ("token", "pending"):
        try:
            os.remove(_path(cfg, sid, kind)); gone = True
        except OSError:
            pass
    return {"forgotten": gone, "revoked_at_provider": revoked}


def main(argv):
    cfg = os.environ.get("NEXDRA_CONFIG_DIR") or os.path.expanduser("~/.config/nexdra")
    try:
        cmd = argv[0]
        if cmd == "begin":
            sid, url = argv[1], argv[2]
            client = argv[argv.index("--client-id") + 1] if "--client-id" in argv else None
            scope = argv[argv.index("--scope") + 1] if "--scope" in argv else None
            auth_url, port = begin(cfg, sid, url, client, scope)
            # the listener outlives this command; it is detached so the chat request that started it can end
            import subprocess
            child = subprocess.Popen([sys.executable, os.path.abspath(__file__), "serve", sid], env=dict(os.environ, NEXDRA_CONFIG_DIR=cfg), stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
            # The address is handed out only once the listener really accepts connections. A bare connection that sends nothing is
            # ignored by the listener (only a correct redirect ends it), so this probe cannot use up the sign-in.
            ready, give_up = False, time.time() + 10
            while time.time() < give_up and child.poll() is None:
                try:
                    socket.create_connection(("127.0.0.1", port), timeout=1).close()
                    ready = True
                    break
                except OSError:
                    time.sleep(0.05)
            if not ready:
                try:
                    child.kill()
                except OSError:
                    pass
                try:
                    os.remove(_path(cfg, sid, "pending"))
                except OSError:
                    pass
                raise OAuthError("the local page that receives the sign-in could not be started on 127.0.0.1:%d; nothing was started" % port)
            print(json.dumps({"authorize_url": auth_url, "listening_on": "127.0.0.1:%d" % port, "expires_in": TIMEOUT_SECONDS}))
        elif cmd == "serve":
            return serve(cfg, argv[1])
        elif cmd == "status":
            print(json.dumps(status(cfg, argv[1])))
        elif cmd == "token":
            sys.stdout.write(token(cfg, argv[1]))
        elif cmd == "forget":
            print(json.dumps(forget(cfg, argv[1])))
        else:
            raise OAuthError("usage: mcp_oauth.py begin|serve|status|token|forget <id> ...")
    except OAuthError as e:
        print(json.dumps({"error": str(e)}))
        return 1
    except IndexError:
        print(json.dumps({"error": "missing argument"}))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
