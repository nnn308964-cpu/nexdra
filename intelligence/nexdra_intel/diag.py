"""Secure diagnostics. Full tracebacks go to a private log file, never to the protocol stream, a terminal or the
model. Anything that looks like a credential is redacted before writing; the file is created owner-only and
rotated at 1 MiB so it cannot grow without bound. Failing to write a diagnostic never fails the request."""
from __future__ import annotations

import os
import time
import traceback

MAX_BYTES = 1 << 20
_SECRET_HINTS = ("KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "AUTH")


def log_path() -> str:
    p = os.environ.get("NEXDRA_DIAG_LOG")
    if p:
        return p
    reg = os.environ.get("NEXDRA_REGISTRY_FILE")
    base = os.path.dirname(reg) if reg else os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "state")
    return os.path.join(base, "diagnostics.log")


def redact(text: str) -> str:
    for k, v in os.environ.items():
        if len(v) >= 8 and any(h in k.upper() for h in _SECRET_HINTS):
            text = text.replace(v, "[redacted]")
    return text


def record(exc: BaseException, context: str = "") -> str:
    """Writes the traceback; returns the path (or "" if it could not be written)."""
    path = log_path()
    try:
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
        if os.path.exists(path) and os.path.getsize(path) > MAX_BYTES:
            os.replace(path, path + ".1")
        body = "".join(traceback.format_exception(type(exc), exc, exc.__traceback__))
        entry = "--- %s %s\n%s\n" % (time.strftime("%Y-%m-%dT%H:%M:%S%z"), redact(context)[:200], redact(body))
        fd = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
        with os.fdopen(fd, "a", encoding="utf-8") as f:
            f.write(entry)
        return path
    except Exception:
        return ""
