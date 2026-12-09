import os
import threading
import time
import unittest

from nexdra_intel.providers.anthropic import AnthropicProvider
from nexdra_intel.providers.gemini import GeminiProvider
from nexdra_intel.providers.openai_compat import OpenAICompatProvider
from nexdra_intel.providers.openrouter import OpenRouterProvider
from nexdra_intel.types import (Cancellation, ContentPart, ErrorKind, Message, ProviderError, Request, ToolCall, ToolDef)
from tests.mock_server import Mock

KEY_ENV = "NEXDRA_TEST_KEY"
SECRET = "sk-secret-123"
TOOL = ToolDef("get_time", "current time", {"type": "object", "properties": {"tz": {"type": "string"}}})


def req(model="m", text="hi", **kw):
    return Request(model=model, messages=(Message("user", text),), **kw)


class Common:
    """Identical assertions for every provider: this IS the acceptance test (same interface, two providers)."""

    mock = None

    def provider(self, url=None):
        raise NotImplementedError

    def setUp(self):
        os.environ[KEY_ENV] = SECRET
        self.mock.requests.clear()
        self.mock.stream_started.clear()
        self.mock.stream_finished.clear()
        self.p = self.provider()

    def tearDown(self):
        os.environ.pop(KEY_ENV, None)

    def test_generate_normalizes_text_and_usage(self):
        r = self.p.generate(req())
        self.assertEqual((r.text, r.finish_reason), ("Hello world", "stop"))
        self.assertEqual((r.usage.input_tokens, r.usage.output_tokens), (5, 4))
        self.assertEqual(r.provider, self.p.name)

    def test_credentials_are_sent_in_headers_only(self):
        self.p.generate(req())
        _, _, headers, body = self.mock.requests[-1]
        sent = {k.lower(): v for k, v in headers.items()}
        self.assertTrue(SECRET in sent.get("authorization", "") or SECRET in (sent.get("x-api-key"), sent.get("x-goog-api-key")))
        self.assertNotIn(SECRET, str(body))

    def test_tool_call_roundtrip(self):
        r = self.p.generate(req("tool", tools=(TOOL,)))
        self.assertEqual(r.finish_reason, "tool_calls")
        self.assertEqual(r.tool_calls, (ToolCall(r.tool_calls[0].id, "get_time", {"tz": "UTC"}),))
        follow = Request("m", (Message("user", "time?"), Message("assistant", "", tool_calls=r.tool_calls),
                               Message("tool", "12:00", tool_call_id=r.tool_calls[0].id)), tools=(TOOL,))
        self.p.generate(follow)  # the tool-result message shape must be accepted by the wire format
        body = self.mock.requests[-1][3]
        self.assertIn("12:00", str(body))

    def test_streaming_text_usage_and_done(self):
        ev = list(self.p.stream(req()))
        self.assertEqual("".join(e.text for e in ev if e.kind == "text"), "Hello world")
        self.assertEqual(ev[-1].kind, "done")
        self.assertEqual(ev[-1].finish_reason, "stop")
        usage = [e.usage for e in ev if e.kind == "usage"][-1]
        self.assertEqual((usage.input_tokens, usage.output_tokens), (5, 4))

    def test_streaming_tool_call_is_assembled(self):
        ev = list(self.p.stream(req("tool", tools=(TOOL,))))
        calls = [e.tool_call for e in ev if e.kind == "tool_call"]
        self.assertEqual([(c.name, c.arguments) for c in calls], [("get_time", {"tz": "UTC"})])
        self.assertEqual(ev[-1].finish_reason, "tool_calls")

    def test_errors_are_normalized(self):
        cases = {"auth-fail": (ErrorKind.AUTH, False), "rate": (ErrorKind.RATE_LIMIT, True), "boom": (ErrorKind.SERVER, True),
                 "ctx": (ErrorKind.CONTEXT_LENGTH, False), "garbage": (ErrorKind.BAD_RESPONSE, False)}
        for model, (kind, retry) in cases.items():
            with self.assertRaises(ProviderError) as cm:
                self.p.generate(req(model))
            self.assertEqual(cm.exception.kind, kind, model)
            self.assertEqual(cm.exception.retryable, retry, model)

    def test_secrets_never_appear_in_errors(self):
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req("auth-fail"))
        self.assertNotIn(SECRET, str(cm.exception))
        self.assertNotIn(SECRET, repr(cm.exception.to_dict()))

    def test_connection_refused_and_timeout(self):
        dead = self.provider("http://127.0.0.1:9")
        with self.assertRaises(ProviderError) as cm:
            dead.generate(req(timeout=2))
        self.assertEqual(cm.exception.kind, ErrorKind.CONNECTION)
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req("hang", timeout=0.5))
        self.assertEqual(cm.exception.kind, ErrorKind.TIMEOUT)

    def test_cancel_during_stream_stops_promptly(self):
        cancel = Cancellation()
        got = []
        started = time.monotonic()

        def run():
            try:
                for e in self.p.stream(req("slow", timeout=30), cancel):
                    got.append(e)
            except ProviderError as ex:
                got.append(ex)

        t = threading.Thread(target=run)
        t.start()
        self.assertTrue(self.mock.stream_started.wait(5))
        time.sleep(0.5)
        cancel.cancel()
        t.join(5)
        self.assertFalse(t.is_alive())
        self.assertLess(time.monotonic() - started, 5, "must not wait for the 10 s stream")
        self.assertIsInstance(got[-1], ProviderError)
        self.assertEqual(got[-1].kind, ErrorKind.CANCELLED)

    def test_cancel_unblocks_a_stalled_stream(self):
        cancel = Cancellation()
        out = []

        def run():
            try:
                for e in self.p.stream(req("stall", timeout=30), cancel):
                    out.append(e)
            except ProviderError as ex:
                out.append(ex)

        t = threading.Thread(target=run)
        t.start()
        self.assertTrue(self.mock.stream_started.wait(5))
        time.sleep(0.4)
        t0 = time.monotonic()
        cancel.cancel()
        t.join(3)
        self.assertFalse(t.is_alive(), "server stalls for 5 s; cancel must not wait for it")
        self.assertLess(time.monotonic() - t0, 2)
        self.assertEqual(out[-1].kind, ErrorKind.CANCELLED)

    def test_cancelled_before_sending_makes_no_request(self):
        c = Cancellation()
        c.cancel()
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req(), c)
        self.assertEqual(cm.exception.kind, ErrorKind.CANCELLED)
        self.assertEqual(self.mock.requests, [])

    def test_image_input_is_encoded(self):
        img = Message("user", [ContentPart("text", "what is this"), ContentPart("image", media_type="image/png", data_b64="QUJD")])
        self.p.generate(Request("m", (img,)))
        self.assertIn("QUJD", str(self.mock.requests[-1][3]))

    def test_list_models_and_connection_check(self):
        self.assertTrue(self.p.list_models())
        self.assertTrue(self.p.check_connection())
        with self.assertRaises(ProviderError):
            self.provider("http://127.0.0.1:9").check_connection()

    def test_loopback_endpoint_is_local(self):
        self.assertTrue(self.p.is_local)


