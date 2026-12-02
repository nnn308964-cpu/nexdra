"""Model cards, pricing normalization, universal coverage, discovery sources, caching, comparison, benchmarks.
Provider HTTP is replaced by canned catalog payloads (NOT a real OpenRouter/Cloudflare); everything after the catalog payload is real code."""
import json
import os
import struct
import tempfile
import unittest
from unittest import mock

from nexdra_intel import benchmark, cardrender, local, modelcard, pricing
from nexdra_intel.benchmark import BenchStore
from nexdra_intel.discovery import Discovery
from nexdra_intel.modelintel import IntelError, ModelIntel
from nexdra_intel.providers.cloudflare import CloudflareProvider
from nexdra_intel.providers.openrouter import OpenRouterProvider
from nexdra_intel.providers.scripted import ScriptedProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.types import ErrorKind, ModelInfo, ProviderError, Response, ToolCall, Usage

OR_PAYLOAD = {"data": [
    {"id": "meta-llama/llama-3-8b:free", "name": "Llama 3 8B (free)", "context_length": 8192, "description": "small",
     "created": 1700000000, "architecture": {"input_modalities": ["text"], "output_modalities": ["text"], "tokenizer": "Llama3"},
     "top_provider": {"max_completion_tokens": 2048}, "pricing": {"prompt": "0", "completion": "0"},
     "supported_parameters": ["tools", "temperature", "response_format"]},
    {"id": "acme/big-vision", "name": "Big Vision", "context_length": 200000,
     "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]},
     "pricing": {"prompt": "0.000003", "completion": "0.000015", "input_cache_read": "0.0000003"},
     "supported_parameters": ["tools", "reasoning"]},
    {"id": "openrouter/auto", "name": "Auto", "context_length": 2000000, "pricing": {"prompt": "-1", "completion": "-1"}},
    {"id": "acme/no-info"},
]}


def mk(tmp, providers, **kw):
    reg = ModelRegistry(os.path.join(tmp, "reg.json"))
    disc = Discovery(reg, providers)
    return reg, ModelIntel(reg, providers, disc, BenchStore(os.path.join(tmp, "bench.json")), **kw)


class Pricing(unittest.TestCase):
    def test_openrouter_per_token_to_per_million_and_dynamic_is_unknown(self):
        n = pricing.openrouter({"prompt": "0.000003", "completion": "0.000015", "request": "0"})
        self.assertEqual((n["cost_per_mtok_in"], n["cost_per_mtok_out"], n["price_per_request"]), (3.0, 15.0, 0.0))
        self.assertEqual(n["pricing_raw"]["quote"]["prompt"], "0.000003", "the original quote is kept")
        dyn = pricing.openrouter({"prompt": "-1", "completion": "-1"})
        self.assertNotIn("cost_per_mtok_in", dyn)

    def test_cloudflare_units_and_neurons_are_not_converted(self):
        n = pricing.cloudflare([{"unit": "per M input tokens", "price": "0.1", "currency": "USD"},
                                {"unit": "per M output tokens", "price": 0.3, "currency": "USD"}, {"unit": "neurons", "price": 7}])
        self.assertEqual((n["cost_per_mtok_in"], n["cost_per_mtok_out"]), (0.1, 0.3))
        self.assertEqual(n["pricing_raw"]["unconverted_units"], ["neurons"])
        only = pricing.cloudflare([{"unit": "neurons", "price": 7}])
        self.assertNotIn("cost_per_mtok_in", only)
        self.assertNotIn("cost_per_mtok_in", pricing.cloudflare([{"unit": "per M input tokens", "price": 1, "currency": "EUR"}]))

    def test_cost_needs_both_prices(self):
        self.assertIsNone(pricing.request_cost_usd(3.0, None, 1000, 100))
        self.assertAlmostEqual(pricing.request_cost_usd(3.0, 15.0, 1_000_000, 100_000), 4.5)
        self.assertAlmostEqual(pricing.request_cost_usd(3.0, 15.0, 1_000_000, 0, 0.3, 500_000), 1.65)


