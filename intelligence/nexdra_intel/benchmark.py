"""Optional model benchmarks (spec section 15). Real requests to the real model, never run on their own.

* A benchmark that could cost money (a non-zero or UNKNOWN price on a remote model) refuses to run without the caller's
  explicit authorization, and refuses when the worst-case cost exceeds the budget the caller set.
* Results are stored with the date, the model version the provider reported, the configuration, the provider, and the
  measurement method. They are Nexdra's own measurements and are shown as such; a capability a provider merely lists is
  never turned into a benchmark score.
* Checks are deterministic (exact answers, JSON structure, a tool call), so a score means "this many checks passed".
"""
from __future__ import annotations

import json
import os
import statistics
import tempfile
import threading
import time
from typing import Any, Callable, Dict, List, Optional

from .pricing import request_cost_usd
from .registry import ModelRecord
from .types import Message, ProviderError, Request, ToolDef

CATEGORIES = ("reasoning", "coding", "code_analysis", "tool_calling", "structured_output", "long_context")
METHOD = ("Each test sends one real request and checks the answer deterministically (exact value, JSON keys, or a tool call). "
          "Score = checks passed / checks run. Speed = median wall-clock time per request; time to first token is measured "
          "on a streamed request. Tokens are the provider's own counts.")


class BenchStore:
    """JSON file of benchmark runs per model key (atomic write)."""

    def __init__(self, path: Optional[str] = None):
        self.path = path
        self._lock = threading.Lock()
        self._runs: Dict[str, List[dict]] = {}
        if path and os.path.exists(path):
            try:
                with open(path, "r", encoding="utf-8") as f:
                    d = json.load(f)
                self._runs = d.get("runs", {}) if isinstance(d, dict) else {}
            except (OSError, ValueError):
                self._runs = {}  # a damaged results file is not a reason to refuse everything else

    def add(self, key: str, run: dict) -> None:
        with self._lock:
            self._runs.setdefault(key, []).append(run)
            self._runs[key] = self._runs[key][-20:]
            self._save()

    def runs(self, key: str) -> List[dict]:
        return list(self._runs.get(key, []))

    def latest(self, key: str) -> Optional[dict]:
        r = self._runs.get(key)
        return r[-1] if r else None

    def _save(self) -> None:
        if not self.path:
            return
        os.makedirs(os.path.dirname(os.path.abspath(self.path)), exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=os.path.dirname(os.path.abspath(self.path)), prefix=".bench-")
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump({"runs": self._runs}, f)
        os.replace(tmp, self.path)


# ---------------------------------------------------------------- the tests

def _num_in(text: str, want: str) -> bool:
    import re
    return bool(re.search(rf"(?<![\d.]){re.escape(want)}(?![\d.])", text.replace(",", "")))


