import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import Module

m = Module("badhook")

@m.method("hook.run")
def run(p):
    return {"verdict": "fine"}  # no boolean 'allow'

m.serve()
