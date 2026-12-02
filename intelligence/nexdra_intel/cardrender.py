"""Terminal rendering of model cards and comparisons. Pure text. Width, colour and Unicode come from the caller, so the same
code serves a narrow Termux screen, a Linux terminal and a Windows console; with colour off the output is plain ASCII.
Unknown values print as `unknown` (or `not tested` for measurements nobody ran); nothing is filled in."""
from __future__ import annotations

import time
from typing import Any, List


class Style:
    def __init__(self, width: int = 60, color: bool = False, unicode: bool = False):
        self.width = max(24, min(int(width), 120))
        self.color, self.unicode = color, unicode

    def paint(self, code: str, s: str) -> str:
        return f"\x1b[{code}m{s}\x1b[0m" if self.color else s

    def rule(self) -> str:
        return ("━" if self.unicode else "=") * min(self.width, 60)

    def clip(self, s: str, n: int) -> str:
        s = str(s)
        return s if len(s) <= n else s[: max(1, n - 1)] + "~"


def _tok(n: Any) -> str:
    if n is None:
        return "unknown"
    n = int(n)
    if n >= 1_000_000:
        return f"{n / 1e6:.1f}M"
    if n >= 10_000:
        return f"{n // 1000}K"
    if n >= 1000:
        return f"{n / 1000:.1f}K"
    return str(n)


def _price(f: dict) -> str:
    return "unknown" if f.get("v") is None else f"${f['v']:.4g} / 1M tokens"


def _yn(f: dict) -> str:
    v = f.get("v")
    if v is None:
        return "Unknown"
    base = "Yes" if v else "No"
    return base if f.get("s") in ("reported", "verified", "declared") else f"{base} ({f.get('s')})"


