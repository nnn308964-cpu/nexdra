"""Hostile-payload tests for the Anthropic and Gemini adapters (the OpenAI-compatible one is in test_boundary_types).
Every malformed shape must come out as ProviderError (a recoverable, classified failure) or a valid result: never a raw
TypeError/AttributeError/KeyError. Local fakes replace the network; no real provider was contacted."""
import json
import unittest

from nexdra_intel import http
from nexdra_intel.providers.anthropic import AnthropicProvider
from nexdra_intel.providers.gemini import GeminiProvider
from nexdra_intel.types import Message, ProviderError, Request

REQ = Request(model="m", messages=[Message("user", "hi")])


def events(chunks):
    def f(*a, **k):
        for c in chunks:
            yield ("", c if isinstance(c, str) else json.dumps(c))
    return f


class AnthropicBoundary(unittest.TestCase):
    def setUp(self):
        self.p = AnthropicProvider("a", "http://x", "NEXDRA_TEST_NO_KEY", local=True)
        self._s, self._r = http.stream_sse, http.request_json

    def tearDown(self):
        http.stream_sse, http.request_json = self._s, self._r

    def run_stream(self, chunks):
        http.stream_sse = events(chunks)
        return list(self.p.stream(REQ))

    def test_malformed_stream_events_are_provider_errors(self):
        bad = {
            "text int": [{"type": "content_block_delta", "delta": {"type": "text_delta", "text": 42}}],
            "partial json int": [{"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "i", "name": "read"}},
                                 {"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": 5}}],
            "tool name int": [{"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "i", "name": 7}}],
            "event is a list": [["x"]],
            "delta is a string": [{"type": "content_block_delta", "delta": "x"}],
            "message is a list": [{"type": "message_start", "message": ["x"]}],
            "error is a string": [{"type": "error", "error": "boom"}],
        }
        for name, chunks in bad.items():
            with self.assertRaises(ProviderError, msg=name):
                self.run_stream(chunks)

    def test_odd_but_harmless_values_do_not_crash(self):
        ok = [{"type": "content_block_start", "index": "x", "content_block": {"type": "text"}},
              {"type": "message_delta", "delta": {"stop_reason": ["a"]}, "usage": {"output_tokens": "9"}},
              {"type": "message_stop"}]
        evs = self.run_stream(ok)
        self.assertEqual(evs[-1].kind, "done")

    def test_non_streamed_malformed_shapes(self):
        for name, obj in {"text int": {"content": [{"type": "text", "text": 5}]},
                          "content dict": {"content": {"a": 1}},
                          "stop list": {"content": [], "stop_reason": ["x"]}}.items():
            http.request_json = lambda *a, _o=obj, **k: _o
            try:
                self.p.generate(REQ)
            except ProviderError:
                pass
            except Exception as e:  # pragma: no cover - the failure being tested for
                self.fail(f"{name}: raw {type(e).__name__}: {e}")


class GeminiBoundary(unittest.TestCase):
    def setUp(self):
        self.p = GeminiProvider("g", "http://x", "NEXDRA_TEST_NO_KEY", local=True)
        self._s, self._r = http.stream_sse, http.request_json

    def tearDown(self):
        http.stream_sse, http.request_json = self._s, self._r

    def test_malformed_replies_are_provider_errors_or_valid(self):
        shapes = [{"candidates": {"a": 1}}, {"candidates": [5]}, {"candidates": [{"content": {"parts": [{"text": 5}]}}]},
                  {"candidates": [{"content": {"parts": [{"functionCall": {"name": 3, "args": {}}}]}}]},
                  {"candidates": [{"content": {"parts": [{"functionCall": {"name": "n", "args": [1]}}]}}]},
                  {"candidates": [{"content": "x"}]}, {"usageMetadata": "x", "candidates": [{"content": {"parts": []}}]}]
        for obj in shapes:
            http.request_json = lambda *a, _o=obj, **k: _o
            try:
                self.p.generate(REQ)
            except ProviderError:
                pass
            except Exception as e:  # pragma: no cover
                self.fail(f"{obj}: raw {type(e).__name__}: {e}")
            http.stream_sse = events([obj])
            try:
                list(self.p.stream(REQ))
            except ProviderError:
                pass
            except Exception as e:  # pragma: no cover
                self.fail(f"stream {obj}: raw {type(e).__name__}: {e}")


if __name__ == "__main__":
    unittest.main()
