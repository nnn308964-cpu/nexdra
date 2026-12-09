"""JSON-facing service used by the module entry point. All inputs are validated; nothing here
decides permissions (that stays in the Rust kernel)."""
from __future__ import annotations

import json
import os
import time
from dataclasses import asdict
from typing import Callable, Dict, Optional

from .discovery import Discovery
from .prompts import PromptError, PromptManager
from . import http
from .provider import Provider
from .providers.anthropic import AnthropicProvider
from .providers.gemini import GeminiProvider
from .providers.openrouter import OpenRouterProvider
from .providers.cloudflare import CloudflareProvider, account_of
from .providers.openai_compat import OpenAICompatProvider
from .providers.scripted import ScriptedProvider
from .benchmark import BenchStore
from .modelintel import IntelError, ModelIntel
from .registry import ModelRegistry
from .router import FailureReport, ModelRouter, Requirements, run_with_fallback
from .types import (ContentPart, Message, ProviderError, Request, Response, ToolCall, ToolDef, Usage)

MAX_RESULT_BYTES = 900_000  # protocol lines are limited to 1 MiB; bulk transfer is not wired for modules yet
PROVIDER_TYPES = {"openai_compat": OpenAICompatProvider, "anthropic": AnthropicProvider, "gemini": GeminiProvider,
                  "openrouter": OpenRouterProvider, "cloudflare": CloudflareProvider}


class ServiceError(Exception):
    pass


def load_providers(path: str) -> Dict[str, Provider]:
    """config/providers.json: [{"name","type","base_url","api_key_env","local"?}]. Keys are read from
    the environment variable NAMED here; a key written into the file is rejected."""
    with open(path, "r", encoding="utf-8") as f:
        items = json.load(f)
    if not isinstance(items, list):
        raise ServiceError("providers file must be a list")
    out: Dict[str, Provider] = {}
    for it in items:
        if not isinstance(it, dict):
            raise ServiceError("provider entry must be an object")
        if it.get("type") == "scripted":
            # Deterministic fake model for tests only; refused unless explicitly enabled.
            if os.environ.get("NEXDRA_ALLOW_TEST_PROVIDERS") != "1":
                raise ServiceError("scripted providers are for tests and are disabled")
            with open(it["script_file"], "r", encoding="utf-8") as sf:
                raw = json.load(sf)
                script = [Response(model=str(x.get("model", "scripted")), text=x.get("text", ""), finish_reason=x.get("finish_reason", "stop"),
                                   tool_calls=tuple(ToolCall(str(t["id"]), str(t["name"]), dict(t["arguments"])) for t in x.get("tool_calls", [])),
                                   usage=Usage(*[(x.get("usage") or {}).get(k) for k in ("input_tokens", "output_tokens", "cached_input_tokens")]),
                                   reasoning_summary=x.get("reasoning_summary"))
                          for x in raw]
            # `delay_ms` (test only): the model "thinks" this long before this step, so a test can act from outside mid-session.
            out[it["name"]] = ScriptedProvider(it["name"], script=script, delays=[min(int(x.get("delay_ms", 0)), 10_000) / 1000.0 for x in raw])
            continue
        bad = [k for k in it if k not in ("name", "type", "base_url", "api_key_env", "local")]
        if bad:
            raise ServiceError(f"unknown provider keys {bad} (API keys must come from an environment variable)")
        cls = PROVIDER_TYPES.get(it.get("type"))
        if cls is OpenAICompatProvider and account_of(str(it.get("base_url", ""))):
            cls = CloudflareProvider  # entries written before 0.6.6 stored Cloudflare as plain openai_compat
        if cls is None or not it.get("name") or not it.get("base_url"):
            raise ServiceError(f"invalid provider entry: {it.get('name')!r}")
        if it["name"] in out:
            raise ServiceError(f"duplicate provider '{it['name']}'")
        env = it.get("api_key_env", "")
        if env and not env.replace("_", "").isalnum():
            raise ServiceError("api_key_env must be an environment variable NAME")
        out[it["name"]] = cls(name=it["name"], base_url=it["base_url"], api_key_env=env, local=it.get("local"))
    return out


def _message(d) -> Message:
    if not isinstance(d, dict) or d.get("role") not in ("user", "assistant", "tool"):
        raise ServiceError("message needs role user|assistant|tool")
    content = d.get("content", "")
    if isinstance(content, list):
        parts = []
        for p in content:
            if not isinstance(p, dict) or p.get("kind") not in ("text", "image"):
                raise ServiceError("content part needs kind text|image")
            parts.append(ContentPart(p["kind"], str(p.get("text", "")), str(p.get("media_type", "")), str(p.get("data_b64", ""))))
        content = parts
    elif not isinstance(content, str):
        raise ServiceError("content must be text or a list of parts")
    calls = tuple(ToolCall(str(t["id"]), str(t["name"]), dict(t.get("arguments", {})), dict(t["provider_meta"]) if isinstance(t.get("provider_meta"), dict) else None) for t in d.get("tool_calls", []))
    return Message(d["role"], content, calls, str(d.get("tool_call_id", "")))


