#!/usr/bin/env python3
"""Manage the things Nexdra can be extended with: MCP servers, tool/hook extensions and skills.

One implementation, two front doors: the `nexdra mcp|extensions|skills` slash commands call this file's command line,
and the bundled `nexdra-mcp-manager` extension exposes the same functions to the model as tools. Standard library only.

It never stores a secret (an MCP server's token is named by its environment variable only), never installs software,
and never starts a server. Everything it writes is a plain file in the configuration directory that the person can read.

Usage: mcp_manager.py <command> [options]   (see `mcp_manager.py help`)
"""
import json
import os
import re
import shutil
import hashlib
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
CATALOG = os.path.join(HERE, "catalog.json")
ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{0,39}$")
ENV_RE = re.compile(r"^[A-Z_][A-Z0-9_]*$")
CATEGORIES = {"READ", "WRITE", "EXECUTE", "NETWORK", "DELETE", "INSTALL", "ACCESS_SECRET", "EXTERNAL_SIDE_EFFECT", "ADMINISTRATION"}


class ManagerError(Exception):
    pass


# ---- locations ---------------------------------------------------------------------------------------------------

def config_dir(env=None):
    """Same lookup order as the host and the CLI: NEXDRA_CONFIG_DIR, XDG_CONFIG_HOME/nexdra, ~/.config/nexdra."""
    env = os.environ if env is None else env
    if env.get("NEXDRA_CONFIG_DIR"):
        return env["NEXDRA_CONFIG_DIR"]
    if env.get("XDG_CONFIG_HOME"):
        return os.path.join(env["XDG_CONFIG_HOME"], "nexdra")
    return os.path.join(env.get("HOME") or os.path.expanduser("~"), ".config", "nexdra")


def ext_dir(cfg=None):
    return os.path.join(cfg or config_dir(), "extensions")


def skills_dir(cfg=None):
    return os.path.join(cfg or config_dir(), "skills")