class EmbeddedErrors:
    """Providers that report failures inside a 200 response or mid-stream (OpenRouter and gateways)."""

    def test_error_object_in_a_200_response_is_a_normal_provider_error(self):
        with self.assertRaises(ProviderError) as c:
            self.p.generate(req(model="embedded-429"))
        self.assertEqual(c.exception.kind, ErrorKind.RATE_LIMIT)
        self.assertEqual(c.exception.status, 429)
        self.assertIn("rate limited upstream", c.exception.message)

    def test_a_string_error_and_no_key_in_the_message(self):
        with self.assertRaises(ProviderError) as c:
            self.p.generate(req(model="embedded-str"))
        self.assertEqual(c.exception.kind, ErrorKind.SERVER)
        with self.assertRaises(ProviderError) as c:
            self.p.generate(req(model="embedded-key"))
        self.assertEqual(c.exception.kind, ErrorKind.AUTH)
        self.assertNotIn(SECRET, c.exception.message)

    def test_a_mid_stream_error_is_raised_after_the_text_already_sent(self):
        got = []
        with self.assertRaises(ProviderError) as c:
            for ev in self.p.stream(req(model="mid-error")):
                if ev.kind == "text":
                    got.append(ev.text)
        self.assertEqual("".join(got), "Hel")
        self.assertEqual(c.exception.kind, ErrorKind.SERVER)
        self.assertEqual(c.exception.status, 502)

    def test_a_finish_reason_error_without_an_error_object_is_still_an_error(self):
        with self.assertRaises(ProviderError):
            self.p.generate(req(model="mid-error"))


