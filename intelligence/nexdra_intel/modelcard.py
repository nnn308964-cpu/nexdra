"""Model cards (spec parts III and IV): one structured, comparable card for EVERY model of EVERY configured provider.

Universal coverage: a card is built from whatever Nexdra knows (a provider's model list, the configuration, a manual
declaration, observations). A provider with no model-list endpoint, or one that reports no prices or limits, still gets
cards; the missing fields are `unknown`. Nothing is guessed: every fact carries its status and source.

Fact statuses: reported (a provider catalog said so), declared (the user/configuration said so), derived (computed from
other facts by a documented rule), estimated, verified (measured or exercised by Nexdra), unknown.
"""
from __future__ import annotations

import time
from typing import Any, Dict, List, Optional

from .benchmark import BenchStore
from .registry import ModelRecord, ModelRegistry

UNKNOWN = "unknown"
# Blended price per million tokens = (3 x input + output) / 4: the common 3:1 input:output mix. A documented convention,
# not a measurement of anyone's real workload; the card says so.
BLEND = "blended = (3 x input + output) / 4 USD per 1M tokens"
EFFICIENCY_STEPS = ((1.0, "economical"), (5.0, "balanced"), (20.0, "expensive"))


def fact(value: Any, status: str = UNKNOWN, source: str = "", updated: Optional[float] = None, conf: Optional[float] = None) -> dict:
    if value is None or value == []:
        return {"v": None, "s": UNKNOWN, "src": "", "at": None, "conf": None}
    return {"v": value, "s": status, "src": source, "at": updated, "conf": conf}


def _f(rec: ModelRecord, name: str, value: Any = None) -> dict:
    v = getattr(rec, name, None) if value is None else value
    p = rec.prov.get(name) or {}
    if v is None:
        return fact(None)
    if p:
        return fact(v, p.get("status", "reported"), p.get("source", ""), p.get("updated"), p.get("confidence"))
    return fact(v, "reported", rec.discovery_source)  # a stored value with no provenance entry (older registry files)


def blended_price(rec: ModelRecord) -> Optional[float]:
    if rec.cost_per_mtok_in is None or rec.cost_per_mtok_out is None:
        return None
    return (3 * rec.cost_per_mtok_in + rec.cost_per_mtok_out) / 4


def cost_efficiency(rec: ModelRecord) -> dict:
    b = blended_price(rec)
    if b is None:
        return {"class": UNKNOWN, "method": "needs both input and output prices", "blended": None}
    if b == 0:
        return {"class": "economical", "method": "catalog price is 0", "blended": 0.0}
    for limit, name in EFFICIENCY_STEPS:
        if b < limit:
            return {"class": name, "method": BLEND + f" = {b:.3f}; thresholds: <1 economical, <5 balanced, <20 expensive, else premium", "blended": b}
    return {"class": "premium", "method": BLEND + f" = {b:.3f}; thresholds: <1 economical, <5 balanced, <20 expensive, else premium", "blended": b}


def billing_status(rec: ModelRecord) -> dict:
    """Free only when a price of 0 is on record for BOTH input and output. A provider having a free plan proves nothing."""
    pin, pout = rec.cost_per_mtok_in, rec.cost_per_mtok_out
    if (rec.execution == "local") or rec.is_local:
        return {"status": "free", "why": "runs on your own hardware: no per-token API charge"}
    if pin is not None and pout is not None:
        if pin == 0 and pout == 0:
            return {"status": "free", "why": "catalog price is 0 for input and output"}
        return {"status": "paid", "why": "catalog lists a non-zero price"}
    if (pin or 0) > 0 or (pout or 0) > 0:
        return {"status": "paid", "why": "a non-zero price is on record (the other price is unknown)"}
    return {"status": UNKNOWN, "why": "no price on record; a provider's free plan does not make a model free"}


def _modal(rec: ModelRecord, kind: str) -> dict:
    ins = rec.input_modalities
    if ins is None:
        if kind == "image" and rec.vision is not None:
            return _f(rec, "vision")
        return fact(None)
    p = rec.prov.get("input_modalities") or {}
    return fact(kind in ins, p.get("status", "reported"), p.get("source", ""), p.get("updated"), p.get("confidence"))


def _worked(rec: ModelRecord) -> bool:
    return rec.observed_calls - rec.observed_failures > 0