def _read_json(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def _write_json(path, obj):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(obj, f, indent=2, ensure_ascii=False)
        f.write("\n")
    os.replace(tmp, path)


# ---- catalog and suggestions -------------------------------------------------------------------------------------

def catalog(cfg=None):
    """The bundled catalog, then any downloaded ones (already verified when they were saved). A downloaded entry can never
    replace a bundled one or an earlier downloaded one with the same id."""
    out = list(_read_json(CATALOG)["servers"])
    seen = {s["id"] for s in out}
    d = os.path.join(cfg or config_dir(), "catalogs")
    for f in sorted(os.listdir(d)) if os.path.isdir(d) else []:
        if f.endswith(".json"):
            doc = _read_json_or(os.path.join(d, f), {})
            for e in doc.get("servers", []):
                if e.get("id") not in seen:
                    seen.add(e["id"])
                    out.append(dict(e, from_catalog=f[:-5]))
    return out


MAX_CATALOG = 1_000_000
NAME_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{0,39}$")


def _entry_problem(e):
    """Why a downloaded catalog entry is refused, or None. Entries are only suggestions, but they would later be written as
    manifests, so they must meet the same rules as one the person writes."""
    if not isinstance(e, dict):
        return "not an object"
    for k in ("id", "name", "summary"):
        if not isinstance(e.get(k), str) or not e[k] or len(e[k]) > 500:
            return "'%s' is missing or too long" % k
    if not ID_RE.match(e["id"]):
        return "bad id"
    if not isinstance(e.get("tags", []), list) or not all(isinstance(t, str) for t in e.get("tags", [])):
        return "tags must be a list of text"
    perms = e.get("permissions")
    if not isinstance(perms, list) or not all(p in CATEGORIES for p in perms):
        return "permissions must be a list of known categories"
    env = e.get("env", [])
    if not isinstance(env, list) or not all(isinstance(x, str) and ENV_RE.match(x) for x in env):
        return "env must be a list of variable NAMES"
    if ("url" in e) == ("command" in e):
        return "needs exactly one of 'command' or 'url'"
    if "url" in e:
        try:
            check_url(e["url"])
        except ManagerError as x:
            return str(x)
        if "bearer_env" in e and not (isinstance(e["bearer_env"], str) and ENV_RE.match(e["bearer_env"])):
            return "bearer_env must be a variable NAME"
    else:
        if not isinstance(e["command"], str) or not e["command"] or not isinstance(e.get("args", []), list) or not all(isinstance(a, str) for a in e.get("args", [])):
            return "command and args must be text"
        e.setdefault("args", [])
    return None


def _download(url, limit):
    import mcp_adapter  # same directory; its redirect refusal keeps a catalogue address from handing us to another host
    check_url(url)
    opener = urllib.request.build_opener(mcp_adapter._NoRedirect)
    try:
        with opener.open(urllib.request.Request(url, headers={"Accept": "application/json"}), timeout=20) as r:
            body = r.read(limit + 1)
    except urllib.error.HTTPError as x:
        raise ManagerError("the server answered HTTP %d%s" % (x.code, " (redirects are not followed)" if 300 <= x.code < 400 else ""))
    except (urllib.error.URLError, OSError) as x:
        raise ManagerError("cannot reach %s: %s" % (url, getattr(x, "reason", x)))
    if len(body) > limit:
        raise ManagerError("the download is larger than %d bytes" % limit)
    return body


def _verify_ed25519(pub_pem, data, sig):
    openssl = shutil.which("openssl")
    if not openssl:
        raise ManagerError("OpenSSL is needed to check a signature and was not found; use --sha256 instead or install OpenSSL")
    if len(sig) != 64:
        return False
    with tempfile.TemporaryDirectory() as t:
        for n, b in (("d", data), ("s", sig)):
            with open(os.path.join(t, n), "wb") as f:
                f.write(b)
        r = subprocess.run([openssl, "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", pub_pem, "-in", os.path.join(t, "d"), "-sigfile", os.path.join(t, "s")], capture_output=True, text=True)
    if r.returncode == 0:
        return True
    if "Signature Verification Failure" in r.stdout + r.stderr:
        return False
    raise ManagerError("signature check could not run: " + (r.stderr or r.stdout).strip().splitlines()[0][:200])


def fetch_catalog(name, url, sha256=None, key=None, cfg=None):
    """Downloads a catalog of MCP servers and keeps it only if it is authentic. The person must give EITHER the SHA-256 of the
    document (obtained some other way) OR an Ed25519 public key (the document must then have a signature at <url>.sig).
    Nothing is installed or started; entries are suggestions that `add` can later turn into a manifest."""
    if not NAME_RE.match(name or ""):
        raise ManagerError("the catalog name must be lowercase letters, digits, - or _")
    if bool(sha256) == bool(key):
        raise ManagerError("give exactly one of --sha256 <digest> or --key <public key file>: an unchecked catalog is not accepted")
    body = _download(url, MAX_CATALOG)
    digest = hashlib.sha256(body).hexdigest()
    if sha256:
        if not re.fullmatch(r"[0-9a-fA-F]{64}", sha256) or digest != sha256.lower():
            raise ManagerError("the downloaded catalog does not match the SHA-256 you gave; nothing was saved")
    else:
        if not os.path.isfile(key):
            raise ManagerError("cannot read the public key file " + key)
        if not _verify_ed25519(key, body, _download(url + ".sig", 4096)):
            raise ManagerError("the catalog's signature is not valid for that key; nothing was saved")
    try:
        doc = json.loads(body.decode("utf-8"))
        entries = doc["servers"]
        assert isinstance(entries, list)
    except (ValueError, KeyError, AssertionError, UnicodeDecodeError):
        raise ManagerError("the catalog is not a JSON document with a 'servers' list; nothing was saved")
    good, rejected = [], []
    for e in entries:
        why = _entry_problem(e)
        (rejected.append("%s: %s" % (e.get("id", "?") if isinstance(e, dict) else "?", why)) if why else good.append(e))
    if not good:
        raise ManagerError("the catalog has no usable entries; nothing was saved" + (" (" + "; ".join(rejected[:3]) + ")" if rejected else ""))
    _write_json(os.path.join(cfg or config_dir(), "catalogs", name + ".json"),
                {"source": url, "sha256": digest, "fetched": int(time.time()), "checked_by": "sha256" if sha256 else "signature", "servers": good})
    return {"saved": name, "entries": len(good), "rejected": rejected, "sha256": digest, "checked_by": "sha256" if sha256 else "signature",
            "installs_nothing": True}


def drop_catalog(name, cfg=None):
    path = os.path.join(cfg or config_dir(), "catalogs", name + ".json")
    if not NAME_RE.match(name or "") or not os.path.isfile(path):
        raise ManagerError("no downloaded catalog called '%s'" % name)
    os.remove(path)
    return {"dropped": name}


def _words(text):
    return [w for w in re.split(r"[^a-z0-9]+", text.lower()) if len(w) > 1]


def suggest(task, limit=5):
    """Catalog entries that match the task text, best first. Plain keyword matching on id, name, summary and tags:
    it says why each one matched and does not claim more. An empty list means the catalog has nothing for this task
    (use `scaffold` to create a server instead)."""
    q = set(_words(task))
    low = task.lower()
    scored = []
    for s in catalog():
        score, why = 0, []
        for tag in s.get("tags", []):
            if tag in low or set(_words(tag)) <= q and _words(tag):
                score += 3
                why.append(tag)
        for w in _words(s["id"] + " " + s["name"] + " " + s["summary"]):
            if w in q and len(w) > 3 and w not in why:
                score += 1
        if score:
            scored.append((score, s, why))
    scored.sort(key=lambda x: -x[0])
    out = []
    for score, s, why in scored[:limit]:
        out.append({"id": s["id"], "name": s["name"], "summary": s["summary"], "matched": why[:5], "needs": s.get("needs", []),
                    "env": s.get("env", []), "caution": s.get("caution", ""), "installed": installed_ids().__contains__(s["id"])})
    return out


REGISTRY_URL = os.environ.get("NEXDRA_MCP_REGISTRY_URL", "https://registry.modelcontextprotocol.io")


def registry_lookup(query, limit=5):
    """Asks the official MCP Registry which published servers match a name. Only the search word is sent. What comes back is a CANDIDATE list for the
    person to review (publisher, repository, how it is reached): nothing is installed or trusted from it, and no command is built from it here.
    Returns {"reachable": bool, ...}; when the registry cannot be reached nothing is said about whether a server exists."""
    import urllib.parse
    check_url(REGISTRY_URL)
    url = "%s/v0/servers?%s" % (REGISTRY_URL.rstrip("/"), urllib.parse.urlencode({"search": query, "limit": int(limit)}))
    try:
        import mcp_adapter  # same directory: its redirect refusal
        opener = urllib.request.build_opener(mcp_adapter._NoRedirect)
        with opener.open(urllib.request.Request(url, headers={"Accept": "application/json"}), timeout=20) as r:
            data = json.loads(r.read(2_000_000))
    except (urllib.error.URLError, OSError, ValueError) as e:
        return {"reachable": False, "why": str(getattr(e, "reason", e))[:200]}
    out = []
    for item in data.get("servers", []):
        s = item.get("server", item)
        out.append({"name": s.get("name"), "description": (s.get("description") or "")[:200], "version": s.get("version"),
                    "repository": (s.get("repository") or {}).get("url"),
                    "remotes": [{"type": r.get("type"), "url": r.get("url")} for r in s.get("remotes", [])],
                    "packages": [{"registry": p.get("registryType") or p.get("registry_type"), "identifier": p.get("identifier"), "version": p.get("version")} for p in s.get("packages", [])]})
    return {"reachable": True, "source": REGISTRY_URL, "candidates": out,
            "status": "candidate (listed in the official registry, not reviewed by Nexdra or the person)" if out else "adapter-required (the registry lists nothing under this name)",
            "note": "Review the publisher and repository before installing. Only the person decides to install; for a remote candidate use add-url."}


TARGETS_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "targets.json")


