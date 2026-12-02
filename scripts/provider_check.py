#!/usr/bin/env python3
"""Live smoke test of YOUR provider configuration, using the same adapters the agent uses.

    NEXDRA_PROVIDER=gemini NEXDRA_API_KEY=... NEXDRA_MODEL=gemini-2.5-flash python3 scripts/provider_check.py [--tools]

It lists the provider's models, sends one tiny streamed request and (with --tools) checks that the model can
call a tool. It makes real network calls with YOUR key (a few tokens' worth) and never prints the key.
Exit status: 0 = the request worked, 1 = it did not, 2 = configuration problem.
"""
import os
import sys
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "intelligence"))

from nexdra_intel.envconfig import EnvConfigError, from_env  # noqa: E402
from nexdra_intel.types import Message, ProviderError, Request, ToolDef  # noqa: E402


def say(s: str) -> None:
    print(s, flush=True)


def scrub(text: str) -> str:
    """Belt and braces: an error message must never carry the key."""
    for k in ("NEXDRA_API_KEY", "NEXDRA_FALLBACK_API_KEY"):
        v = os.environ.get(k, "")
        if v:
            text = text.replace(v, "<key>")
    return text


def main(argv) -> int:
    try:
        cfg = from_env(os.environ)
    except EnvConfigError as e:
        say(f"configuration problem: {scrub(str(e))}")
        return 2
    if cfg is None:
        say("NEXDRA_PROVIDER is not set. Set NEXDRA_PROVIDER (gemini | openrouter | openai | anthropic), NEXDRA_API_KEY and NEXDRA_MODEL.")
        return 2
    name, model = cfg.models[0]
    prov = cfg.providers[name]
    say(f"provider: {name}   model: {model}   endpoint: {getattr(prov, 'base_url', '?')}   key: {'set' if os.environ.get('NEXDRA_API_KEY') else 'not set'}")

    try:
        t = time.time()
        models = prov.list_models()
        ids = [m.model_id for m in models]
        say(f"model list: {len(ids)} model(s) in {time.time() - t:.1f}s" + (f"; this model {'is' if model in ids else 'is NOT'} in the list" if ids else ""))
    except ProviderError as e:
        say(f"model list: failed ({e.kind.name}): {scrub(str(e))}   (not fatal: you can still use a model id you know)")

    req = Request(model=model, messages=(Message("user", "Reply with exactly the word OK."),), max_tokens=32, timeout=60.0)
    chunks = []
    try:
        t = time.time()
        r = prov.generate_streamed(req, None, chunks.append)
    except ProviderError as e:
        say(f"request: FAILED ({e.kind.name}): {scrub(str(e))}")
        return 1
    say(f"request: ok in {time.time() - t:.1f}s, {len(chunks)} streamed chunk(s), finish={r.finish_reason}, "
        f"tokens in/out={r.usage.input_tokens}/{r.usage.output_tokens}")
    say(f"reply: {r.text.strip()[:200]!r}")

    if "--tools" in argv:
        tool = ToolDef("get_weather", "Get the weather for a city.", {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]})
        req = Request(model=model, messages=(Message("user", "What is the weather in Paris? Use the tool."),), tools=(tool,), max_tokens=128, timeout=60.0)
        try:
            r = prov.generate_streamed(req, None, None)
        except ProviderError as e:
            say(f"tool call: FAILED ({e.kind.name}): {scrub(str(e))}")
            return 1
        if r.tool_calls:
            say(f"tool call: ok ({r.tool_calls[0].name} {r.tool_calls[0].arguments})")
        else:
            say("tool call: the model answered without calling the tool (the agent needs a model that does)")
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