def build_request(model_id: str, d: dict) -> Request:
    if not isinstance(d.get("messages"), list) or not d["messages"]:
        raise ServiceError("request needs a non-empty messages list")
    tools = tuple(ToolDef(str(t["name"]), str(t.get("description", "")), dict(t.get("parameters", {"type": "object"})))
                  for t in d.get("tools", []))
    mt = d.get("max_tokens", 1024)
    to = d.get("timeout", 60)
    if not isinstance(mt, int) or not 1 <= mt <= 200000 or not isinstance(to, (int, float)) or not 1 <= to <= 600:
        raise ServiceError("max_tokens or timeout out of range")
    return Request(model_id, tuple(_message(m) for m in d["messages"]), str(d.get("system", "")), tools, mt,
                   d.get("temperature"), tuple(d.get("stop", ())), d.get("json_schema"), float(to))


NETWORK_LIMITS = {  # key: (low, high); the host validates the same ranges when it reads network.json
    "total_factor": (1, 60), "max_stream_s": (30, 3600), "retries_same": (0, 5), "continue_min_chars": (0, 100000),
}


def parse_network(d) -> dict:
    """Network options sent with a generate call. Unknown keys and out-of-range values are errors, not guesses."""
    if d is None:
        return {}
    if not isinstance(d, dict):
        raise ServiceError("network must be an object")
    out = {}
    for k, v in d.items():
        if k in NETWORK_LIMITS:
            lo, hi = NETWORK_LIMITS[k]
            if isinstance(v, bool) or not isinstance(v, (int, float)) or not lo <= v <= hi:
                raise ServiceError(f"network.{k} must be a number from {lo} to {hi}")
            out[k] = v
        elif k == "stream_fallback":
            if not isinstance(v, bool):
                raise ServiceError("network.stream_fallback must be true or false")
            out[k] = v
        else:
            raise ServiceError(f"unknown network option '{k}'")
    return out


def build_requirements(d: dict) -> Requirements:
    known = Requirements.__dataclass_fields__
    bad = [k for k in d if k not in known]
    if bad:
        raise ServiceError(f"unknown requirement fields {bad}")
    d = dict(d)
    if "avoid" in d:
        d["avoid"] = tuple(d["avoid"])
    return Requirements(**d)


def response_json(r: Response, model_key: str) -> dict:
    out = {"model": model_key, "text": r.text, "finish_reason": r.finish_reason,
           "usage": {"input_tokens": r.usage.input_tokens, "output_tokens": r.usage.output_tokens, "cached_input_tokens": r.usage.cached_input_tokens},
           "tool_calls": [{"id": t.id, "name": t.name, "arguments": t.arguments, **({"provider_meta": t.meta} if t.meta else {})} for t in r.tool_calls]}
    if getattr(r, "reasoning_summary", None):
        out["reasoning_summary"] = str(r.reasoning_summary)[:600]
    if len(json.dumps(out)) > MAX_RESULT_BYTES:
        raise ServiceError("model response is too large for the control plane (artifact transfer for modules is not implemented)")
    return out


def _readable(fn):
    def call(p: dict) -> dict:
        try:
            return fn(p)
        except IntelError as e:
            raise ServiceError(str(e)) from None
    return call