def targets(query="", category=None, first_wave=False, limit=10):
    """Searches the 500 integration TARGETS. A target is a service or capability Nexdra wants to reach, not proof that an MCP server for it
    exists: `installable` is true only when the bundled/downloaded catalogue has a configured entry (`catalog_id`); everything else says
    what is still to be done and carries no install command."""
    data = _read_json(TARGETS_FILE)
    limit = max(1, min(int(limit), 50))
    have = {s["id"] for s in catalog()}
    q = _words(query)
    rows = []
    pool = [dict(t, first_wave_rank=None) for t in data["targets"]]
    rank = {t["slug"]: t["rank"] for t in data["first_wave"]}
    for t in pool:
        t["first_wave_rank"] = rank.get(t["slug"])
    if first_wave:
        pool = [dict(t, n=None, category="first-wave shortlist", status="unverified", first_wave_rank=t["rank"]) for t in data["first_wave"]]
    for t in pool:
        if category and category.lower() not in t["category"].lower():
            continue
        hay = set(_words(t["name"] + " " + t["category"] + " " + t.get("purpose", "")))
        score = sum(3 if w in _words(t["name"]) else 1 for w in q if w in hay)
        if q and not score:
            continue
        rows.append((-score, t.get("first_wave_rank") or 999, t.get("n") or 0, t))
    rows.sort(key=lambda r: r[:3])
    out = []
    for _, _, _, t in rows[:limit]:
        cid = t.get("catalog_id") if t.get("catalog_id") in have else None
        ver = data.get("verifications", {}).get(t["slug"])
        out.append({"name": t["name"], "category": t["category"], "status": ver["status"] if ver else t.get("status", "unverified"), "verification": ver, "first_wave_rank": t.get("first_wave_rank"),
                    "installable": bool(cid), "catalog_id": cid,
                    "next_step": ("install it from the catalogue (id %s)" % cid + ("" if ver else "; it has not been tested against the real server yet")) if cid else "no configured server yet: find an implementation in the official MCP Registry or a reviewed catalogue and check it before use; if none exists it needs an adapter"})
    return {"total_targets": len(data["targets"]), "matches": len(rows), "shown": len(out), "results": out, "note": data["note"]}


