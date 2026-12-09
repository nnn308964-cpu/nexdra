"""Minimal HTTP client on urllib (stdlib only) with error normalization, SSE parsing and
cancellation. Credentials are passed in headers only and are scrubbed from every error message."""
from __future__ import annotations

import json
import socket
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Iterator, Optional, Tuple

from . import netguard
from .types import Cancellation, ErrorKind, ProviderError

_LOOPBACK = {"127.0.0.1", "localhost", "::1"}
MAX_BODY = 8 * 1024 * 1024  # a model response larger than this is treated as a bad response


def is_loopback(url: str) -> bool:
    return (urllib.parse.urlparse(url).hostname or "") in _LOOPBACK


def _opener(url: str, headers: Optional[dict] = None):
    # The network guard (netguard.py) checks the scheme, credentials in the clear, every resolved address and every redirect.
    # Local endpoints never go through a configured proxy.
    return netguard.build_opener(url, headers or {})


def _scrub(text: str, secrets) -> str:
    for s in secrets:
        if s:
            text = text.replace(s, "[redacted]")
    return text[:300]


MAX_RETRY_AFTER = 30.0


def parse_retry_after(value) -> Optional[float]:
    """Retry-After in seconds (HTTP-date form is ignored). Capped so a server cannot stall us for long."""
    try:
        v = float(value)
    except (TypeError, ValueError):
        return None
    return min(max(v, 0.0), MAX_RETRY_AFTER) if v == v else None


def _read_identity() -> tuple:
    """(product, version) from release.conf, the single source of the project's identity, found at the root of the distribution; the VERSION file
    (derived from it) and a plain default are the fallbacks for a stripped-down copy."""
    import os
    here = os.path.dirname(os.path.abspath(__file__))
    for rel in ("..", os.path.join("..", "..")):
        try:
            with open(os.path.join(here, rel, "release.conf"), encoding="utf-8") as f:
                kv = dict(line.strip().split("=", 1) for line in f if "=" in line and not line.lstrip().startswith("#"))
            if kv.get("version"):
                return kv.get("product", "Nexdra"), kv["version"]
        except OSError:
            pass
        try:
            with open(os.path.join(here, rel, "VERSION"), encoding="utf-8") as f:
                v = f.read().strip()
            if v:
                return "Nexdra", v
        except OSError:
            pass
    return "Nexdra", "unknown"


USER_AGENT_PRODUCT, USER_AGENT_VERSION = _read_identity()


def user_agent() -> str:
    """Honest, descriptive client identity. Never a browser string: some edges (Cloudflare Browser
    Integrity Check) refuse an empty or library-default agent, and the fix is to name the application."""
    return f"{USER_AGENT_PRODUCT}/{USER_AGENT_VERSION} (model-agnostic agent runtime)"


def is_edge_block(body: str) -> bool:
    """Cloudflare error 1010 ('banned your access based on your browser's signature') and its plain-text
    form 'error code: 1010'. Looked for in the body only: the status alone (403) is ambiguous."""
    low = body.lower()
    return "error code: 1010" in low or "error 1010" in low or "browser's signature" in low or "browser signature" in low


def classify_status(status: int, body: str) -> ErrorKind:
    low = body.lower()
    if status == 403 and is_edge_block(body):
        return ErrorKind.BLOCKED
    # Some providers report a bad key as 400 (Gemini: API_KEY_INVALID) and exhausted credit as 402 (OpenRouter).
    if status in (401, 402) or "api key not valid" in low or "api_key_invalid" in low:
        return ErrorKind.AUTH
    if status == 403:
        return ErrorKind.FORBIDDEN
    if status in (404, 405, 501):
        # The endpoint or method is not offered here; this says nothing about the key.
        return ErrorKind.UNSUPPORTED
    if status == 429:
        return ErrorKind.RATE_LIMIT
    if status in (408, 504):
        return ErrorKind.TIMEOUT
    if status >= 500:
        return ErrorKind.SERVER
    if status in (400, 413, 422):
        if any(k in low for k in ("context_length", "maximum context", "context window", "too many tokens", "too long")):
            return ErrorKind.CONTEXT_LENGTH
        return ErrorKind.INVALID_REQUEST
    return ErrorKind.UNKNOWN