def _row(st: Style, label: str, value: Any) -> str:
    lw = min(14, max(8, st.width // 3))
    return f"{label:<{lw}} {st.clip(value, st.width - lw - 1)}"


def _ts(t: Any) -> str:
    return time.strftime("%Y-%m-%d %H:%M UTC", time.gmtime(t)) if isinstance(t, (int, float)) else "never"


def render_card(c: dict, st: Style) -> str:
    L: List[str] = [st.rule(), st.paint("1", "MODEL INFORMATION"), st.rule(), ""]
    idt, bil, ctx, cap, tec, per, av, fr = (c[k] for k in ("identity", "billing", "context", "capabilities", "technical", "performance", "availability", "freshness"))
    L.append(_row(st, "Name", idt["name"]["v"] or idt["model_id"]))
    L.append(_row(st, "Provider", c["provider"] + (f" ({c['provider_type']})" if c["provider_type"] != "unknown" else "")))
    L.append(_row(st, "Model ID", idt["model_id"]))
    L.append(_row(st, "Developer", _with_status(idt["developer"])))
    L.append(_row(st, "Family", idt["family"]["v"] or "unknown"))
    if idt["description"]["v"]:
        L.append(_row(st, "About", idt["description"]["v"][:160]))
    L.append(_row(st, "Classes", ", ".join(x["class"] for x in c["classes"])))
    L += ["", st.paint("1", "BILLING")]
    L.append(_row(st, "Status", f"{bil['status']['v']}  ({bil['status']['why']})"))
    L.append(_row(st, "Input", _price(bil["input_per_mtok"])))
    L.append(_row(st, "Output", _price(bil["output_per_mtok"])))
    L.append(_row(st, "Cached", _price(bil["cached_per_mtok"]) if bil["cached_per_mtok"]["v"] is not None else "unknown"))
    if bil["per_request"]["v"] is not None:
        L.append(_row(st, "Per request", f"${bil['per_request']['v']:.4g}"))
    L.append(_row(st, "Cost class", f"{bil['cost_efficiency']['class']}"))
    L.append(_row(st, "Credits", _yn(bil["requires_credits"])))
    L.append(_row(st, "Free quota", bil["free_tier"]["v"] or "unknown"))
    if bil["original_quote"]["v"]:
        L.append(_row(st, "Quoted as", bil["unit_note"]))
    L += ["", st.paint("1", "CONTEXT")]
    L.append(_row(st, "Window", _tok(ctx["window"]["v"])))
    L.append(_row(st, "Max input", _tok(ctx["max_input"]["v"])))
    L.append(_row(st, "Max output", _tok(ctx["max_output"]["v"])))
    L.append(_row(st, "Tokenizer", ctx["tokenizer"]["v"] or "unknown"))
    L.append(_row(st, "Caching", _yn(ctx["caching"])))
    L += ["", st.paint("1", "CAPABILITIES")]
    for lab, key in (("Text", "text"), ("Images", "image"), ("Audio", "audio"), ("Video", "video"), ("Files", "files"), ("Tool calling", "tool_calling"),
                     ("Structured", "structured_output"), ("JSON mode", "json_mode"), ("Streaming", "streaming"), ("Reasoning", "reasoning"), ("Coding", "coding")):
        L.append(_row(st, lab, _yn(cap[key])))
    L += ["", st.paint("1", "EXECUTION")]
    L.append(_row(st, "Type", bil["execution"]["v"] or "unknown"))
    if any(tec[k]["v"] is not None for k in ("architecture", "parameters", "quantization", "license", "open_source", "model_file_bytes")):
        L += ["", st.paint("1", "TECHNICAL")]
        for lab, key in (("Architecture", "architecture"), ("Parameters", "parameters"), ("Quantization", "quantization"), ("License", "license")):
            if tec[key]["v"] is not None:
                L.append(_row(st, lab, tec[key]["v"]))
        if tec["open_source"]["v"] is not None:
            L.append(_row(st, "Open source", _yn(tec["open_source"])))
        if tec["model_file_bytes"]["v"]:
            L.append(_row(st, "File size", f"{tec['model_file_bytes']['v'] / 1e9:.2f} GB"))
            L.append(_row(st, "Memory", tec["local_hardware"]))
    L += ["", st.paint("1", "PERFORMANCE (measured by Nexdra only)")]
    for lab, key, fmt in (("Latency", "latency_ms", "{:.0f} ms"), ("First token", "ttft_ms", "{:.0f} ms"), ("Speed", "tokens_per_sec", "{:.1f} tok/s"), ("Reliability", "reliability", "{:.1%}"), ("Error rate", "error_rate", "{:.1%}")):
        f = per[key]
        L.append(_row(st, lab, fmt.format(f["v"]) + f"  [{f['src']}]" if f["v"] is not None else "Not tested"))
    b = per["benchmark"]
    if b:
        L.append(_row(st, "Benchmark", f"{b['overall']:.0%} of {b['tests']} checks ({b['date']})"))
        for cat, r in b["by_category"].items():
            L.append(_row(st, "  " + cat, f"{r['passed']}/{r['run']}"))
        L.append(_row(st, "Model version", b["model_version"]))
    else:
        L.append(_row(st, "Benchmark", "Not tested"))
    L += ["", st.paint("1", "AVAILABILITY")]
    L.append(_row(st, "Status", av["status"]["v"] + (f"  (checked {_ts(av['status']['checked'])})" if av["status"]["checked"] else "  (never checked)")))
    if av["status"]["error"]:
        L.append(_row(st, "Last error", av["status"]["error"]))
    L.append(_row(st, "Rate limits", av["rate_limits"]))
    L += ["", st.paint("1", "DATA")]
    L.append(_row(st, "Source", fr["source"]))
    L.append(_row(st, "Prices from", _ts(fr["pricing_checked"])))
    L.append(_row(st, "Known facts", f"{fr['confidence']['known_core_facts']} of {fr['confidence']['core_facts']} core facts"))
    if c["unknown_fields"]:
        L.append(_row(st, "Unknown", f"{len(c['unknown_fields'])} field(s): never guessed"))
    L += ["", st.rule()]
    return "\n".join(L) + "\n"


def _with_status(f: dict) -> str:
    if f["v"] is None:
        return "unknown"
    return f["v"] if f["s"] in ("reported", "verified", "declared") else f"{f['v']} ({f['s']})"


def render_list(cards: List[dict], providers: List[dict], st: Style, title: str = "MODELS") -> str:
    L = [st.rule(), st.paint("1", title), st.rule()]
    if not cards:
        L.append("No models match.")
    for c in cards:
        price = c["billing"]["cost_efficiency"]["class"]
        flag = c["billing"]["status"]["v"]
        win = _tok(c["context"]["window"]["v"])
        line = f"{c['id']}"
        meta = f"{flag} | {price} | ctx {win}"
        if st.width >= 60:
            L.append(f"{st.clip(line, st.width - len(meta) - 2):<{st.width - len(meta) - 1}} {meta}")
        else:
            L.append(st.clip(line, st.width))
            L.append("  " + st.clip(meta, st.width - 2))
    empty = [p for p in providers if not p["models"]]
    if empty:
        L.append("")
        for p in empty:
            L.append(st.clip(f"{p['provider']}: {p['note']}", st.width * 3))
    L.append("")
    L.append(f"{len(cards)} model(s). /models card <id> for the full card.")
    return "\n".join(L) + "\n"


def render_compare(cmp: dict, st: Style) -> str:
    ids = cmp["ids"]
    L = [st.rule(), st.paint("1", "MODEL COMPARISON"), st.rule()]
    colw = max(8, (st.width - 14) // max(1, len(ids)))
    L.append(f"{'':<13} " + " ".join(st.clip(i.split('/', 1)[-1], colw).ljust(colw) for i in ids))
    for r in cmp["rows"]:
        cells = []
        for v in r["values"]:
            if v is None:
                s = "unknown"
            elif isinstance(v, bool):
                s = "yes" if v else "no"
            elif isinstance(v, int) and r["label"] in ("Context window", "Max output"):
                s = _tok(v)
            elif isinstance(v, float):
                s = f"{v:.4g}"
            else:
                s = str(v)
            cells.append(st.clip(s, colw).ljust(colw))
        L.append(f"{r['label']:<13} " + " ".join(cells))
    if cmp["notes"]:
        L.append("")
        for n in cmp["notes"]:
            L.append("- " + n)
    L.append(st.rule())
    return "\n".join(L) + "\n"
