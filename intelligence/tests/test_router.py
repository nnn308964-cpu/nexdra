import unittest

from nexdra_intel.registry import ModelRegistry
from nexdra_intel.providers.scripted import ScriptedProvider
from nexdra_intel.router import FailureReport, ModelRouter, Requirements, run_with_fallback
from nexdra_intel.types import Cancellation, ErrorKind, Message, ProviderError, Request, Response


def reg():
    r = ModelRegistry()
    r.register_manual("local", "small", is_local=True, availability="available", tools=False, vision=False, streaming=True,
                      context_tokens=8000, quality_tier=2, strengths=["chat"])
    r.register_manual("local", "coder", is_local=True, availability="available", tools=True, vision=False, streaming=True,
                      context_tokens=32000, quality_tier=3, strengths=["code"])
    r.register_manual("cloud", "big", is_local=False, availability="available", tools=True, vision=True, streaming=True,
                      context_tokens=200000, quality_tier=5, cost_per_mtok_in=3.0, cost_per_mtok_out=15.0, strengths=["reasoning", "code"])
    r.register_manual("cloud", "cheap", is_local=False, availability="available", tools=True, vision=False, streaming=True,
                      context_tokens=64000, quality_tier=3, cost_per_mtok_in=0.2, cost_per_mtok_out=0.6)
    r.register_manual("cloud", "mystery", is_local=False, availability="available")  # everything UNKNOWN
    r.register_manual("cloud", "down", is_local=False, availability="unavailable", tools=True, quality_tier=5)
    return r


def route(q, r=None):
    return ModelRouter(r or reg()).route(q)


def keys(d):
    return [c.key for c in d.ranked]


class RoutingTests(unittest.TestCase):
    def test_unavailable_and_missing_capabilities_are_eliminated_with_reasons(self):
        d = route(Requirements(needs_vision=True))
        self.assertEqual(keys(d), ["cloud/big"])
        why = dict(d.rejected)
        self.assertIn("not supported", why["local/coder"])
        self.assertIn("UNKNOWN", why["cloud/mystery"])
        self.assertIn("unavailable", why["cloud/down"])

    def test_unknown_is_never_assumed_capable_unless_allowed(self):
        self.assertNotIn("cloud/mystery", keys(route(Requirements(needs_tools=True))))
        self.assertIn("cloud/mystery", keys(route(Requirements(needs_tools=True, allow_unknown=True))))

    def test_context_requirement(self):
        d = route(Requirements(min_context=100000))
        self.assertEqual(keys(d), ["cloud/big"])
        self.assertIn("context limit", dict(d.rejected)["local/small"])

    def test_local_only_and_privacy_modes_exclude_remote(self):
        for q in (Requirements(mode="local_only"), Requirements(mode="privacy_restricted"), Requirements(sensitive=True)):
            self.assertTrue(all(k.startswith("local/") for k in keys(route(q))), q)
        self.assertEqual(keys(route(Requirements(sensitive=True, needs_vision=True))), [], "no local vision model: refuse, do not leak")

    def test_budget_constraint_and_unknown_price(self):
        d = route(Requirements(max_cost_per_mtok=1.0))
        self.assertEqual(keys(d), ["cloud/cheap"])
        self.assertNotIn("cloud/big", keys(d))
        self.assertIn("price is UNKNOWN", dict(d.rejected)["local/small"])  # unknown price fails a budget cap

    def test_quality_priority_prefers_best_model(self):
        self.assertEqual(route(Requirements(mode="quality")).best.key, "cloud/big")

    def test_budget_mode_prefers_cheap_over_expensive(self):
        d = route(Requirements(mode="budget", quality="low"))
        self.assertLess(keys(d).index("cloud/cheap"), keys(d).index("cloud/big"))

    def test_task_strength_boosts(self):
        r = reg()
        d = route(Requirements(task_type="code", mode="local_only"), r)
        self.assertEqual(d.best.key, "local/coder")

    def test_preferred_model_wins_when_it_qualifies_but_not_when_it_does_not(self):
        self.assertEqual(route(Requirements(preferred="local/small")).best.key, "local/small")
        d = route(Requirements(preferred="local/small", needs_tools=True))
        self.assertNotEqual(d.best.key, "local/small")

    def test_manual_override_is_honoured_or_refused_never_replaced(self):
        d = route(Requirements(mode="manual", model="cloud/cheap"))
        self.assertEqual(keys(d), ["cloud/cheap"])
        d = route(Requirements(mode="manual", model="cloud/cheap", needs_vision=True))
        self.assertEqual(d.ranked, [])
        self.assertIn("vision", d.rejected[0][1])
        self.assertEqual(route(Requirements(mode="manual", model="nope/none")).ranked, [])

    def test_manual_override_cannot_bypass_privacy(self):
        d = route(Requirements(mode="manual", model="cloud/big", sensitive=True))
        self.assertEqual(d.ranked, [])

    def test_deterministic_and_unknown_mode_rejected(self):
        a, b = keys(route(Requirements())), keys(route(Requirements()))
        self.assertEqual(a, b)
        with self.assertRaises(ValueError):
            route(Requirements(mode="yolo"))

    def test_avoid_list(self):
        self.assertNotIn("cloud/big", keys(route(Requirements(avoid=("cloud/big",)))))


