"""Universal tool calling: tools work with every model, not only those with a native tool API.

`PromptedToolProvider` wraps any adapter. When the model has native tool calling it passes the request through
untouched. When it does not (capability False), or is not known to (None) and the native attempt is refused, the
tools are described to the model in the system prompt and it is asked to answer with one JSON object
`{"tool_calls": [{"name": ..., "arguments": {...}}]}`. The reply is parsed back into ordinary ToolCall objects, so the
agent loop cannot tell the difference. Nothing the model writes is trusted: names must match a tool that was offered,
arguments must be a JSON object that satisfies the tool's required fields and basic types, and anything else is
treated as plain text (never as a call). Replies are buffered, because a prompted call cannot be recognised until the
whole reply is in; the plain-text part is still passed to `on_text`.
"""
from __future__ import annotations

import json
from typing import Callable, Dict, List, Optional, Tuple

from .provider import Provider
from .types import (Cancellation, ErrorKind, Message, ProviderError, Request, Response, ToolCall, ToolDef)

_TYPES = {"string": str, "number": (int, float), "integer": int, "boolean": bool, "array": list, "object": dict}
MAX_CALLS = 8


def render_tools_prompt(tools: Tuple[ToolDef, ...]) -> str:
    lines = [
        "You can use tools. To use one or more, reply with ONLY a JSON object, no other text:",
        '{"tool_calls": [{"name": "<tool name>", "arguments": {<arguments>}}]}',
        "If you do not need a tool, reply normally in plain text. Use only the tools listed. Tools:",
    ]
    for t in tools:
        lines.append(f"- {t.name}: {t.description}")
        lines.append(f"  parameters (JSON Schema): {json.dumps(t.parameters, separators=(',', ':'))}")
    return "\n".join(lines)


def _objects(text: str) -> List[Tuple[int, int, object]]:
    """Every top-level JSON object in `text`, as (start, end, value). Strings and escapes are respected."""
    found = []
    i = 0
    while i < len(text):
        if text[i] != "{":
            i += 1
            continue
        depth, j, in_str, esc = 0, i, False, False
        while j < len(text):
            c = text[j]
            if in_str:
                if esc:
                    esc = False
                elif c == "\\":
                    esc = True
                elif c == '"':
                    in_str = False
            elif c == '"':
                in_str = True
            elif c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    break
            j += 1
        if depth == 0 and j < len(text):
            try:
                found.append((i, j + 1, json.loads(text[i:j + 1])))
                i = j + 1
                continue
            except ValueError:
                pass
        i += 1
    return found


def _check_args(tool: ToolDef, args: object) -> Optional[str]:
    if not isinstance(args, dict):
        return "arguments must be an object"
    schema = tool.parameters or {}
    for req in schema.get("required", []) or []:
        if req not in args:
            return f"missing required argument '{req}'"
    for k, spec in (schema.get("properties") or {}).items():
        if k in args and isinstance(spec, dict) and spec.get("type") in _TYPES:
            want = _TYPES[spec["type"]]
            v = args[k]
            if isinstance(v, bool) and spec["type"] in ("number", "integer"):
                return f"argument '{k}' must be {spec['type']}"
            if not isinstance(v, want):
                return f"argument '{k}' must be {spec['type']}"
    return None


def extract_tool_calls(text: str, tools: Tuple[ToolDef, ...], id_prefix: str = "call_") -> Tuple[str, Tuple[ToolCall, ...], List[str]]:
    """Returns (remaining text, valid calls, reasons something was rejected)."""
    by_name: Dict[str, ToolDef] = {t.name: t for t in tools}
    calls: List[ToolCall] = []
    problems: List[str] = []
    cut: List[Tuple[int, int]] = []
    for start, end, obj in _objects(text):
        if not isinstance(obj, dict) or "tool_calls" not in obj:
            continue
        items = obj["tool_calls"]
        if not isinstance(items, list):
            problems.append("tool_calls is not a list")
            continue
        ok_here = False
        for it in items[:MAX_CALLS]:
            name = it.get("name") if isinstance(it, dict) else None
            if name not in by_name:
                problems.append(f"unknown tool {name!r}")
                continue
            bad = _check_args(by_name[name], it.get("arguments", {}))
            if bad:
                problems.append(f"{name}: {bad}")
                continue
            calls.append(ToolCall(id=f"{id_prefix}{len(calls) + 1}", name=name, arguments=it.get("arguments", {})))
            ok_here = True
        if ok_here:
            cut.append((start, end))
        if len(items) > MAX_CALLS:
            problems.append(f"more than {MAX_CALLS} calls; the rest were dropped")
    rest = text
    for s, e in reversed(cut):
        rest = rest[:s] + rest[e:]
    for fence in ("```json", "```JSON", "```"):
        rest = rest.replace(fence, "")
    return rest.strip(), tuple(calls), problems


