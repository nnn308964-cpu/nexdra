"""Model discovery (spec section 10). Discovery differs per provider and is never assumed to work:
a provider without a model list reports that manual registration is required."""
from __future__ import annotations

import time
from dataclasses import dataclass
from typing import Callable, Dict, List, Optional

from .provider import Provider
from .registry import ModelRegistry
from .types import ErrorKind, ProviderError

Emit = Callable[[str, dict], None]


@dataclass
class DiscoveryReport:
    provider: str
    reachable: bool = False
    listed: int = 0
    added: int = 0
    updated: int = 0
    marked_unavailable: int = 0
    skipped: int = 0
    note: str = ""
    error: str = ""


class Discovery:
    def __init__(self, registry: ModelRegistry, providers: Dict[str, Provider], endpoints: Optional[Dict[str, str]] = None,
                 emit: Optional[Emit] = None, clock: Callable[[], float] = time.time):
        self.registry, self.providers = registry, providers
        self.endpoints = endpoints or {}
        self.emit = emit or (lambda t, p: None)
        self.clock = clock

    def _set(self, key: str, availability: str, error: str = "") -> int:
        changed = self.registry.mark_availability(key, availability, error, self.clock())
        if changed:
            self.emit("model.availability.changed", {"model": key, "availability": availability})
        return 1 if changed and availability == "unavailable" else 0

    def discover(self, name: str) -> DiscoveryReport:
        rep = DiscoveryReport(name)
        p = self.providers.get(name)
        if p is None:
            rep.error = "unknown provider"
            return rep
        now = self.clock()
        # ONE model-list request: a successful listing is itself the reachability check, so
        # check_connection() (which lists again) is deliberately not called here.
        try:
            infos = p.list_models()
            rep.reachable = True
        except ProviderError as e:
            rep.error = f"{e.kind.value}: {e.message}"
            if e.kind in (ErrorKind.UNSUPPORTED, ErrorKind.BLOCKED, ErrorKind.FORBIDDEN):
                # Listing is unavailable or refused, which does not show that registered models stopped
                # working. Nothing is marked unavailable and nothing is deleted: models can still be
                # registered and selected by hand, and they stay unverified.
                rep.note = ("model listing is not available (" + e.kind.value + "); register models manually. "
                            "Manually registered models are NOT verified by this result")
                if e.kind == ErrorKind.UNSUPPORTED and e.status is None:
                    rep.error = ""
                return rep
            if e.kind not in (ErrorKind.CONNECTION, ErrorKind.TIMEOUT, ErrorKind.SERVER):
                # A bad answer, a refused request or an odd format says something about the LISTING, not about whether the
                # models still work: what is already known stays exactly as it was.
                rep.note = "the model list could not be read (%s); the models already known were left unchanged" % e.kind.value
                return rep
            for r in self.registry.for_provider(name):
                rep.marked_unavailable += self._set(r.key, "unavailable", rep.error)
            return rep
        except Exception as ex:  # noqa: BLE001 - one provider's surprise must not stop discovery, or the others
            rep.error = "unexpected_response: the provider's model list could not be understood (%s)" % type(ex).__name__
            rep.note = "the models already known were left unchanged"
            return rep
        rep.listed = len(infos)
        seen = set()
        for info in infos:
            try:
                status = self.registry.apply_discovery(name, info, self.endpoints.get(name, ""), p.is_local, now)
            except Exception:  # noqa: BLE001 - one malformed entry is skipped, the rest are kept
                rep.skipped += 1
                continue
            seen.add(info.model_id)
            if status == "added":
                rep.added += 1
                self.emit("model.discovered", {"model": f"{name}/{info.model_id}"})
            else:
                rep.updated += 1
        # Models this provider previously listed but no longer does: unavailable, not deleted.
        for r in self.registry.for_provider(name):
            if r.discovery_source == "provider_list" and r.model_id not in seen:
                rep.marked_unavailable += self._set(r.key, "unavailable", "no longer listed by the provider")
        return rep

    def discover_all(self) -> List[DiscoveryReport]:
        reports = []
        for n in sorted(self.providers):
            try:
                reports.append(self.discover(n))
            except Exception as ex:  # noqa: BLE001 - every provider gets its own report, whatever happens to another
                reports.append(DiscoveryReport(n, error="unexpected: %s" % type(ex).__name__))
        return reports

    def verify(self, key: str) -> bool:
        """Connection check for one registered model's provider; sets availability and verification."""
        r = self.registry.get(key)
        p = self.providers.get(r.provider) if r else None
        if p is None:
            return False
        try:
            p.check_connection()
            self._set(key, "available")
            r.verification = "probed"
            return True
        except ProviderError as e:
            if e.kind == ErrorKind.UNSUPPORTED:
                return False  # cannot verify; availability stays as it was
            self._set(key, "unavailable", f"{e.kind.value}: {e.message}")
            return False
