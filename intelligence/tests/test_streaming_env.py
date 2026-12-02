"""Streaming assembly, retry/fallback behaviour, environment configuration and the service's streaming path.
All provider traffic is local mocks or fakes; nothing here contacts a real provider."""
import os
import tempfile
import unittest

from nexdra_intel.envconfig import EnvConfigError, from_env
from nexdra_intel.prompts import PromptManager
from nexdra_intel.provider import Provider
from nexdra_intel.providers.gemini import GeminiProvider
from nexdra_intel.providers.openrouter import OpenRouterProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.router import FailureReport, ModelRouter, Requirements, run_with_fallback
from nexdra_intel.service import IntelligenceService, ServiceError
from nexdra_intel.types import ErrorKind, Message, ProviderError, Request, Response, StreamEvent, ToolCall, Usage
from tests.mock_server import Mock


def req(model="m"):
    return Request(model=model, messages=(Message("user", "hi"),))


class OnlyGenerate(Provider):
    name = "plain"

    def generate(self, r, cancel=None):
        return Response(model=r.model, text="whole answer", provider=self.name)


class Streams(Provider):
    name = "s"

    def __init__(self, events, fail_after=None):
        self.events, self.fail_after = events, fail_after

    def stream(self, r, cancel=None):
        for i, e in enumerate(self.events):
            if self.fail_after is not None and i == self.fail_after:
                raise ProviderError(ErrorKind.CONNECTION, "dropped", self.name)
            yield e


class GenerateStreamedTests(unittest.TestCase):
    def test_chunks_are_delivered_live_and_the_response_is_assembled(self):
        ev = [StreamEvent("text", text="Hel"), StreamEvent("text", text="lo"),
              StreamEvent("tool_call", tool_call=ToolCall("c", "t", {"a": 1})), StreamEvent("usage", usage=Usage(3, 2)),
              StreamEvent("done", finish_reason="stop")]
        got = []
        r = Streams(ev).generate_streamed(req(), None, got.append)
        self.assertEqual(got, ["Hel", "lo"])
        self.assertEqual((r.text, r.finish_reason, r.usage.input_tokens, r.usage.output_tokens), ("Hello", "tool_calls", 3, 2))
        self.assertEqual(r.tool_calls[0].arguments, {"a": 1})

    def test_a_provider_without_streaming_gives_one_buffered_chunk(self):
        got = []
        r = OnlyGenerate().generate_streamed(req(), None, got.append)
        self.assertEqual((r.text, got), ("whole answer", ["whole answer"]))

    def test_a_stream_without_a_completion_marker_is_never_a_success(self):
        with self.assertRaises(ProviderError) as cm:
            Streams([StreamEvent("text", text="par")]).generate_streamed(req(), None, lambda t: None)
        self.assertEqual(cm.exception.kind, ErrorKind.BAD_RESPONSE)

    def test_other_errors_are_not_mistaken_for_unsupported(self):
        with self.assertRaises(ProviderError) as cm:
            Streams([StreamEvent("text", text="x")], fail_after=0).generate_streamed(req(), None, lambda t: None)
        self.assertEqual(cm.exception.kind, ErrorKind.CONNECTION)


def two_model_router():
    r = ModelRegistry()
    for p in ("a", "b"):
        r.register_manual(p, "m", is_local=False, availability="available", tools=True, streaming=True, quality_tier=3)
    return ModelRouter(r)


class FallbackStreamingTests(unittest.TestCase):
    def test_partial_text_is_reset_before_the_fallback_answers(self):
        log = []
        a = Streams([StreamEvent("text", text="par"), StreamEvent("text", text="tial")], fail_after=1)
        a.name = "a"
        b = Streams([StreamEvent("text", text="good"), StreamEvent("done", finish_reason="stop")])
        b.name = "b"
        res = run_with_fallback(two_model_router(), {"a": a, "b": b}, Requirements(needs_tools=True, preferred="a/m"),
                                lambda m: req(m), retries_same=0, sleep=lambda s: None,
                                on_text=lambda t: log.append(("t", t)), on_reset=lambda: log.append(("reset",)))
        self.assertEqual(log, [("t", "par"), ("reset",), ("t", "good")])
        self.assertEqual((res.response.text, res.model_key, res.model_changed), ("good", "b/m", True))

    def test_no_reset_when_nothing_was_delivered(self):
        log = []
        a = Streams([], fail_after=0)
        a.name = "a"
        b = Streams([StreamEvent("done", finish_reason="stop")])
        b.name = "b"
        run_with_fallback(two_model_router(), {"a": a, "b": b}, Requirements(needs_tools=True, preferred="a/m"), lambda m: req(m),
                          retries_same=0, sleep=lambda s: None, on_text=log.append, on_reset=lambda: log.append("reset"))
        self.assertEqual(log, [])


