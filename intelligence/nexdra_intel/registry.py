"""Model registry (spec section 11). Unknown capabilities stay None (UNKNOWN); user-declared values
are never overwritten by discovery; stale availability never destroys stored configuration."""
from __future__ import annotations

import contextlib
import json
import os
import threading
import time
from dataclasses import asdict, dataclass, field
from typing import Dict, List, Optional

CAPS = ("streaming", "tools", "vision", "structured")
NUMERIC = ("context_tokens", "max_output_tokens")
# Catalog facts beyond the basics (spec 9). A provider's ModelInfo.extra may carry any of these; nothing else is accepted.
EXTRA_FIELDS = ("description", "developer", "family", "created", "input_modalities", "output_modalities",
                "supported_parameters", "tokenizer", "architecture", "max_input_tokens", "cost_per_mtok_in",
                "cost_per_mtok_out", "cost_per_mtok_cached", "cost_per_mtok_cached_write", "price_per_request",
                "price_per_image", "pricing_raw", "pricing_unit", "reasoning", "prompt_caching", "json_mode", "audio",
                "video", "files", "license", "open_source", "parameters", "quantization", "size_bytes",
                "free_tier", "requires_credits", "coding", "execution")


@dataclass
class ModelRecord:
    provider: str
    model_id: str
    display_name: str = ""
    endpoint: str = ""
    is_local: bool = False
    # capabilities and limits: None means UNKNOWN
    context_tokens: Optional[int] = None
    max_output_tokens: Optional[int] = None
    streaming: Optional[bool] = None
    tools: Optional[bool] = None
    vision: Optional[bool] = None
    structured: Optional[bool] = None
    # user-declared routing hints (never inferred)
    quality_tier: Optional[int] = None  # 1 (basic) .. 5 (best)
    strengths: List[str] = field(default_factory=list)  # e.g. ["code", "reasoning"]
    cost_per_mtok_in: Optional[float] = None
    cost_per_mtok_out: Optional[float] = None
    # catalog facts (None / empty = UNKNOWN); where each came from is in `prov`
    description: Optional[str] = None
    developer: Optional[str] = None
    family: Optional[str] = None
    created: Optional[float] = None
    input_modalities: Optional[List[str]] = None
    output_modalities: Optional[List[str]] = None
    supported_parameters: Optional[List[str]] = None
    tokenizer: Optional[str] = None
    architecture: Optional[str] = None
    max_input_tokens: Optional[int] = None
    cost_per_mtok_cached: Optional[float] = None
    cost_per_mtok_cached_write: Optional[float] = None
    price_per_request: Optional[float] = None
    price_per_image: Optional[float] = None
    pricing_raw: Optional[dict] = None
    pricing_unit: Optional[str] = None
    reasoning: Optional[bool] = None
    prompt_caching: Optional[bool] = None
    json_mode: Optional[bool] = None
    audio: Optional[bool] = None
    video: Optional[bool] = None
    files: Optional[bool] = None
    license: Optional[str] = None
    open_source: Optional[bool] = None
    parameters: Optional[str] = None
    quantization: Optional[str] = None
    size_bytes: Optional[int] = None
    free_tier: Optional[str] = None
    requires_credits: Optional[bool] = None
    coding: Optional[bool] = None
    execution: Optional[str] = None  # cloud | local | hybrid
    # Provenance per field: {"field": {"status": reported|declared|derived|estimated|verified, "source": str,
    # "updated": epoch, "confidence": 0..1}}. A field without an entry is UNKNOWN or unrecorded.
    prov: dict = field(default_factory=dict)
    pricing_checked: Optional[float] = None  # pricing and availability are refreshed on independent schedules
    # state
    availability: str = "unknown"  # available | unavailable | unknown
    last_checked: Optional[float] = None
    last_success: Optional[float] = None
    last_error: str = ""
    discovery_source: str = "manual"  # manual | config | provider_list
    verification: str = "unverified"  # unverified | declared | probed
    declared_fields: List[str] = field(default_factory=list)
    # observations
    observed_calls: int = 0
    observed_failures: int = 0
    latency_ms_avg: Optional[float] = None
    tokens_per_sec_avg: Optional[float] = None  # end-to-end (includes network and prompt processing), from real calls
    ttft_ms_avg: Optional[float] = None  # only ever set by a benchmark that measured it

    @property
    def key(self) -> str:
        return f"{self.provider}/{self.model_id}"


