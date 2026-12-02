import unittest

from nexdra_intel.provider import Provider
from nexdra_intel.providers.cloudflare import CloudflareProvider
from nexdra_intel.toolfallback import PromptedToolProvider, extract_tool_calls, flatten_messages, render_tools_prompt
from nexdra_intel.types import ErrorKind, Message, ProviderError, Request, Response, ToolCall, ToolDef

READ = ToolDef("read", "Read a file", {"type": "object", "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["path"]})
TOOLS = (READ,)


class Canned(Provider):
    name = "canned"

    def __init__(self, replies, refuse_tools=False):
        self.replies, self.seen, self.refuse_tools = list(replies), [], refuse_tools

    def generate(self, req, cancel=None):
        self.seen.append(req)
        if req.tools and self.refuse_tools:
            raise ProviderError(ErrorKind.INVALID_REQUEST, "this model does not support tools", self.name)
        return Response(model=req.model, text=self.replies.pop(0), provider=self.name)


class Extract(unittest.TestCase):
    def test_plain_reply_is_not_a_call(self):
        self.assertEqual(extract_tool_calls("Hello there", TOOLS), ("Hello there", (), []))

    def test_valid_call_in_a_fence_with_surrounding_text(self):
        t = 'Sure.\n```json\n{"tool_calls":[{"name":"read","arguments":{"path":"a.txt"}}]}\n```\nDone.'
        rest, calls, problems = extract_tool_calls(t, TOOLS)
        self.assertEqual([(c.name, c.arguments, c.id) for c in calls], [("read", {"path": "a.txt"}, "call_1")])
        self.assertEqual(problems, [])
        self.assertNotIn("tool_calls", rest)

    def test_unknown_tool_missing_and_wrong_typed_arguments_are_rejected_not_run(self):
        for body, why in [
            ('{"tool_calls":[{"name":"delete","arguments":{"path":"x"}}]}', "unknown tool"),
            ('{"tool_calls":[{"name":"read","arguments":{}}]}', "missing required"),
            ('{"tool_calls":[{"name":"read","arguments":{"path":3}}]}', "must be string"),
            ('{"tool_calls":[{"name":"read","arguments":{"path":"a","limit":true}}]}', "must be integer"),
            ('{"tool_calls":[{"name":"read","arguments":"a"}]}', "must be an object"),
        ]:
            rest, calls, problems = extract_tool_calls(body, TOOLS)
            self.assertEqual(calls, (), body)
            self.assertTrue(any(why in p for p in problems), (body, problems))

    def test_braces_inside_strings_and_junk_do_not_confuse_the_scanner(self):
        t = 'note {not json} then {"tool_calls":[{"name":"read","arguments":{"path":"a}b{.txt"}}]} end'
        _, calls, _ = extract_tool_calls(t, TOOLS)
        self.assertEqual(calls[0].arguments, {"path": "a}b{.txt"})

    def test_call_count_is_bounded(self):
        many = '{"tool_calls":[' + ",".join(['{"name":"read","arguments":{"path":"a"}}'] * 20) + "]}"
        _, calls, problems = extract_tool_calls(many, TOOLS)
        self.assertEqual(len(calls), 8)
        self.assertTrue(problems)


class Wrapper(unittest.TestCase):
    def req(self, **kw):
        return Request(model="m", messages=(Message("user", "read a.txt"),), tools=TOOLS, **kw)

    def test_native_capable_model_is_passed_through_untouched(self):
        inner = Canned(["ok"])
        r = PromptedToolProvider(inner, lambda m: True).generate(self.req())
        self.assertEqual(r.text, "ok")
        self.assertEqual(inner.seen[0].tools, TOOLS)

    def test_model_without_tools_gets_the_prompted_protocol_and_returns_ordinary_calls(self):
        inner = Canned(['{"tool_calls":[{"name":"read","arguments":{"path":"a.txt"}}]}'])
        r = PromptedToolProvider(inner, lambda m: False).generate(self.req())
        self.assertEqual(r.finish_reason, "tool_calls")
        self.assertEqual(r.tool_calls[0], ToolCall("call_1", "read", {"path": "a.txt"}))
        sent = inner.seen[0]
        self.assertEqual(sent.tools, ())
        self.assertIn("read: Read a file", sent.system)

    def test_unknown_capability_tries_native_then_falls_back_once_and_remembers(self):
        inner = Canned(["plain answer", "again"], refuse_tools=True)
        w = PromptedToolProvider(inner, lambda m: None)
        self.assertEqual(w.generate(self.req()).text, "plain answer")
        self.assertEqual(len(inner.seen), 2)  # native attempt refused, then prompted
        w.generate(self.req())
        self.assertEqual(len(inner.seen), 3)  # remembered: no second native attempt

    def test_other_errors_are_not_swallowed(self):
        class Down(Canned):
            def generate(self, req, cancel=None):
                raise ProviderError(ErrorKind.UNAVAILABLE if hasattr(ErrorKind, "UNAVAILABLE") else ErrorKind.BAD_RESPONSE, "down", self.name)
        with self.assertRaises(ProviderError):
            PromptedToolProvider(Down([]), lambda m: None).generate(self.req())

    def test_streamed_path_buffers_and_still_delivers_text(self):
        inner = Canned(["just text"])
        got = []
        r = PromptedToolProvider(inner, lambda m: False).generate_streamed(self.req(), None, got.append)
        self.assertEqual((r.text, got), ("just text", ["just text"]))

    def test_tool_traffic_is_flattened_for_models_without_tool_messages(self):
        msgs = (Message("user", "go"), Message("assistant", "", tool_calls=(ToolCall("c1", "read", {"path": "a"}),)), Message("tool", "contents", tool_call_id="c1"))
        flat = flatten_messages(msgs)
        self.assertEqual([m.role for m in flat], ["user", "assistant", "user"])
        self.assertIn("Result of tool call c1", flat[2].text())


class CloudflareAdapter(unittest.TestCase):
    def test_cloudflare_chat_body_carries_tools_in_the_openai_shape_with_the_model_id_untouched(self):
        p = CloudflareProvider("cf", "https://api.cloudflare.com/client/v4/accounts/" + "a" * 32 + "/ai/v1", "CF_KEY")
        body = p.build_body(Request(model="@cf/meta/llama-3.1-8b-instruct", messages=(Message("user", "hi"),), tools=TOOLS), False)
        self.assertEqual(body["model"], "@cf/meta/llama-3.1-8b-instruct")
        self.assertEqual(body["tools"][0]["function"]["name"], "read")


if __name__ == "__main__":
    unittest.main()


class RouterIntegration(unittest.TestCase):
    def test_universal_tools_make_models_without_native_tools_eligible_but_rank_native_ones_first(self):
        from nexdra_intel.router import ModelRouter, Requirements
        from tests.test_router import reg
        strict = [c.key for c in ModelRouter(reg()).route(Requirements(needs_tools=True)).ranked]
        self.assertNotIn("local/small", strict)
        wide = ModelRouter(reg()).route(Requirements(needs_tools=True, universal_tools=True))
        keys = [c.key for c in wide.ranked]
        self.assertIn("local/small", keys)
        self.assertIn("cloud/mystery", keys, "unknown capability is eligible: the native attempt is tried, then prompting")
        self.assertLess(keys.index("local/coder"), keys.index("local/small"))

    def test_run_with_fallback_uses_prompted_tools_for_a_model_without_native_tools(self):
        from nexdra_intel.router import ModelRouter, Requirements, run_with_fallback
        from nexdra_intel.registry import ModelRegistry
        only = ModelRegistry()
        only.register_manual("local", "small", is_local=True, availability="available", tools=False, streaming=True, context_tokens=8000, quality_tier=2)
        inner = Canned(['{"tool_calls":[{"name":"read","arguments":{"path":"a"}}]}'], refuse_tools=True)
        res = run_with_fallback(ModelRouter(only), {"local": inner}, Requirements(needs_tools=True, universal_tools=True),
                                lambda m: Request(model=m, messages=(Message("user", "go"),), tools=TOOLS))
        self.assertEqual(res.response.tool_calls[0].name, "read")
        self.assertEqual(inner.seen[0].tools, ())  # local/small is known to lack tools: prompted at once, no wasted native attempt
