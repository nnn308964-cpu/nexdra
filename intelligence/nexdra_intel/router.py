"""Dynamic model router (spec section 12). Order of work: eliminate models that cannot meet the
mandatory requirements, then rank the rest. Unknown capabilities never count as satisfied unless
the caller explicitly allows it. Fallback never relaxes privacy or budget constraints."""
from __future__ import annotations

import dataclasses
import time
from dataclasses import dataclass, field
from typing import Callable, Dict, List, Optional, Tuple

from .limits import clamp_max_tokens, smaller_max_tokens
from .pricing import request_cost_usd
from .provider import Provider
from .toolfallback import wrap_for
from .registry import ModelRecord, ModelRegistry
from .types import Cancellation, ErrorKind, Message, ProviderError, Request, Response

POLICIES = ("balanced", "cost", "capability", "context", "reliability", "performance")
MODES = ("automatic", "manual", "preferred", "budget", "quality", "local_only", "privacy_restricted")
UNKNOWN_QUALITY = 2.0  # neutral rank for models whose quality tier nobody declared


@dataclass
class Requirements:
    task_type: str = "chat"          # chat | code | reasoning | summarize | ...
    mode: str = "automatic"
    model: str = ""                  # manual override key ("provider/model")
    preferred: str = ""              # preferred key
    needs_tools: bool = False
    universal_tools: bool = False    # a model without native tool calling may be used: tools are then prompted (toolfallback.py)
    needs_vision: bool = False
    needs_streaming: bool = False
    needs_structured: bool = False
    min_context: int = 0             # tokens the request needs (caller estimates)
    min_output: int = 0
    quality: str = "normal"          # low | normal | high
    max_cost_per_mtok: Optional[float] = None  # applied to input+output price sum when both are known
    allow_unknown: bool = False      # treat UNKNOWN mandatory capabilities as acceptable
    sensitive: bool = False          # privacy: data must not leave local endpoints
    avoid: Tuple[str, ...] = ()      # keys never to use (e.g. already failed)
    # Context/cost awareness (Nexdra's own estimates of THIS request). All optional; 0/None = not constrained.
    est_input_tokens: int = 0        # estimated prompt size; a model whose KNOWN window cannot hold prompt + output is excluded
    est_output_tokens: int = 0       # output the request reserves
    max_request_cost_usd: Optional[float] = None  # budget for one request; a model with an unknown price cannot prove it fits
    min_reliability: Optional[float] = None       # needs >= 5 observed calls to be judged; fewer is 'not enough data', not a failure
    policy: str = "balanced"         # balanced | cost | capability | context | reliability | performance


@dataclass
class Candidate:
    key: str
    score: float
    reasons: List[str] = field(default_factory=list)


@dataclass
class Decision:
    ranked: List[Candidate]
    rejected: List[Tuple[str, str]]

    @property
    def best(self) -> Optional[Candidate]:
        return self.ranked[0] if self.ranked else None


def _cost(r: ModelRecord) -> Optional[float]:
    if r.cost_per_mtok_in is None or r.cost_per_mtok_out is None:
        return None
    return r.cost_per_mtok_in + r.cost_per_mtok_out


def _need(value: Optional[bool], required: bool, allow_unknown: bool, label: str) -> Optional[str]:
    if not required:
        return None
    if value is True:
        return None
    if value is None:
        return None if allow_unknown else f"{label} support is UNKNOWN"
    return f"{label} not supported"


def request_cost(r: ModelRecord, q: Requirements) -> Optional[float]:
    """USD for this request from catalog prices. Local models cost nothing per token; an unknown price gives None."""
    if r.is_local:
        return 0.0
    return request_cost_usd(r.cost_per_mtok_in, r.cost_per_mtok_out, q.est_input_tokens, q.est_output_tokens)


