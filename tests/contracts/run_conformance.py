"""Checks the Python SDK decoder against the shared conformance vectors."""
import json
import os
import sys

root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
sys.path.insert(0, os.path.join(root, "protocols", "sdk", "python"))
from nexdra_protocol import ProtocolError, decode  # noqa: E402

failures = 0
total = 0
with open(os.path.join(root, "protocols", "conformance", "messages.v1.jsonl")) as f:
    for line in f:
        vec = json.loads(line)
        total += 1
        try:
            decode(vec["raw"])
            accepted = True
        except ProtocolError:
            accepted = False
        if accepted != vec["valid"]:
            failures += 1
            print("MISMATCH:", vec["name"], "expected valid=%s got %s" % (vec["valid"], accepted))
print("python conformance: %d vectors, %d mismatches" % (total, failures))
sys.exit(1 if failures else 0)