# ---- installed extensions ----------------------------------------------------------------------------------------

def installed(cfg=None):
    root = ext_dir(cfg)
    out = []
    if not os.path.isdir(root):
        return out
    for name in sorted(os.listdir(root)):
        mf = os.path.join(root, name, "extension.json")
        if not os.path.isfile(mf):
            continue
        try:
            m = _read_json(mf)
        except (OSError, ValueError) as e:
            out.append({"id": name, "type": "invalid", "name": name, "problem": str(e)})
            continue
        item = {"id": m.get("module_id", name), "type": m.get("type", "?"), "name": m.get("name", name), "version": m.get("version", ""),
                "permissions": m.get("permissions", []), "dir": os.path.join(root, name)}
        if m.get("type") == "mcp":
            mm = m.get("mcp", {})
            item["command"] = " ".join([mm.get("command", "")] + mm.get("args", []))
            if mm.get("url"):
                item["url"] = mm["url"]
            item["env"] = list(mm.get("env", [])) + ([mm["bearer_env"]] if mm.get("bearer_env") and mm["bearer_env"] not in mm.get("env", []) else [])
            item["missing_env"] = [e for e in item["env"] if not os.environ.get(e)]
        if m.get("tools"):
            item["tools"] = [t.get("name") for t in m["tools"]]
        if m.get("hooks"):
            item["hooks"] = [h.get("name") or h.get("event") for h in m["hooks"]]
        out.append(item)
    return out


def bundled_file(cfg=None):
    return os.path.join(cfg or config_dir(), "extensions.json")


def bundled_enabled(cfg=None):
    return bool((_read_json_or(bundled_file(cfg), {}) or {}).get("bundled"))


def _read_json_or(path, default):
    try:
        return _read_json(path)
    except (OSError, ValueError):
        return default


def set_bundled(on, cfg=None):
    """Turns the extensions that ship with Nexdra on or off. They are off by default because starting a program is a permission
    decision the person should make once, deliberately."""
    data = _read_json_or(bundled_file(cfg), {}) or {}
    data["bundled"] = bool(on)
    _write_json(bundled_file(cfg), data)
    return {"bundled": bool(on), "file": bundled_file(cfg), "note": "Restart Nexdra. You are asked to approve starting the extension's program." if on else "Restart Nexdra."}


def installed_ids(cfg=None):
    return {i["id"] for i in installed(cfg)}


def installed_skills(cfg=None):
    root = skills_dir(cfg)
    out = []
    if os.path.isdir(root):
        for name in sorted(os.listdir(root)):
            sj = os.path.join(root, name, "skill.json")
            if os.path.isfile(sj):
                try:
                    out.append({"name": name, "description": _read_json(sj).get("description", "")})
                except (OSError, ValueError):
                    out.append({"name": name, "description": "", "problem": "skill.json is not valid JSON"})
    return out


def _manifest(module_id, name, summary, command, args, perms, env):
    unknown = [p for p in perms if p not in CATEGORIES]
    if unknown:
        raise ManagerError("unknown permission categories: " + ", ".join(unknown))
    bad_env = [e for e in env if not ENV_RE.match(e)]
    if bad_env:
        raise ManagerError("environment variable names must look like MY_TOKEN: " + ", ".join(bad_env))
    return {"module_id": module_id, "name": name, "description": summary, "version": "1.0.0", "type": "mcp", "runtime": "python",
            "contract_version": "1", "entrypoint": "unused.py", "permissions": perms,
            "mcp": {"command": command, "args": args, "permissions": perms, "env": env}}


def add(server_id, params=None, cfg=None):
    """Writes the extension.json for a catalog server. Nothing is installed or started; the first run of Nexdra asks to
    authorise starting it."""
    params = params or {}
    found = [s for s in catalog(cfg) if s["id"] == server_id]
    if not found:
        raise ManagerError("'%s' is not in the catalog. Use `suggest` to search, or `scaffold` to create a server." % server_id)
    s = found[0]
    if "url" in s:
        return add_url(server_id, s["url"], s.get("bearer_env"), s["permissions"], cfg)
    args = []
    for a in s["args"]:
        m = re.fullmatch(r"\{(\w+)\}", a)
        if m:
            if m.group(1) not in params:
                raise ManagerError("this server needs --param %s=<value>" % m.group(1))
            args.append(params[m.group(1)])
        else:
            args.append(a)
    if server_id in installed_ids(cfg):
        raise ManagerError("'%s' is already installed (remove it first to change it)" % server_id)
    d = os.path.join(ext_dir(cfg), server_id)
    _write_json(os.path.join(d, "extension.json"), _manifest(server_id, s["name"], s["summary"], s["command"], args, s["permissions"], s.get("env", [])))
    missing_tools = [n for n in s.get("needs", []) if not shutil.which({"node": "npx"}.get(n, n))]
    return {"installed": server_id, "dir": d, "permissions": s["permissions"], "env": s.get("env", []),
            "missing_env": [e for e in s.get("env", []) if not os.environ.get(e)], "missing_programs": missing_tools,
            "setup": s.get("setup", ""), "caution": s.get("caution", "")}