class OpenAICompat(EmbeddedErrors, Common, unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def provider(self, url=None):
        return OpenAICompatProvider("openai-mock", (url or self.mock.url) + "/v1", KEY_ENV)

    def test_model_list(self):
        self.assertEqual([m.model_id for m in self.p.list_models()], ["gpt-x", "qwen-x"])

    def test_structured_response_request_shape(self):
        self.p.generate(req(json_schema={"type": "object"}))
        self.assertEqual(self.mock.requests[-1][3]["response_format"]["type"], "json_schema")

    def test_system_prompt_is_first_message(self):
        self.p.generate(req(system="be brief"))
        self.assertEqual(self.mock.requests[-1][3]["messages"][0], {"role": "system", "content": "be brief"})


class Anthropic(Common, unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def provider(self, url=None):
        return AnthropicProvider("anthropic-mock", url or self.mock.url, KEY_ENV)

    def test_model_list_has_display_names(self):
        m = self.p.list_models()[0]
        self.assertEqual((m.model_id, m.display_name), ("anthropic-model-x", "Anthropic Model X"))

    def test_structured_response_is_reported_unsupported_not_faked(self):
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req(json_schema={"type": "object"}))
        self.assertEqual(cm.exception.kind, ErrorKind.UNSUPPORTED)
        self.assertEqual(self.mock.requests, [])

    def test_consecutive_tool_results_share_one_user_message(self):
        msgs = (Message("user", "go"),
                Message("assistant", "", tool_calls=(ToolCall("a", "get_time", {}), ToolCall("b", "get_time", {}))),
                Message("tool", "1", tool_call_id="a"), Message("tool", "2", tool_call_id="b"))
        self.p.generate(Request("m", msgs, tools=(TOOL,)))
        sent = self.mock.requests[-1][3]["messages"]
        self.assertEqual(len(sent), 3)
        self.assertEqual([b["tool_use_id"] for b in sent[2]["content"]], ["a", "b"])

    def test_version_header_and_system_field(self):
        self.p.generate(req(system="be brief"))
        _, _, headers, body = self.mock.requests[-1]
        self.assertEqual({k.lower(): v for k, v in headers.items()}["anthropic-version"], "2023-06-01")
        self.assertEqual(body["system"], "be brief")


class Gemini(Common, unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def provider(self, url=None):
        return GeminiProvider("gemini-mock", url or self.mock.url, KEY_ENV)

    def test_key_is_never_in_the_url(self):
        self.p.generate(req())
        for _m, path, _h, _b in self.mock.requests:
            self.assertNotIn(SECRET, path)

    def test_endpoint_and_body_shape(self):
        self.p.generate(req("gem-a", system="be brief", temperature=0.2, stop=("END",), max_tokens=99))
        _, path, _, body = self.mock.requests[-1]
        self.assertEqual(path, "/v1beta/models/gem-a:generateContent")
        self.assertEqual(body["systemInstruction"], {"parts": [{"text": "be brief"}]})
        self.assertEqual(body["generationConfig"], {"maxOutputTokens": 99, "temperature": 0.2, "stopSequences": ["END"]})
        self.assertEqual(body["contents"], [{"role": "user", "parts": [{"text": "hi"}]}])

    def test_thought_parts_are_not_part_of_the_answer(self):
        self.assertEqual(self.p.generate(req()).text, "Hello world")

    def test_model_id_cannot_inject_a_path(self):
        for bad in ("../x", "a/b", "a:b", "", "a b", "x?y=1"):
            with self.assertRaises(ProviderError) as cm:
                self.p.generate(req(bad))
            self.assertEqual(cm.exception.kind, ErrorKind.INVALID_REQUEST, bad)
        self.assertEqual(self.mock.requests, [])

    def test_invalid_key_reported_as_400_is_classified_as_auth_and_scrubbed(self):
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req("auth-fail"))
        self.assertEqual(cm.exception.kind, ErrorKind.AUTH)
        self.assertNotIn(SECRET, str(cm.exception))

    def test_safety_block_and_prompt_block_are_errors_not_empty_answers(self):
        for m in ("safety", "blocked"):
            with self.assertRaises(ProviderError) as cm:
                self.p.generate(req(m))
            self.assertEqual(cm.exception.kind, ErrorKind.INVALID_REQUEST, m)
            self.assertFalse(cm.exception.retryable)

    def test_tool_results_use_function_response_with_the_right_name_and_signature_is_echoed(self):
        r = self.p.generate(req("tool", tools=(TOOL,)))
        a = r.tool_calls[0]
        follow = Request("tool", (Message("user", "time?"), Message("assistant", "", tool_calls=(a,)),
                                  Message("tool", "12:00", tool_call_id=a.id)), tools=(TOOL,))
        self.p.generate(follow)
        contents = self.mock.requests[-1][3]["contents"]
        self.assertEqual(contents[1]["parts"][0]["functionCall"], {"name": "get_time", "args": {"tz": "UTC"}})
        self.assertEqual(contents[1]["parts"][0]["thoughtSignature"], "sig-abc")
        self.assertEqual(contents[2], {"role": "user", "parts": [{"functionResponse": {"name": "get_time", "response": {"output": "12:00"}}}]})

    def test_signature_travels_with_the_call_and_survives_a_new_process(self):
        # A resumed task or a restarted host talks to a provider object that never saw the original response.
        a = self.p.generate(req("tool", tools=(TOOL,))).tool_calls[0]
        self.assertEqual(a.meta, {"gemini": {"thought_signature": "sig-abc"}}, "the response carries the signature on the call")
        fresh = GeminiProvider("gemini", base_url=self.p.base_url, api_key_env=self.p.api_key_env)
        follow = Request("tool", (Message("user", "time?"), Message("assistant", "", tool_calls=(a,)),
                                  Message("tool", "12:00", tool_call_id=a.id)), tools=(TOOL,))
        fresh.generate(follow)
        part = self.mock.requests[-1][3]["contents"][1]["parts"][0]
        self.assertEqual(part["thoughtSignature"], "sig-abc")

    def test_signatures_stay_with_their_own_calls_and_are_never_invented(self):
        sig = {"gemini": {"thought_signature": "SIG-1"}}
        sig2 = {"gemini": {"thought_signature": "SIG-2", "id": "g-77"}}
        # one parallel turn: only the first call has a signature (as Gemini returns it); the second must not receive one
        parallel = (ToolCall("p1", "get_time", {}, sig), ToolCall("p2", "other", {}))
        # a later sequential step with its own signature and a provider id
        later = (ToolCall("s1", "get_time", {"tz": "UTC"}, sig2),)
        msgs = (Message("user", "go"), Message("assistant", "", tool_calls=parallel),
                Message("tool", "1", tool_call_id="p1"), Message("tool", "2", tool_call_id="p2"),
                Message("assistant", "", tool_calls=later), Message("tool", "3", tool_call_id="s1"))
        fresh = GeminiProvider("gemini", base_url=self.p.base_url, api_key_env=self.p.api_key_env)
        fresh.generate(Request("m", msgs, tools=(TOOL,)))
        c = self.mock.requests[-1][3]["contents"]
        self.assertEqual([p.get("thoughtSignature") for p in c[1]["parts"]], ["SIG-1", None])
        self.assertEqual(c[3]["parts"][0]["thoughtSignature"], "SIG-2")
        self.assertEqual(c[3]["parts"][0]["functionCall"]["id"], "g-77")
        self.assertEqual(c[4]["parts"][0]["functionResponse"]["id"], "g-77", "the response echoes the provider's own call id")

    def test_a_call_without_a_signature_is_sent_without_one(self):
        fresh = GeminiProvider("gemini", base_url=self.p.base_url, api_key_env=self.p.api_key_env)
        msgs = (Message("user", "go"), Message("assistant", "", tool_calls=(ToolCall("n1", "get_time", {}),)), Message("tool", "1", tool_call_id="n1"))
        fresh.generate(Request("m", msgs, tools=(TOOL,)))
        self.assertNotIn("thoughtSignature", self.mock.requests[-1][3]["contents"][1]["parts"][0])

    def test_parallel_tool_results_share_one_user_content(self):
        calls = (ToolCall("x1", "get_time", {}), ToolCall("x2", "other", {}))
        msgs = (Message("user", "go"), Message("assistant", "", tool_calls=calls),
                Message("tool", "1", tool_call_id="x1"), Message("tool", "2", tool_call_id="x2"))
        self.p.generate(Request("m", msgs, tools=(TOOL,)))
        contents = self.mock.requests[-1][3]["contents"]
        self.assertEqual(len(contents), 3)
        self.assertEqual([p["functionResponse"]["name"] for p in contents[2]["parts"]], ["get_time", "other"])

    def test_a_tool_result_for_an_unknown_call_is_refused_before_sending(self):
        msgs = (Message("user", "go"), Message("tool", "1", tool_call_id="ghost"))
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(Request("m", msgs))
        self.assertEqual(cm.exception.kind, ErrorKind.INVALID_REQUEST)
        self.assertEqual(self.mock.requests, [])

    def test_tool_schema_is_reduced_to_the_supported_subset(self):
        t = ToolDef("t", "d", {"type": "object", "additionalProperties": False, "$schema": "x",
                               "properties": {"a": {"type": "string", "additionalProperties": False}}})
        e = ToolDef("e", "no params", {"type": "object", "properties": {}})
        self.p.generate(req(tools=(t, e)))
        decls = self.mock.requests[-1][3]["tools"][0]["functionDeclarations"]
        self.assertEqual(decls[0]["parameters"], {"type": "object", "properties": {"a": {"type": "string"}}})
        self.assertNotIn("parameters", decls[1])

    def test_truncated_stream_is_a_bad_response(self):
        with self.assertRaises(ProviderError) as cm:
            list(self.p.stream(req("truncated")))
        self.assertEqual(cm.exception.kind, ErrorKind.BAD_RESPONSE)

    def test_model_list_keeps_only_generation_models_with_limits(self):
        ms = self.p.list_models()
        self.assertEqual([m.model_id for m in ms], ["gem-a"])
        self.assertEqual((ms[0].context_tokens, ms[0].max_output_tokens, ms[0].display_name), (1000000, 8192, "Gem A"))
        self.assertIsNone(ms[0].tools, "tool support is not reported by the list, so it stays unknown")


class OpenRouter(EmbeddedErrors, Common, unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def provider(self, url=None):
        return OpenRouterProvider("openrouter-mock", (url or self.mock.url) + "/api/v1", KEY_ENV)

    def test_attribution_header_and_bearer_key(self):
        self.p.generate(req())
        h = {k.lower(): v for k, v in self.mock.requests[-1][2].items()}
        self.assertEqual(h["x-title"], "Nexdra")
        self.assertEqual(h["authorization"], "Bearer " + SECRET)
        self.assertEqual(self.mock.requests[-1][1], "/api/v1/chat/completions")

    def test_model_list_capabilities_are_reported_or_left_unknown(self):
        by = {m.model_id: m for m in self.p.list_models()}
        t, plain, unk = by["vendor/tool-model"], by["vendor/plain-model"], by["vendor/unknown-model"]
        self.assertEqual((t.tools, t.vision, t.structured, t.context_tokens, t.max_output_tokens), (True, True, True, 128000, 4096))
        self.assertEqual((plain.tools, plain.vision), (False, False))
        self.assertEqual((unk.tools, unk.vision, unk.structured), (None, None, None))

    def test_insufficient_credits_is_an_auth_class_error_not_retried(self):
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req("payment"))
        self.assertEqual(cm.exception.kind, ErrorKind.AUTH)
        self.assertFalse(cm.exception.retryable)

    def test_retry_after_header_is_captured_and_capped(self):
        with self.assertRaises(ProviderError) as cm:
            self.p.generate(req("limited"))
        self.assertEqual((cm.exception.kind, cm.exception.retry_after), (ErrorKind.RATE_LIMIT, 7.0))


if __name__ == "__main__":
    unittest.main()