class Flaky(Provider):
    def __init__(self, name, errors):
        self.name, self.errors, self.calls = name, list(errors), 0

    def generate(self, r, cancel=None):
        self.calls += 1
        if self.errors:
            raise self.errors.pop(0)
        return Response(model=r.model, text=f"from {self.name}", provider=self.name)


class RetryAfterTests(unittest.TestCase):
    def test_a_short_retry_after_is_honoured_for_the_same_model(self):
        slept = []
        a = Flaky("a", [ProviderError(ErrorKind.RATE_LIMIT, "slow", "a", 429, 2.0)])
        res = run_with_fallback(two_model_router(), {"a": a, "b": Flaky("b", [])}, Requirements(needs_tools=True, preferred="a/m"),
                                lambda m: req(m), sleep=slept.append)
        self.assertEqual((slept, res.model_key, a.calls), ([2.0], "a/m", 2))

    def test_a_long_retry_after_moves_to_the_fallback_instead_of_waiting(self):
        slept = []
        a = Flaky("a", [ProviderError(ErrorKind.RATE_LIMIT, "slow", "a", 429, 25.0)])
        res = run_with_fallback(two_model_router(), {"a": a, "b": Flaky("b", [])}, Requirements(needs_tools=True, preferred="a/m"),
                                lambda m: req(m), sleep=slept.append)
        self.assertEqual((slept, res.model_key, a.calls), ([], "b/m", 1))

    def test_without_a_fallback_a_long_retry_after_is_waited_out(self):
        slept = []
        r = ModelRegistry()
        r.register_manual("a", "m", is_local=False, availability="available", tools=True)
        a = Flaky("a", [ProviderError(ErrorKind.RATE_LIMIT, "slow", "a", 429, 25.0)])
        run_with_fallback(ModelRouter(r), {"a": a}, Requirements(needs_tools=True), lambda m: req(m), sleep=slept.append)
        self.assertEqual(slept, [25.0])

    def test_auth_errors_are_not_retried_and_report_every_attempt(self):
        a = Flaky("a", [ProviderError(ErrorKind.AUTH, "bad key", "a", 401)] * 3)
        b = Flaky("b", [ProviderError(ErrorKind.AUTH, "bad key", "b", 401)] * 3)
        with self.assertRaises(FailureReport) as cm:
            run_with_fallback(two_model_router(), {"a": a, "b": b}, Requirements(needs_tools=True, preferred="a/m"),
                              lambda m: req(m), sleep=lambda s: None)
        self.assertEqual((a.calls, b.calls), (1, 1))
        self.assertEqual([x.key for x in cm.exception.attempts], ["a/m", "b/m"])