def check_url(url):
    """The same rule the host applies when it loads the manifest: https, or http only for this machine; no user name or password."""
    m = re.fullmatch(r"(https?)://([^/?#\s]+)(?:[/?#]\S*)?", url or "")
    if not m or len(url) > 2000:
        raise ManagerError("the address must look like https://host/path (http:// is allowed only for localhost)")
    scheme, authority = m.group(1), m.group(2)
    if "@" in authority:
        raise ManagerError("the address must not contain a user name or password; give the token with --bearer-env NAME")
    host = authority[1:].split("]")[0] if authority.startswith("[") else authority.rsplit(":", 1)[0] if ":" in authority else authority
    if scheme == "http" and host not in ("localhost", "127.0.0.1", "::1"):
        raise ManagerError("plain http to another machine would send the token unprotected; use https")


def add_url(server_id, url, bearer_env=None, perms=None, cfg=None, oauth=False):
    """Configures an MCP server reached over HTTP. Nothing is contacted: the first run asks to authorise starting it.
    The token itself is never written anywhere: only the NAME of the environment variable that holds it."""
    if not ID_RE.match(server_id or ""):
        raise ManagerError("the id must be lowercase letters, digits, - or _")
    check_url(url)
    perms = perms or ["EXTERNAL_SIDE_EFFECT", "NETWORK"]
    unknown = [p for p in perms if p not in CATEGORIES]
    if unknown:
        raise ManagerError("unknown permission categories: " + ", ".join(unknown))
    if bearer_env is not None and not ENV_RE.match(bearer_env):
        raise ManagerError("environment variable names must look like MY_TOKEN: " + bearer_env)
    if oauth and bearer_env:
        raise ManagerError("a server signs in either with OAuth or with a token variable, not both")
    if server_id in installed_ids(cfg):
        raise ManagerError("'%s' is already installed (remove it first to change it)" % server_id)
    mcp = {"url": url, "permissions": perms}
    if bearer_env:
        mcp["bearer_env"] = bearer_env
    if oauth:
        mcp["oauth"] = True
    manifest = {"module_id": server_id, "name": server_id, "description": "MCP server at " + url, "version": "1.0.0", "type": "mcp", "runtime": "python",
                "contract_version": "1", "entrypoint": "unused.py", "permissions": perms, "mcp": mcp}
    d = os.path.join(ext_dir(cfg), server_id)
    _write_json(os.path.join(d, "extension.json"), manifest)
    return {"installed": server_id, "dir": d, "url": url, "permissions": perms, "bearer_env": bearer_env, "oauth": bool(oauth),
            "missing_env": [bearer_env] if bearer_env and not os.environ.get(bearer_env) else [],
            "caution": "Every tool of this server is treated as needing: " + ", ".join(perms) + ". The server's own claims about its tools are not trusted."}


def configure(server_id, bearer_env=None, cfg=None):
    """Changes which environment variable NAME holds an installed HTTP server's token. The token itself is never handled here."""
    if not ID_RE.match(server_id or "") or server_id not in installed_ids(cfg):
        raise ManagerError("no installed extension '%s'" % server_id)
    if bearer_env is None or not ENV_RE.match(bearer_env):
        raise ManagerError("environment variable names must look like MY_TOKEN")
    path = os.path.join(ext_dir(cfg), server_id, "extension.json")
    m = _read_json(path)
    if m.get("type") != "mcp" or "url" not in m.get("mcp", {}):
        raise ManagerError("only servers reached by address have a token name to change; this one gets its credentials from its own environment names")
    m["mcp"]["bearer_env"] = bearer_env
    _write_json(path, m)
    return {"configured": server_id, "bearer_env": bearer_env, "missing_env": [] if os.environ.get(bearer_env) else [bearer_env]}


