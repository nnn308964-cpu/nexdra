"""Normalized model interface (spec part VIII). Pure data; no provider knowledge."""
from __future__ import annotations

import threading
from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Dict, Optional

UNKNOWN = None  # tri-state capability value: True, False, or None (= UNKNOWN, never guessed)


class ErrorKind(str, Enum):
    AUTH = "auth"            # 401/402: the credential is missing, invalid or out of credit
    FORBIDDEN = "forbidden"  # 403: the credential is understood but lacks access (permission/plan/region)
    BLOCKED = "blocked"      # an edge/WAF denied the client itself (Cloudflare error 1010), not the key
    RATE_LIMIT = "rate_limit"
    TIMEOUT = "timeout"
    CONNECTION = "connection"
    INVALID_REQUEST = "invalid_request"
    CONTEXT_LENGTH = "context_length"
    SERVER = "server"
    CANCELLED = "cancelled"
    UNSUPPORTED = "unsupported"
    BAD_RESPONSE = "bad_response"
    UNKNOWN = "unknown"


# Whether retrying the same model can help, and whether trying another model can help.
_RETRY_SAME = {ErrorKind.RATE_LIMIT, ErrorKind.TIMEOUT, ErrorKind.CONNECTION, ErrorKind.SERVER}
_FALLBACK = {ErrorKind.RATE_LIMIT, ErrorKind.TIMEOUT, ErrorKind.CONNECTION, ErrorKind.SERVER,
             ErrorKind.CONTEXT_LENGTH, ErrorKind.UNSUPPORTED, ErrorKind.BAD_RESPONSE, ErrorKind.AUTH,
             ErrorKind.FORBIDDEN, ErrorKind.BLOCKED}


class ProviderError(Exception):
    """Every provider failure is normalized to this. `message` never contains credentials."""

    def __init__(self, kind: ErrorKind, message: str, provider: str = "", status: Optional[int] = None,
                 retry_after: Optional[float] = None):
        super().__init__(message)
        self.kind = kind
        self.message = message
        self.provider = provider
        self.status = status
        # Seconds the server asked us to wait (Retry-After), capped by the HTTP layer; None if not given.
        self.retry_after = retry_after

    @property
    def retryable(self) -> bool:
        return self.kind in _RETRY_SAME

    @property
    def fallback_allowed(self) -> bool:
        return self.kind in _FALLBACK

    def to_dict(self) -> dict:
        return {"kind": self.kind.value, "message": self.message, "provider": self.provider,
                "status": self.status, "retryable": self.retryable}

    def __str__(self) -> str:
        return f"{self.provider or 'provider'}: {self.kind.value}: {self.message}"


class Cancellation:
    """Cooperative cancellation shared between caller and provider."""

    def __init__(self) -> None:
        self._ev = threading.Event()

    def cancel(self) -> None:
        self._ev.set()

    @property
    def cancelled(self) -> bool:
        return self._ev.is_set()


@dataclass(frozen=True)
class ContentPart:
    kind: str  # "text" | "image"
    text: str = ""
    media_type: str = ""  # image only, e.g. image/png
    data_b64: str = ""    # image only


@dataclass(frozen=True)
class ToolDef:
    name: str
    description: str
    parameters: dict  # JSON Schema object


@dataclass(frozen=True)
class ToolCall:
    id: str
    name: str
    arguments: dict
    # Opaque provider continuation data that must travel with the call and be echoed back to the SAME provider (for Gemini:
    # {"gemini": {"thought_signature": ..., "id": ...}}). The core stores it with the call and never reads or edits it; each
    # adapter reads only its own key, so other providers are unaffected.
    meta: Optional[dict] = field(default=None, compare=False)  # transport data, not part of the call's identity


@dataclass(frozen=True)
class Message:
    """role: user | assistant | tool. Assistant messages may carry tool_calls; tool messages carry tool_call_id."""
    role: str
    content: Any = ""  # str or list[ContentPart]
    tool_calls: tuple = ()
    tool_call_id: str = ""

    def text(self) -> str:
        if isinstance(self.content, str):
            return self.content
        return "".join(p.text for p in self.content if p.kind == "text")

    def has_image(self) -> bool:
        return not isinstance(self.content, str) and any(p.kind == "image" for p in self.content)


@dataclass(frozen=True)
class Request:
    model: str
    messages: tuple
    system: str = ""
    tools: tuple = ()
    max_tokens: int = 1024
    temperature: Optional[float] = None
    stop: tuple = ()
    json_schema: Optional[dict] = None  # structured response request
    timeout: float = 60.0

    def needs(self) -> dict:
        return {
            "tools": bool(self.tools),
            "vision": any(m.has_image() for m in self.messages),
            "structured": self.json_schema is not None,
        }


@dataclass
class Usage:
    input_tokens: Optional[int] = None
    output_tokens: Optional[int] = None
    # Part of input_tokens that the provider served from its prompt cache (a classification of input, never an addition).
    cached_input_tokens: Optional[int] = None


@dataclass
class Response:
    model: str
    text: str = ""
    tool_calls: tuple = ()
    finish_reason: str = "stop"  # stop | length | tool_calls | other
    usage: Usage = field(default_factory=Usage)
    provider: str = ""
    reasoning_summary: Optional[str] = None  # only when the provider supplies a summary; never raw reasoning


@dataclass
class StreamEvent:
    """kind: text | tool_call | usage | reasoning_summary | done. `done` carries finish_reason."""
    kind: str
    text: str = ""
    tool_call: Optional[ToolCall] = None
    usage: Optional[Usage] = None
    finish_reason: str = ""


@dataclass
class ModelInfo:
    """What a provider reports about a model. Unknown stays None."""
    model_id: str
    display_name: str = ""
    context_tokens: Optional[int] = None
    max_output_tokens: Optional[int] = None
    streaming: Optional[bool] = None
    tools: Optional[bool] = None
    vision: Optional[bool] = None
    structured: Optional[bool] = None
    # Further catalog facts the provider stated (description, pricing, modalities, ...). Keys are ModelRecord field names
    # (see registry.EXTRA_FIELDS); only what the provider actually said is present - an absent key means UNKNOWN.
    extra: Dict[str, Any] = field(default_factory=dict)
