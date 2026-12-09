"""Adapter for the Google Gemini API (generativelanguage.googleapis.com, v1beta generateContent).
Written from the public API description. Verified ONLY against a local mock server in this repository,
NOT against the real service (no network access was available when it was written)."""
from __future__ import annotations

import itertools
import json
import os
import re
import threading
import urllib.parse
from typing import Dict, Iterator, List, Optional, Tuple

from .. import http
from ..provider import Provider
from ..shape import as_dict, as_list
from ..types import (Cancellation, ErrorKind, Message, ModelInfo, ProviderError, Request, Response,
                     StreamEvent, ToolCall, Usage)

_MODEL_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$")
_FINISH = {"STOP": "stop", "MAX_TOKENS": "length"}
# Gemini accepts an OpenAPI-style subset for function parameters; anything else (additionalProperties, $schema,
# oneOf, ...) is rejected by the API, so it is removed instead of sent.
_SCHEMA_KEYS = {"type", "description", "properties", "items", "required", "enum", "format", "nullable",
                "minimum", "maximum", "minItems", "maxItems", "anyOf", "title"}
_ids = itertools.count(1)


def clean_schema(s):
    if isinstance(s, list):
        return [clean_schema(x) for x in s]
    if not isinstance(s, dict):
        return s
    out = {}
    for k, v in s.items():
        if k not in _SCHEMA_KEYS:
            continue
        if k == "properties" and isinstance(v, dict):
            out[k] = {pk: clean_schema(pv) for pk, pv in v.items()}
        else:
            out[k] = clean_schema(v)
    return out