def _interrupt(resp) -> None:
    """Unblocks a thread blocked in read(): close() alone does not, shutdown() of the socket does.
    Uses CPython's http.client internals (resp.fp.raw._sock); falls back to close() if absent."""
    try:
        resp.fp.raw._sock.shutdown(socket.SHUT_RDWR)
    except Exception:
        pass
    try:
        resp.close()
    except Exception:
        pass


class _Watcher:
    """Closes the response when the caller cancels, which unblocks any pending read."""

    def __init__(self, resp, cancel: Optional[Cancellation]):
        self._done = threading.Event()
        self._t = None
        if cancel is not None:
            def run():
                while not self._done.wait(0.05):
                    if cancel.cancelled:
                        _interrupt(resp)
                        return
            self._t = threading.Thread(target=run, daemon=True)
            self._t.start()

    def stop(self):
        self._done.set()


def _describe(kind: ErrorKind, status: int, text: str, secrets) -> str:
    detail = f"HTTP {status}: {_scrub(text, secrets)}"
    if kind == ErrorKind.BLOCKED:
        return ("denied by the provider's edge security (Cloudflare error 1010), not by the API key; "
                "the key was not judged. " + detail)
    if kind == ErrorKind.FORBIDDEN:
        return "access refused for this credential (permission, plan or region), not necessarily an invalid key. " + detail
    if kind == ErrorKind.UNSUPPORTED:
        return "the endpoint does not support this request (not a credential problem). " + detail
    return detail


def _open(method, url, headers, body, timeout, provider, secrets, cancel):
    if cancel is not None and cancel.cancelled:
        raise ProviderError(ErrorKind.CANCELLED, "cancelled before sending", provider)
    data = None if body is None else json.dumps(body).encode()
    h = {"Content-Type": "application/json", "Accept": "application/json", "User-Agent": user_agent(), **headers}
    req = urllib.request.Request(url, data=data, headers=h, method=method)
    try:
        return _opener(url, h).open(req, timeout=timeout)
    except netguard.Refused as e:
        raise ProviderError(ErrorKind.INVALID_REQUEST, "refused by the network guard: " + _scrub(str(e), secrets), provider) from None
    except urllib.error.HTTPError as e:
        try:
            text = e.read(2000).decode("utf-8", "replace")
        except Exception:
            text = ""
        kind = classify_status(e.code, text)
        ra = parse_retry_after(e.headers.get("Retry-After")) if e.headers is not None else None
        raise ProviderError(kind, _describe(kind, e.code, text, secrets), provider, e.code, ra) from None
    except (socket.timeout, TimeoutError):
        raise ProviderError(ErrorKind.TIMEOUT, "request timed out", provider) from None
    except urllib.error.URLError as e:
        if isinstance(e.reason, (socket.timeout, TimeoutError)):
            raise ProviderError(ErrorKind.TIMEOUT, "request timed out", provider) from None
        raise ProviderError(ErrorKind.CONNECTION, _scrub(str(e.reason), secrets), provider) from None
    except (OSError, ValueError) as e:
        raise ProviderError(ErrorKind.CONNECTION, _scrub(str(e), secrets), provider) from None


