"""Adapter for the Anthropic Messages API. Verified only against a local mock server in this
repository, NOT against the real service."""
from __future__ import annotations

import json
import os
import urllib.parse
from typing import Iterator, List

from .. import http
from ..provider import Provider
from ..shape import as_dict, text_of
from ..types import (Cancellation, ErrorKind, Message, ModelInfo, ProviderError, Request, Response,
                     StreamEvent, ToolCall, Usage)

_STOP = {"end_turn": "stop", "stop_sequence": "stop", "max_tokens": "length", "tool_use": "tool_calls"}
API_VERSION = "2023-06-01"



def _usage(u: dict, out) -> Usage:
    """Anthropic reports `input_tokens` WITHOUT the prompt-cache parts. Nexdra's `input_tokens` is the whole prompt the model
    read, so cache reads and cache writes are added back, and the cache-read part is reported as `cached_input_tokens`."""
    def n(x):
        return x if isinstance(x, int) and not isinstance(x, bool) and x >= 0 else None
    base, read, write = n(u.get("input_tokens")), n(u.get("cache_read_input_tokens")), n(u.get("cache_creation_input_tokens"))
    total = None if base is None else base + (read or 0) + (write or 0)
    return Usage(total, n(out), read)

class AnthropicProvider(Provider):
    def __init__(self, name: str = "anthropic", base_url: str = "https://api.anthropic.com",
                 api_key_env: str = "ANTHROPIC_API_KEY", local: bool = None):
        self.name = name
        self.base_url = base_url.rstrip("/")
        self.api_key_env = api_key_env
        self._local = http.is_loopback(base_url) if local is None else local

    @property
    def is_local(self) -> bool:
        return self._local

    def _key(self) -> str:
        return os.environ.get(self.api_key_env, "") if self.api_key_env else ""

    def _headers(self) -> dict:
        h = {"anthropic-version": API_VERSION}
        if self._key():
            h["x-api-key"] = self._key()
        return h

    @staticmethod
    def _blocks(m: Message) -> list:
        if isinstance(m.content, str):
            return [{"type": "text", "text": m.content}] if m.content else []
        out = []
        for p in m.content:
            if p.kind == "text":
                out.append({"type": "text", "text": p.text})
            elif p.kind == "image":
                out.append({"type": "image", "source": {"type": "base64", "media_type": p.media_type, "data": p.data_b64}})
        return out

    def build_body(self, req: Request, stream: bool) -> dict:
        if req.json_schema is not None:
            raise ProviderError(ErrorKind.UNSUPPORTED,
                                "structured (JSON schema) responses are not implemented for this adapter", self.name)
        msgs: list = []
        for m in req.messages:
            if m.role == "tool":
                block = {"type": "tool_result", "tool_use_id": m.tool_call_id, "content": m.text()}
                if msgs and msgs[-1]["role"] == "user" and all(b.get("type") == "tool_result" for b in msgs[-1]["content"]):
                    msgs[-1]["content"].append(block)  # consecutive tool results share one user message
                else:
                    msgs.append({"role": "user", "content": [block]})
            elif m.role == "assistant":
                blocks = self._blocks(m) + [{"type": "tool_use", "id": t.id, "name": t.name, "input": t.arguments}
                                            for t in m.tool_calls]
                msgs.append({"role": "assistant", "content": blocks})
            else:
                msgs.append({"role": "user", "content": self._blocks(m)})
        body = {"model": req.model, "max_tokens": req.max_tokens, "messages": msgs}
        if req.system:
            body["system"] = req.system
        if req.temperature is not None:
            body["temperature"] = req.temperature
        if req.stop:
            body["stop_sequences"] = list(req.stop)
        if req.tools:
            body["tools"] = [{"name": t.name, "description": t.description, "input_schema": t.parameters}
                             for t in req.tools]
        if stream:
            body["stream"] = True
        return body

    def generate(self, req: Request, cancel: Cancellation = None) -> Response:
        obj = http.request_json("POST", f"{self.base_url}/v1/messages", self._headers(),
                                self.build_body(req, False), req.timeout, self.name, (self._key(),), cancel)
        blocks = obj.get("content")
        if not isinstance(blocks, list):
            raise ProviderError(ErrorKind.BAD_RESPONSE, "response has no content array", self.name)
        text, calls = "", []
        for b in blocks:
            if not isinstance(b, dict):
                continue
            if b.get("type") == "text":
                text += text_of(b.get("text"), self.name, "text block")
            elif b.get("type") == "tool_use":
                if not isinstance(b.get("input"), dict) or not b.get("name"):
                    raise ProviderError(ErrorKind.BAD_RESPONSE, "malformed tool_use block", self.name)
                calls.append(ToolCall(str(b.get("id") or ""), str(b["name"]), b["input"]))
        u = obj.get("usage") if isinstance(obj.get("usage"), dict) else {}
        sr = obj.get("stop_reason") or "end_turn"
        finish = "tool_calls" if calls else (_STOP.get(sr, "other") if isinstance(sr, str) else "other")
        return Response(model=str(obj.get("model") or req.model), text=text, tool_calls=tuple(calls),
                        finish_reason=finish, usage=_usage(u, u.get("output_tokens")),
                        provider=self.name)

    def stream(self, req: Request, cancel: Cancellation = None) -> Iterator[StreamEvent]:
        tools = {}  # block index -> {"id","name","json"}
        usage = Usage()
        finish = "stop"
        complete = False  # message_stop arrived; a stream that just stops is a dropped connection
        for event, data in http.stream_sse(f"{self.base_url}/v1/messages", self._headers(),
                                           self.build_body(req, True), req.timeout, self.name,
                                           (self._key(),), cancel):
            try:
                d = json.loads(data)
            except ValueError:
                raise ProviderError(ErrorKind.BAD_RESPONSE, "stream event is not valid JSON", self.name) from None
            d = as_dict(d, self.name, "stream event")
            t = d.get("type") or event
            idx = d.get("index", 0)
            if not isinstance(idx, int) or isinstance(idx, bool):
                idx = 0
            if t == "message_start":
                u = as_dict(as_dict(d.get("message"), self.name, "message").get("usage"), self.name, "usage")
                _u = _usage(u, None)
                usage.input_tokens, usage.cached_input_tokens = _u.input_tokens, _u.cached_input_tokens
            elif t == "content_block_start":
                b = as_dict(d.get("content_block"), self.name, "content block")
                if b.get("type") == "tool_use":
                    tools[idx] = {"id": text_of(b.get("id"), self.name, "tool id"), "name": text_of(b.get("name"), self.name, "tool name"), "json": ""}
            elif t == "content_block_delta":
                delta = as_dict(d.get("delta"), self.name, "delta")
                if delta.get("type") == "text_delta":
                    piece = text_of(delta.get("text"), self.name, "text delta")
                    if piece:
                        yield StreamEvent("text", text=piece)
                elif delta.get("type") == "input_json_delta":
                    slot = tools.get(idx)
                    if slot is not None:
                        slot["json"] += text_of(delta.get("partial_json"), self.name, "tool input delta")
            elif t == "message_delta":
                sr = as_dict(d.get("delta"), self.name, "delta").get("stop_reason") or "end_turn"
                finish = _STOP.get(sr, "other") if isinstance(sr, str) else "other"
                ot = as_dict(d.get("usage"), self.name, "usage").get("output_tokens", usage.output_tokens)
                usage.output_tokens = ot if isinstance(ot, int) and not isinstance(ot, bool) else usage.output_tokens
            elif t == "message_stop":
                complete = True
            elif t == "error":
                msg = as_dict(d.get("error"), self.name, "error").get("message", "stream error")
                raise ProviderError(ErrorKind.SERVER, http._scrub(str(msg), (self._key(),)), self.name)
        if not complete:
            raise ProviderError(ErrorKind.CONNECTION, "the stream ended before the reply was complete (connection dropped?)", self.name)
        for idx in sorted(tools):
            s = tools[idx]
            try:
                args = json.loads(s["json"] or "{}")
            except ValueError:
                raise ProviderError(ErrorKind.BAD_RESPONSE, "tool input is not valid JSON", self.name) from None
            if not isinstance(args, dict):
                raise ProviderError(ErrorKind.BAD_RESPONSE, "tool input is not an object", self.name)
            yield StreamEvent("tool_call", tool_call=ToolCall(s["id"], s["name"], args))
            finish = "tool_calls"
        yield StreamEvent("usage", usage=usage)
        yield StreamEvent("done", finish_reason=finish)

    def list_models(self) -> List[ModelInfo]:
        # The endpoint pages (20 models by default): ask for the largest page and follow `after_id` while `has_more`.
        data: list = []
        after = ""
        for _ in range(20):
            q = "?limit=1000" + (f"&after_id={urllib.parse.quote(after)}" if after else "")
            obj = http.request_json("GET", f"{self.base_url}/v1/models{q}", self._headers(), None, 30.0, self.name, (self._key(),))
            page = obj.get("data")
            if not isinstance(page, list):
                raise ProviderError(ErrorKind.BAD_RESPONSE, "model list has no data array", self.name)
            data.extend(page)
            after = str(obj.get("last_id") or "")
            if not obj.get("has_more") or not after:
                break
        out = []
        for m in data:
            if not isinstance(m, dict) or not m.get("id"):
                continue

            def n(k):
                v = m.get(k)
                return v if isinstance(v, int) and not isinstance(v, bool) and v > 0 else None
            x: dict = {"developer": "Anthropic", "execution": "cloud"}
            if n("max_input_tokens"):
                x["max_input_tokens"] = n("max_input_tokens")
            out.append(ModelInfo(model_id=str(m["id"]), display_name=str(m.get("display_name") or ""),
                                 context_tokens=n("max_input_tokens"), max_output_tokens=n("max_tokens"), extra=x))
        return out

    def check_connection(self) -> bool:
        self.list_models()
        return True