def remove(ext_id, cfg=None):
    root = os.path.realpath(ext_dir(cfg))
    target = os.path.realpath(os.path.join(root, ext_id))
    if not ID_RE.match(ext_id) or os.path.dirname(target) != root or not os.path.isdir(target):
        raise ManagerError("no installed extension '%s'" % ext_id)
    shutil.rmtree(target)
    # a removed server leaves no sign-in behind
    for kind in ("token", "pending"):
        try:
            os.remove(os.path.join(os.path.dirname(root), "oauth", "%s.%s.json" % (ext_id, kind)))
        except OSError:
            pass
    return {"removed": ext_id}


SERVER_TEMPLATE = '''#!/usr/bin/env python3
"""MCP server "{name}": {summary}

A minimal stdio MCP server (newline-delimited JSON-RPC 2.0), standard library only. Edit TOOLS and handle() below.
Run it by hand to test:  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}' | python3 server.py
"""
import json
import sys

TOOLS = [
    {{
        "name": "echo",
        "description": "Return the text it is given. Replace this with a real tool.",
        "inputSchema": {{"type": "object", "required": ["text"], "properties": {{"text": {{"type": "string"}}}}}},
    }},
]


def handle(name, args):
    """Run one tool. Return text. Raise an exception to report an error to the model."""
    if name == "echo":
        return str(args.get("text", ""))
    raise ValueError("unknown tool " + name)


def reply(rid, result=None, error=None):
    msg = {{"jsonrpc": "2.0", "id": rid}}
    if error is not None:
        msg["error"] = {{"code": -32000, "message": error}}
    else:
        msg["result"] = result
    sys.stdout.write(json.dumps(msg) + "\\n")
    sys.stdout.flush()


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except ValueError:
            continue
        method, rid, params = req.get("method"), req.get("id"), req.get("params") or {{}}
        if rid is None:
            continue  # notifications need no answer
        if method == "initialize":
            reply(rid, {{"protocolVersion": "2024-11-05", "capabilities": {{"tools": {{}}}}, "serverInfo": {{"name": "{id}", "version": "1.0.0"}}}})
        elif method == "tools/list":
            reply(rid, {{"tools": TOOLS}})
        elif method == "tools/call":
            try:
                text = handle(params.get("name", ""), params.get("arguments") or {{}})
                reply(rid, {{"content": [{{"type": "text", "text": text}}]}})
            except Exception as e:  # reported to the model, never crashes the server
                reply(rid, {{"content": [{{"type": "text", "text": str(e)}}], "isError": True}})
        else:
            reply(rid, error="method not supported: %s" % method)


if __name__ == "__main__":
    main()
'''


def scaffold(server_id, summary="", cfg=None, permissions=None):
    """Creates a working MCP server project (server.py + extension.json) for the model or person to fill in."""
    if not ID_RE.match(server_id):
        raise ManagerError("the id may use a-z, 0-9, '-' and '_' (max 40)")
    if server_id in installed_ids(cfg):
        raise ManagerError("'%s' already exists" % server_id)
    summary = (summary or "A custom MCP server.").strip()
    d = os.path.join(ext_dir(cfg), server_id)
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "server.py"), "w", encoding="utf-8", newline="\n") as f:
        f.write(SERVER_TEMPLATE.format(name=server_id, id=server_id, summary=summary.replace('"', "'")))
    perms = permissions or ["READ"]
    manifest = _manifest(server_id, server_id, summary, "python", ["server.py"], perms, [])
    _write_json(os.path.join(d, "extension.json"), manifest)
    return {"created": server_id, "dir": d, "files": ["server.py", "extension.json"], "permissions": perms,
            "next": "Edit server.py (TOOLS and handle), test it by hand, then restart Nexdra. Raise `permissions` in extension.json only as far as the tools need."}


def new_skill(name, description, body, cfg=None):
    if not ID_RE.match(name):
        raise ManagerError("a skill name may use a-z, 0-9, '-' and '_' (max 40)")
    d = os.path.join(skills_dir(cfg), name)
    if os.path.exists(d):
        raise ManagerError("skill '%s' already exists" % name)
    _write_json(os.path.join(d, "skill.json"), {"name": name, "description": description})
    with open(os.path.join(d, "SKILL.md"), "w", encoding="utf-8", newline="\n") as f:
        f.write(body.rstrip() + "\n")
    return {"created": name, "dir": d}


# ---- applications on this device ---------------------------------------------------------------------------------

def _run(argv, timeout=20):
    try:
        r = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, encoding="utf-8", errors="replace")
        return r.returncode, r.stdout
    except (OSError, subprocess.SubprocessError):
        return 1, ""


def _desktop_files():
    roots = ["/usr/share/applications", "/usr/local/share/applications", os.path.expanduser("~/.local/share/applications"),
             "/var/lib/flatpak/exports/share/applications", os.path.expanduser("~/.local/share/flatpak/exports/share/applications"),
             "/var/lib/snapd/desktop/applications"]
    for r in roots:
        if os.path.isdir(r):
            for n in sorted(os.listdir(r)):
                if n.endswith(".desktop"):
                    yield os.path.join(r, n)


