"""Adapter for OpenAI-compatible chat APIs (OpenAI, Qwen-compatible gateways, Ollama /v1, local servers).
Verified only against a local mock server in this repository, NOT against a real provider."""
from __future__ import annotations

import json
import os
from typing import Iterator, List

from .. import http
from ..jsonrepair import repair_json_object
from ..provider import Provider
from ..shape import args_of as _args_of, as_dict as _as_dict, as_list as _as_list, bad as _bad, text_of as _text_of
from ..types import (Cancellation, ErrorKind, Message, ModelInfo, ProviderError, Request, Response,
                     StreamEvent, ToolCall, Usage)

_FINISH = {"stop": "stop", "length": "length", "tool_calls": "tool_calls", "function_call": "tool_calls"}


class OpenAICompatProvider(Provider):
    def __init__(self, name: str, base_url: str, api_key_env: str = "", local: bool = None):
        self.name = name
        self.base_url = base_url.rstrip("/")
        self.api_key_env = api_key_env  # name of the environment variable; the key itself is never stored
        self._dropped: set = set()  # optional request fields this endpoint refused (see _rejected_field)
        self._local = http.is_loopback(base_url) if local is None else local

    @property
    def is_local(self) -> bool:
        return self._local

    def _key(self) -> str:
        return os.environ.get(self.api_key_env, "") if self.api_key_env else ""

    def _headers(self) -> dict:
        k = self._key()
        return {"Authorization": f"Bearer {k}"} if k else {}

    # ---- request building
    @staticmethod
    def _content(m: Message):
        if isinstance(m.content, str):
            return m.content
        parts = []
        for p in m.content:
            if p.kind == "text":
                parts.append({"type": "text", "text": p.text})
            elif p.kind == "image":
                parts.append({"type": "image_url", "image_url": {"url": f"data:{p.media_type};base64,{p.data_b64}"}})
        return parts

    def build_body(self, req: Request, stream: bool) -> dict:
        msgs = []
        if req.system:
            msgs.append({"role": "system", "content": req.system})
        for m in req.messages:
            if m.role == "tool":
                msgs.append({"role": "tool", "tool_call_id": m.tool_call_id, "content": m.text()})
            elif m.role == "assistant" and m.tool_calls:
                msgs.append({"role": "assistant", "content": m.text() or None, "tool_calls": [
                    {"id": t.id, "type": "function", "function": {"name": t.name, "arguments": json.dumps(t.arguments)}}
                    for t in m.tool_calls]})
            else:
                msgs.append({"role": m.role, "content": self._content(m)})
        body = {"model": req.model, "messages": msgs, "max_tokens": req.max_tokens}
        if req.temperature is not None and "temperature" not in self._dropped:
            body["temperature"] = req.temperature
        if req.stop and "stop" not in self._dropped:
            body["stop"] = list(req.stop)
        if req.tools:
            body["tools"] = [{"type": "function", "function": {"name": t.name, "description": t.description,
                                                                "parameters": t.parameters}} for t in req.tools]
        if req.json_schema is not None and "response_format" not in self._dropped:
            body["response_format"] = {"type": "json_schema",
                                       "json_schema": {"name": "response", "schema": req.json_schema, "strict": True}}
        if stream:
            body["stream"] = True
            if "stream_options" not in self._dropped:
                body["stream_options"] = {"include_usage": True}
        return body

    def _tool_call(self, raw: dict) -> ToolCall:
        raw = _as_dict(raw, self.name, "tool call")
        fn = _as_dict(raw.get("function"), self.name, "tool call function")
        kind, val = _args_of(fn.get("arguments"), self.name)
        if kind == "object":
            args = val
        else:
            try:
                args = json.loads(val or "{}")
            except ValueError:
                # A weaker model's punctuation slip (trailing comma, quotes, cut-off brace) is repaired; the values are
                # never changed. Text that cannot be read as an object is still reported as a bad response.
                args = repair_json_object(val)
                if args is None:
                    raise ProviderError(ErrorKind.BAD_RESPONSE, "tool call arguments are not valid JSON", self.name) from None
        name = fn.get("name")
        if not isinstance(args, dict) or not isinstance(name, str) or not name:
            raise ProviderError(ErrorKind.BAD_RESPONSE, "malformed tool call", self.name)
        tid = raw.get("id")
        return ToolCall(tid if isinstance(tid, str) else (str(tid) if isinstance(tid, int) and not isinstance(tid, bool) else ""), name, args)

    @staticmethod
    def _usage(u) -> Usage:
        u = u if isinstance(u, dict) else {}

        def n(x):
            return x if isinstance(x, int) and not isinstance(x, bool) and x >= 0 else None
        det = u.get("prompt_tokens_details")
        cached = n(det.get("cached_tokens")) if isinstance(det, dict) else None
        return Usage(n(u.get("prompt_tokens")), n(u.get("completion_tokens")), cached)

    def _embedded_error(self, obj) -> None:
        """Some gateways (OpenRouter, proxies) report a failure INSIDE a 200 response or mid-stream:
        {"error": {"code": 429, "message": "..."}} or a choice whose finish_reason is "error". Raise it as a normal
        ProviderError, classified like the matching HTTP status. Never includes the key."""
        if not isinstance(obj, dict):
            return
        err = obj.get("error")
        if err is None:
            for ch in obj.get("choices") or []:
                if isinstance(ch, dict) and ch.get("finish_reason") == "error":
                    err = ch.get("error") or {"message": "the provider ended the reply with an error"}
                    break
        if err is None:
            return
        code, msg = None, ""
        if isinstance(err, dict):
            c = err.get("code")
            code = c if isinstance(c, int) and not isinstance(c, bool) else (int(c) if isinstance(c, str) and c.isdigit() else None)
            msg = str(err.get("message") or "")
        else:
            msg = str(err)
        text = msg or "provider reported an error"
        for secret in (self._key(),):
            if secret:
                text = text.replace(secret, "[redacted]")
        if code is None:
            low = text.lower()
            kind = ErrorKind.RATE_LIMIT if "rate limit" in low else ErrorKind.AUTH if ("api key" in low or "unauthorized" in low) else ErrorKind.SERVER
        else:
            kind = http.classify_status(code, text)
        raise ProviderError(kind, f"provider error in response body: {text[:300]}", self.name, code)

    # ---- operations
    OPTIONAL_FIELDS = ("stream_options", "response_format", "temperature", "stop")

    def _rejected_field(self, e: ProviderError) -> str:
        """The optional field a 400/422 refusal names (many gateways and small models reject `stream_options`,
        `response_format` and the like), or "" when the refusal is about something else."""
        if e.kind != ErrorKind.INVALID_REQUEST:
            return ""
        low = e.message.lower()
        for f in self.OPTIONAL_FIELDS:
            if f in low and f not in self._dropped:
                return f
        return ""

    def generate(self, req: Request, cancel: Cancellation = None) -> Response:
        for _ in range(len(self.OPTIONAL_FIELDS) + 1):
            try:
                return self._generate_once(req, cancel)
            except ProviderError as e:
                field = self._rejected_field(e)
                if not field:
                    raise
                self._dropped.add(field)  # remembered: this endpoint does not take it, so later requests leave it out
        return self._generate_once(req, cancel)

    def stream(self, req: Request, cancel: Cancellation = None) -> Iterator[StreamEvent]:
        for _ in range(len(self.OPTIONAL_FIELDS) + 1):
            started = False
            try:
                for ev in self._stream_once(req, cancel):
                    started = True
                    yield ev
                return
            except ProviderError as e:
                field = "" if started else self._rejected_field(e)
                if not field:
                    raise
                self._dropped.add(field)
        yield from self._stream_once(req, cancel)

    def _generate_once(self, req: Request, cancel: Cancellation = None) -> Response:
        obj = http.request_json("POST", f"{self.base_url}/chat/completions", self._headers(),
                                self.build_body(req, False), req.timeout, self.name, (self._key(),), cancel)
        self._embedded_error(obj)
        if not isinstance(obj, dict):
            raise _bad(self.name, "response is not a JSON object")
        try:
            choice = obj["choices"][0]
            msg = choice["message"]
        except (KeyError, IndexError, TypeError):
            raise ProviderError(ErrorKind.BAD_RESPONSE, "response has no choices", self.name) from None
        if not isinstance(choice, dict) or not isinstance(msg, dict):
            raise _bad(self.name, "response choice is malformed")
        calls = tuple(self._tool_call(t) for t in _as_list(msg.get("tool_calls"), self.name, "tool_calls"))
        fr = choice.get("finish_reason")
        finish = _FINISH.get(fr, "other") if isinstance(fr, str) else ("stop" if fr is None else "other")
        if calls:
            finish = "tool_calls"
        model = obj.get("model")
        return Response(model=model if isinstance(model, str) and model else req.model,
                        text=_text_of(msg.get("content"), self.name, "reply content"), tool_calls=calls,
                        finish_reason=finish, usage=self._usage(obj.get("usage")), provider=self.name)

    def _stream_once(self, req: Request, cancel: Cancellation = None) -> Iterator[StreamEvent]:
        partial = {}  # index -> {"id","name","args"}
        finish = ""
        complete = False  # saw [DONE] or a finish_reason: a stream that just stops (a dropped connection) is not complete
        for _event, data in http.stream_sse(f"{self.base_url}/chat/completions", self._headers(),
                                            self.build_body(req, True), req.timeout, self.name,
                                            (self._key(),), cancel):
            if data.strip() == "[DONE]":
                complete = True
                break
            try:
                chunk = json.loads(data)
            except ValueError:
                raise ProviderError(ErrorKind.BAD_RESPONSE, "stream chunk is not valid JSON", self.name) from None
            if not isinstance(chunk, dict):
                raise _bad(self.name, "stream chunk is not a JSON object")
            self._embedded_error(chunk)
            if chunk.get("usage"):
                yield StreamEvent("usage", usage=self._usage(chunk["usage"]))
            for choice in _as_list(chunk.get("choices"), self.name, "choices"):
                choice = _as_dict(choice, self.name, "stream choice")
                delta = _as_dict(choice.get("delta"), self.name, "stream delta")
                piece = _text_of(delta.get("content"), self.name, "stream content")
                if piece:
                    yield StreamEvent("text", text=piece)
                for pos, t in enumerate(_as_list(delta.get("tool_calls"), self.name, "tool_calls")):
                    t = _as_dict(t, self.name, "tool call")
                    ix = t.get("index")
                    if isinstance(ix, str) and ix.isdigit():
                        ix = int(ix)
                    if not isinstance(ix, int) or isinstance(ix, bool):
                        ix = pos  # missing or unusable index: position within this delta
                    slot = partial.setdefault(ix, {"id": "", "name": "", "args": [], "obj": None})
                    tid = t.get("id")
                    if isinstance(tid, (str, int)) and not isinstance(tid, bool) and tid != "":
                        slot["id"] = str(tid)
                    fn = _as_dict(t.get("function"), self.name, "tool call function")
                    if isinstance(fn.get("name"), str) and fn["name"]:
                        slot["name"] = fn["name"]
                    elif fn.get("name") is not None and not isinstance(fn.get("name"), str):
                        raise _bad(self.name, "tool call name is not text")
                    kind, val = _args_of(fn.get("arguments"), self.name)
                    if kind == "object":
                        slot["obj"] = val
                    else:
                        slot["args"].append(val)
                fr = choice.get("finish_reason")
                if fr:
                    finish = _FINISH.get(fr, "other") if isinstance(fr, str) else "other"
                    complete = True
        if not complete:
            raise ProviderError(ErrorKind.CONNECTION, "the stream ended before the reply was complete (connection dropped?)", self.name)
        for idx in sorted(partial):
            s = partial[idx]
            yield StreamEvent("tool_call", tool_call=self._tool_call(
                {"id": s["id"], "function": {"name": s["name"],
                                             "arguments": s["obj"] if s["obj"] is not None and not "".join(s["args"]).strip() else "".join(s["args"])}}))
            finish = "tool_calls"
        yield StreamEvent("done", finish_reason=finish or "stop")

    def list_models(self) -> List[ModelInfo]:
        obj = http.request_json("GET", f"{self.base_url}/models", self._headers(), None, 30.0, self.name, (self._key(),), list_ok=True)
        # The OpenAI shape is {"data": [...]}; other servers use {"models": [...]} or a bare array, and name the id
        # "id", "model" or "name". Each is accepted so a working endpoint is not reported as having no models.
        data = obj.get("data")
        if not isinstance(data, list):
            data = obj.get("models")
        if not isinstance(data, list):
            raise ProviderError(ErrorKind.BAD_RESPONSE, "model list has no data array", self.name)
        out = []
        for m in data:
            if isinstance(m, str) and m:
                m = {"id": m}
            if not isinstance(m, dict):
                continue
            ident = m.get("id") or m.get("model") or m.get("name")
            if not ident:
                continue
            m = {**m, "id": ident}
            x: dict = {}
            if isinstance(m.get("created"), int) and not isinstance(m.get("created"), bool) and m["created"] > 0:
                x["created"] = float(m["created"])
            if isinstance(m.get("owned_by"), str) and m["owned_by"] and m["owned_by"] not in ("system", "organization", "user"):
                x["developer"] = m["owned_by"]  # the endpoint's own `owned_by`; recorded as derived
            out.append(ModelInfo(model_id=str(m["id"]), extra=x))
        return out

    def check_connection(self) -> bool:
        self.list_models()
        return True