class ModelRegistry:
    def __init__(self, path: Optional[str] = None):
        self._path = path
        self._lock = threading.RLock()
        self._models: Dict[str, ModelRecord] = {}
        self._dirty = set()  # keys changed here since the last load/save: only these overwrite what is on disk
        if path and os.path.exists(path):
            self._load()

    # ---- persistence (atomic write; corrupt file is an error, never silently discarded)
    @staticmethod
    def _read_file(path: str) -> Dict[str, "ModelRecord"]:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
        if not isinstance(data, dict) or not isinstance(data.get("models"), list):
            raise ValueError("registry file is malformed")
        out = {}
        for raw in data["models"]:
            known = {k: v for k, v in raw.items() if k in ModelRecord.__dataclass_fields__}
            r = ModelRecord(**known)
            out[r.key] = r
        return out

    def _load(self) -> None:
        self._models.update(self._read_file(self._path))

    @contextlib.contextmanager
    def _file_lock(self, timeout: float = 15.0):
        """Exclusive lock shared by every process using this registry file. flock where available (released by the
        OS if the holder dies); otherwise an O_EXCL lock file that is taken over when older than 60 s."""
        lock_path = self._path + ".lock"
        os.makedirs(os.path.dirname(os.path.abspath(self._path)), exist_ok=True)
        try:
            import fcntl
        except ImportError:
            fcntl = None
        if fcntl is not None:
            with open(lock_path, "a") as lf:
                deadline = time.time() + timeout
                while True:
                    try:
                        fcntl.flock(lf, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        break
                    except OSError:
                        if time.time() > deadline:
                            raise TimeoutError("could not lock the model registry (another process holds it)") from None
                        time.sleep(0.02)
                try:
                    yield
                finally:
                    fcntl.flock(lf, fcntl.LOCK_UN)
            return
        deadline = time.time() + timeout
        while True:
            try:
                fd = os.open(lock_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
                os.close(fd)
                break
            except FileExistsError:
                try:
                    if time.time() - os.path.getmtime(lock_path) > 60:
                        os.unlink(lock_path)
                        continue
                except OSError:
                    pass
                if time.time() > deadline:
                    raise TimeoutError("could not lock the model registry (another process holds it)") from None
                time.sleep(0.05)
        try:
            yield
        finally:
            try:
                os.unlink(lock_path)
            except OSError:
                pass

    def save(self) -> None:
        """Read-merge-write under an inter-process lock: records changed here win, everything else on disk
        (added by other processes meanwhile) is kept. A corrupt file is an error, never overwritten."""
        if not self._path:
            return
        with self._lock, self._file_lock():
            merged = self._read_file(self._path) if os.path.exists(self._path) else {}
            for k, r in self._models.items():
                if k in self._dirty or k not in merged:
                    merged[k] = r
            self._models = merged
            payload = {"version": 1, "models": [asdict(r) for r in self._models.values()]}
            tmp = f"{self._path}.{os.getpid()}.tmp"
            with open(tmp, "w", encoding="utf-8") as f:
                json.dump(payload, f, indent=1, sort_keys=True)
            os.replace(tmp, self._path)
            self._dirty.clear()

    # ---- access
    def get(self, key: str) -> Optional[ModelRecord]:
        with self._lock:
            return self._models.get(key)

    def all(self) -> List[ModelRecord]:
        with self._lock:
            return sorted(self._models.values(), key=lambda r: r.key)

    def for_provider(self, provider: str) -> List[ModelRecord]:
        return [r for r in self.all() if r.provider == provider]

    # ---- registration
    def register_manual(self, provider: str, model_id: str, **fields) -> ModelRecord:
        """Manual registration: every supplied field is user-declared and protected from discovery."""
        with self._lock:
            r = self._models.get(f"{provider}/{model_id}") or ModelRecord(provider, model_id)
            for k, v in fields.items():
                if k not in ModelRecord.__dataclass_fields__ or k in ("provider", "model_id", "declared_fields"):
                    raise ValueError(f"unknown model field '{k}'")
                setattr(r, k, v)
                if k not in r.declared_fields:
                    r.declared_fields.append(k)
                r.prov[k] = {"status": "declared", "source": "declared by the user or configuration", "updated": time.time(), "confidence": 1.0}
            r.verification = "declared" if r.verification == "unverified" else r.verification
            self._models[r.key] = r
            self._dirty.add(r.key)
            return r

    def apply_discovery(self, provider: str, info, endpoint: str, is_local: bool, now: float) -> str:
        """Merges what a provider reported. Returns 'added' or 'updated'."""
        with self._lock:
            key = f"{provider}/{info.model_id}"
            r = self._models.get(key)
            status = "updated"
            if r is None:
                r = ModelRecord(provider, info.model_id, discovery_source="provider_list")
                status = "added"
            r.endpoint, r.is_local = r.endpoint or endpoint, is_local
            if info.display_name and "display_name" not in r.declared_fields:
                r.display_name = info.display_name
            src = f"{provider} model list"
            for k in NUMERIC + CAPS:
                v = getattr(info, k)
                if v is not None and k not in r.declared_fields:
                    setattr(r, k, v)
                    r.prov[k] = {"status": "reported", "source": src, "updated": now, "confidence": 0.9}
            for k, v in (getattr(info, "extra", None) or {}).items():
                if k in EXTRA_FIELDS and v is not None and k not in r.declared_fields:
                    setattr(r, k, v)
                    status, conf = ("derived", 0.6) if k in ("developer", "family") else ("reported", 0.9)
                    r.prov[k] = {"status": status, "source": src, "updated": now, "confidence": conf}
                    if k.startswith("cost_per_mtok") or k.startswith("price_per") or k == "pricing_raw":
                        r.pricing_checked = now
            r.availability, r.last_checked, r.last_success, r.last_error = "available", now, now, ""
            self._models[key] = r
            self._dirty.add(key)
            return status

    def ensure(self, provider: str, model_id: str, source: str = "config") -> ModelRecord:
        """Makes sure a record exists for a model the configuration names, WITHOUT claiming anything about it: it stays
        unverified and every spec field stays unknown, so a card can always be built for it."""
        with self._lock:
            key = f"{provider}/{model_id}"
            r = self._models.get(key)
            if r is None:
                r = ModelRecord(provider, model_id, discovery_source=source)
                self._models[key] = r
                self._dirty.add(key)
            return r

    def mark_availability(self, key: str, availability: str, error: str = "", now: Optional[float] = None) -> bool:
        """Returns True when the availability value changed."""
        with self._lock:
            r = self._models.get(key)
            if r is None:
                return False
            self._dirty.add(key)
            changed = r.availability != availability
            r.availability = availability
            r.last_checked = now if now is not None else time.time()
            r.last_error = error
            if availability == "available":
                r.last_success = r.last_checked
            return changed

    def record_observation(self, key: str, ok: bool, latency_ms: Optional[float] = None, out_tokens: Optional[int] = None) -> None:
        with self._lock:
            r = self._models.get(key)
            if r is None:
                return
            self._dirty.add(key)
            r.observed_calls += 1
            if not ok:
                r.observed_failures += 1
            elif latency_ms is not None:
                r.latency_ms_avg = latency_ms if r.latency_ms_avg is None else 0.8 * r.latency_ms_avg + 0.2 * latency_ms
                r.prov["latency_ms_avg"] = {"status": "verified", "source": "measured by Nexdra on real calls", "updated": time.time(), "confidence": 1.0}
                if out_tokens and out_tokens > 0 and latency_ms and latency_ms > 0:
                    tps = out_tokens / (latency_ms / 1000.0)
                    r.tokens_per_sec_avg = tps if r.tokens_per_sec_avg is None else 0.8 * r.tokens_per_sec_avg + 0.2 * tps
                    r.prov["tokens_per_sec_avg"] = {"status": "verified", "source": "measured by Nexdra on real calls", "updated": time.time(), "confidence": 1.0}
