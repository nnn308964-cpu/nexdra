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
import subprocess
import sys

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

def catalog():
    return _read_json(CATALOG)["servers"]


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
            item["command"] = " ".join([m.get("mcp", {}).get("command", "")] + m.get("mcp", {}).get("args", []))
            item["env"] = m.get("mcp", {}).get("env", [])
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
    found = [s for s in catalog() if s["id"] == server_id]
    if not found:
        raise ManagerError("'%s' is not in the catalog. Use `suggest` to search, or `scaffold` to create a server." % server_id)
    s = found[0]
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


def remove(ext_id, cfg=None):
    root = os.path.realpath(ext_dir(cfg))
    target = os.path.realpath(os.path.join(root, ext_id))
    if not ID_RE.match(ext_id) or os.path.dirname(target) != root or not os.path.isdir(target):
        raise ManagerError("no installed extension '%s'" % ext_id)
    shutil.rmtree(target)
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
  add <id> [--param k=v ...]   configure a catalog server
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