def apps(running=False, filter_text="", limit=200):
    """Read-only listing of applications on this device. `running=True` lists running programs instead. Which method
    works depends on the system; the result names the method and says plainly when nothing could be listed."""
    out, method, note = [], "", ""
    plat = sys.platform
    if running:
        if plat.startswith("win"):
            code, text = _run(["tasklist", "/FO", "CSV", "/NH"])
            for line in text.splitlines():
                parts = [p.strip('"') for p in line.split('","')]
                if len(parts) >= 2:
                    out.append({"name": parts[0], "pid": parts[1]})
            method = "tasklist"
        else:
            code, text = _run(["ps", "-A", "-o", "pid=,comm="])
            for line in text.splitlines():
                p = line.strip().split(None, 1)
                if len(p) == 2:
                    out.append({"name": p[1], "pid": p[0]})
            method = "ps"
    elif plat.startswith("win"):
        code, text = _run(["powershell", "-NoProfile", "-Command", "Get-StartApps | ConvertTo-Json -Compress"], 40)
        try:
            data = json.loads(text) if text.strip() else []
            data = [data] if isinstance(data, dict) else data
            out = [{"name": d.get("Name", ""), "id": d.get("AppID", "")} for d in data if d.get("Name")]
            method = "Windows Start menu (Get-StartApps)"
        except ValueError:
            note = "PowerShell did not return a list (is it blocked?)"
    elif plat == "darwin":
        for base in ("/Applications", os.path.expanduser("~/Applications"), "/System/Applications"):
            if os.path.isdir(base):
                out += [{"name": n[:-4], "path": os.path.join(base, n)} for n in sorted(os.listdir(base)) if n.endswith(".app")]
        method = "application folders"
    else:
        if os.environ.get("TERMUX_VERSION") or os.path.isdir("/data/data/com.termux"):
            code, text = _run(["pm", "list", "packages", "-3"])
            if code == 0 and text.strip():
                out = [{"name": l.split(":", 1)[-1].strip(), "id": l.split(":", 1)[-1].strip()} for l in text.splitlines() if l.strip()]
                method = "Android package manager (user-installed apps)"
            else:
                note = "Android did not allow listing apps from Termux (pm list packages failed). Nothing was listed."
        for p in _desktop_files():
            try:
                with open(p, encoding="utf-8", errors="replace") as f:
                    text = f.read()
            except OSError:
                continue
            m = re.search(r"^Name=(.+)$", text, re.M)
            e = re.search(r"^Exec=(.+)$", text, re.M)
            if m and "NoDisplay=true" not in text:
                out.append({"name": m.group(1).strip(), "exec": (e.group(1).strip() if e else ""), "file": p})
        if out and not method:
            method = "desktop entries (.desktop files)"
        if not out and not note:
            note = "no desktop entries found (a headless or minimal system has none)"
    if filter_text:
        f = filter_text.lower()
        out = [a for a in out if f in a.get("name", "").lower()]
    return {"method": method or "none", "count": len(out), "apps": out[:limit], "truncated": len(out) > limit, "note": note}


# ---- command line ------------------------------------------------------------------------------------------------

HELP = """commands:
  list                         installed extensions, MCP servers and skills
  catalog                      the MCP servers Nexdra knows how to configure
  suggest <task words>         catalog servers that fit a task
  targets [words] [--category C] [--first-wave] [--limit N]  search the 500 integration targets (not proof a server exists)
  add <id> [--param k=v ...]   configure a catalog server
  configure <id> --bearer-env NAME  change the NAME of the variable holding an HTTP server's token
  fetch-catalog <name> <https://...> (--sha256 <digest> | --key <public key>)
                               download a catalog of servers; kept only if it matches the digest or signature
  drop-catalog <name>          forget a downloaded catalog
  add-url <id> <https://...> [--bearer-env NAME] [--perm CATEGORY ...]
                               configure an MCP server reached over HTTP (the token stays in your environment)
  remove <id>                  delete an installed extension
  scaffold <id> [summary]      create a new custom MCP server project
  skill <name> <description>   create a skill (body read from stdin)
  apps [--running] [filter]    applications on this device (read-only)
All commands print one JSON document."""


