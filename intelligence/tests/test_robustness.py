"""Weak models and picky gateways: output limits, malformed tool arguments, refused optional fields."""
import dataclasses
import unittest
from unittest import mock

from nexdra_intel import http
from nexdra_intel.jsonrepair import repair_json_object
from nexdra_intel.limits import clamp_max_tokens, smaller_max_tokens
from nexdra_intel.providers.openai_compat import OpenAICompatProvider
from nexdra_intel.types import ErrorKind, Message, ProviderError, Request


class Limits(unittest.TestCase):
    def test_clamp_only_lowers(self):
        self.assertEqual(clamp_max_tokens(8192, 4096, None), 2048)
        self.assertEqual(clamp_max_tokens(8192, None, 2048), 2048)
        self.assertEqual(clamp_max_tokens(1000, None, None), 1000)
        self.assertEqual(clamp_max_tokens(8192, 32000, 4096, 1000), 1000)

    def test_the_refusal_message_gives_a_size_that_fits(self):
        msg = "This endpoint's maximum context length is 4096 tokens. However, you requested about 10310 tokens (2310 of text input, 8000 in the output)."
        self.assertEqual(smaller_max_tokens(msg, 8000), 1722)
        self.assertEqual(smaller_max_tokens("max_tokens must be at most 4096", 8192), 4096)
        self.assertIsNone(smaller_max_tokens("rate limit exceeded", 8192))
        self.assertIsNone(smaller_max_tokens("maximum context length is 8192 tokens", 100))  # cannot get smaller than the floor


class Repair(unittest.TestCase):
    def test_punctuation_slips_are_repaired(self):
        self.assertEqual(repair_json_object('{"a": 1,}'), {"a": 1})
        self.assertEqual(repair_json_object("{'path': 'x.txt', 'n': True}"), {"path": "x.txt", "n": True})
        self.assertEqual(repair_json_object('```json\n{"a": "b"}\n```'), {"a": "b"})
        self.assertEqual(repair_json_object('Sure! {"a": 1} hope that helps'), {"a": 1})
        self.assertEqual(repair_json_object('{"a": [1, 2'), {"a": [1, 2]})

    def test_a_value_cut_off_inside_a_string_is_never_completed(self):
        self.assertIsNone(repair_json_object('{"content": "half a fi'))
        self.assertIsNone(repair_json_object("no json at all"))
        self.assertIsNone(repair_json_object("[1, 2]"))


def provider():
    return OpenAICompatProvider("p", "http://127.0.0.1:1/v1")


def req():
    return Request(model="m", messages=(Message("user", "hi"),), temperature=0.2, stop=("x",))


OK = {"choices": [{"message": {"content": "hello", "tool_calls": [{"id": "1", "function": {"name": "read", "arguments": "{'path': 'a.txt',}"}}]}, "finish_reason": "stop"}], "model": "m"}


class Gateway(unittest.TestCase):
    def test_a_malformed_tool_call_from_a_weak_model_is_repaired(self):
        with mock.patch.object(http, "request_json", return_value=OK):
            r = provider().generate(req())
        self.assertEqual(r.tool_calls[0].arguments, {"path": "a.txt"})

    def test_a_refused_optional_field_is_left_out_and_remembered(self):
        bodies = []

        def fake(method, url, headers, body, *a, **k):
            bodies.append(dict(body))
            if "temperature" in body:
                raise ProviderError(ErrorKind.INVALID_REQUEST, "HTTP 400: Unsupported parameter: 'temperature'", "p", 400)
            return {"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}], "model": "m"}
        p = provider()
        with mock.patch.object(http, "request_json", side_effect=fake):
            self.assertEqual(p.generate(req()).text, "ok")
            self.assertEqual(p.generate(req()).text, "ok")
        self.assertIn("temperature", bodies[0])
        self.assertNotIn("temperature", bodies[1])
        self.assertNotIn("temperature", bodies[2])  # remembered: no second refusal

    def test_a_refusal_about_something_else_is_still_an_error(self):
        err = ProviderError(ErrorKind.INVALID_REQUEST, "HTTP 400: messages must not be empty", "p", 400)
        with mock.patch.object(http, "request_json", side_effect=err):
            with self.assertRaises(ProviderError):
                provider().generate(req())


class Router(unittest.TestCase):
    def test_a_token_limit_refusal_is_retried_with_a_smaller_output(self):
        from nexdra_intel.registry import ModelRegistry
        from nexdra_intel.router import ModelRouter, Requirements, run_with_fallback
        from nexdra_intel.types import ModelInfo, Response, Usage

        class Fake:
            name = "p"
            is_local = False
            sent = []

            def generate(self, r, cancel=None):
                Fake.sent.append(r.max_tokens)
                if r.max_tokens > 1000:
                    raise ProviderError(ErrorKind.INVALID_REQUEST, "HTTP 400: maximum context length is 4096 tokens, you requested 9000 (2500 of text input, 6500 in the output)", "p", 400)
                return Response(model="m", text="fine", tool_calls=(), finish_reason="stop", usage=Usage(1, 1, None), provider="p")

            def generate_streamed(self, r, cancel=None, on_text=None):
                return self.generate(r, cancel)
        import tempfile
        reg = ModelRegistry(tempfile.mkdtemp() + "/r.json")
        reg.apply_discovery("p", ModelInfo(model_id="m", tools=True), "", False, 0.0)
        router = ModelRouter(reg)
        notes = []
        res = run_with_fallback(router, {"p": Fake()}, Requirements(), lambda m: Request(model=m, messages=(Message("user", "hi"),), max_tokens=6500), retries_same=0, notice=notes.append)
        self.assertEqual(res.response.text, "fine")
        self.assertEqual(Fake.sent[0], 6500)
        self.assertLessEqual(Fake.sent[-1], 1500)
        self.assertTrue(any("output tokens" in n for n in notes))


if __name__ == "__main__":
    unittest.main()
