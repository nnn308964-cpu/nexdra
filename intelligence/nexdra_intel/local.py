"""Local model discovery (spec 10D): a manifest the user wrote, GGUF files on disk, and a local Ollama runtime.
Only what the source states is reported. Hardware: the file size is a measured lower bound for memory; the real need also
depends on the context length and the runtime, so no RAM/VRAM figure is ever computed from the parameter count."""
from __future__ import annotations

import json
import os
import struct
from typing import Any, Dict, List, Optional

from . import http
from .types import ModelInfo, ProviderError

# GGUF `general.file_type` values with an established meaning (llama.cpp ftype enum). Others are left unnamed.
FTYPE = {0: "F32", 1: "F16", 2: "Q4_0", 3: "Q4_1", 7: "Q8_0", 8: "Q5_0", 9: "Q5_1", 10: "Q2_K", 11: "Q3_K_S", 12: "Q3_K_M",
         13: "Q3_K_L", 14: "Q4_K_S", 15: "Q4_K_M", 16: "Q5_K_S", 17: "Q5_K_M", 18: "Q6_K"}
_SCALAR = {0: ("<B", 1), 1: ("<b", 1), 2: ("<H", 2), 3: ("<h", 2), 4: ("<I", 4), 5: ("<i", 4), 6: ("<f", 4), 7: ("<?", 1),
           10: ("<Q", 8), 11: ("<q", 8), 12: ("<d", 8)}


def _read_str(f) -> str:
    (n,) = struct.unpack("<Q", f.read(8))
    if n > 1 << 20:
        raise ValueError("string too long")
    return f.read(n).decode("utf-8", "replace")


def _read_val(f, t: int) -> Any:
    if t in _SCALAR:
        fmt, size = _SCALAR[t]
        return struct.unpack(fmt, f.read(size))[0]
    if t == 8:
        return _read_str(f)
    if t == 9:
        (et,) = struct.unpack("<I", f.read(4))
        (n,) = struct.unpack("<Q", f.read(8))
        if n > 5_000_000:
            raise ValueError("array too long")
        for _ in range(n):
            _read_val(f, et)
        return None
    raise ValueError(f"unknown gguf value type {t}")


def read_gguf(path: str) -> Dict[str, Any]:
    """The few header keys Nexdra uses. Stops at the first tokenizer array (the large part of the header)."""
    out: Dict[str, Any] = {}
    with open(path, "rb") as f:
        if f.read(4) != b"GGUF":
            raise ValueError("not a GGUF file")
        (_ver,) = struct.unpack("<I", f.read(4))
        _tensors, kvs = struct.unpack("<QQ", f.read(16))
        for _ in range(min(kvs, 400)):
            key = _read_str(f)
            (t,) = struct.unpack("<I", f.read(4))
            if key.startswith("tokenizer."):
                break
            v = _read_val(f, t)
            if key in ("general.architecture", "general.name", "general.file_type", "general.license", "general.size_label") or key.endswith(".context_length"):
                out[key] = v
    return out


def from_gguf(path: str) -> ModelInfo:
    size = os.path.getsize(path)
    base = os.path.splitext(os.path.basename(path))[0]
    x: Dict[str, Any] = {"execution": "local", "size_bytes": size}
    info = ModelInfo(model_id=base)
    try:
        h = read_gguf(path)
    except (OSError, ValueError, struct.error):
        info.extra = x  # unreadable header: only the file facts are stated
        return info
    if h.get("general.name"):
        info.display_name = str(h["general.name"])
    if h.get("general.architecture"):
        x["architecture"] = str(h["general.architecture"])
        ctx = h.get(f"{h['general.architecture']}.context_length")
        if isinstance(ctx, int) and ctx > 0:
            info.context_tokens = ctx
    if isinstance(h.get("general.file_type"), int) and h["general.file_type"] in FTYPE:
        x["quantization"] = FTYPE[h["general.file_type"]]
    if h.get("general.license"):
        x["license"] = str(h["general.license"])
    if h.get("general.size_label"):
        x["parameters"] = str(h["general.size_label"])
    info.extra = x
    return info


def from_manifest(path: str) -> List[ModelInfo]:
    """[{"id": "...", "context_tokens": 8192, "tools": true, "quantization": "...", ...}] written by the user: declared facts."""
    with open(path, "r", encoding="utf-8") as f:
        items = json.load(f)
    out: List[ModelInfo] = []
    for it in items if isinstance(items, list) else []:
        if not isinstance(it, dict) or not it.get("id"):
            continue
        info = ModelInfo(model_id=str(it["id"]), display_name=str(it.get("name") or ""))
        for k in ("context_tokens", "max_output_tokens"):
            if isinstance(it.get(k), int):
                setattr(info, k, it[k])
        for k in ("streaming", "tools", "vision", "structured"):
            if isinstance(it.get(k), bool):
                setattr(info, k, it[k])
        info.extra = {"execution": "local", **{k: it[k] for k in ("architecture", "parameters", "quantization", "license", "open_source", "size_bytes", "description") if k in it}}
        out.append(info)
    return out


def from_ollama(base_url: str, timeout: float = 5.0) -> List[ModelInfo]:
    """Ollama's native /api/tags: size, family, parameter size and quantization are the runtime's own statements."""
    try:
        obj = http.request_json("GET", base_url.rstrip("/") + "/api/tags", {}, None, timeout, "ollama", ())
    except ProviderError:
        return []
    out: List[ModelInfo] = []
    for m in obj.get("models", []) if isinstance(obj, dict) else []:
        if not isinstance(m, dict) or not (m.get("name") or m.get("model")):
            continue
        d = m.get("details") if isinstance(m.get("details"), dict) else {}
        x: Dict[str, Any] = {"execution": "local"}
        if isinstance(m.get("size"), int):
            x["size_bytes"] = m["size"]
        if d.get("family"):
            x["architecture"] = str(d["family"])
        if d.get("parameter_size"):
            x["parameters"] = str(d["parameter_size"])
        if d.get("quantization_level"):
            x["quantization"] = str(d["quantization_level"])
        out.append(ModelInfo(model_id=str(m.get("name") or m.get("model")), extra=x))
    return out


def discover(paths: Optional[List[str]] = None, manifest: Optional[str] = None, ollama_url: Optional[str] = None) -> Dict[str, Any]:
    """Runs every source that was given; one failing source never hides the others."""
    infos: List[ModelInfo] = []
    problems: List[str] = []
    for d in paths or []:
        try:
            for root, _dirs, files in os.walk(d):
                for fn in sorted(files):
                    if fn.lower().endswith(".gguf"):
                        infos.append(from_gguf(os.path.join(root, fn)))
        except OSError as e:
            problems.append(f"{d}: {e.strerror or e}")
    if manifest:
        try:
            infos += from_manifest(manifest)
        except (OSError, ValueError) as e:
            problems.append(f"manifest {manifest}: {e}")
    if ollama_url:
        got = from_ollama(ollama_url)
        if not got:
            problems.append(f"no models from Ollama at {ollama_url} (not running, or none installed)")
        infos += got
    return {"infos": infos, "problems": problems}
