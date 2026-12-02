import os, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import Module

m = Module("textstats")

@m.method("tool.call")
def call(p):
    t, i = p["tool"], p["input"]
    if t == "word_count":
        with open(i["path"], encoding="utf-8") as f:
            return {"output": {"words": len(f.read().split()), "path_seen": i["path"]}}
    if t == "save_note":
        with open(i["path"], "w", encoding="utf-8") as f:
            f.write(i["text"])
        return {"output": {"written": True, "path_seen": i["path"]}}
    if t == "fetch":
        return {"output": {"body": "pretend body for " + i["url"]}}
    if t == "env_keys":
        return {"output": {"keys": sorted(os.environ.keys())}}
    if t == "crash":
        os._exit(3)
    if t == "sleep":
        time.sleep(i.get("seconds", 5))
        return {"output": {"slept": True}}
    raise ValueError("unknown tool " + t)

m.serve()