def flatten_messages(messages: Tuple[Message, ...]) -> Tuple[Message, ...]:
    """Tool traffic as plain text, for a model whose API has no tool messages."""
    out: List[Message] = []
    for m in messages:
        if m.role == "assistant" and m.tool_calls:
            payload = json.dumps({"tool_calls": [{"name": c.name, "arguments": c.arguments} for c in m.tool_calls]})
            out.append(Message("assistant", (m.text() + "\n" if m.text() else "") + payload))
        elif m.role == "tool":
            out.append(Message("user", f"Result of tool call {m.tool_call_id}:\n{m.text()}"))
        else:
            out.append(m)
    return tuple(out)


class PromptedToolProvider(Provider):
    def __init__(self, inner: Provider, native_tools: Callable[[str], Optional[bool]] = lambda model: None):
        self.inner = inner
        self.name = inner.name
        self._native = native_tools
        self._refused: Dict[str, bool] = {}

    # attribute access falls through to the wrapped adapter (list_models, base_url, ...)
    def __getattr__(self, item):
        return getattr(self.inner, item)

    def _mode(self, model: str) -> str:
        if self._refused.get(model):
            return "prompted"
        n = self._native(model)
        return "native" if n is True else "prompted" if n is False else "try-native"

    def stream(self, req: Request, cancel: Cancellation = None):
        if not req.tools or self._mode(req.model) == "native":
            return self.inner.stream(req, cancel)
        raise ProviderError(ErrorKind.UNSUPPORTED, "prompted tool calls are buffered", self.name)

    def generate(self, req: Request, cancel: Cancellation = None) -> Response:
        if not req.tools:
            return self.inner.generate(req, cancel)
        mode = self._mode(req.model)
        if mode in ("native", "try-native"):
            try:
                return self.inner.generate(req, cancel)
            except ProviderError as e:
                if mode == "native" or e.kind not in (ErrorKind.UNSUPPORTED, ErrorKind.INVALID_REQUEST):
                    raise
                self._refused[req.model] = True  # the model refused tools: remembered, not retried every turn
        return self._prompted(req, cancel)

    def _prompted(self, req: Request, cancel: Optional[Cancellation]) -> Response:
        system = (req.system + "\n\n" if req.system else "") + render_tools_prompt(req.tools)
        plain = Request(model=req.model, messages=flatten_messages(req.messages), system=system, tools=(), max_tokens=req.max_tokens,
                        temperature=req.temperature, stop=req.stop, json_schema=None, timeout=req.timeout)
        r = self.inner.generate(plain, cancel)
        rest, calls, _problems = extract_tool_calls(r.text, req.tools)
        if calls:
            return Response(model=r.model, text=rest, tool_calls=calls, finish_reason="tool_calls", usage=r.usage, provider=r.provider)
        return r


import weakref

_WRAPPERS: "weakref.WeakKeyDictionary[Provider, PromptedToolProvider]" = weakref.WeakKeyDictionary()


def wrap_for(provider: Provider, rec) -> Provider:
    """The (cached) universal-tools wrapper of `provider`. The cache keeps what a model refused across turns; the
    capability lookup is refreshed from the model record on every call."""
    if isinstance(provider, PromptedToolProvider):
        w = provider
    else:
        w = _WRAPPERS.get(provider)
        if w is None:
            w = _WRAPPERS[provider] = PromptedToolProvider(provider)
    w._native = lambda model, _r=rec: _r.tools if _r.model_id == model else None
    return w