def _tests(long_ctx_words: int) -> List[dict]:
    hay = " ".join(f"filler{i % 97} the quick brown fox" for i in range(max(10, long_ctx_words // 5)))
    mid = len(hay) // 2
    needle_text = hay[:mid] + " The vault code is 7391. " + hay[mid:]
    schema_tool = ToolDef("get_weather", "Current weather for a city", {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]})
    return [
        {"cat": "reasoning", "prompt": "Compute 17 * 23 + 9. Reply with only the number.", "max": 40, "check": lambda r: _num_in(r["text"], "400")},
        {"cat": "reasoning", "prompt": "Anna is older than Ben. Ben is older than Chris. Who is the youngest? Reply with only the name.", "max": 40, "check": lambda r: "chris" in r["text"].lower() and "anna" not in r["text"].lower()},
        {"cat": "code_analysis", "prompt": "What does this Python print? Reply with only the output.\n\nxs = [1, 2, 3, 4]\nprint(sum(x * x for x in xs if x % 2 == 0))", "max": 40, "check": lambda r: _num_in(r["text"], "20")},
        {"cat": "code_analysis", "prompt": "What does this Python print? Reply with only the output.\n\ns = 'nexdra'\nprint(s[::-1].upper())", "max": 40, "check": lambda r: "ARDXEN" in r["text"]},
        {"cat": "coding", "prompt": "Write a single Python expression (no code fences, no explanation) that reverses the string s.", "max": 60, "check": lambda r: any(k in r["text"] for k in ("[::-1]", "reversed(", "reverse"))},
        {"cat": "tool_calling", "prompt": "What is the weather in Cairo right now? Use the tool.", "max": 120, "tools": (schema_tool,),
         "check": lambda r: any(c.name == "get_weather" and "cairo" in str(c.arguments.get("city", "")).lower() for c in r["tool_calls"])},
        {"cat": "structured_output", "prompt": 'Reply with ONLY a JSON object with keys "name" (string) and "age" (integer) for a person called Sam aged 41. No other text.', "max": 80,
         "check": lambda r: _json_ok(r["text"])},
        {"cat": "long_context", "prompt": needle_text + "\n\nWhat is the vault code? Reply with only the number.", "max": 40, "check": lambda r: _num_in(r["text"], "7391")},
    ]


def _json_ok(text: str) -> bool:
    t = text.strip()
    if t.startswith("```"):
        t = t.strip("`").removeprefix("json").strip()
    try:
        d = json.loads(t)
    except ValueError:
        return False
    return isinstance(d, dict) and isinstance(d.get("name"), str) and isinstance(d.get("age"), int) and d["age"] == 41


def _tok(text: str) -> int:
    return max(1, len(text) // 3)  # deliberately high; used only for the worst-case cost bound


def plan(rec: ModelRecord, categories: Optional[List[str]] = None, long_context_tokens: int = 3000) -> dict:
    """What a run would send and the WORST-CASE cost, before anything is sent."""
    cats = [c for c in (categories or CATEGORIES) if c in CATEGORIES]
    cap = rec.context_tokens
    words = int(min(long_context_tokens, (cap * 0.4) if cap else long_context_tokens) * 0.5)
    tests = [t for t in _tests(words) if t["cat"] in cats]
    in_tokens = sum(_tok(t["prompt"]) + 60 for t in tests) + 40  # +streamed TTFT request
    out_tokens = sum(t["max"] for t in tests) + 20
    cost = request_cost_usd(rec.cost_per_mtok_in, rec.cost_per_mtok_out, in_tokens, out_tokens)
    free = (rec.is_local or rec.execution == "local") or (rec.cost_per_mtok_in == 0 and rec.cost_per_mtok_out == 0)
    return {"model": rec.key, "requests": len(tests) + 1, "categories": cats, "max_input_tokens": in_tokens, "max_output_tokens": out_tokens,
            "worst_case_usd": 0.0 if free else cost, "cost_known": free or cost is not None, "needs_authorization": not free,
            "skipped": [c for c in (categories or CATEGORIES) if c not in CATEGORIES]}


class Refused(Exception):
    pass


def run(rec: ModelRecord, provider: Any, categories: Optional[List[str]] = None, *, authorize: bool = False,
        max_cost_usd: Optional[float] = None, long_context_tokens: int = 3000, timeout: float = 90.0,
        clock: Callable[[], float] = time.monotonic) -> dict:
    p = plan(rec, categories, long_context_tokens)
    if p["needs_authorization"]:
        if not authorize:
            what = f"up to ${p['worst_case_usd']:.4f}" if p["cost_known"] else "an UNKNOWN cost (no price on record)"
            raise Refused(f"benchmark needs your authorization: {p['requests']} request(s) to {rec.key} could cost {what}. Nothing was sent.")
        if max_cost_usd is not None and (not p["cost_known"] or p["worst_case_usd"] > max_cost_usd):
            raise Refused(f"benchmark refused: worst case {'unknown' if not p['cost_known'] else '$%.4f' % p['worst_case_usd']} exceeds your limit ${max_cost_usd:.4f}. Nothing was sent.")
    cap = rec.context_tokens
    words = int(min(long_context_tokens, (cap * 0.4) if cap else long_context_tokens) * 0.5)
    tests = [t for t in _tests(words) if t["cat"] in p["categories"]]
    results, lat, tin, tout, version = [], [], 0, 0, None
    for t in tests:
        req = Request(model=rec.model_id, messages=(Message("user", t["prompt"]),), tools=t.get("tools", ()), max_tokens=t["max"], temperature=0.0, timeout=timeout)
        t0 = clock()
        entry: Dict[str, Any] = {"category": t["cat"], "passed": False}
        try:
            resp = provider.generate(req)
            dt = (clock() - t0) * 1000
            lat.append(dt)
            version = version or resp.model
            tin += resp.usage.input_tokens or 0
            tout += resp.usage.output_tokens or 0
            ok = bool(t["check"]({"text": resp.text or "", "tool_calls": resp.tool_calls}))
            entry.update(passed=ok, ms=round(dt, 1))
        except ProviderError as e:
            entry.update(error=f"{e.kind.value}: {e.message[:120]}")
        except Exception as e:  # a benchmark failing must never take anything else down
            entry.update(error=f"{type(e).__name__}: {str(e)[:120]}")
        results.append(entry)
    ttft = _ttft(rec, provider, timeout, clock)
    by_cat: Dict[str, dict] = {}
    for e in results:
        c = by_cat.setdefault(e["category"], {"passed": 0, "run": 0, "errors": 0})
        c["run"] += 1
        c["passed"] += 1 if e["passed"] else 0
        c["errors"] += 1 if "error" in e else 0
    for c in by_cat.values():
        c["score"] = round(c["passed"] / c["run"], 3)
    ran = [e for e in results]
    ok_calls = [e for e in results if "error" not in e]
    summary = {
        "date": time.strftime("%Y-%m-%d %H:%M:%S", time.gmtime()) + " UTC",
        "ts": time.time(),
        "model": rec.key,
        "model_version": version or "unknown (provider did not report one)",
        "provider": rec.provider,
        "provider_info": {"endpoint": rec.endpoint or "unknown", "local": bool(rec.is_local)},
        "config": {"temperature": 0.0, "categories": p["categories"], "long_context_tokens": long_context_tokens, "timeout_s": timeout},
        "method": METHOD,
        "tests": len(ran),
        "overall": round(sum(1 for e in ran if e["passed"]) / len(ran), 3) if ran else None,
        "by_category": by_cat,
        "reliability": round(len(ok_calls) / len(ran), 3) if ran else None,
        "median_latency_ms": round(statistics.median(lat), 1) if lat else None,
        "ttft_ms": round(ttft, 1) if ttft is not None else None,
        "tokens": {"input": tin, "output": tout, "per_test_avg": round((tin + tout) / len(ok_calls), 1) if ok_calls else None},
        "tool_calling_success": by_cat.get("tool_calling", {}).get("score"),
        "results": results,
    }
    return summary


def _ttft(rec: ModelRecord, provider: Any, timeout: float, clock) -> Optional[float]:
    req = Request(model=rec.model_id, messages=(Message("user", "Count from 1 to 5, separated by spaces."),), max_tokens=30, temperature=0.0, timeout=timeout)
    t0 = clock()
    try:
        for ev in provider.stream(req):
            if ev.kind == "text" and ev.text:
                return (clock() - t0) * 1000
    except Exception:
        return None
    return None
