"""Nexdra module protocol v1 SDK (Python standard library only).

Contract: protocols/module-protocol.v1.md
"""
import json
import sys

PROTOCOL_VERSION = 1
MAX_MESSAGE_BYTES = 1 << 20


class ProtocolError(ValueError):
    pass


def _reject_constant(name):
    raise ProtocolError("invalid JSON constant " + name)


def _nonempty_str(v):
    return isinstance(v, str) and v != ""


def _is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def decode(line):
    """Parse and validate one wire line. Raises ProtocolError on any violation."""
    line = line[:-1] if line.endswith("\r") else line
    if len(line.encode("utf-8")) > MAX_MESSAGE_BYTES:
        raise ProtocolError("message too large")
    try:
        msg = json.loads(line, parse_constant=_reject_constant)
    except ValueError as e:
        raise ProtocolError("invalid JSON: %s" % e)
    if not isinstance(msg, dict):
        raise ProtocolError("message must be a JSON object")
    version = msg.get("protocol_version")
    if not _is_int(version) or version != PROTOCOL_VERSION:
        raise ProtocolError("unsupported or missing protocol_version")
    kind = msg.get("kind")
    if kind == "request":
        if not _nonempty_str(msg.get("id")) or not _nonempty_str(msg.get("method")):
            raise ProtocolError("request needs non-empty string id and method")
        if "params" in msg and not isinstance(msg["params"], dict):
            raise ProtocolError("params must be an object")
    elif kind == "response":
        if not _nonempty_str(msg.get("id")) or "result" not in msg:
            raise ProtocolError("response needs id and result")
    elif kind == "error":
        err = msg.get("error")
        if not _nonempty_str(msg.get("id")) or not isinstance(err, dict):
            raise ProtocolError("error needs id and error object")
        if not _nonempty_str(err.get("code")) or not isinstance(err.get("message"), str):
            raise ProtocolError("error needs string code and message")
    elif kind == "notification":
        if "id" in msg:
            raise ProtocolError("notification must not have an id")
        if not _nonempty_str(msg.get("method")):
            raise ProtocolError("notification needs a method")
        if "params" in msg and not isinstance(msg["params"], dict):
            raise ProtocolError("params must be an object")
    else:
        raise ProtocolError("unknown kind")
    return msg


def encode(msg):
    """Serialise to a single line (json.dumps escapes newlines)."""
    out = dict(msg)
    out["protocol_version"] = PROTOCOL_VERSION
    return json.dumps(out, separators=(",", ":"))


class Module:
    """Minimal request loop: register handlers with @module.method("name") and call serve()."""

    def __init__(self, module_id, enforce_size=True):
        self.module_id = module_id
        self.enforce_size = enforce_size  # False only for a test fixture that must misbehave on purpose
        self._handlers = {}
        self._stdout = None

    def method(self, name):
        def register(fn):
            self._handlers[name] = fn
            return fn

        return register

    def notify(self, method, params=None):
        self._write({"kind": "notification", "method": method, "params": params or {}})

    def _write(self, msg):
        self._stdout.write(encode(msg) + "\n")
        self._stdout.flush()

    def _error(self, mid, code, message):
        self._write({"kind": "error", "id": mid, "error": {"code": code, "message": message}})

    def serve(self, stdin=None, stdout=None):
        stdin = stdin or sys.stdin
        self._stdout = stdout or sys.stdout
        for raw in stdin:
            line = raw.rstrip("\n")
            if line.strip() == "":
                continue
            try:
                msg = decode(line)
            except ProtocolError as e:
                sys.stderr.write("dropped invalid host message: %s\n" % e)
                continue
            if msg["kind"] != "request":
                continue
            mid, method, params = msg["id"], msg["method"], msg.get("params", {})
            if method == "hello":
                if params.get("protocol_version") != PROTOCOL_VERSION:
                    self._error(mid, "unsupported_protocol_version", "host protocol version not supported")
                    continue
                names = sorted(set(self._handlers) | {"hello", "shutdown"})
                self._write({"kind": "response", "id": mid, "result": {
                    "protocol_version": PROTOCOL_VERSION, "module_id": self.module_id, "methods": names}})
            elif method == "shutdown":
                self._write({"kind": "response", "id": mid, "result": {"ok": True}})
                return
            elif method in self._handlers:
                try:
                    result = self._handlers[method](params)
                    size = len(encode({"kind": "response", "id": mid, "result": result}).encode("utf-8"))
                    if size > MAX_MESSAGE_BYTES and self.enforce_size:
                        # The host refuses a line above the limit and drops the connection; say so in a way it can show.
                        self._error(mid, "response_too_large", "the result is %d bytes and one message may not exceed %d; ask for less (a filter, a provider, a limit)" % (size, MAX_MESSAGE_BYTES))
                        continue
                    self._write({"kind": "response", "id": mid, "result": result})
                except Exception as e:  # handler failures are reported, never crash the loop
                    self._error(mid, "handler_error", "%s: %s" % (type(e).__name__, e))
            else:
                self._error(mid, "method_not_found", "no such method: " + method)
