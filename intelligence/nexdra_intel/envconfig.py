"""Provider configuration from environment variables, for the common single-provider setup:

  NEXDRA_PROVIDER   gemini | openrouter | openai | anthropic | groq | ollama-cloud
  NEXDRA_API_KEY    the key (read from the environment only; never written to files, events or logs)
  NEXDRA_MODEL      model id, e.g. gemini-2.5-flash or anthropic/claude-sonnet-4.5
  NEXDRA_BASE_URL   optional override (https, or http on loopback only)
Optional fallback, used when the primary fails in a way another model could fix (rate limit, outage, ...):
  NEXDRA_FALLBACK_PROVIDER / NEXDRA_FALLBACK_API_KEY / NEXDRA_FALLBACK_MODEL / NEXDRA_FALLBACK_BASE_URL

Model ids and provider names are NOT validated against a live model list here: the first request tells the truth.
"""
from __future__ import annotations

import urllib.parse
from dataclasses import dataclass
from typing import Dict, List, Mapping, Optional, Tuple

from . import http
from .provider import Provider
from .providers.anthropic import AnthropicProvider
from .providers.gemini import GeminiProvider
from .providers.openai_compat import OpenAICompatProvider
from .providers.openrouter import DEFAULT_BASE_URL as OPENROUTER_URL, OpenRouterProvider

KINDS = {
    "gemini": (GeminiProvider, "https://generativelanguage.googleapis.com"),
    "openrouter": (OpenRouterProvider, OPENROUTER_URL),
    "openai": (OpenAICompatProvider, "https://api.openai.com/v1"),
    "anthropic": (AnthropicProvider, "https://api.anthropic.com"),
    "groq": (OpenAICompatProvider, "https://api.groq.com/openai/v1"),
    "ollama-cloud": (OpenAICompatProvider, "https://ollama.com/v1"),
}


class EnvConfigError(Exception):
    pass


@dataclass
class EnvProviders:
    providers: Dict[str, Provider]
    models: List[Tuple[str, str]]  # (provider name, model id) in preference order; first = primary

    @property
    def preferred_key(self) -> str:
        return f"{self.models[0][0]}/{self.models[0][1]}" if self.models else ""


def _check_url(url: str, what: str) -> str:
    u = urllib.parse.urlparse(url)
    if u.scheme == "https" and u.hostname:
        return url
    if u.scheme == "http" and http.is_loopback(url):
        return url
    raise EnvConfigError(f"{what} must be an https URL (plain http is only allowed for localhost): the API key travels in a header")


def _one(env: Mapping[str, str], prefix: str, suffix_name: str) -> Optional[Tuple[str, Provider, str]]:
    kind = env.get(f"{prefix}PROVIDER", "").strip().lower()
    if not kind:
        return None
    if kind not in KINDS:
        raise EnvConfigError(f"{prefix}PROVIDER '{kind}' is not supported; use one of: {', '.join(sorted(KINDS))}")
    model = env.get(f"{prefix}MODEL", "").strip()
    if not model:
        raise EnvConfigError(f"{prefix}MODEL is required when {prefix}PROVIDER is set")
    cls, default_url = KINDS[kind]
    url = _check_url(env.get(f"{prefix}BASE_URL", "").strip() or default_url, f"{prefix}BASE_URL")
    key_env = f"{prefix}API_KEY"
    if not env.get(key_env, "").strip() and not http.is_loopback(url):
        raise EnvConfigError(f"{key_env} is not set (the {kind} API needs a key; it is read from the environment only)")
    name = f"{kind}{suffix_name}"
    return name, cls(name=name, base_url=url, api_key_env=key_env), model


def from_env(env: Mapping[str, str]) -> Optional[EnvProviders]:
    """None when NEXDRA_PROVIDER is not set. Raises EnvConfigError for anything inconsistent."""
    primary = _one(env, "NEXDRA_", "")
    if primary is None:
        if any(env.get(k) for k in ("NEXDRA_API_KEY", "NEXDRA_MODEL", "NEXDRA_FALLBACK_PROVIDER")):
            raise EnvConfigError("NEXDRA_PROVIDER is not set but other NEXDRA_* provider variables are")
        return None
    out = EnvProviders({primary[0]: primary[1]}, [(primary[0], primary[2])])
    fb = _one(env, "NEXDRA_FALLBACK_", "-fallback")
    if fb is not None:
        out.providers[fb[0]] = fb[1]
        out.models.append((fb[0], fb[2]))
    return out