class EnvConfigTests(unittest.TestCase):
    OK = {"NEXDRA_PROVIDER": "gemini", "NEXDRA_API_KEY": "k", "NEXDRA_MODEL": "gemini-x"}

    def test_nothing_set_means_no_environment_provider(self):
        self.assertIsNone(from_env({}))

    def test_gemini_and_openrouter_are_built_with_the_documented_endpoints(self):
        g = from_env(self.OK)
        self.assertIsInstance(g.providers["gemini"], GeminiProvider)
        self.assertEqual(g.providers["gemini"].base_url, "https://generativelanguage.googleapis.com")
        self.assertEqual(g.preferred_key, "gemini/gemini-x")
        o = from_env({**self.OK, "NEXDRA_PROVIDER": "OpenRouter", "NEXDRA_MODEL": "vendor/model"})
        self.assertIsInstance(o.providers["openrouter"], OpenRouterProvider)
        self.assertEqual(o.providers["openrouter"].base_url, "https://openrouter.ai/api/v1")

    def test_groq_and_ollama_cloud_use_their_documented_openai_compatible_endpoints(self):
        for kind, url in (("groq", "https://api.groq.com/openai/v1"), ("ollama-cloud", "https://ollama.com/v1")):
            e = from_env({**self.OK, "NEXDRA_PROVIDER": kind, "NEXDRA_MODEL": "some-model"})
            p = e.providers[kind]
            self.assertEqual(p.base_url, url)
            self.assertEqual(type(p).__name__, "OpenAICompatProvider")

    def test_the_key_is_referenced_by_variable_name_only(self):
        g = from_env(self.OK)
        self.assertEqual(g.providers["gemini"].api_key_env, "NEXDRA_API_KEY")
        self.assertNotIn("k", [v for v in vars(g.providers["gemini"]).values() if v == "k"])

    def test_problems_are_reported_clearly(self):
        cases = [({**self.OK, "NEXDRA_PROVIDER": "bard"}, "not supported"), ({**self.OK, "NEXDRA_MODEL": ""}, "NEXDRA_MODEL is required"),
                 ({k: v for k, v in self.OK.items() if k != "NEXDRA_API_KEY"}, "NEXDRA_API_KEY is not set"),
                 ({**self.OK, "NEXDRA_BASE_URL": "http://example.com"}, "https"),
                 ({**self.OK, "NEXDRA_BASE_URL": "ftp://127.0.0.1"}, "https"),
                 ({"NEXDRA_API_KEY": "k"}, "NEXDRA_PROVIDER is not set")]
        for env, text in cases:
            with self.assertRaises(EnvConfigError) as cm:
                from_env(env)
            self.assertIn(text, str(cm.exception))

    def test_plain_http_is_fine_on_loopback_and_needs_no_key_there(self):
        e = from_env({"NEXDRA_PROVIDER": "openai", "NEXDRA_MODEL": "m", "NEXDRA_BASE_URL": "http://127.0.0.1:11434/v1"})
        self.assertTrue(e.providers["openai"].is_local)

    def test_fallback_group_is_second_in_order_and_named_apart(self):
        e = from_env({**self.OK, "NEXDRA_FALLBACK_PROVIDER": "openrouter", "NEXDRA_FALLBACK_API_KEY": "k2", "NEXDRA_FALLBACK_MODEL": "v/m"})
        self.assertEqual(e.models, [("gemini", "gemini-x"), ("openrouter-fallback", "v/m")])
        self.assertEqual(e.providers["openrouter-fallback"].api_key_env, "NEXDRA_FALLBACK_API_KEY")
        with self.assertRaises(EnvConfigError):
            from_env({**self.OK, "NEXDRA_FALLBACK_PROVIDER": "openrouter", "NEXDRA_FALLBACK_MODEL": "v/m"})


class ServiceStreamingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def setUp(self):
        os.environ["NEXDRA_TEST_KEY"] = "k"
        reg = ModelRegistry()
        reg.register_manual("gemini", "m", is_local=True, availability="available", tools=True, streaming=True)
        self.notes = []
        d = tempfile.mkdtemp()
        self.svc = IntelligenceService(reg, {"gemini": GeminiProvider("gemini", self.mock.url, "NEXDRA_TEST_KEY")}, PromptManager(d),
                                       notify=lambda m, p: self.notes.append((m, p)), preferred="gemini/m")

    def tearDown(self):
        os.environ.pop("NEXDRA_TEST_KEY", None)

    def body(self, **kw):
        return {"requirements": {"needs_tools": True}, "request": {"messages": [{"role": "user", "content": "hi"}], **kw}}

    def test_stream_true_sends_deltas_as_notifications_and_returns_the_whole_reply(self):
        out = self.svc.generate(self.body(stream=True))
        self.assertEqual("".join(p["text"] for m, p in self.notes if m == "model.delta"), "Hello world")
        self.assertEqual((out["text"], out["streamed"], out["model"]), ("Hello world", True, "gemini/m"))
        self.assertIn(":streamGenerateContent", self.mock.requests[-1][1])

    def test_without_stream_nothing_is_streamed(self):
        out = self.svc.generate(self.body())
        self.assertEqual((out["text"], out["streamed"], self.notes), ("Hello world", False, []))
        self.assertIn(":generateContent", self.mock.requests[-1][1])

    def test_failures_are_reported_without_the_key(self):
        reg = self.svc.registry
        reg.register_manual("gemini", "auth-fail", is_local=True, availability="available", tools=True)
        self.svc.preferred = "gemini/auth-fail"
        reg._models.pop("gemini/m")
        with self.assertRaises(ServiceError) as cm:
            self.svc.generate(self.body())
        self.assertIn("auth", str(cm.exception))
        self.assertNotIn(os.environ["NEXDRA_TEST_KEY"] + ")", str(cm.exception))


if __name__ == "__main__":
    unittest.main()