def _text_fact(rec: ModelRecord) -> dict:
    if rec.input_modalities is not None:
        return _modal(rec, "text")
    if _worked(rec):
        return fact(True, "verified", "a chat request to this model succeeded through Nexdra")
    return fact(None)


def classify(rec: ModelRecord, bench: Optional[dict] = None) -> List[dict]:
    """Classes with the evidence behind each. Never from names, parameter counts or marketing."""
    out: List[dict] = []
    bs = billing_status(rec)
    eff = cost_efficiency(rec)
    if bs["status"] == "free":
        out.append({"class": "Free", "evidence": bs["why"]})
    if eff["class"] == "economical" and bs["status"] != "free":
        out.append({"class": "Economical", "evidence": eff["method"]})
    if eff["class"] == "balanced":
        out.append({"class": "Balanced", "evidence": eff["method"]})
    if eff["class"] == "premium":
        out.append({"class": "Premium", "evidence": eff["method"]})
    if rec.execution == "local" or rec.is_local:
        out.append({"class": "Local", "evidence": "executes on this machine or network"})
    perf = None
    if bench and bench.get("overall") is not None and bench["overall"] >= 0.8 and bench.get("tests", 0) >= 5:
        perf = f"Nexdra benchmark {bench['date']}: {bench['overall']:.0%} over {bench['tests']} tests"
    elif rec.quality_tier is not None and rec.quality_tier >= 4 and "quality_tier" in rec.declared_fields:
        perf = f"quality tier {rec.quality_tier}/5 declared by the user (not measured)"
    if perf:
        out.append({"class": "High-Performance", "evidence": perf})
    if not out:
        out.append({"class": UNKNOWN, "evidence": "not enough data on record (no price, no measurement, no declaration)"})
    return out