def hard_check(r: ModelRecord, q: Requirements) -> Optional[str]:
    if r.key in q.avoid:
        return "excluded (already failed)"
    if r.availability != "available":
        return f"availability is {r.availability}"
    if (q.mode in ("local_only", "privacy_restricted") or q.sensitive) and not r.is_local:
        return "not a local endpoint (privacy/local-only)"
    for why in (_need(r.tools, q.needs_tools and not q.universal_tools, q.allow_unknown, "tool calling"),
                _need(r.vision, q.needs_vision, q.allow_unknown, "vision"),
                _need(r.streaming, q.needs_streaming, q.allow_unknown, "streaming"),
                _need(r.structured, q.needs_structured, q.allow_unknown, "structured output")):
        if why:
            return why
    if q.min_context:
        if r.context_tokens is None and not q.allow_unknown:
            return "context limit is UNKNOWN"
        if r.context_tokens is not None and r.context_tokens < q.min_context:
            return f"context limit {r.context_tokens} < required {q.min_context}"
    if q.min_output and r.max_output_tokens is not None and r.max_output_tokens < q.min_output:
        return f"output limit {r.max_output_tokens} < required {q.min_output}"
    need = q.est_input_tokens + q.est_output_tokens
    if need and r.context_tokens is not None and r.context_tokens < need:
        return f"context window {r.context_tokens} cannot hold the request (~{q.est_input_tokens} in + {q.est_output_tokens} out)"
    if q.est_input_tokens and r.max_input_tokens is not None and r.max_input_tokens < q.est_input_tokens:
        return f"input limit {r.max_input_tokens} < ~{q.est_input_tokens} needed"
    if q.max_request_cost_usd is not None and q.est_input_tokens:
        rc = request_cost(r, q)
        if rc is None:
            if not q.allow_unknown:
                return "price is UNKNOWN (request budget)"
        elif rc > q.max_request_cost_usd:
            return f"estimated request cost ${rc:.4f} exceeds budget ${q.max_request_cost_usd:.4f}"
    if q.min_reliability is not None and r.observed_calls >= 5 and 1 - r.observed_failures / r.observed_calls < q.min_reliability:
        return f"observed reliability {1 - r.observed_failures / r.observed_calls:.0%} < required {q.min_reliability:.0%}"
    if q.max_cost_per_mtok is not None:
        c = _cost(r)
        if c is None:
            if not q.allow_unknown:
                return "price is UNKNOWN (budget constraint)"
        elif c > q.max_cost_per_mtok:
            return f"price {c} exceeds budget {q.max_cost_per_mtok}"
    return None


def score(r: ModelRecord, q: Requirements) -> Candidate:
    reasons = []
    qual = float(r.quality_tier) if r.quality_tier else UNKNOWN_QUALITY
    wq = {"low": 0.5, "normal": 1.0, "high": 2.0}.get(q.quality, 1.0)
    if q.mode == "quality":
        wq = 3.0
    s = qual * 10 * wq
    reasons.append(f"quality {qual:g} x{wq:g}")
    if q.task_type in r.strengths:
        s += 8
        reasons.append(f"declared strength: {q.task_type}")
    c = _cost(r)
    wc = 3.0 if (q.mode == "budget" or q.policy == "cost") else 1.0
    if q.policy == "capability":
        s += qual * 10
        reasons.append("policy: capability")
    if q.policy == "reliability" or q.policy == "performance" or q.policy == "context":
        reasons.append(f"policy: {q.policy}")
    need = q.est_input_tokens + q.est_output_tokens
    if need:
        if r.context_tokens is None:
            s -= 5
            reasons.append("context window unknown (cannot confirm the request fits)")
        else:
            room = r.context_tokens - need
            reasons.append(f"context headroom {room}")
            if q.policy == "context":
                s += min(room / max(need, 1), 10.0) * 2
            elif room < need * 0.1:
                s -= 4
                reasons.append("tight fit")
        rc = request_cost(r, q)
        if rc is not None:
            reasons.append(f"est. request cost ${rc:.4f}")
    if c is not None:
        s -= min(c, 100.0) * 0.2 * wc
        reasons.append(f"cost {c:g}")
    elif q.mode == "budget":
        s -= 15
        reasons.append("price unknown (penalized in budget mode)")
    if r.latency_ms_avg is not None:
        s -= min(r.latency_ms_avg / 1000.0, 20.0) * (3.0 if q.policy == "performance" else 1.0)
        reasons.append(f"observed latency {r.latency_ms_avg:.0f} ms")
    if r.observed_calls >= 3:
        rel = 1 - r.observed_failures / r.observed_calls
        s += (rel - 0.5) * 10 * (3.0 if q.policy == "reliability" else 1.0)
        reasons.append(f"observed reliability {rel:.0%} over {r.observed_calls} calls")
    if r.observed_calls >= 5 and r.observed_failures / r.observed_calls > 0.3:
        s -= 10
        reasons.append("high observed failure rate")
    if q.needs_tools and q.universal_tools:
        if r.tools is True:
            s += 3
            reasons.append("native tool calling")
        else:
            s -= 3
            reasons.append("tools by prompting (no native tool calling known)")
    if q.preferred and r.key == q.preferred:
        s += 100
        reasons.append("preferred model")
    return Candidate(r.key, round(s, 4), reasons)


