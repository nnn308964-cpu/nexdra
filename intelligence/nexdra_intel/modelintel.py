"""Model intelligence service: cards, comparison, listing, refresh policy, local discovery and benchmarks behind protocol
handlers. Reuses the existing registry, discovery and providers; adds no second source of truth."""
from __future__ import annotations

import json
import os
import time
from dataclasses import asdict
from typing import Any, Callable, Dict, List, Optional

from . import benchmark, cardrender, local, modelcard
from .discovery import Discovery
from .registry import ModelRegistry
from .types import ProviderError

# Pricing changes rarely, availability often: independent refresh policies (spec 20). Both can be overridden.
AVAILABILITY_TTL_S = float(os.environ.get("NEXDRA_AVAILABILITY_TTL_S", 15 * 60))
PRICING_TTL_S = float(os.environ.get("NEXDRA_PRICING_TTL_S", 24 * 3600))


class IntelError(Exception):
    pass


class ModelIntel:
    def __init__(self, registry: ModelRegistry, providers: Dict[str, Any], discovery: Discovery, bench: Optional[benchmark.BenchStore] = None,
                 configured: Optional[Callable[[], List[str]]] = None, clock: Callable[[], float] = time.time):
        self.registry, self.providers, self.discovery = registry, providers, discovery
        self.bench = bench or benchmark.BenchStore(None)
        self.configured = configured or (lambda: [])
        self.clock = clock

    def handlers(self) -> Dict[str, Callable[[dict], dict]]:
        return {"models.cards": self.cards, "models.card": self.card, "models.compare": self.compare, "models.refresh": self.refresh,
                "models.local": self.local_discover, "models.benchmark": self.benchmark, "models.status": self.status}

    # ---- helpers
    def _style(self, p: dict) -> cardrender.Style:
        return cardrender.Style(p.get("width", 60), bool(p.get("color")), bool(p.get("unicode")))

    def _all(self) -> dict:
        return modelcard.all_cards(self.registry, self.providers, self.bench, self.configured())

    def resolve(self, ident: str) -> str:
        """Exact key, or a model id / suffix that names exactly one registered model. Ambiguity is an error, not a guess."""
        if not ident:
            raise IntelError("a model id is required")
        if self.registry.get(ident) is not None:
            return ident
        hits = [r.key for r in self.registry.all() if r.model_id == ident or r.key.endswith("/" + ident)]
        if len(hits) == 1:
            return hits[0]
        if len(hits) > 1:
            raise IntelError(f"'{ident}' matches several models: {', '.join(hits[:8])}; use provider/model")
        if "/" in ident and ident.split("/", 1)[0] in self.providers:
            p, m = ident.split("/", 1)
            self.registry.ensure(p, m, "config")  # a configured provider's model not listed yet still gets a card
            return ident
        raise IntelError(f"unknown model '{ident}': /models discover, or use provider/model for a configured provider")

    # ---- handlers
    def cards(self, p: dict) -> dict:
        data = self._all()
        flt = {"provider": p.get("provider"), "free": p.get("view") == "free", "economical": p.get("view") == "economical",
               "local": p.get("view") == "local", "min_context": p.get("min_context"), "max_price": p.get("max_price"),
               "capabilities": list(p.get("capabilities") or [])}
        flt.update(p.get("filter") or {})
        picked = [c for c in data["cards"] if modelcard.matches(c, flt)]
        title = {"free": "MODELS: FREE (catalog price 0, or local)", "economical": "MODELS: ECONOMICAL", "local": "MODELS: LOCAL"}.get(p.get("view"), "MODELS")
        provs = [x for x in data["providers"] if not p.get("provider") or x["provider"] == p["provider"]]
        text = cardrender.render_list(picked, provs if not any(flt[k] for k in ("free", "economical", "local")) else [], self._style(p), title)
        rows = [{"id": c["id"], "billing": c["billing"]["status"]["v"], "cost_class": c["billing"]["cost_efficiency"]["class"],
                 "context": c["context"]["window"]["v"], "classes": [x["class"] for x in c["classes"]]} for c in picked]
        self.registry.save()
        return {"text": text, "count": len(picked), "rows": rows, "providers": data["providers"]}

    def card(self, p: dict) -> dict:
        key = self.resolve(p.get("id", ""))
        rec = self.registry.get(key)
        prov = self.providers.get(rec.provider)
        ptype = type(prov).__name__.replace("Provider", "").lower() if prov is not None else ""
        c = modelcard.build_card(rec, ptype, self.bench.latest(key), self.clock())
        self.registry.save()
        return {"text": cardrender.render_card(c, self._style(p)), "card": c}

    def compare(self, p: dict) -> dict:
        ids = [self.resolve(i) for i in p.get("ids", [])]
        if len(ids) < 2:
            raise IntelError("compare needs at least two models")
        cards = []
        for k in ids:
            rec = self.registry.get(k)
            prov = self.providers.get(rec.provider)
            cards.append(modelcard.build_card(rec, type(prov).__name__.replace("Provider", "").lower() if prov is not None else "", self.bench.latest(k), self.clock()))
        cmp = modelcard.compare(cards)
        return {"text": cardrender.render_compare(cmp, self._style(p)), "comparison": cmp}

    # ---- the persistent registry: refresh, status, report
    def _report_path(self) -> Optional[str]:
        path = getattr(self.registry, "_path", None)
        return path + ".refresh.json" if path else None

    def _flight(self):
        """Single flight across processes: one refresh at a time per registry. Returns a release function, or None when another refresh
        (younger than 3 minutes: an older lock belongs to a crashed process) is running."""
        path = getattr(self.registry, "_path", None)
        if not path:
            return lambda: None
        lock = path + ".refresh.lock"
        os.makedirs(os.path.dirname(os.path.abspath(lock)), exist_ok=True)
        for _ in range(2):
            try:
                fd = os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
                os.write(fd, str(os.getpid()).encode())
                os.close(fd)

                def release():
                    try:
                        os.remove(lock)
                    except OSError:
                        pass
                return release
            except FileExistsError:
                try:
                    if time.time() - os.path.getmtime(lock) > 180:
                        os.remove(lock)
                        continue
                except OSError:
                    continue
                return None
        return None

    def refresh(self, p: dict) -> dict:
        """Re-reads provider catalogs only when the cached data is older than its policy (or force). Never polls on its own.
        A failing provider leaves its cached data and timestamps untouched and is reported; the others still refresh. Only one refresh
        runs at a time per registry (a second request is answered `busy`, it does not repeat the provider calls). The person's selected
        model (`selected`, "provider/model") is only REPORTED on: a model that disappeared is named, never swapped. The outcome is written
        next to the registry (`<registry>.refresh.json`) so an interface can tell the person about meaningful changes once."""
        release = self._flight()
        if release is None:
            return {"providers": [], "busy": True, "note": "another refresh is already running; its result will be in the registry"}
        try:
            return self._refresh(p)
        finally:
            release()

    def _refresh(self, p: dict) -> dict:
        now = self.clock()
        names = [p["provider"]] if p.get("provider") else sorted(self.providers)
        force = bool(p.get("force"))
        out = []
        changes: Dict[str, Any] = {}
        for n in names:
            recs = self.registry.for_provider(n)
            before = {r.key: r.availability for r in recs}
            last_avail = max([r.last_checked or 0 for r in recs], default=0)
            last_price = max([r.pricing_checked or 0 for r in recs], default=0)
            # Prices are only stale when there are prices on record to refresh; a provider that states none has nothing to age.
            stale_av, stale_pr = now - last_avail > AVAILABILITY_TTL_S, bool(last_price) and now - last_price > PRICING_TTL_S
            item: Dict[str, Any] = {"provider": n, "availability_age_s": None if not last_avail else round(now - last_avail),
                                    "pricing_age_s": None if not last_price else round(now - last_price)}
            if not (force or stale_av or stale_pr or not recs):
                item["cached"] = True
            else:
                try:
                    rep = self.discovery.discover(n)
                    item.update(cached=False, listed=rep.listed, added=rep.added, error=rep.error or None, note=rep.note or None)
                except Exception as e:  # one provider can never stop the others
                    item.update(cached=True, error=f"{type(e).__name__}: {e}"[:200])
                after = {r.key: r.availability for r in self.registry.for_provider(n)}
                new = sorted(k for k in after if k not in before)
                gone = sorted(k for k, v in after.items() if v == "unavailable" and before.get(k) not in (None, "unavailable"))
                if new:
                    item["new_models"] = new[:20]
                if gone:
                    item["removed_models"] = gone[:20]
                if new or gone or item.get("error"):
                    changes[n] = {"new": new[:20], "removed": gone[:20], "error": item.get("error")}
            out.append(item)
        self.registry.save()
        result: Dict[str, Any] = {"providers": out, "policy": {"availability_ttl_s": AVAILABILITY_TTL_S, "pricing_ttl_s": PRICING_TTL_S}}
        sel = p.get("selected")
        if sel:
            result["selection"] = self._selection_state(str(sel))
        meaningful = {n: c for n, c in changes.items() if c["new"] or c["removed"]}
        rp = self._report_path()
        if rp and (meaningful or sel):
            try:
                doc = {"at": now, "seen": False, "changes": meaningful}
                if sel and result["selection"]["state"] == "unavailable":
                    doc["selection"] = result["selection"]
                tmp = rp + ".tmp"
                with open(tmp, "w", encoding="utf-8") as f:
                    json.dump(doc, f)
                os.replace(tmp, rp)
            except OSError:
                pass  # the report is a convenience; the registry itself is already saved
        return result

    def _selection_state(self, ident: str) -> Dict[str, Any]:
        """What the registry knows about the person's selected model. It never changes the selection."""
        rec = self.registry.get(ident)
        if rec is None:
            return {"id": ident, "state": "unknown", "note": "not in the model registry (a model entered by hand is kept as it is)"}
        state = "unavailable" if rec.availability == "unavailable" else ("available" if rec.availability == "available" else "unknown")
        out: Dict[str, Any] = {"id": ident, "state": state}
        if state == "unavailable":
            out["note"] = "the provider no longer lists it; your selection was NOT changed (choose another with /models)"
        return out

    def status(self, p: dict) -> dict:
        """Cache and synchronisation status per provider, from the registry file alone: no network. When did each provider's list last refresh
        successfully, how many models are cached, how many are available, is it due for a refresh, and what the selected model's state is."""
        now = self.clock()
        names = [p["provider"]] if p.get("provider") else sorted(set(self.providers) | set(r.provider for r in self.registry.all()))
        rows = []
        for n in names:
            recs = self.registry.for_provider(n)
            ok = max([r.last_success or 0 for r in recs], default=0)
            checked = max([r.last_checked or 0 for r in recs], default=0)
            avail = sum(1 for r in recs if r.availability == "available")
            gone = sum(1 for r in recs if r.availability == "unavailable")
            if not recs:
                state = "never"
            elif now - checked > AVAILABILITY_TTL_S:
                state = "stale"
            else:
                state = "fresh"
            rows.append({"provider": n, "models": len(recs), "available": avail, "unavailable": gone, "last_success": ok or None,
                         "last_success_age_s": None if not ok else round(now - ok), "state": state, "configured": n in self.providers})
        out: Dict[str, Any] = {"providers": rows, "policy": {"availability_ttl_s": AVAILABILITY_TTL_S}}
        if p.get("selected"):
            out["selection"] = self._selection_state(str(p["selected"]))
        rp = self._report_path()
        if rp and os.path.exists(rp):
            try:
                with open(rp, encoding="utf-8") as f:
                    out["last_changes"] = json.load(f)
            except (OSError, ValueError):
                pass
        out["text"] = self._status_text(out, now)
        return out

    @staticmethod
    def _age(sec: Optional[float]) -> str:
        if sec is None:
            return "never"
        sec = int(sec)
        return f"{sec}s ago" if sec < 90 else (f"{sec // 60} min ago" if sec < 5400 else (f"{sec // 3600} h ago" if sec < 172800 else f"{sec // 86400} d ago"))

    def _status_text(self, out: dict, now: float) -> str:
        lines = ["Model registry (cached; /models refresh asks the providers again)"]
        for r in out["providers"]:
            extra = f", {r['unavailable']} no longer listed" if r["unavailable"] else ""
            lines.append(f"  {r['provider']}: {r['models']} cached, {r['available']} available{extra}; last successful refresh {self._age(r['last_success_age_s'])} [{r['state']}]"
                         + ("" if r["configured"] else " (provider not configured now)"))
        if not out["providers"]:
            lines.append("  nothing cached yet: add a provider with /provider, its models are discovered at once")
        sel = out.get("selection")
        if sel:
            lines.append(f"  your model {sel['id']}: {sel['state']}" + (f" - {sel['note']}" if sel.get("note") else ""))
        return "\n".join(lines)

    def local_discover(self, p: dict) -> dict:
        found = local.discover(p.get("paths"), p.get("manifest"), p.get("ollama_url"))
        name = p.get("provider") or "local"
        added = 0
        for info in found["infos"]:
            if self.registry.apply_discovery(name, info, p.get("ollama_url") or "", True, self.clock()) == "added":
                added += 1
        self.registry.save()
        return {"found": len(found["infos"]), "added": added, "problems": found["problems"], "provider": name}

    def benchmark(self, p: dict) -> dict:
        key = self.resolve(p.get("id", ""))
        rec = self.registry.get(key)
        cats = p.get("categories") or None
        pl = benchmark.plan(rec, cats, int(p.get("long_context_tokens", 3000)))
        if p.get("plan_only"):
            return {"plan": pl}
        prov = self.providers.get(rec.provider)
        if prov is None:
            raise IntelError(f"provider '{rec.provider}' is not configured")
        try:
            res = benchmark.run(rec, prov, cats, authorize=bool(p.get("authorize")), max_cost_usd=p.get("max_cost_usd"),
                                long_context_tokens=int(p.get("long_context_tokens", 3000)))
        except benchmark.Refused as e:
            return {"refused": str(e), "plan": pl}
        self.bench.add(key, res)
        if res.get("ttft_ms") is not None:
            rec.ttft_ms_avg = res["ttft_ms"]
            rec.prov["ttft_ms_avg"] = {"status": "verified", "source": "Nexdra benchmark", "updated": self.clock(), "confidence": 1.0}
            self.registry._dirty.add(rec.key)
        self.registry.save()
        return {"result": {k: v for k, v in res.items() if k != "results"}, "plan": pl}
