import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import Module

m = Module("guard")

@m.method("hook.run")
def run(p):
    if p["event"] == "pre_tool_use" and "forbidden" in str(p["input"]):
        return {"allow": False, "reason": "input mentions forbidden"}
    if p["event"] == "pre_tool_use" and "hookcrash" in str(p["input"]):
        os._exit(4)
    return {"allow": True}

m.serve()
