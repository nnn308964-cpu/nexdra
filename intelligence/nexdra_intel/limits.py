"""Output-size limits that do not need to be known in advance.

A provider's model list often lacks the output limit, and small or free models reject a request whose `max_tokens` (plus
the prompt) does not fit their context. Two helpers keep such a request from failing:

* `clamp_max_tokens` lowers `max_tokens` to what the registry says the model can do (never raises it).
* `smaller_max_tokens` reads the provider's refusal ("maximum context length is 4096 tokens ... requested 10310 ...") and
  returns a value that should fit, or None when the message is not about token limits at all.
"""
from __future__ import annotations

import re
from typing import Optional

FLOOR = 128


def clamp_max_tokens(requested: int, context_tokens: Optional[int], max_output_tokens: Optional[int], override: Optional[int] = None) -> int:
    """The `max_tokens` to send. Only ever lowers `requested`: a model with a 4k context is not asked for 8k of output."""
    mt = requested
    if override:
        mt = min(mt, override)
    if max_output_tokens and max_output_tokens > 0:
        mt = min(mt, max_output_tokens)
    if context_tokens and context_tokens > 0:
        mt = min(mt, max(FLOOR * 2, context_tokens // 2))
    return max(mt, FLOOR)


_TOKEN_TALK = re.compile(r"max_tokens|max_completion_tokens|maximum context|context length|context window|token limit|too many tokens|output tokens|max output", re.I)


def smaller_max_tokens(message: str, current: int) -> Optional[int]:
    """A smaller `max_tokens` that should fit, taken from the refusal message; None if the message is not about tokens or
    the request cannot get smaller."""
    if not _TOKEN_TALK.search(message):
        return None
    nums = [int(n.replace(",", "")) for n in re.findall(r"\d[\d,]*", message) if n.replace(",", "").isdigit()]
    new: Optional[int] = None
    m = re.search(r"(?:at most|no more than|maximum(?: value)? (?:is|of)|limit of|less than or equal to|<=)\s*(\d[\d,]*)", message, re.I)
    ctx = re.search(r"maximum context length (?:is|of)\s*(\d[\d,]*)", message, re.I)
    used = re.search(r"(\d[\d,]*)\s*(?:of|in the)\s*(?:text )?input", message, re.I) or re.search(r"(\d[\d,]*)\s*(?:tokens )?in the messages", message, re.I)
    if ctx and used:
        new = int(ctx.group(1).replace(",", "")) - int(used.group(1).replace(",", "")) - 64
    elif m:
        new = int(m.group(1).replace(",", ""))
    elif ctx:
        new = int(ctx.group(1).replace(",", "")) // 2
    if new is None or new >= current:
        new = current // 2
    if new < FLOOR or new >= current:
        return None
    _ = nums
    return new
