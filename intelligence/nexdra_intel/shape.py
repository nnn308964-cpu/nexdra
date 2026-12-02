"""Validation of data that arrives from outside (provider replies). Adapters use these instead of trusting a field's
type: a wrong type becomes a structured, recoverable BAD_RESPONSE, never a TypeError/AttributeError in the middle of the
agent loop (the v0.6.6 `str + int` crash)."""
from __future__ import annotations

from .types import ErrorKind, ProviderError


def bad(provider: str, what: str) -> ProviderError:
    return ProviderError(ErrorKind.BAD_RESPONSE, what, provider)


def text_of(v, provider: str, where: str) -> str:
    """Reply text is a string, null, or a list of {type:text,text} parts. Anything else is a malformed response."""
    if v is None:
        return ""
    if isinstance(v, str):
        return v
    if isinstance(v, list):
        out = []
        for p in v:
            if isinstance(p, str):
                out.append(p)
            elif isinstance(p, dict) and isinstance(p.get("text"), str):
                out.append(p["text"])
            else:
                raise bad(provider, f"{where} has a content part of an unexpected type")
        return "".join(out)
    raise bad(provider, f"{where} is {type(v).__name__}, expected text")


def args_of(v, provider: str):
    """Tool-call arguments arrive as a JSON string (the OpenAI shape), but some gateways send an already-parsed
    object or nothing. Returns (kind, value): ("text", str) or ("object", dict). Never concatenates blindly."""
    if v is None:
        return "text", ""
    if isinstance(v, str):
        return "text", v
    if isinstance(v, dict):
        return "object", v
    raise bad(provider, f"tool call arguments are {type(v).__name__}, expected a JSON string or object")


def as_dict(v, provider: str, what: str) -> dict:
    if v is None:
        return {}
    if not isinstance(v, dict):
        raise bad(provider, f"{what} is {type(v).__name__}, expected an object")
    return v


def as_list(v, provider: str, what: str) -> list:
    if v is None:
        return []
    if not isinstance(v, list):
        raise bad(provider, f"{what} is {type(v).__name__}, expected a list")
    return v