class IntelligenceService:
    def __init__(self, registry: ModelRegistry, providers: Dict[str, Provider], prompts: PromptManager,
                 emit: Optional[Callable[[str, dict], None]] = None,
                 notify: Optional[Callable[[str, dict], None]] = None, preferred: str = ""):
        self.registry, self.providers, self.prompts = registry, providers, prompts
        self.emit = emit or (lambda t, p: None)
        # Live notifications to the host (NOT durable events: they carry model text). Used for streaming.
        self.notify = notify
        # Model key used when a request names no model of its own (set from the environment/selection).
        self.preferred = preferred
        self.router = ModelRouter(registry)
        self.discovery = Discovery(registry, providers, emit=self.emit)
        bench_path = os.path.join(os.path.dirname(os.path.abspath(registry._path)), "model_benchmarks.json") if getattr(registry, "_path", None) else None
        self.intel = ModelIntel(registry, providers, self.discovery, BenchStore(bench_path), configured=lambda: [self.preferred] if self.preferred else [])

    def handlers(self) -> Dict[str, Callable[[dict], dict]]:
        return {"models.list": self.models_list, "models.register": self.models_register,
                "models.discover": self.models_discover, "route": self.route, "generate": self.generate,
                "prompt.render": self.prompt_render, "prompt.reload": self.prompt_reload, **{k: _readable(f) for k, f in self.intel.handlers().items()}}

    # What a model list needs to show and select: the full records (descriptions, prices, modalities) are large, and a
    # catalogue such as OpenRouter's has hundreds of models. One protocol line may not exceed 1 MiB.
    SLIM_FIELDS = ("provider", "model_id", "display_name", "context_tokens", "max_output_tokens", "tools", "vision",
                   "streaming", "structured", "availability", "verification", "key", "discovery_source")
    MAX_LINE_BUDGET = 700_000

    def models_list(self, p: dict) -> dict:
        rows = [asdict(r) for r in self.registry.all()]
        if p.get("provider"):
            rows = [r for r in rows if r.get("provider") == p["provider"]]
        total = len(rows)
        slim = bool(p.get("slim"))
        if not slim and len(json.dumps(rows)) > self.MAX_LINE_BUDGET:
            slim = True  # never answer with a line the host would refuse
        if slim:
            rows = [{k: r[k] for k in self.SLIM_FIELDS if k in r} for r in rows]
        offset = max(int(p.get("offset") or 0), 0)
        if p.get("limit"):
            rows = rows[offset:offset + max(int(p["limit"]), 1)]
        elif offset:
            rows = rows[offset:]
        return {"models": rows, "total": total, "slim": slim}

    def models_register(self, p: dict) -> dict:
        if not p.get("provider") or not p.get("model_id"):
            raise ServiceError("provider and model_id are required")
        r = self.registry.register_manual(p["provider"], p["model_id"], **p.get("fields", {}))
        self.registry.save()
        return {"model": r.key}

    def models_discover(self, p: dict) -> dict:
        reps = [self.discovery.discover(p["provider"])] if p.get("provider") else self.discovery.discover_all()
        self.registry.save()
        return {"reports": [asdict(r) for r in reps]}

    def route(self, p: dict) -> dict:
        d = self.router.route(build_requirements(p.get("requirements", {})))
        return {"ranked": [asdict(c) for c in d.ranked], "rejected": [{"model": k, "reason": w} for k, w in d.rejected]}

    def generate(self, p: dict) -> dict:
        rq = dict(p.get("requirements", {}))
        if self.preferred and not rq.get("model") and not rq.get("preferred"):
            rq["preferred"] = self.preferred
        q = build_requirements(rq)
        body = p.get("request", {})
        stream = bool(body.get("stream")) and self.notify is not None
        on_text = (lambda t: self.notify("model.delta", {"text": t})) if stream else None
        on_reset = (lambda: self.notify("model.reset", {})) if stream else None
        net = parse_network(p.get("network"))
        notice = (lambda m: self.notify("model.notice", {"text": m})) if self.notify is not None else None
        chunks, last_sent = [0], [0.0]

        def activity() -> None:  # a chunk arrived: tell the host (at most twice a second) so it can show liveness
            chunks[0] += 1
            now = time.monotonic()
            if self.notify is not None and now - last_sent[0] >= 0.5:
                last_sent[0] = now
                self.notify("model.progress", {"chunks": chunks[0]})

        http.configure(net.get("total_factor", http.DEFAULT_TOTAL_FACTOR), net.get("max_stream_s", http.DEFAULT_MAX_STREAM_SECONDS), activity)
        try:
            res = run_with_fallback(self.router, self.providers, q, lambda m: build_request(m, body), emit=self.emit,
                                    on_text=on_text, on_reset=on_reset, notice=notice,
                                    retries_same=int(net.get("retries_same", 1)),
                                    continue_min_chars=int(net.get("continue_min_chars", 0)),
                                    stream_fallback=bool(net.get("stream_fallback", True)))
        except FailureReport as e:
            detail = "; ".join(f"{a.key}: {a.kind or 'ok'} {a.error}" for a in e.attempts) or str(e.last)
            raise ServiceError("generation failed: " + detail) from None
        except ServiceError:
            raise
        except Exception as ex:  # noqa: BLE001 - nothing unexpected may end the session with a bare traceback line
            from . import diag
            where = diag.record(ex, "generate")
            raise ServiceError("generation failed: internal error (%s)%s" % (type(ex).__name__, f"; details in {where}" if where else "")) from None
        finally:
            http.configure(http.DEFAULT_TOTAL_FACTOR, http.DEFAULT_MAX_STREAM_SECONDS, None)  # nothing leaks to the next call
        out = response_json(res.response, res.model_key)
        out["model_changed"] = res.model_changed
        out["attempts"] = [asdict(a) for a in res.attempts]
        out["streamed"] = stream
        self.registry.save()
        return out

    def prompt_render(self, p: dict) -> dict:
        try:
            r = self.prompts.render(p.get("name", ""), p.get("variables"))
        except PromptError as e:
            raise ServiceError(str(e)) from None
        return {"text": r.text, "metadata": r.metadata()}

    def prompt_reload(self, p: dict) -> dict:
        return {"changed": self.prompts.reload_changed(), "problems": list(self.prompts.problems)}