def main(argv):
    if not argv or argv[0] in ("help", "-h", "--help"):
        print(HELP)
        return 0
    cmd, rest = argv[0], argv[1:]
    try:
        if cmd == "list":
            res = {"config_dir": config_dir(), "extensions": installed(), "skills": installed_skills()}
        elif cmd == "catalog":
            res = {"servers": [{k: s[k] for k in ("id", "name", "summary") } | {"installed": s["id"] in installed_ids()} for s in catalog()]}
        elif cmd == "suggest":
            res = {"task": " ".join(rest), "suggestions": suggest(" ".join(rest))}
            if not res["suggestions"]:
                res["note"] = "nothing in the catalog fits; `scaffold` creates a custom server"
        elif cmd == "targets":
            opts, words, i = {}, [], 0
            while i < len(rest):
                if rest[i] in ("--category", "--limit") and i + 1 < len(rest):
                    opts[rest[i][2:]] = rest[i + 1]
                    i += 2
                elif rest[i] == "--registry":
                    opts["registry"] = True
                    i += 1
                elif rest[i] == "--first-wave":
                    opts["first"] = True
                    i += 1
                else:
                    words.append(rest[i])
                    i += 1
            res = targets(" ".join(words), opts.get("category"), bool(opts.get("first")), opts.get("limit", 10))
            if opts.get("registry"):
                # the best match's name goes to the official registry: what exists is asked, not assumed
                top = res["results"][0]["name"] if res["results"] else " ".join(words)
                res["registry"] = dict(registry_lookup(top), asked_about=top)
        elif cmd == "add":
            params, ids, i = {}, [], 0
            while i < len(rest):
                if rest[i] == "--param" and i + 1 < len(rest) and "=" in rest[i + 1]:
                    k, v = rest[i + 1].split("=", 1)
                    params[k] = v
                    i += 2
                else:
                    ids.append(rest[i])
                    i += 1
            if len(ids) != 1:
                raise ManagerError("usage: add <id> [--param k=v]")
            res = add(ids[0], params)
        elif cmd == "add-url":
            pos, bearer, perms, i, oauth = [], None, [], 0, False
            while i < len(rest):
                if rest[i] == "--oauth":
                    oauth, i = True, i + 1
                elif rest[i] == "--bearer-env" and i + 1 < len(rest):
                    bearer, i = rest[i + 1], i + 2
                elif rest[i] == "--perm" and i + 1 < len(rest):
                    perms.append(rest[i + 1])
                    i += 2
                else:
                    pos.append(rest[i])
                    i += 1
            if len(pos) != 2:
                raise ManagerError("usage: add-url <id> <https://...> [--bearer-env NAME | --oauth] [--perm CATEGORY ...]")
            res = add_url(pos[0], pos[1], bearer, perms or None, oauth=oauth)
        elif cmd == "fetch-catalog":
            opts = {}
            pos = []
            i = 0
            while i < len(rest):
                if rest[i] in ("--sha256", "--key") and i + 1 < len(rest):
                    opts[rest[i][2:]] = rest[i + 1]
                    i += 2
                else:
                    pos.append(rest[i])
                    i += 1
            if len(pos) != 2:
                raise ManagerError("usage: fetch-catalog <name> <https://address> (--sha256 <digest> | --key <public key file>)")
            res = fetch_catalog(pos[0], pos[1], opts.get("sha256"), opts.get("key"))
        elif cmd == "drop-catalog":
            if len(rest) != 1:
                raise ManagerError("usage: drop-catalog <name>")
            res = drop_catalog(rest[0])
        elif cmd == "configure":
            if len(rest) != 3 or rest[1] != "--bearer-env":
                raise ManagerError("usage: configure <id> --bearer-env NAME")
            res = configure(rest[0], rest[2])
        elif cmd == "remove":
            if len(rest) != 1:
                raise ManagerError("usage: remove <id>")
            res = remove(rest[0])
        elif cmd == "scaffold":
            if not rest:
                raise ManagerError("usage: scaffold <id> [summary]")
            res = scaffold(rest[0], " ".join(rest[1:]))
        elif cmd == "skill":
            if len(rest) < 2:
                raise ManagerError("usage: skill <name> <description>  (the skill text is read from standard input)")
            res = new_skill(rest[0], " ".join(rest[1:]), sys.stdin.read() or "# " + rest[0])
        elif cmd == "bundled":
            res = set_bundled(rest[:1] == ["on"]) if rest[:1] in (["on"], ["off"]) else {"bundled": bundled_enabled(), "file": bundled_file()}
        elif cmd == "apps":
            res = apps(running="--running" in rest, filter_text=" ".join(a for a in rest if a != "--running"))
        else:
            raise ManagerError("unknown command '%s'; try `help`" % cmd)
    except ManagerError as e:
        print(json.dumps({"error": str(e)}))
        return 1
    print(json.dumps(res))  # ASCII-escaped: a Windows console in cp1252 cannot print every application name
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