class GeminiProvider(Provider):
    def __init__(self, name: str, base_url: str = "https://generativelanguage.googleapis.com", api_key_env: str = "",
                 local: bool = None):
        self.name = name
        self.base_url = base_url.rstrip("/")
        self.api_key_env = api_key_env  # NAME of the environment variable; the key is never stored or logged
        self._local = http.is_loopback(base_url) if local is None else local
        # Gemini tool calls carry no id and newer models need an opaque "thought signature" echoed back with the
        # function call. Both are kept here, keyed by the id we mint, for the lifetime of this process.
        self._calls: Dict[str, Tuple[str, Optional[str], str]] = {}
        self._lock = threading.Lock()

    @property
    def is_local(self) -> bool:
        return self._local

    def _key(self) -> str:
        return os.environ.get(self.api_key_env, "") if self.api_key_env else ""

    def _headers(self) -> dict:
        k = self._key()
        return {"x-goog-api-key": k} if k else {}  # header, never the URL, so it cannot end up in logs or errors

    def _model_path(self, model: str) -> str:
        if not _MODEL_ID.match(model or ""):
            raise ProviderError(ErrorKind.INVALID_REQUEST, "invalid model id", self.name)
        return f"{self.base_url}/v1beta/models/{urllib.parse.quote(model, safe='')}"

    # ---- request building
    def _remember(self, name: str, signature: Optional[str], provider_id: str = "") -> str:
        cid = f"gem_{next(_ids)}"
        with self._lock:
            self._calls[cid] = (name, signature, provider_id)
            if len(self._calls) > 2000:
                for k in list(self._calls)[:500]:
                    del self._calls[k]
        return cid

    def _name_of(self, call_id: str) -> str:
        with self._lock:
            hit = self._calls.get(call_id)
        return hit[0] if hit else ""

    def _provider_id(self, call_id: str) -> str:
        """The id Gemini itself gave the call (newer models do); it must be echoed in the matching response."""
        with self._lock:
            hit = self._calls.get(call_id)
        return hit[2] if hit else ""

    def _parts(self, m: Message) -> list:
        if isinstance(m.content, str):
            return [{"text": m.content}] if m.content else []
        parts = []
        for p in m.content:
            if p.kind == "text":
                parts.append({"text": p.text})
            elif p.kind == "image":
                parts.append({"inlineData": {"mimeType": p.media_type, "data": p.data_b64}})
        return parts

    def build_body(self, req: Request) -> dict:
        contents: list = []
        names: Dict[str, str] = {}
        pids: Dict[str, str] = {}
        for m in req.messages:
            if m.role == "assistant":
                parts = self._parts(m)
                for t in m.tool_calls:
                    names[t.id] = t.name
                    part = {"functionCall": {"name": t.name, "args": t.arguments}}
                    # The call carries its own continuation data (travels with the transcript, so it survives a restart, a
                    # resume and the cache below being emptied). The in-process cache is only the fallback for callers that
                    # do not pass it. A signature is never invented: a call without one is sent without one.
                    own = (t.meta or {}).get("gemini") if isinstance(t.meta, dict) else None
                    own = own if isinstance(own, dict) else {}
                    pid = str(own.get("id") or "") or self._provider_id(t.id)
                    if pid:
                        part["functionCall"]["id"] = pid
                    if pid:
                        pids[t.id] = pid
                    with self._lock:
                        sig = self._calls.get(t.id, ("", None, ""))[1]
                    sig = own.get("thought_signature") or sig
                    if sig:
                        part["thoughtSignature"] = sig
                    parts.append(part)
                if parts:
                    contents.append({"role": "model", "parts": parts})
            elif m.role == "tool":
                name = names.get(m.tool_call_id) or self._name_of(m.tool_call_id)
                if not name:
                    raise ProviderError(ErrorKind.INVALID_REQUEST, "tool result refers to an unknown tool call", self.name)
                part = {"functionResponse": {"name": name, "response": {"output": m.text()}}}
                pid = pids.get(m.tool_call_id) or self._provider_id(m.tool_call_id)
                if pid:
                    part["functionResponse"]["id"] = pid
                # Results of one assistant turn must arrive together in ONE user content.
                if contents and contents[-1]["role"] == "user" and all("functionResponse" in p for p in contents[-1]["parts"]):
                    contents[-1]["parts"].append(part)
                else:
                    contents.append({"role": "user", "parts": [part]})
            else:
                parts = self._parts(m)
                if parts:
                    contents.append({"role": "user", "parts": parts})
        gen: dict = {"maxOutputTokens": req.max_tokens}
        if req.temperature is not None:
            gen["temperature"] = req.temperature
        if req.stop:
            gen["stopSequences"] = list(req.stop)
        if req.json_schema is not None:
            gen["responseMimeType"] = "application/json"
            gen["responseSchema"] = clean_schema(req.json_schema)
        body: dict = {"contents": contents, "generationConfig": gen}
        if req.system:
            body["systemInstruction"] = {"parts": [{"text": req.system}]}
        if req.tools:
            body["tools"] = [{"functionDeclarations": [
                {"name": t.name, "description": t.description, **({"parameters": clean_schema(t.parameters)}
                                                                  if t.parameters.get("properties") else {})}
                for t in req.tools]}]
        return body

    # ---- response parsing
    def _check_blocked(self, obj: dict) -> None:
        fb = as_dict(obj.get("promptFeedback"), self.name, "promptFeedback")
        if fb.get("blockReason"):
            raise ProviderError(ErrorKind.INVALID_REQUEST, f"prompt blocked by the provider: {fb['blockReason']}", self.name)

    def _read_candidate(self, obj: dict) -> Tuple[str, list, str]:
        self._check_blocked(obj)
        cands = obj.get("candidates")
        if not isinstance(cands, list) or not cands:
            raise ProviderError(ErrorKind.BAD_RESPONSE, "response has no candidates", self.name)
        c = as_dict(cands[0], self.name, "candidate")
        texts: List[str] = []
        calls: List[ToolCall] = []
        for part in as_list(as_dict(c.get("content"), self.name, "candidate content").get("parts"), self.name, "parts"):
            if not isinstance(part, dict) or part.get("thought") is True:
                continue  # reasoning summaries are not part of the answer
            if "text" in part:
                texts.append(str(part["text"]))
            elif "functionCall" in part:
                fc = as_dict(part["functionCall"], self.name, "functionCall")
                args = fc.get("args") or {}
                if not isinstance(args, dict) or not isinstance(fc.get("name"), str) or not fc.get("name"):
                    raise ProviderError(ErrorKind.BAD_RESPONSE, "malformed function call", self.name)
                sig = part.get("thoughtSignature")
                gid = str(fc.get("id") or "")
                meta = {"gemini": {**({"thought_signature": sig} if sig else {}), **({"id": gid} if gid else {})}} if (sig or gid) else None
                calls.append(ToolCall(self._remember(str(fc["name"]), sig, gid), str(fc["name"]), args, meta))
        reason = c.get("finishReason") or ""
        if not isinstance(reason, str):
            reason = "OTHER"
        if reason in ("SAFETY", "BLOCKLIST", "PROHIBITED_CONTENT", "SPII", "RECITATION"):
            raise ProviderError(ErrorKind.INVALID_REQUEST, f"response blocked by the provider: {reason}", self.name)
        if reason in ("MALFORMED_FUNCTION_CALL", "UNEXPECTED_TOOL_CALL", "TOO_MANY_TOOL_CALLS", "MISSING_THOUGHT_SIGNATURE"):
            raise ProviderError(ErrorKind.BAD_RESPONSE, f"the model's tool call was rejected by the provider: {reason}", self.name)
        finish = "tool_calls" if calls else _FINISH.get(reason, "other" if reason else "stop")
        return "".join(texts), calls, finish

    @staticmethod
    def _usage(obj: dict) -> Usage:
        u = obj.get("usageMetadata")
        u = u if isinstance(u, dict) else {}

        def n(x):
            return x if isinstance(x, int) and not isinstance(x, bool) and x >= 0 else None
        return Usage(n(u.get("promptTokenCount")), n(u.get("candidatesTokenCount")), n(u.get("cachedContentTokenCount")))

    # ---- operations
    def generate(self, req: Request, cancel: Cancellation = None) -> Response:
        obj = http.request_json("POST", f"{self._model_path(req.model)}:generateContent", self._headers(),
                                self.build_body(req), req.timeout, self.name, (self._key(),), cancel)
        obj = as_dict(obj, self.name, "response")
        text, calls, finish = self._read_candidate(obj)
        return Response(model=str(obj.get("modelVersion") or req.model), text=text, tool_calls=tuple(calls),
                        finish_reason=finish, usage=self._usage(obj), provider=self.name)

    def stream(self, req: Request, cancel: Cancellation = None) -> Iterator[StreamEvent]:
        url = f"{self._model_path(req.model)}:streamGenerateContent?alt=sse"
        finish = ""
        usage: Optional[Usage] = None
        saw_call = False
        for _ev, data in http.stream_sse(url, self._headers(), self.build_body(req), req.timeout, self.name,
                                         (self._key(),), cancel):
            try:
                chunk = json.loads(data)
            except ValueError:
                raise ProviderError(ErrorKind.BAD_RESPONSE, "stream chunk is not valid JSON", self.name) from None
            if not isinstance(chunk, dict):
                raise ProviderError(ErrorKind.BAD_RESPONSE, "stream chunk is not an object", self.name)
            if chunk.get("error"):
                raise ProviderError(ErrorKind.SERVER, "provider reported an error inside the stream", self.name)
            self._check_blocked(chunk)
            if chunk.get("usageMetadata"):
                usage = self._usage(chunk)
            if not chunk.get("candidates"):
                continue
            text, calls, fin = self._read_candidate(chunk)
            if text:
                yield StreamEvent("text", text=text)
            for c in calls:
                saw_call = True
                yield StreamEvent("tool_call", tool_call=c)
            if (as_dict(chunk["candidates"][0], self.name, "candidate").get("finishReason") or ""):
                finish = fin
        if usage is not None:
            yield StreamEvent("usage", usage=usage)
        if not finish:
            raise ProviderError(ErrorKind.BAD_RESPONSE, "stream ended without a finish reason", self.name)
        yield StreamEvent("done", finish_reason="tool_calls" if saw_call else finish)

    @staticmethod
    def _extra(m: dict) -> dict:
        x: dict = {"developer": "Google", "execution": "cloud"}
        if isinstance(m.get("description"), str) and m["description"]:
            x["description"] = m["description"][:600]
        if isinstance(m.get("thinking"), bool):
            x["reasoning"] = m["thinking"]
        if isinstance(m.get("inputTokenLimit"), int) and not isinstance(m.get("inputTokenLimit"), bool):
            x["max_input_tokens"] = m["inputTokenLimit"]
        return x

    def list_models(self) -> List[ModelInfo]:
        out: List[ModelInfo] = []
        token = ""
        for _ in range(10):  # bounded paging
            q = "?pageSize=1000" + (f"&pageToken={urllib.parse.quote(token)}" if token else "")
            obj = http.request_json("GET", f"{self.base_url}/v1beta/models{q}", self._headers(), None, 30.0, self.name,
                                    (self._key(),))
            models = obj.get("models")
            if not isinstance(models, list):
                raise ProviderError(ErrorKind.BAD_RESPONSE, "model list has no models array", self.name)
            for m in models:
                if not isinstance(m, dict) or "generateContent" not in (m.get("supportedGenerationMethods") or []):
                    continue
                mid = str(m.get("name", "")).removeprefix("models/")
                if mid:
                    out.append(ModelInfo(model_id=mid, display_name=str(m.get("displayName") or ""),
                                         context_tokens=m.get("inputTokenLimit"), max_output_tokens=m.get("outputTokenLimit"),
                                         streaming=True, extra=self._extra(m)))
            token = obj.get("nextPageToken") or ""
            if not token:
                break
        return out

    def check_connection(self) -> bool:
        self.list_models()
        return True
