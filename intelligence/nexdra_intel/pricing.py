"""Pricing normalization (spec section 21). Providers quote prices in different units. Everything that can be converted
with a DOCUMENTED rule becomes USD per million tokens; everything else is kept as the provider's own quote and is never
turned into a token price. The original quote always travels with the normalized value.

Documented conversions:
  * OpenRouter quotes USD per single token as a decimal string  -> x 1,000,000 = USD per million tokens.
    A negative value means "dynamic / not fixed" (e.g. the auto router) -> unknown, not a price.
  * "per M tokens" / "per million tokens"                        -> as is.
  * "per 1K tokens" / "per thousand tokens"                      -> x 1,000.
  * "per request"                                                -> kept as a per-request price (not a token price).
  * "per image"                                                  -> kept as a per-image price.
  * Cloudflare neurons                                           -> NOT converted: Cloudflare publishes no per-model
    neuron-to-token rule in its catalog; the neuron quote is kept as is.
"""
from __future__ import annotations

from typing import Any, Dict, Optional


def _num(x: Any) -> Optional[float]:
    if isinstance(x, bool):
        return None
    if isinstance(x, (int, float)):
        return float(x)
    if isinstance(x, str):
        try:
            return float(x.strip())
        except ValueError:
            return None
    return None


def openrouter(pricing: Any) -> Dict[str, Any]:
    """OpenRouter `pricing` object (USD per token, as strings) -> normalized fields. Absent keys stay absent."""
    out: Dict[str, Any] = {}
    if not isinstance(pricing, dict):
        return out
    raw = {k: v for k, v in pricing.items() if isinstance(k, str)}
    out["pricing_raw"] = {"source": "openrouter", "unit": "usd_per_token", "quote": raw}
    out["pricing_unit"] = "USD per token (provider quote), normalized to USD per million tokens"

    def per_mtok(key: str) -> Optional[float]:
        n = _num(pricing.get(key))
        if n is None or n < 0:
            return None
        return round(n * 1_000_000, 6)

    for key, field_name in (("prompt", "cost_per_mtok_in"), ("completion", "cost_per_mtok_out"),
                            ("input_cache_read", "cost_per_mtok_cached"), ("input_cache_write", "cost_per_mtok_cached_write")):
        v = per_mtok(key)
        if v is not None:
            out[field_name] = v
    for key, field_name in (("request", "price_per_request"), ("image", "price_per_image")):
        n = _num(pricing.get(key))
        if n is not None and n >= 0:
            out[field_name] = n  # USD per request / per image, as quoted
    if any(_num(v) is not None and _num(v) < 0 for v in pricing.values()):
        out["pricing_raw"]["note"] = "one or more prices are dynamic (negative in the catalog): treated as unknown"
    return out


_UNITS = (
    ("per m input tokens", "in", 1.0), ("per m output tokens", "out", 1.0),
    ("per million input tokens", "in", 1.0), ("per million output tokens", "out", 1.0),
    ("per 1k input tokens", "in", 1000.0), ("per 1k output tokens", "out", 1000.0),
    ("per thousand input tokens", "in", 1000.0), ("per thousand output tokens", "out", 1000.0),
)


def cloudflare(price_entries: Any) -> Dict[str, Any]:
    """Cloudflare `price` property: a list of {unit, price, currency}. Only token units with a documented rule and the USD
    currency are converted. Anything else (neurons, other currencies, unknown units) stays in `pricing_raw` only."""
    out: Dict[str, Any] = {}
    if not isinstance(price_entries, list):
        return out
    quotes = [e for e in price_entries if isinstance(e, dict)]
    out["pricing_raw"] = {"source": "cloudflare", "unit": "as quoted per entry", "quote": quotes}
    out["pricing_unit"] = "as quoted by Cloudflare; token prices normalized to USD per million tokens when the unit is a known token unit"
    unconverted = []
    for e in quotes:
        unit = str(e.get("unit", "")).strip().lower()
        n = _num(e.get("price"))
        cur = str(e.get("currency", "USD")).upper()
        match = next((m for m in _UNITS if m[0] == unit), None)
        if match and n is not None and n >= 0 and cur == "USD":
            out["cost_per_mtok_in" if match[1] == "in" else "cost_per_mtok_out"] = round(n * match[2], 6)
        else:
            unconverted.append(unit or "?")
    if unconverted:
        out["pricing_raw"]["unconverted_units"] = unconverted
    return out


def per_mtok(value: float, unit: str) -> Optional[float]:
    """Generic conversion for adapters: `unit` is one of per_mtok, per_1k_tokens, per_token. Anything else -> None."""
    f = {"per_mtok": 1.0, "per_1k_tokens": 1000.0, "per_token": 1_000_000.0}.get(unit)
    return None if f is None or value < 0 else round(value * f, 6)


def request_cost_usd(rec_in: Optional[float], rec_out: Optional[float], in_tokens: int, out_tokens: int,
                     cached_price: Optional[float] = None, cached_tokens: int = 0) -> Optional[float]:
    """USD for one request from per-million prices. None when either price is unknown: a partial price is not a cost."""
    if rec_in is None or rec_out is None:
        return None
    fresh = max(0, in_tokens - cached_tokens) if cached_price is not None else in_tokens
    c = fresh * rec_in + out_tokens * rec_out + (cached_tokens * cached_price if cached_price is not None else 0)
    return c / 1_000_000