def request_json(method: str, url: str, headers: dict, body, timeout: float, provider: str,
                 secrets=(), cancel: Optional[Cancellation] = None, list_ok: bool = False) -> dict:
    resp = _open(method, url, headers, body, timeout, provider, secrets, cancel)
    w = _Watcher(resp, cancel)
    try:
        raw = resp.read(MAX_BODY + 1)
    except Exception as e:
        if cancel is not None and cancel.cancelled:
            raise ProviderError(ErrorKind.CANCELLED, "cancelled", provider) from None
        if isinstance(e, (socket.timeout, TimeoutError)):
            raise ProviderError(ErrorKind.TIMEOUT, "response timed out", provider) from None
        raise ProviderError(ErrorKind.CONNECTION, _scrub(str(e), secrets), provider) from None
    finally:
        w.stop()
        resp.close()
    if len(raw) > MAX_BODY:
        raise ProviderError(ErrorKind.BAD_RESPONSE, "response too large", provider)
    try:
        obj = json.loads(raw.decode("utf-8"))
    except (ValueError, UnicodeDecodeError):
        raise ProviderError(ErrorKind.BAD_RESPONSE, "response is not valid JSON", provider) from None
    if list_ok and isinstance(obj, list):
        return {"data": obj}  # some servers answer a model list with a bare array
    if not isinstance(obj, dict):
        raise ProviderError(ErrorKind.BAD_RESPONSE, "response is not a JSON object", provider)
    return obj


DEFAULT_TOTAL_FACTOR = 10
DEFAULT_MAX_STREAM_SECONDS = 900.0
TOTAL_FACTOR = DEFAULT_TOTAL_FACTOR
MAX_STREAM_SECONDS = DEFAULT_MAX_STREAM_SECONDS
_activity = None  # called for every line received on a stream (liveness), set per request by the service


def configure(total_factor: float, max_stream_seconds: float, activity=None) -> None:
    """Sets the stream limits for the next requests (the host passes them from its network settings)."""
    global TOTAL_FACTOR, MAX_STREAM_SECONDS, _activity
    TOTAL_FACTOR, MAX_STREAM_SECONDS, _activity = float(total_factor), float(max_stream_seconds), activity


def stream_sse(url: str, headers: dict, body, timeout: float, provider: str, secrets=(),
               cancel: Optional[Cancellation] = None) -> Iterator[Tuple[str, str]]:
    """Yields (event, data) pairs. `timeout` is the longest the connection may stay silent (also the connect
    timeout); a stream that keeps delivering may run for up to TOTAL_FACTOR times that (never more than
    MAX_STREAM_SECONDS). Before, `timeout` was the whole stream's budget, so a long answer on a healthy
    connection was cut off at 60 s. Cancellation closes the socket."""
    resp = _open("POST", url, {**headers, "Accept": "text/event-stream"}, body, timeout, provider, secrets, cancel)
    w = _Watcher(resp, cancel)
    deadline = time.monotonic() + min(timeout * TOTAL_FACTOR, MAX_STREAM_SECONDS)
    event, data = "", []
    try:
        while True:
            if time.monotonic() > deadline:
                raise ProviderError(ErrorKind.TIMEOUT, "stream exceeded its total time limit", provider)
            try:
                line = resp.readline(MAX_BODY)
            except Exception as e:
                if cancel is not None and cancel.cancelled:
                    raise ProviderError(ErrorKind.CANCELLED, "cancelled", provider) from None
                if isinstance(e, (socket.timeout, TimeoutError)):
                    raise ProviderError(ErrorKind.TIMEOUT, "stream timed out (no data from the server)", provider) from None
                raise ProviderError(ErrorKind.CONNECTION, _scrub(str(e), secrets), provider) from None
            if cancel is not None and cancel.cancelled:
                raise ProviderError(ErrorKind.CANCELLED, "cancelled", provider)
            if line and _activity is not None:
                _activity()  # a chunk arrived, whatever it holds (text, tool-call arguments or a keep-alive)
            if not line:
                if data:
                    yield event, "\n".join(data)
                return
            text = line.decode("utf-8", "replace").rstrip("\r\n")
            if text == "":
                if data:
                    yield event, "\n".join(data)
                event, data = "", []
            elif text.startswith(":"):
                continue
            elif text.startswith("event:"):
                event = text[6:].strip()
            elif text.startswith("data:"):
                data.append(text[5:].lstrip(" "))
    finally:
        w.stop()
        resp.close()