class ModelRouter:
    def __init__(self, registry: ModelRegistry):
        self.registry = registry

    def route(self, q: Requirements) -> Decision:
        if q.mode not in MODES:
            raise ValueError(f"unknown routing mode '{q.mode}'")
        if q.policy not in POLICIES:
            raise ValueError(f"unknown routing policy '{q.policy}'")
        rejected: List[Tuple[str, str]] = []
        if q.mode == "manual":
            r = self.registry.get(q.model)
            if r is None:
                return Decision([], [(q.model or "(none)", "manual override names an unregistered model")])
            why = hard_check(r, q)
            if why:  # a manual override is honoured or refused, never silently replaced
                return Decision([], [(r.key, why)])
            return Decision([Candidate(r.key, 1000.0, ["manual override"])], [])
        ranked = []
        for r in self.registry.all():
            why = hard_check(r, q)
            if why:
                rejected.append((r.key, why))
            else:
                ranked.append(score(r, q))
        ranked.sort(key=lambda c: (-c.score, c.key))
        return Decision(ranked, rejected)


@dataclass
class Attempt:
    key: str
    ok: bool
    error: str = ""
    kind: str = ""


@dataclass
class RunResult:
    response: Response
    model_key: str
    attempts: List[Attempt]

    @property
    def model_changed(self) -> bool:
        return len({a.key for a in self.attempts}) > 1


class FailureReport(Exception):
    def __init__(self, attempts: List[Attempt], last: ProviderError):
        super().__init__(f"all candidates failed: {last}")
        self.attempts, self.last = attempts, last


CONTINUE_INSTRUCTION = ("Your connection was interrupted at the end of the text above. Continue the reply directly from that "
                        "point, without repeating anything you already wrote and without any introduction.")


def trim_overlap(shown: str, new: str, max_overlap: int = 200, min_overlap: int = 12) -> str:
    """A model asked to continue sometimes repeats the last words it wrote. Drops the start of `new` that repeats the
    end of `shown` (only for a repeat of at least `min_overlap` characters, so ordinary text is not eaten)."""
    for k in range(min(max_overlap, len(shown), len(new)), min_overlap - 1, -1):
        if shown.endswith(new[:k]):
            return new[k:]
    return new


def _guarded(provider_name: str, fn, *args):
    """Runs one provider operation. A provider adapter must raise ProviderError, but data from outside can still
    break an assumption inside it. Such a failure is not allowed to escape as a raw TypeError/KeyError that would
    end the session: the traceback goes to the private diagnostics log and the caller sees a structured,
    recoverable BAD_RESPONSE, which the normal retry/fallback logic then handles."""
    try:
        return fn(*args)
    except ProviderError:
        raise
    except Exception as ex:  # noqa: BLE001 - deliberately broad, see above
        from . import diag
        where = diag.record(ex, f"provider {provider_name}")
        raise ProviderError(ErrorKind.BAD_RESPONSE,
                            f"the provider returned data Nexdra could not interpret ({type(ex).__name__})"
                            + (f"; details in {where}" if where else ""), provider_name) from None


