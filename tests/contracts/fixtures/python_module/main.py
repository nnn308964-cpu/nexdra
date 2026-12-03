"""Test fixture module (Python). Includes deliberately misbehaving methods."""
import os
import sys
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import Module  # noqa: E402

m = Module("fixture-python", enforce_size=False)  # the fixture must send an oversized line on purpose (kernel protocol test)


@m.method("echo")
def echo(params):
    return params


@m.method("fail")
def fail(params):
    raise RuntimeError("deliberate failure")


@m.method("notify_then_reply")
def notify_then_reply(params):
    m.notify("progress", {"step": 1})
    m.notify("progress", {"step": 2})
    return {"done": True}


@m.method("sleep")
def sleep(params):
    time.sleep(float(params.get("seconds", 1)))
    return {}


@m.method("garbage")
def garbage(params):
    sys.stdout.write("this is not json\n")
    sys.stdout.flush()
    time.sleep(5)
    return {}


@m.method("crash")
def crash(params):
    os._exit(3)


@m.method("huge")
def huge(params):
    return {"blob": "x" * (2 * 1024 * 1024)}


@m.method("wrong_id")
def wrong_id(params):
    sys.stdout.write('{"protocol_version":1,"kind":"response","id":"not-mine","result":{}}\n')
    sys.stdout.flush()
    time.sleep(5)
    return {}


@m.method("env")
def env(params):
    return {name: (name in os.environ) for name in params.get("names", [])}


m.serve()