class OpenRouterCards(unittest.TestCase):
    def test_catalog_becomes_cards_with_provenance_and_honest_unknowns(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = OpenRouterProvider("openrouter", "https://x/api/v1", "K")
            reg, intel = mk(tmp, {"openrouter": p})
            with mock.patch("nexdra_intel.http.request_json", return_value=OR_PAYLOAD):
                rep = intel.discovery.discover("openrouter")
            self.assertEqual(rep.listed, 4)
            free = modelcard.build_card(reg.get("openrouter/meta-llama/llama-3-8b:free"), "openrouter")
            self.assertEqual(free["billing"]["status"]["v"], "free")
            self.assertEqual(free["context"]["window"]["v"], 8192)
            self.assertEqual(free["context"]["window"]["s"], "reported")
            self.assertEqual(free["context"]["tokenizer"]["v"], "Llama3")
            self.assertEqual(free["identity"]["developer"]["s"], "derived", "developer is the id prefix, not verified")
            self.assertIn("Free", [c["class"] for c in free["classes"]])
            big = modelcard.build_card(reg.get("openrouter/acme/big-vision"), "openrouter")
            self.assertEqual(big["billing"]["input_per_mtok"]["v"], 3.0)
            self.assertEqual(big["billing"]["cached_per_mtok"]["v"], 0.3)
            self.assertTrue(big["capabilities"]["image"]["v"])
            self.assertTrue(big["capabilities"]["reasoning"]["v"])
            self.assertEqual(big["billing"]["cost_efficiency"]["class"], "expensive")  # (3*3 + 15)/4 = 6 USD blended
            auto = modelcard.build_card(reg.get("openrouter/openrouter/auto"), "openrouter")
            self.assertIsNone(auto["billing"]["input_per_mtok"]["v"])
            self.assertEqual(auto["billing"]["status"]["v"], "unknown")
            bare = modelcard.build_card(reg.get("openrouter/acme/no-info"), "openrouter")
            self.assertEqual(bare["billing"]["status"]["v"], "unknown")
            self.assertEqual(bare["classes"][0]["class"], "unknown")
            self.assertIsNone(bare["context"]["window"]["v"])
            self.assertTrue(len(bare["unknown_fields"]) > 10)
            text = cardrender.render_card(bare, cardrender.Style(40))
            self.assertIn("unknown", text)
            self.assertTrue(text.isascii())


class UniversalCoverage(unittest.TestCase):
    def test_every_provider_kind_gets_cards_even_without_a_model_list_or_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            no_list = ScriptedProvider("plain", [], listable=False)  # like a provider with no model-list endpoint
            partial = ScriptedProvider("partial", [ModelInfo("m1", context_tokens=4096)])
            empty = ScriptedProvider("empty", [])
            reg, intel = mk(tmp, {"plain": no_list, "partial": partial, "empty": empty}, configured=lambda: ["plain/my-model"])
            reg.register_manual("empty", "declared-one", tools=True)
            intel.refresh({"force": True})
            out = intel.cards({"width": 50})
            ids = {r["id"] for r in out["rows"]}
            self.assertIn("plain/my-model", ids, "a configured model of a provider with no listing endpoint still has a card")
            self.assertIn("partial/m1", ids)
            self.assertIn("empty/declared-one", ids)
            plain = intel.card({"id": "plain/my-model"})["card"]
            self.assertIsNone(plain["billing"]["input_per_mtok"]["v"], "no number is invented")
            self.assertIsNone(plain["context"]["window"]["v"])
            self.assertEqual(plain["billing"]["status"]["v"], "unknown")
            self.assertIn("unknown", intel.card({"id": "plain/my-model"})["text"])
            # a configured provider with no models at all is still listed, with what to do
            reg2, intel2 = mk(tmp + "x" if False else tempfile.mkdtemp(), {"plain": no_list})
            self.assertTrue(any(p["provider"] == "plain" and p["note"] for p in intel2.cards({})["providers"]))
            # a model of a configured provider that nobody listed yet can still be inspected
            self.assertEqual(intel.card({"id": "partial/never-listed"})["card"]["id"], "partial/never-listed")
            with self.assertRaises(IntelError):
                intel.card({"id": "ghost/none"})

    def test_all_cards_are_comparable(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = ScriptedProvider("a", [ModelInfo("x", context_tokens=8000, vision=True)])
            b = ScriptedProvider("b", [ModelInfo("y")], listable=True)
            reg, intel = mk(tmp, {"a": a, "b": b})
            intel.refresh({"force": True})
            c = intel.compare({"ids": ["a/x", "b/y"], "width": 70})
            self.assertTrue(any("unknown" in n for n in c["comparison"]["notes"]))
            self.assertIn("unknown", c["text"])
            with self.assertRaises(IntelError):
                intel.compare({"ids": ["a/x"]})

    def test_text_only_is_not_ranked_above_multimodal_for_being_cheaper(self):
        cheap = modelcard.build_card(_rec("p", "cheap", ins=["text"], pin=0.1, pout=0.1))
        rich = modelcard.build_card(_rec("p", "rich", ins=["text", "image"], pin=2.0, pout=8.0))
        cmp = modelcard.compare([cheap, rich])
        self.assertTrue(any("image support" in n for n in cmp["notes"]))
        self.assertNotIn("winner", json.dumps(cmp))


def _rec(prov, mid, ins=None, pin=None, pout=None, ctx=None, local_=False):
    from nexdra_intel.registry import ModelRecord
    r = ModelRecord(prov, mid, context_tokens=ctx, cost_per_mtok_in=pin, cost_per_mtok_out=pout, input_modalities=ins, is_local=local_)
    return r


class Classification(unittest.TestCase):
    def test_classes_come_from_prices_and_evidence_not_names(self):
        def cls(r, bench=None):
            return [c["class"] for c in modelcard.classify(r, bench)]
        self.assertEqual(cls(_rec("p", "super-premium-ultra")), ["unknown"], "a grand name proves nothing")
        self.assertIn("Free", cls(_rec("p", "m", pin=0, pout=0)))
        self.assertIn("Economical", cls(_rec("p", "m", pin=0.5, pout=1.0)))
        self.assertIn("Balanced", cls(_rec("p", "m", pin=1.0, pout=4.0)))     # (3+4)/4 = 1.75
        self.assertNotIn("Balanced", cls(_rec("p", "m", pin=10.0, pout=30.0)))
        self.assertIn("Premium", cls(_rec("p", "m", pin=15.0, pout=75.0)))
        self.assertIn("Local", cls(_rec("p", "m", local_=True)))
        self.assertNotIn("High-Performance", cls(_rec("p", "m", pin=15.0, pout=75.0)), "no measurement, no performance class")
        self.assertIn("High-Performance", cls(_rec("p", "m", pin=1, pout=1), {"overall": 0.9, "tests": 8, "date": "d"}))
        r = _rec("p", "m"); r.quality_tier = 5
        self.assertNotIn("High-Performance", cls(r), "a tier nobody declared is not evidence")
        r.declared_fields.append("quality_tier")
        self.assertIn("High-Performance", cls(r))

    def test_a_provider_free_plan_does_not_make_a_model_free(self):
        r = _rec("cloudflare", "@cf/x", pin=None, pout=None)
        self.assertEqual(modelcard.billing_status(r)["status"], "unknown")
        r2 = _rec("cloudflare", "@cf/y", pin=0.1, pout=0.3)
        self.assertEqual(modelcard.billing_status(r2)["status"], "paid")


CF_PAYLOAD = {"success": True, "result": [
    {"name": "@cf/meta/llama-3.1-8b-instruct", "description": "chat model",
     "properties": [{"property_id": "context_window", "value": "7968"}, {"property_id": "function_calling", "value": "true"},
                    {"property_id": "price", "value": [{"unit": "per M input tokens", "price": 0.28, "currency": "USD"},
                                                        {"unit": "per M output tokens", "price": 0.83, "currency": "USD"}]}]},
    {"name": "@cf/odd/neuron-only", "properties": [{"property_id": "price", "value": [{"unit": "neurons", "price": 3}]}]},
    {"name": "@cf/bare/none"},
], "result_info": {"total_pages": 1}}


class CloudflareCards(unittest.TestCase):
    def test_parse_pricing_context_and_neuron_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = CloudflareProvider("cf", "https://api.cloudflare.com/client/v4/accounts/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/ai/v1", "K")
            reg, intel = mk(tmp, {"cf": p})
            with mock.patch("nexdra_intel.http.request_json", return_value=CF_PAYLOAD):
                rep = intel.discovery.discover("cf")
            self.assertEqual(rep.listed, 3)
            c = modelcard.build_card(reg.get("cf/@cf/meta/llama-3.1-8b-instruct"), "cloudflare")
            self.assertEqual((c["billing"]["input_per_mtok"]["v"], c["billing"]["output_per_mtok"]["v"]), (0.28, 0.83))
            self.assertEqual(c["context"]["window"]["v"], 7968)
            self.assertTrue(c["capabilities"]["tool_calling"]["v"])
            n = modelcard.build_card(reg.get("cf/@cf/odd/neuron-only"), "cloudflare")
            self.assertIsNone(n["billing"]["input_per_mtok"]["v"], "neurons are never converted to a token price")
            self.assertEqual(n["billing"]["original_quote"]["v"]["unconverted_units"], ["neurons"])
            self.assertEqual(n["billing"]["status"]["v"], "unknown")
            self.assertEqual(modelcard.build_card(reg.get("cf/@cf/bare/none"), "cloudflare")["billing"]["status"]["v"], "unknown")


class Failures(unittest.TestCase):
    def test_one_failing_provider_does_not_stop_others_and_offline_keeps_cached_cards(self):
        with tempfile.TemporaryDirectory() as tmp:
            good = ScriptedProvider("good", [ModelInfo("g", context_tokens=1000)])
            bad = ScriptedProvider("bad", [])
            bad.down = True
            reg, intel = mk(tmp, {"good": good, "bad": bad})
            r = intel.refresh({"force": True})
            by = {x["provider"]: x for x in r["providers"]}
            self.assertEqual(by["good"]["listed"], 1)
            self.assertTrue(by["bad"]["error"])
            self.assertIn("good/g", {x["id"] for x in intel.cards({})["rows"]})
            good.down = True  # now offline: cached card remains, with its timestamp
            intel.refresh({"force": True})
            c = intel.card({"id": "good/g"})["card"]
            self.assertEqual(c["context"]["window"]["v"], 1000)
            self.assertIsNotNone(c["availability"]["status"]["checked"])

    def test_auth_failure_is_reported_not_fatal(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = OpenRouterProvider("openrouter", "https://x/api/v1", "K")
            reg, intel = mk(tmp, {"openrouter": p})
            with mock.patch("nexdra_intel.http.request_json", side_effect=ProviderError(ErrorKind.AUTH, "bad key", "openrouter", 401)):
                r = intel.refresh({"force": True})
            self.assertIn("auth", r["providers"][0]["error"])
            self.assertEqual(intel.cards({})["count"], 0)

    def test_refresh_respects_independent_ttls(self):
        with tempfile.TemporaryDirectory() as tmp:
            now = [1_000_000.0]
            p = ScriptedProvider("s", [ModelInfo("m")])
            reg, intel = mk(tmp, {"s": p}, clock=lambda: now[0])
            intel.discovery.clock = lambda: now[0]
            self.assertFalse(intel.refresh({})["providers"][0]["cached"])   # nothing cached yet
            self.assertTrue(intel.refresh({})["providers"][0]["cached"])    # fresh: no network
            now[0] += 3600                                                   # availability stale (15 min) ...
            r = intel.refresh({})["providers"][0]
            self.assertFalse(r["cached"])
            self.assertTrue(intel.refresh({"provider": "s"})["providers"][0]["cached"])
            self.assertFalse(intel.refresh({"force": True})["providers"][0]["cached"])


def _gguf(path, arch="llama", name="Tiny", ctx=4096, ftype=15):
    def s(x):
        b = x.encode()
        return struct.pack("<Q", len(b)) + b
    kvs = [("general.architecture", 8, s(arch)), ("general.name", 8, s(name)), (f"{arch}.context_length", 4, struct.pack("<I", ctx)),
           ("general.file_type", 4, struct.pack("<I", ftype)), ("tokenizer.ggml.tokens", 9, b"")]
    body = b"".join(s(k) + struct.pack("<I", t) + v for k, t, v in kvs)
    with open(path, "wb") as f:
        f.write(b"GGUF" + struct.pack("<I", 3) + struct.pack("<QQ", 0, len(kvs)) + body)


class LocalModels(unittest.TestCase):
    def test_gguf_manifest_and_ollama_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            _gguf(os.path.join(tmp, "tiny-q4.gguf"))
            with open(os.path.join(tmp, "junk.gguf"), "wb") as f:
                f.write(b"not a gguf")
            man = os.path.join(tmp, "m.json")
            with open(man, "w") as f:
                json.dump([{"id": "mine", "context_tokens": 2048, "tools": False, "license": "mit"}], f)
            tags = {"models": [{"name": "qwen:7b", "size": 4_000_000_000, "details": {"family": "qwen2", "parameter_size": "7B", "quantization_level": "Q4_0"}}]}
            reg, intel = mk(tmp, {})
            with mock.patch("nexdra_intel.http.request_json", return_value=tags):
                r = intel.local_discover({"paths": [tmp], "manifest": man, "ollama_url": "http://127.0.0.1:11434"})
            self.assertEqual(r["found"], 4)
            c = modelcard.build_card(reg.get("local/tiny-q4"))
            self.assertEqual(c["technical"]["quantization"]["v"], "Q4_K_M")
            self.assertEqual(c["context"]["window"]["v"], 4096)
            self.assertEqual(c["technical"]["architecture"]["v"], "llama")
            self.assertEqual(c["billing"]["execution"]["v"], "local")
            self.assertIn("Local", [x["class"] for x in c["classes"]])
            self.assertTrue(c["technical"]["model_file_bytes"]["v"] > 0)
            self.assertIn("lower bound", c["technical"]["local_hardware"])
            junk = modelcard.build_card(reg.get("local/junk"))
            self.assertIsNone(junk["technical"]["architecture"]["v"], "an unreadable header states nothing")
            q = modelcard.build_card(reg.get("local/qwen:7b"))
            self.assertEqual((q["technical"]["parameters"]["v"], q["technical"]["quantization"]["v"]), ("7B", "Q4_0"))
            self.assertIsNone(q["context"]["window"]["v"], "no context window is guessed from the parameter count")
            self.assertEqual(modelcard.build_card(reg.get("local/mine"))["capabilities"]["tool_calling"]["v"], False)
            free = intel.cards({"view": "local"})
            self.assertEqual(free["count"], 4)

    def test_missing_ollama_and_bad_paths_are_reported_not_fatal(self):
        with tempfile.TemporaryDirectory() as tmp:
            reg, intel = mk(tmp, {})
            with mock.patch("nexdra_intel.http.request_json", side_effect=ProviderError(ErrorKind.CONNECTION, "refused", "ollama")):
                r = intel.local_discover({"paths": ["/definitely/not/here"], "ollama_url": "http://127.0.0.1:1"})
            self.assertEqual(r["found"], 0)
            self.assertTrue(r["problems"])


class Benchmarks(unittest.TestCase):
    def _resp(self, text="", calls=()):
        return Response(model="m-2024", text=text, tool_calls=tuple(calls), usage=Usage(30, 5), provider="s")

    def test_paid_or_unknown_price_needs_authorization_and_nothing_is_sent(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = ScriptedProvider("s", [], local=False)
            reg, intel = mk(tmp, {"s": p})
            reg.register_manual("s", "m", cost_per_mtok_in=3.0, cost_per_mtok_out=15.0)
            r = intel.benchmark({"id": "s/m"})
            self.assertIn("authorization", r["refused"])
            self.assertEqual(p.calls, [], "refused before any request")
            r = intel.benchmark({"id": "s/m", "authorize": True, "max_cost_usd": 0.0000001})
            self.assertIn("exceeds", r["refused"])
            self.assertEqual(p.calls, [])
            reg.register_manual("s", "unpriced")
            self.assertIn("UNKNOWN", intel.benchmark({"id": "s/unpriced"})["refused"])
            self.assertEqual(intel.benchmark({"id": "s/m", "plan_only": True})["plan"]["needs_authorization"], True)

    def test_authorized_run_is_scored_by_real_checks_and_stored(self):
        with tempfile.TemporaryDirectory() as tmp:
            good = ["400", "Chris", "20", "ARDXEN", "s[::-1]", None, '{"name": "Sam", "age": 41}', "7391"]
            script = []
            for g in good:
                if g is None:
                    script.append(self._resp("", [ToolCall("1", "get_weather", {"city": "Cairo"})]))
                else:
                    script.append(self._resp(g))
            p = ScriptedProvider("s", [], script=script, local=False)
            reg, intel = mk(tmp, {"s": p})
            reg.register_manual("s", "m", cost_per_mtok_in=0.1, cost_per_mtok_out=0.1, context_tokens=32000)
            r = intel.benchmark({"id": "s/m", "authorize": True, "max_cost_usd": 1.0})
            res = r["result"]
            self.assertEqual((res["tests"], res["overall"]), (8, 1.0))
            self.assertEqual(res["model_version"], "m-2024")
            self.assertEqual(res["tool_calling_success"], 1.0)
            self.assertIn("deterministically", res["method"])
            c = intel.card({"id": "s/m"})["card"]
            self.assertEqual(c["performance"]["benchmark"]["overall"], 1.0)
            self.assertIn("High-Performance", [x["class"] for x in c["classes"]])
            # persisted: a new store instance sees it
            self.assertEqual(BenchStore(os.path.join(tmp, "bench.json")).latest("s/m")["tests"], 8)

    def test_wrong_answers_score_zero_and_errors_are_counted_not_hidden(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = [self._resp("no idea")] * 3 + [ProviderError(ErrorKind.TIMEOUT, "slow", "s")] + [self._resp("x")] * 4
            p = ScriptedProvider("s", [], script=script, local=True)
            reg, intel = mk(tmp, {"s": p})
            reg.register_manual("s", "m")
            reg.get("s/m").is_local = True
            res = intel.benchmark({"id": "s/m"})["result"]   # local: free, no authorization needed
            self.assertEqual(res["overall"], 0.0)
            self.assertLess(res["reliability"], 1.0)
            self.assertEqual(sum(c["errors"] for c in res["by_category"].values()), 1)


class Observation(unittest.TestCase):
    def test_measured_performance_is_marked_verified_and_absent_is_not_tested(self):
        with tempfile.TemporaryDirectory() as tmp:
            reg, intel = mk(tmp, {"s": ScriptedProvider("s", [ModelInfo("m")])})
            intel.refresh({"force": True})
            c0 = intel.card({"id": "s/m"})["card"]
            self.assertIsNone(c0["performance"]["latency_ms"]["v"])
            self.assertIn("Not tested", intel.card({"id": "s/m"})["text"])
            reg.record_observation("s/m", True, 800.0, 100)
            reg.record_observation("s/m", False)
            c = intel.card({"id": "s/m"})["card"]
            self.assertEqual(c["performance"]["latency_ms"]["s"], "verified")
            self.assertAlmostEqual(c["performance"]["tokens_per_sec"]["v"], 125.0)
            self.assertAlmostEqual(c["performance"]["error_rate"]["v"], 0.5)
            self.assertTrue(c["capabilities"]["text"]["v"], "a successful call is evidence of text output")


if __name__ == "__main__":
    unittest.main()


class RouterIntegration(unittest.TestCase):
    def setUp(self):
        from nexdra_intel.router import ModelRouter, Requirements
        self.R, self.Req = ModelRouter, Requirements
        self.tmp = tempfile.mkdtemp()
        self.reg = ModelRegistry(os.path.join(self.tmp, "r.json"))
        for k, kw in {
            "small": dict(context_tokens=8000, cost_per_mtok_in=0.1, cost_per_mtok_out=0.2),
            "big": dict(context_tokens=200000, cost_per_mtok_in=3.0, cost_per_mtok_out=15.0),
            "unknownctx": dict(cost_per_mtok_in=0.1, cost_per_mtok_out=0.2),
            "unpriced": dict(context_tokens=200000),
        }.items():
            self.reg.register_manual("p", k, availability="available", tools=True, **kw)

    def route(self, **kw):
        return self.R(self.reg).route(self.Req(**kw))

    def test_context_aware_excludes_known_small_windows_but_not_unknown_ones(self):
        d = self.route(est_input_tokens=50000, est_output_tokens=4000)
        why = dict(d.rejected)
        self.assertIn("cannot hold", why["p/small"])
        keys = [c.key for c in d.ranked]
        self.assertIn("p/unknownctx", keys, "unknown window is not a rejection (no regression)")
        self.assertIn("p/big", keys)
        self.assertTrue(any("unknown" in r for c in d.ranked if c.key == "p/unknownctx" for r in c.reasons))

    def test_cost_and_budget(self):
        d = self.route(est_input_tokens=100000, est_output_tokens=1000, max_request_cost_usd=0.05)
        keys = [c.key for c in d.ranked]
        self.assertNotIn("p/big", keys)              # ~$0.315
        self.assertIn("p/unknownctx", keys)
        self.assertIn("UNKNOWN", dict(d.rejected)["p/unpriced"], "an unknown price cannot prove it fits the budget")
        d2 = self.route(est_input_tokens=1000, est_output_tokens=100, max_request_cost_usd=0.05, allow_unknown=True)
        self.assertIn("p/unpriced", [c.key for c in d2.ranked])

    def test_cheapest_is_not_chosen_if_it_cannot_do_the_task(self):
        d = self.route(est_input_tokens=150000, est_output_tokens=2000, policy="cost")
        self.assertNotIn("p/small", [c.key for c in d.ranked])

    def test_reliability_policy_and_threshold(self):
        for _ in range(8):
            self.reg.record_observation("p/big", True, 500.0)
        for i in range(8):
            self.reg.record_observation("p/small", i % 2 == 0, 500.0)
        self.assertNotIn("p/small", [c.key for c in self.route(min_reliability=0.9).ranked])
        self.assertIn("p/big", [c.key for c in self.route(min_reliability=0.9).ranked])
        self.reg.register_manual("p", "fresh", availability="available", tools=True)
        self.assertIn("p/fresh", [c.key for c in self.route(min_reliability=0.9, allow_unknown=True).ranked], "too few calls: not judged")

    def test_availability_change_and_bad_policy(self):
        self.reg.mark_availability("p/big", "unavailable", "gone")
        self.assertIn("availability", dict(self.route().rejected)["p/big"])
        with self.assertRaises(ValueError):
            self.route(policy="vibes")

    def test_manual_and_existing_requirements_unchanged(self):
        self.assertEqual(self.route(mode="manual", model="p/big").best.key, "p/big")
        self.assertIn("p/small", dict(self.route(min_context=100000).rejected))
        self.assertIn("p/small", [c.key for c in self.route().ranked])