def build_card(rec: ModelRecord, provider_type: str = "", bench: Optional[dict] = None, now: Optional[float] = None) -> dict:
    now = now or time.time()
    bs, eff = billing_status(rec), cost_efficiency(rec)
    executes = rec.execution or ("local" if rec.is_local else ("cloud" if rec.endpoint or provider_type else None))
    exec_fact = _f(rec, "execution", executes) if rec.execution else (fact(executes, "derived", "provider endpoint is local" if rec.is_local else "provider is a remote API") if executes else fact(None))
    err_rate = (rec.observed_failures / rec.observed_calls) if rec.observed_calls else None
    unknown: List[str] = []
    card = {
        "id": rec.key,
        "provider": rec.provider,
        "provider_type": provider_type or UNKNOWN,
        "identity": {
            "name": fact(rec.display_name or None, "reported", rec.discovery_source) if rec.display_name else fact(None),
            "model_id": rec.model_id,
            "canonical_id": rec.key,
            "developer": _f(rec, "developer"),
            "family": _f(rec, "family"),
            "description": _f(rec, "description"),
            "created": _f(rec, "created"),
        },
        "billing": {
            "status": {"v": bs["status"], "why": bs["why"]},
            "input_per_mtok": _f(rec, "cost_per_mtok_in"),
            "output_per_mtok": _f(rec, "cost_per_mtok_out"),
            "cached_per_mtok": _f(rec, "cost_per_mtok_cached"),
            "cached_write_per_mtok": _f(rec, "cost_per_mtok_cached_write"),
            "per_request": _f(rec, "price_per_request"),
            "per_image": _f(rec, "price_per_image"),
            "currency": "USD" if (rec.cost_per_mtok_in is not None or rec.price_per_request is not None) else UNKNOWN,
            "original_quote": fact(rec.pricing_raw, "reported", "provider catalog (kept unconverted)") if rec.pricing_raw else fact(None),
            "unit_note": rec.pricing_unit or UNKNOWN,
            "free_tier": _f(rec, "free_tier"),
            "requires_credits": _f(rec, "requires_credits"),
            "subscription_required": fact(None),
            "cost_efficiency": eff,
            "execution": exec_fact,
            "pricing_checked": rec.pricing_checked,
        },
        "context": {
            "window": _f(rec, "context_tokens"),
            "max_input": _f(rec, "max_input_tokens"),
            "max_output": _f(rec, "max_output_tokens"),
            "tokenizer": _f(rec, "tokenizer"),
            "caching": _f(rec, "prompt_caching"),
            "restrictions": fact(None),
        },
        "capabilities": {
            "text": _text_fact(rec),
            "image": _modal(rec, "image"),
            "audio": _modal(rec, "audio") if rec.input_modalities is not None else _f(rec, "audio"),
            "video": _modal(rec, "video") if rec.input_modalities is not None else _f(rec, "video"),
            "files": _modal(rec, "file") if rec.input_modalities is not None else _f(rec, "files"),
            "tool_calling": _f(rec, "tools"),
            "function_calling": _f(rec, "tools"),
            "structured_output": _f(rec, "structured"),
            "json_mode": _f(rec, "json_mode"),
            "streaming": _f(rec, "streaming"),
            "reasoning": _f(rec, "reasoning"),
            "coding": fact(True, "declared", "declared strength 'code'") if "code" in (rec.strengths or []) else _f(rec, "coding"),
        },
        "technical": {
            "architecture": _f(rec, "architecture"),
            "parameters": _f(rec, "parameters"),
            "quantization": _f(rec, "quantization"),
            "license": _f(rec, "license"),
            "open_source": _f(rec, "open_source"),
            "model_file_bytes": _f(rec, "size_bytes"),
            "local_hardware": ("file size is a lower bound; real memory need also depends on context length and runtime"
                               if rec.size_bytes else UNKNOWN),
        },
        "performance": {
            "latency_ms": fact(round(rec.latency_ms_avg, 1), "verified", f"measured by Nexdra over {rec.observed_calls} call(s)") if rec.latency_ms_avg is not None else fact(None),
            "ttft_ms": fact(round(rec.ttft_ms_avg, 1), "verified", "measured by a Nexdra benchmark") if rec.ttft_ms_avg is not None else fact(None),
            "tokens_per_sec": fact(round(rec.tokens_per_sec_avg, 1), "verified", "measured by Nexdra on real calls (end to end)") if rec.tokens_per_sec_avg is not None else fact(None),
            "reliability": fact(round(1 - err_rate, 4), "verified", f"{rec.observed_calls - rec.observed_failures} ok / {rec.observed_calls} calls through Nexdra") if err_rate is not None else fact(None),
            "error_rate": fact(round(err_rate, 4), "verified", f"{rec.observed_failures} failed / {rec.observed_calls} calls") if err_rate is not None else fact(None),
            "benchmark": bench if bench else None,
            "published_claims": "not collected (developer-published claims are never mixed with Nexdra measurements)",
        },
        "availability": {
            "status": {"v": rec.availability, "checked": rec.last_checked, "last_success": rec.last_success, "error": rec.last_error or None},
            "verification": rec.verification,
            "authentication": UNKNOWN,
            "rate_limits": UNKNOWN,
            "account_restrictions": UNKNOWN,
            "geographic_restrictions": UNKNOWN,
        },
        "freshness": {
            "source": rec.discovery_source,
            "availability_checked": rec.last_checked,
            "pricing_checked": rec.pricing_checked,
            "built": now,
            "confidence": _confidence(rec),
        },
        "classes": classify(rec, bench),
    }
    for section in ("identity", "billing", "context", "capabilities", "technical", "performance"):
        for k, v in card[section].items():
            if isinstance(v, dict) and v.get("s") == UNKNOWN and "v" in v and v["v"] is None:
                unknown.append(f"{section}.{k}")
    card["unknown_fields"] = unknown
    return card


def _confidence(rec: ModelRecord) -> dict:
    """Share of the card's core facts that have a recorded source (not a quality judgement of the provider)."""
    core = ("context_tokens", "max_output_tokens", "cost_per_mtok_in", "cost_per_mtok_out", "tools", "streaming", "vision", "structured")
    known = [k for k in core if getattr(rec, k, None) is not None]
    return {"known_core_facts": len(known), "core_facts": len(core), "ratio": round(len(known) / len(core), 2)}


