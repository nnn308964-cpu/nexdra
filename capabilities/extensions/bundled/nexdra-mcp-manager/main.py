"""Nexdra extension manager: exposes mcp_manager.py to the model as tools (protocol v1)."""
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "protocols", "sdk", "python"))
sys.path.insert(0, os.path.join(ROOT, "capabilities", "mcp"))

import mcp_manager as mm  # noqa: E402
from nexdra_protocol import Module  # noqa: E402

m = Module("nexdra-mcp-manager")


@m.method("tool.call")
def call(p):
    tool, args = p["tool"], p.get("input") or {}
    try:
        if tool == "mcp_suggest":
            s = mm.suggest(args["task"])
            out = {"suggestions": s}
            if not s:
                out["note"] = "nothing in the catalog fits this task; mcp_scaffold can create a custom server"
            return {"output": out}
        if tool == "mcp_add":
            return {"output": mm.add(args["id"], args.get("params") or {})}
        if tool == "mcp_scaffold":
            return {"output": mm.scaffold(args["id"], args.get("summary", ""))}
        if tool == "list_extensions":
            return {"output": {"extensions": mm.installed(), "skills": mm.installed_skills()}}
        if tool == "list_apps":
            return {"output": mm.apps(bool(args.get("running")), args.get("filter", ""))}
    except mm.ManagerError as e:
        raise ValueError(str(e))
    raise ValueError("unknown tool " + tool)


m.serve()
