"""Tolerant reading of a JSON object that a weaker model wrote: tool-call arguments with a trailing comma, single quotes,
Python literals, a code fence around them, text before or after, or a missing closing brace after a complete value. It returns a dict only when
the repaired text parses as an object; anything else is None and the caller reports the original problem. It never guesses
values: it only fixes the punctuation around what the model wrote."""
from __future__ import annotations

import json
import re
from typing import Optional

_FENCE = re.compile(r"^```[a-zA-Z0-9_-]*\s*|\s*```$")


def _balance(text: str) -> str:
    """Appends the closing brackets a cut-off reply is missing (string and escape aware)."""
    stack, in_str, esc = [], False, False
    for ch in text:
        if in_str:
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
        elif ch == '"':
            in_str = True
        elif ch in "{[":
            stack.append("}" if ch == "{" else "]")
        elif ch in "}]" and stack:
            stack.pop()
    if in_str:
        return text  # cut off inside a string: the value itself is incomplete, so it is never completed here
    return text + "".join(reversed(stack))


def _single_to_double(text: str) -> str:
    if '"' in text or "'" not in text:
        return text
    return re.sub(r"'((?:[^'\\]|\\.)*)'", lambda m: json.dumps(m.group(1).replace("\\'", "'")), text)


def repair_json_object(text: str) -> Optional[dict]:
    if not isinstance(text, str) or not text.strip():
        return None
    t = _FENCE.sub("", text.strip()).strip()
    start = t.find("{")
    if start < 0:
        return None
    t = t[start:]
    candidates = [t]
    end = t.rfind("}")
    if end > 0:
        candidates.append(t[: end + 1])
    for c in candidates:
        c2 = _single_to_double(c)
        c2 = re.sub(r"\bTrue\b", "true", c2)
        c2 = re.sub(r"\bFalse\b", "false", c2)
        c2 = re.sub(r"\bNone\b", "null", c2)
        c2 = re.sub(r",\s*([}\]])", r"\1", c2)
        for attempt in (c2, _balance(c2), re.sub(r",\s*([}\]])", r"\1", _balance(c2.rstrip().rstrip(",")))):
            try:
                v = json.loads(attempt)
            except ValueError:
                continue
            if isinstance(v, dict):
                return v
    return None