def all_cards(registry: ModelRegistry, providers: Dict[str, Any], bench: Optional[BenchStore] = None, configured: Optional[List[str]] = None) -> dict:
    """A card for every registered model, plus the models the configuration names, plus a provider entry for every configured
    provider (so a provider with no listable models is visible instead of silently missing)."""
    for key in configured or []:
        if "/" in key:
            p, m = key.split("/", 1)
            registry.ensure(p, m, "config")
    cards = []
    by_provider: Dict[str, int] = {n: 0 for n in providers}
    for rec in registry.all():
        prov = providers.get(rec.provider)
        ptype = type(prov).__name__.replace("Provider", "").lower() if prov is not None else ""
        cards.append(build_card(rec, ptype, bench.latest(rec.key) if bench else None))
        by_provider[rec.provider] = by_provider.get(rec.provider, 0) + 1
    provider_notes = []
    for name in sorted(by_provider):
        n = by_provider[name]
        note = "" if n else ("no models known yet: run 'models discover', or declare one with 'models register' (this provider may have no model-list endpoint)")
        provider_notes.append({"provider": name, "models": n, "note": note})
    return {"cards": cards, "providers": provider_notes}


# ---------------------------------------------------------------- comparison

COMPARE_ROWS = (
    ("Context window", ("context", "window")), ("Max output", ("context", "max_output")),
    ("Input $/1M", ("billing", "input_per_mtok")), ("Output $/1M", ("billing", "output_per_mtok")),
    ("Cached $/1M", ("billing", "cached_per_mtok")),
    ("Text", ("capabilities", "text")), ("Images", ("capabilities", "image")), ("Audio", ("capabilities", "audio")),
    ("Tool calling", ("capabilities", "tool_calling")), ("Structured out", ("capabilities", "structured_output")),
    ("Reasoning", ("capabilities", "reasoning")), ("Streaming", ("capabilities", "streaming")),
    ("Latency ms", ("performance", "latency_ms")), ("Tokens/s", ("performance", "tokens_per_sec")),
    ("Reliability", ("performance", "reliability")),
)


def _val(card: dict, path) -> Any:
    x = card
    for p in path:
        x = x.get(p, {}) if isinstance(x, dict) else {}
    return x.get("v") if isinstance(x, dict) else None


def compare(cards: List[dict]) -> dict:
    """Side by side. Nothing is ranked on its own: a text-only model is not 'better' for being cheaper. Unknown stays unknown
    and is never counted as a loss. `notes` says where the models are not like for like."""
    rows = [{"label": lab, "values": [_val(c, path) for c in cards]} for lab, path in COMPARE_ROWS]
    rows.append({"label": "Billing", "values": [c["billing"]["status"]["v"] for c in cards]})
    rows.append({"label": "Cost class", "values": [c["billing"]["cost_efficiency"]["class"] for c in cards]})
    rows.append({"label": "Availability", "values": [c["availability"]["status"]["v"] for c in cards]})
    notes: List[str] = []
    imgs = [_val(c, ("capabilities", "image")) for c in cards]
    if len({i for i in imgs if i is not None}) > 1:
        notes.append("Models differ in image support: price and speed are not directly comparable between a text-only and a multimodal model.")
    for lab in ("Tool calling", "Reasoning"):
        vals = [r["values"] for r in rows if r["label"] == lab][0]
        if len({v for v in vals if v is not None}) > 1:
            notes.append(f"{lab} differs between these models.")
    unk = sum(1 for r in rows for v in r["values"] if v is None)
    if unk:
        notes.append(f"{unk} value(s) are unknown and shown as such; unknown is not treated as zero or as a disadvantage.")
    execs = {c["billing"]["execution"].get("v") for c in cards}
    if len(execs) > 1:
        notes.append("Local and cloud models are mixed: local models have no per-token fee but use your hardware.")
    return {"ids": [c["id"] for c in cards], "rows": rows, "notes": notes}


# ---------------------------------------------------------------- filtering

def matches(card: dict, flt: Dict[str, Any]) -> bool:
    g = lambda *p: _val(card, p)  # noqa: E731
    if flt.get("provider") and card["provider"] != flt["provider"]:
        return False
    if flt.get("free") and card["billing"]["status"]["v"] != "free":
        return False
    if flt.get("economical") and not any(c["class"] in ("Economical", "Free") for c in card["classes"]):
        return False
    if flt.get("local") and not any(c["class"] == "Local" for c in card["classes"]):
        return False
    mc = flt.get("min_context")
    if mc is not None and not ((g("context", "window") or 0) >= mc):
        return False
    mp = flt.get("max_price")
    if mp is not None:
        b = card["billing"]["cost_efficiency"]["blended"]
        if b is None or b > mp:
            return False
    for cap in flt.get("capabilities", []):
        if g("capabilities", cap) is not True:
            return False
    return True
