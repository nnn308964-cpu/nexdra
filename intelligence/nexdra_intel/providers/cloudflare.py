"""Cloudflare Workers AI. Chat uses the OpenAI-compatible endpoint
(`https://api.cloudflare.com/client/v4/accounts/{ID}/ai/v1/chat/completions`). Model discovery is a
DIFFERENT, account-level endpoint (`GET .../accounts/{ID}/ai/models/search`) with its own response
envelope, so discovery and chat are kept apart. The shape of a model object and of `result_info` is not
documented by Cloudflare, so the parser accepts several shapes and never invents fields."""
from __future__ import annotations

import re
from typing import List, Optional
from urllib.parse import urlencode

from .. import http, pricing
from ..types import ErrorKind, ModelInfo, ProviderError
from .openai_compat import OpenAICompatProvider

API = "https://api.cloudflare.com/client/v4"
_ACCOUNT = re.compile(r"^(https://api\.cloudflare\.com/client/v4/accounts/([0-9a-fA-F]{32}))/ai/v1/?$")
MAX_PAGES = 20
PER_PAGE = 100
PERMISSION_HINT = ("the token needs the account-level Workers AI Read permission (an AI Gateway-only or "
                   "zone token is not enough); models can still be registered by hand")


def account_of(base_url: str) -> Optional[str]:
    m = _ACCOUNT.match(base_url.rstrip("/"))
    return m.group(2) if m else None


def model_id_of(m: dict) -> str:
    """Workers AI ids look like `@cf/meta/llama-3.1-8b-instruct`. Prefer the field that carries that form
    and keep it byte for byte."""
    for k in ("name", "id", "model", "model_id"):
        v = m.get(k)
        if isinstance(v, str) and v and (v.startswith("@") or "/" in v):
            return v
    for k in ("name", "id"):
        v = m.get(k)
        if isinstance(v, str) and v:
            return v
    return ""


class CloudflareProvider(OpenAICompatProvider):
    def __init__(self, name: str, base_url: str, api_key_env: str = "", local: bool = None):
        super().__init__(name, base_url, api_key_env, local=False if local is None else local)

    # ---- discovery (separate from chat)
    def search_url(self, page: int = 1, search: str = "", task: str = "Text Generation", author: str = "") -> str:
        acc = account_of(self.base_url)
        if acc is None:
            raise ProviderError(ErrorKind.INVALID_REQUEST,
                                "base_url must be https://api.cloudflare.com/client/v4/accounts/<32-hex id>/ai/v1", self.name)
        q = {"per_page": PER_PAGE, "page": page}
        if task:
            q["task"] = task
        if search:
            q["search"] = search
        if author:
            q["author"] = author
        return f"{API}/accounts/{acc}/ai/models/search?{urlencode(q)}"

    def _envelope(self, obj) -> list:
        if not isinstance(obj, dict):
            raise ProviderError(ErrorKind.BAD_RESPONSE, "model search returned no JSON object", self.name)
        if obj.get("success") is False or obj.get("errors"):
            errs = obj.get("errors") or []
            msgs = "; ".join(f"{e.get('code', '')} {e.get('message', '')}".strip() for e in errs if isinstance(e, dict))[:300]
            low = msgs.lower()
            kind = ErrorKind.FORBIDDEN if any(k in low for k in ("permission", "authentication", "not authorized", "forbidden", "unauthorized")) else ErrorKind.BAD_RESPONSE
            raise ProviderError(kind, f"Cloudflare refused the model search: {msgs or 'no detail'}. {PERMISSION_HINT}", self.name)
        res = obj.get("result")
        if isinstance(res, dict):
            res = res.get("models", res.get("result"))
        if not isinstance(res, list):
            raise ProviderError(ErrorKind.BAD_RESPONSE, "model search result is not a list", self.name)
        return res

    @staticmethod
    def _info(mid: str, m: dict) -> ModelInfo:
        """Opportunistic parse of the catalog entry. The `properties` layout ({property_id, value} pairs) is parsed
        defensively and has NOT been checked against the live API; any field that is not found stays UNKNOWN."""
        info = ModelInfo(model_id=mid)
        x: dict = {"execution": "cloud"}
        if isinstance(m.get("description"), str) and m["description"]:
            x["description"] = m["description"][:600]
        props = {}
        for p in m.get("properties") or []:
            if isinstance(p, dict) and isinstance(p.get("property_id"), str):
                props[p["property_id"]] = p.get("value")

        def as_int(v):
            try:
                n = int(float(str(v).replace(",", "")))
                return n if n > 0 else None
            except ValueError:
                return None
        info.context_tokens = as_int(props.get("context_window") or props.get("max_total_tokens"))
        if str(props.get("function_calling", "")).lower() in ("true", "false"):
            info.tools = str(props["function_calling"]).lower() == "true"
        if "price" in props:
            x.update(pricing.cloudflare(props["price"]))
        info.extra = x
        return info

    def list_models(self, search: str = "", task: str = "Text Generation", author: str = "") -> List[ModelInfo]:
        out: List[ModelInfo] = []
        seen = set()
        total_pages = None
        for page in range(1, MAX_PAGES + 1):
            try:
                obj = http.request_json("GET", self.search_url(page, search, task, author), self._headers(), None,
                                        15.0, self.name, (self._key(),))
            except ProviderError as e:
                if e.kind in (ErrorKind.FORBIDDEN, ErrorKind.AUTH):
                    raise ProviderError(e.kind, f"{e.message} {PERMISSION_HINT}", self.name, e.status) from None
                raise
            items = self._envelope(obj)
            info = obj.get("result_info") if isinstance(obj, dict) else None
            if isinstance(info, dict) and isinstance(info.get("total_pages"), int):
                total_pages = info["total_pages"]
            fresh = 0
            for m in items:
                if not isinstance(m, dict):
                    continue
                mid = model_id_of(m)
                if mid and mid not in seen:
                    seen.add(mid)
                    fresh += 1
                    out.append(self._info(mid, m))
            # Stop on an empty page, a page that adds nothing new (the server ignores `page`), or the known last page.
            if not items or fresh == 0 or len(items) < PER_PAGE and total_pages is None:
                break
            if total_pages is not None and page >= total_pages:
                break
        return out