def request_for(model_id):
    return Request(model_id, (Message("user", "hi"),))


class FallbackTests(unittest.TestCase):
    def setup(self, big_script, cheap_script=None):
        r = reg()
        self.big, self.cheap = ScriptedProvider("cloud", script=big_script, local=False), None
        # both cloud models share the provider "cloud"; script is consumed in call order
        self.providers = {"cloud": self.big, "local": ScriptedProvider("local", script=[])}
        self.events = []
        return ModelRouter(r)

    def run_(self, router, q=None, **kw):
        q = q or Requirements(mode="quality")
        return run_with_fallback(router, self.providers, q, request_for, emit=lambda t, p: self.events.append((t, p)),
                                 sleep=lambda s: None, **kw)

    def test_success_first_try_has_no_model_change(self):
        res = self.run_(self.setup([Response("big", "ok")]))
        self.assertEqual((res.model_key, res.model_changed), ("cloud/big", False))
        self.assertEqual(self.events, [])

    def test_retryable_error_is_retried_on_the_same_model(self):
        res = self.run_(self.setup([ProviderError(ErrorKind.RATE_LIMIT, "slow"), Response("big", "ok")]))
        self.assertEqual(res.model_key, "cloud/big")
        self.assertEqual([a.ok for a in res.attempts], [False, True])

    def test_persistent_failure_falls_back_and_reports_the_change(self):
        script = [ProviderError(ErrorKind.SERVER, "x"), ProviderError(ErrorKind.SERVER, "x"), Response("next", "ok")]
        router = self.setup(script)
        res = self.run_(router)
        self.assertTrue(res.model_changed)
        self.assertNotEqual(res.model_key, "cloud/big")
        self.assertEqual(self.events[0][0], "model.fallback")
        self.assertEqual(self.events[0][1]["from"], "cloud/big")
        self.assertEqual(router.registry.get("cloud/big").availability, "unavailable")

    def test_invalid_request_does_not_fall_back(self):
        with self.assertRaises(FailureReport) as cm:
            self.run_(self.setup([ProviderError(ErrorKind.INVALID_REQUEST, "bad")]))
        self.assertEqual(len(cm.exception.attempts), 1)

    def test_fallback_never_relaxes_privacy(self):
        r = reg()
        providers = {"local": ScriptedProvider("local", script=[ProviderError(ErrorKind.SERVER, "x")] * 6), "cloud": ScriptedProvider("cloud", local=False)}
        router = ModelRouter(r)
        with self.assertRaises(FailureReport):
            run_with_fallback(router, providers, Requirements(sensitive=True), request_for, sleep=lambda s: None)
        self.assertEqual(providers["cloud"].calls, [], "no data may reach a remote provider")

    def test_no_candidates_reports_reasons(self):
        with self.assertRaises(FailureReport) as cm:
            run_with_fallback(ModelRouter(reg()), {}, Requirements(needs_vision=True, sensitive=True), request_for)
        self.assertIn("no model satisfies", str(cm.exception))

    def test_cancellation_stops_without_fallback(self):
        c = Cancellation()
        c.cancel()
        with self.assertRaises(ProviderError) as cm:
            self.run_(self.setup([]), cancel=c)
        self.assertEqual(cm.exception.kind, ErrorKind.CANCELLED)

    def test_observations_are_recorded(self):
        router = self.setup([Response("big", "ok")])
        self.run_(router)
        self.assertEqual(router.registry.get("cloud/big").observed_calls, 1)


if __name__ == "__main__":
    unittest.main()