def run_with_fallback(router: ModelRouter, providers: Dict[str, Provider], q: Requirements,
                      build: Callable[[str], Request], cancel: Optional[Cancellation] = None,
                      retries_same: int = 1, max_candidates: int = 3,
                      emit: Optional[Callable[[str, dict], None]] = None,
                      sleep: Callable[[float], None] = time.sleep,
                      on_text: Optional[Callable[[str], None]] = None,
                      on_reset: Optional[Callable[[], None]] = None,
                      notice: Optional[Callable[[str], None]] = None,
                      continue_min_chars: int = 0,
                      stream_fallback: bool = True) -> RunResult:
    """Tries the ranked candidates. Same-model retry only for retryable errors; moving to another
    model only when the error allows it and the next candidate was ranked under the SAME constraints.
    With `on_text` the reply is streamed; if a stream fails after text was already delivered, `on_reset` is
    called before any retry or fallback so the consumer can discard the partial text, unless `continue_min_chars`
    is set: then a long enough partial text is kept, and the next attempt is asked to continue from it (the
    conversation gets the partial reply as an assistant message plus an instruction), so an interruption near the
    end of a long answer does not cost the whole answer again. `notice` receives one-line human messages."""
    emit = emit or (lambda t, p: None)
    notice = notice or (lambda m: None)
    decision = router.route(q)
    if not decision.ranked:
        raise FailureReport([], ProviderError(ErrorKind.UNSUPPORTED,
                                              "no model satisfies the requirements: " + "; ".join(f"{k}: {w}" for k, w in decision.rejected[:5])))
    attempts: List[Attempt] = []
    last: Optional[ProviderError] = None
    shown = [""]  # the text the consumer currently holds (since the last reset)
    keep = [""]   # partial text kept for the next attempt to continue from ("" = start over)
    for cand in decision.ranked[:max_candidates]:
        rec = router.registry.get(cand.key)
        provider = providers.get(rec.provider)
        if provider is None:
            continue
        if q.needs_tools:
            provider = wrap_for(provider, rec)  # models without a native tool API still get tools (prompted, validated)
        tries = 0
        shrink_tries = 0
        max_override: Optional[int] = None
        stream_fallback_used = False
        while True:
            if cancel is not None and cancel.cancelled:
                raise ProviderError(ErrorKind.CANCELLED, "cancelled", rec.provider)
            t0 = time.monotonic()
            base = keep[0]
            pending = [""]  # continuation text not yet released (the first words are checked for a repeat)
            sent_max = [0]
            released = [not base]

            def release(text: str) -> None:
                shown[0] += text
                on_text(text)

            def sink(t: str) -> None:
                if released[0]:
                    release(t)
                    return
                pending[0] += t
                if len(pending[0]) >= 80:
                    released[0] = True
                    cut = trim_overlap(base, pending[0])
                    if cut:
                        release(cut)

            def make_request() -> Request:
                r = build(rec.model_id)
                # Never ask a model for more output than it can give; after a refusal the limit is read from the message.
                r = dataclasses.replace(r, max_tokens=clamp_max_tokens(r.max_tokens, rec.context_tokens, rec.max_output_tokens, max_override))
                sent_max[0] = r.max_tokens
                if base:
                    r = dataclasses.replace(r, messages=r.messages + (Message("assistant", base), Message("user", CONTINUE_INSTRUCTION)))
                return r

            try:
                if on_text is not None and stream_fallback_used:
                    # Last resort for this model on a bad link: one ordinary request/response instead of a stream
                    # (some networks and proxies drop long-lived streams); the reply then arrives all at once.
                    resp = _guarded(rec.provider, provider.generate, make_request(), cancel)
                    if resp.text:
                        text = trim_overlap(base, resp.text) if base else resp.text
                        resp = dataclasses.replace(resp, text=(base + text) if base else text)
                        if text:
                            release(text)
                elif on_text is not None:
                    resp = _guarded(rec.provider, provider.generate_streamed, make_request(), cancel, sink)
                    if base:
                        if not released[0]:  # a short continuation: nothing was released yet
                            released[0] = True
                            cut = trim_overlap(base, pending[0])
                            if cut:
                                release(cut)
                        resp = dataclasses.replace(resp, text=shown[0])
                else:
                    resp = _guarded(rec.provider, provider.generate, make_request(), cancel)
                router.registry.record_observation(cand.key, True, (time.monotonic() - t0) * 1000, resp.usage.output_tokens)
                attempts.append(Attempt(cand.key, True))
                return RunResult(resp, cand.key, attempts)
            except ProviderError as e:
                last = e
                attempts.append(Attempt(cand.key, False, e.message, e.kind.value))
                if e.kind == ErrorKind.CANCELLED:
                    raise
                router.registry.record_observation(cand.key, False)
                if on_text is not None and (shown[0] or pending[0]):
                    if not released[0] and pending[0]:
                        released[0] = True
                        cut = trim_overlap(base, pending[0])
                        if cut:
                            release(cut)
                    if (continue_min_chars > 0 and len(shown[0]) >= continue_min_chars
                            and e.kind in (ErrorKind.CONNECTION, ErrorKind.TIMEOUT, ErrorKind.BAD_RESPONSE)):
                        keep[0] = shown[0]
                        notice(f"Connection interrupted after {len(shown[0])} characters; asking the model to continue from there.")
                        emit("model.continue", {"model": cand.key, "chars": len(shown[0])})
                    elif on_reset is not None:
                        on_reset()
                        shown[0] = keep[0] = ""
                if e.kind in (ErrorKind.CONTEXT_LENGTH, ErrorKind.INVALID_REQUEST) and shrink_tries < 3:
                    smaller = smaller_max_tokens(e.message, sent_max[0] or 1024)
                    if smaller is not None:
                        shrink_tries += 1
                        max_override = smaller
                        notice(f"The model refused the output size; trying again with at most {smaller} output tokens.")
                        emit("model.max_tokens_reduced", {"model": cand.key, "max_tokens": smaller})
                        continue
                has_next = any(c.key != cand.key and c.key not in {a.key for a in attempts} for c in decision.ranked)
                long_wait = e.retry_after is not None and e.retry_after > 10
                # A dropped or silent connection is worth one more patient try than other retryable errors.
                allowed = retries_same + (1 if retries_same > 0 and e.kind in (ErrorKind.CONNECTION, ErrorKind.TIMEOUT) else 0)
                if e.retryable and tries < allowed and not (long_wait and has_next):
                    tries += 1
                    wait = e.retry_after if e.retry_after is not None else min(0.5 * 2 ** tries, 4.0)
                    notice(f"{e.kind.value}: {e.message[:80]}. Retrying in {wait:.0f}s (attempt {tries + 1} of {allowed + 1}).")
                    sleep(wait)
                    continue
                if (stream_fallback and retries_same > 0 and on_text is not None and not stream_fallback_used and e.kind in (ErrorKind.CONNECTION, ErrorKind.TIMEOUT, ErrorKind.BAD_RESPONSE)):
                    stream_fallback_used = True
                    notice("Streaming keeps failing; trying one ordinary (non-streamed) request.")
                    emit("model.stream_fallback", {"model": cand.key, "reason": e.kind.value})
                    continue
                if e.kind in (ErrorKind.CONNECTION, ErrorKind.SERVER):
                    router.registry.mark_availability(cand.key, "unavailable", f"{e.kind.value}: {e.message}")
                break
        if last is not None and not last.fallback_allowed:
            raise FailureReport(attempts, last)
        nxt = [c for c in decision.ranked if c.key not in {a.key for a in attempts}]
        if nxt:
            notice(f"Switching to {nxt[0].key} ({last.kind.value}).")
            emit("model.fallback", {"from": cand.key, "to": nxt[0].key, "reason": last.kind.value})
    raise FailureReport(attempts, last or ProviderError(ErrorKind.UNKNOWN, "no usable provider"))
