"""OpenRouter (https://openrouter.ai/api/v1): OpenAI-compatible chat completions plus a richer model list.
Verified ONLY against a local mock server in this repository, NOT against the real service."""
from __future__ import annotations

from typing import List

from .. import http, pricing
from ..types import ErrorKind, ModelInfo, ProviderError
from .openai_compat import OpenAICompatProvider

DEFAULT_BASE_URL = "https://openrouter.ai/api/v1"


class OpenRouterProvider(OpenAICompatProvider):
    # Optional attribution headers OpenRouter documents; they carry no secrets.
    ATTRIBUTION = {"X-OpenRouter-Title": "Nexdra", "X-Title": "Nexdra"}  # the docs name the first; the second is also accepted

    def _headers(self) -> dict:
        return {**super()._headers(), **self.ATTRIBUTION}

    def list_models(self) -> List[ModelInfo]:
        obj = http.request_json("GET", f"{self.base_url}/models", self._headers(), None, 20.0, self.name, (self._key(),))
        data = obj.get("data")
        if not isinstance(data, list):
            raise ProviderError(ErrorKind.BAD_RESPONSE, "model list has no data array", self.name)
        out: List[ModelInfo] = []
        for m in data:
            if not isinstance(m, dict) or not m.get("id"):
                continue
            params = m.get("supported_parameters")
            params = params if isinstance(params, list) else None
            arch = m.get("architecture") if isinstance(m.get("architecture"), dict) else {}
            inputs = arch.get("input_modalities") if isinstance(arch.get("input_modalities"), list) else None
            top = m.get("top_provider") if isinstance(m.get("top_provider"), dict) else {}
            out.append(ModelInfo(
                model_id=str(m["id"]), display_name=str(m.get("name") or ""),
                context_tokens=m.get("context_length") if isinstance(m.get("context_length"), int) else None,
                max_output_tokens=top.get("max_completion_tokens") if isinstance(top.get("max_completion_tokens"), int) else None,
                streaming=True,
                # Listed parameters are the provider's statement; a missing list stays UNKNOWN (None), never False.
                tools=("tools" in params) if params is not None else None,
                structured=("structured_outputs" in params or "response_format" in params) if params is not None else None,
                vision=("image" in inputs) if inputs is not None else None,
                extra=self._extra(m, params, arch, inputs)))
        return out

    @staticmethod
    def _extra(m: dict, params, arch: dict, inputs) -> dict:
        """Catalog facts OpenRouter states. A fact the catalog does not state is simply absent (UNKNOWN)."""
        x: dict = {"execution": "cloud"}
        if isinstance(m.get("description"), str) and m["description"]:
            x["description"] = m["description"][:600]
        if isinstance(m.get("created"), (int, float)) and not isinstance(m.get("created"), bool):
            x["created"] = float(m["created"])
        outputs = arch.get("output_modalities") if isinstance(arch.get("output_modalities"), list) else None
        if inputs is not None:
            x["input_modalities"] = [str(i) for i in inputs]
            x["audio"], x["video"], x["files"] = ("audio" in inputs), ("video" in inputs), ("file" in inputs)
        if outputs is not None:
            x["output_modalities"] = [str(i) for i in outputs]
        if isinstance(arch.get("tokenizer"), str) and arch["tokenizer"]:
            x["tokenizer"] = arch["tokenizer"]
        if params is not None:
            x["supported_parameters"] = [str(p) for p in params]
            x["reasoning"] = ("reasoning" in params) or ("include_reasoning" in params)
            x["json_mode"] = "response_format" in params
        pr = m.get("pricing")
        x.update(pricing.openrouter(pr))
        if isinstance(pr, dict) and "input_cache_read" in pr:
            x["prompt_caching"] = True
        mid = str(m.get("id") or "")
        if "/" in mid:
            x["developer"] = mid.split("/", 1)[0]  # derived from the id prefix; recorded as 'derived', not verified
        return x
