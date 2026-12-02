"""Behaviour on weak or unstable connections: truncated streams, silent connections, long healthy streams, retries and
the non-streamed last resort. Everything is a fake or a local mock; no real network or provider is involved."""
import json
import time
import unittest
from unittest import mock

from nexdra_intel import http
from nexdra_intel.provider import Provider
from nexdra_intel.providers.anthropic import AnthropicProvider
from nexdra_intel.providers.openai_compat import OpenAICompatProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.router import ModelRouter, Requirements, run_with_fallback
from nexdra_intel.types import ErrorKind, Message, ProviderError, Request, Response, StreamEvent


def req(model="m"):
    return Request(model=model, messages=(Message("user", "hi"),))


def chunk(**delta):
    return ("", json.dumps({"choices": [{"delta": delta}]}))


def finish(reason="stop"):
    return ("", json.dumps({"choices": [{"delta": {}, "finish_reason": reason}]}))


class TruncatedStreams(unittest.TestCase):
    def run_stream(self, provider, events):
        with mock.patch.object(http, "stream_sse", lambda *a, **k: iter(events)):
            return list(provider.stream(req()))

    def test_openai_compatible_stream_that_just_stops_is_a_connection_error_not_a_short_answer(self):
        p = OpenAICompatProvider("x", "https://example.invalid/v1")
        with self.assertRaises(ProviderError) as cm:
            self.run_stream(p, [chunk(content="The answer is")])
        self.assertEqual(cm.exception.kind, ErrorKind.CONNECTION)
        self.assertTrue(cm.exception.retryable)

    def test_openai_compatible_stream_is_complete_with_done_or_a_finish_reason(self):
        p = OpenAICompatProvider("x", "https://example.invalid/v1")
        for end in ([("", "[DONE]")], [finish()]):
            evs = self.run_stream(p, [chunk(content="hi")] + end)
            self.assertEqual([e.kind for e in evs][-1], "done")

    def test_anthropic_stream_needs_message_stop(self):
        p = AnthropicProvider()
        delta = ("content_block_delta", json.dumps({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi"}}))
        with self.assertRaises(ProviderError) as cm:
            self.run_stream(p, [delta])
        self.assertEqual(cm.exception.kind, ErrorKind.CONNECTION)
        evs = self.run_stream(p, [delta, ("message_stop", json.dumps({"type": "message_stop"}))])
        self.assertEqual(evs[-1].kind, "done")


class FakeResp:
    """A response whose lines arrive with a delay between them (a slow but healthy stream)."""

    def __init__(self, lines, gap):
        self.lines, self.gap = list(lines), gap

    def readline(self, n=-1):
        time.sleep(self.gap)
        return self.lines.pop(0) if self.lines else b""

    def close(self):
        pass


class Timeouts(unittest.TestCase):
    def test_a_long_stream_that_keeps_delivering_is_not_cut_at_the_silence_timeout(self):
        lines = [b"data: a\n", b"\n"] * 6  # 12 reads of 0.1 s = 1.2 s, with a 0.5 s silence timeout
        with mock.patch.object(http, "_open", lambda *a, **k: FakeResp(lines, 0.1)):
            got = list(http.stream_sse("https://x.invalid", {}, b"", 0.5, "p"))
        self.assertEqual(len(got), 6)

    def test_there_is_still_a_total_limit(self):
        lines = [b"data: a\n", b"\n"] * 200
        with mock.patch.object(http, "_open", lambda *a, **k: FakeResp(lines, 0.05)), mock.patch.object(http, "TOTAL_FACTOR", 1):
            with self.assertRaises(ProviderError) as cm:
                list(http.stream_sse("https://x.invalid", {}, b"", 0.5, "p"))
        self.assertEqual(cm.exception.kind, ErrorKind.TIMEOUT)
        self.assertIn("total", cm.exception.message)


class Flaky(Provider):
    """Fails the first `fail_stream` streamed attempts; ordinary (non-streamed) requests succeed or fail as told."""
    name = "f"

    def __init__(self, fail_stream, fail_plain=0, kind=ErrorKind.CONNECTION):
        self.fail_stream, self.fail_plain, self.kind = fail_stream, fail_plain, kind
        self.streams = self.plains = 0

    def stream(self, r, cancel=None):
        self.streams += 1
        if self.streams <= self.fail_stream:
            yield StreamEvent("text", text="partial")
            raise ProviderError(self.kind, "connection reset", self.name)
        yield StreamEvent("text", text="ok")
        yield StreamEvent("done", finish_reason="stop")

    def generate(self, r, cancel=None):
        self.plains += 1
        if self.plains <= self.fail_plain:
            raise ProviderError(self.kind, "connection reset", self.name)
        return Response(model=r.model, text="whole reply", provider=self.name)


def router_for(*names):
    r = ModelRegistry()
    for n in names:
        r.register_manual(n, "m", is_local=False, availability="available", tools=True, streaming=True, quality_tier=3)
    return ModelRouter(r)


class RetriesAndFallback(unittest.TestCase):
    def go(self, providers, **kw):
        log, events, sleeps = [], [], []
        res = run_with_fallback(router_for(*providers), providers, Requirements(needs_tools=True, preferred=f"{next(iter(providers))}/m"),
                                lambda m: req(m), sleep=sleeps.append, emit=lambda t, p: events.append(t),
                                on_text=lambda t: log.append(("t", t)), on_reset=lambda: log.append(("reset",)), **kw)
        return res, log, events, sleeps

    def test_a_dropped_stream_is_retried_with_backoff_and_the_partial_text_is_discarded(self):
        f = Flaky(fail_stream=1)
        res, log, events, sleeps = self.go({"f": f})
        self.assertEqual(res.response.text, "ok")
        self.assertEqual(log, [("t", "partial"), ("reset",), ("t", "ok")])
        self.assertEqual(len(sleeps), 1)

    def test_when_streaming_keeps_failing_one_ordinary_request_is_tried_before_giving_up_on_the_model(self):
        f = Flaky(fail_stream=99)
        res, log, events, sleeps = self.go({"f": f})
        self.assertEqual(res.response.text, "whole reply")
        self.assertIn("model.stream_fallback", events)
        self.assertEqual(f.plains, 1)
        self.assertNotIn("model.fallback", events, "no other model was needed")

    def test_a_connection_error_gets_one_more_try_than_other_retryable_errors(self):
        f2 = Flaky(fail_stream=2)  # two failures then success: needs two retries, which a connection error now gets
        res, *_ = self.go({"f": f2})
        self.assertEqual(res.response.text, "ok")
        self.assertEqual(f2.streams, 3)
        g = Flaky(fail_stream=2, kind=ErrorKind.SERVER)  # server errors keep the single retry, and no plain fallback
        with self.assertRaises(Exception):
            self.go({"g": g})
        self.assertEqual(g.streams, 2)

    def test_retries_stay_bounded_and_the_next_model_is_used_when_the_first_is_hopeless(self):
        bad = Flaky(fail_stream=99, fail_plain=99)
        good = Flaky(fail_stream=0)
        providers = {"bad": bad, "good": good}
        res, log, events, sleeps = self.go(providers)
        self.assertEqual(res.model_key, "good/m")
        self.assertIn("model.fallback", events)
        self.assertLessEqual(bad.streams, 3)
        self.assertLessEqual(bad.plains, 3)

    def test_no_retries_requested_means_none(self):
        f = Flaky(fail_stream=99, fail_plain=99)
        with self.assertRaises(Exception):
            self.go({"f": f}, retries_same=0)
        self.assertEqual(f.streams, 1)
        self.assertEqual(f.plains, 0)


class Cut(Provider):
    """First stream: `first` text, then the connection dies. Later streams answer with `second`. Records requests."""
    name = "c"

    def __init__(self, first, second, plain=None):
        self.first, self.second, self.plain, self.requests, self.n = first, second, plain, [], 0

    def stream(self, r, cancel=None):
        self.requests.append(r)
        self.n += 1
        if self.n == 1:
            for i in range(0, len(self.first), 100):
                yield StreamEvent("text", text=self.first[i:i + 100])
            raise ProviderError(ErrorKind.CONNECTION, "connection reset by peer", self.name)
        for i in range(0, len(self.second), 50):
            yield StreamEvent("text", text=self.second[i:i + 50])
        yield StreamEvent("done", finish_reason="stop")

    def generate(self, r, cancel=None):
        self.requests.append(r)
        return Response(model=r.model, text=self.plain if self.plain is not None else self.second, provider=self.name)


class ContinueFromPartial(unittest.TestCase):
    def go(self, prov, **kw):
        log, notices = [], []
        res = run_with_fallback(router_for("c"), {"c": prov}, Requirements(needs_tools=True, preferred="c/m"), lambda m: req(m),
                                sleep=lambda s: None, on_text=lambda t: log.append(t), on_reset=lambda: log.append("RESET"),
                                notice=notices.append, **kw)
        return res, log, notices

    CODE = "".join(f"line {i:03d}\n" for i in range(60))  # 540 characters, the first reply (cut off)

    def test_a_long_partial_is_kept_and_the_model_is_asked_to_continue_from_it(self):
        rest = "line 060\nline 061\n"
        p = Cut(self.CODE, rest)
        res, log, notices = self.go(p, continue_min_chars=400)
        self.assertNotIn("RESET", log)
        self.assertEqual("".join(log), self.CODE + rest)
        self.assertEqual(res.response.text, self.CODE + rest)
        second = p.requests[1].messages
        self.assertEqual((second[-2].role, second[-2].content), ("assistant", self.CODE))
        self.assertEqual(second[-1].role, "user")
        self.assertIn("without repeating", second[-1].content)
        self.assertTrue(any("interrupted after 540 characters" in n for n in notices), notices)
        self.assertEqual(len(p.requests[0].messages), 1, "the first request is untouched")

    def test_a_repeat_of_the_last_words_is_trimmed_so_the_text_is_not_duplicated(self):
        rest = "line 058\nline 059\nline 060\n"  # the model repeats the last two lines
        res, log, _ = self.go(Cut(self.CODE, rest), continue_min_chars=400)
        self.assertEqual(res.response.text, self.CODE + "line 060\n")
        self.assertEqual("".join(log), res.response.text)

    def test_a_short_partial_is_discarded_as_before(self):
        p = Cut("only a little text", "the whole answer")
        res, log, _ = self.go(p, continue_min_chars=400)
        self.assertEqual(log[:2], ["only a little text", "RESET"])
        self.assertEqual(res.response.text, "the whole answer")
        self.assertEqual(len(p.requests[1].messages), 1, "no continuation request")

    def test_the_feature_is_off_unless_asked_for(self):
        p = Cut(self.CODE, "fresh answer")
        res, log, _ = self.go(p)  # continue_min_chars defaults to 0
        self.assertIn("RESET", log)
        self.assertEqual(res.response.text, "fresh answer")

    def test_an_ordinary_request_after_a_dropped_stream_also_continues_and_reaches_the_consumer(self):
        p = Cut(self.CODE, "unused")
        p.stream_fails_always = True
        orig = p.stream

        def always_cut(r, cancel=None):
            p.requests.append(r)
            if len(r.messages) == 1:  # only the first request produces text; the continuation attempts die at once
                for i in range(0, len(self.CODE), 100):
                    yield StreamEvent("text", text=self.CODE[i:i + 100])
            raise ProviderError(ErrorKind.CONNECTION, "reset", "c")
        p.stream = always_cut
        p.plain = "line 060\n"
        res, log, notices = self.go(p, continue_min_chars=400)
        self.assertEqual(res.response.text, self.CODE + "line 060\n")
        self.assertEqual("".join(x for x in log if x != "RESET"), res.response.text)
        self.assertTrue(any("non-streamed" in n for n in notices))


class NetworkOptions(unittest.TestCase):
    def test_options_are_validated_not_guessed(self):
        from nexdra_intel.service import ServiceError, parse_network
        self.assertEqual(parse_network(None), {})
        self.assertEqual(parse_network({"total_factor": 5, "stream_fallback": False}), {"total_factor": 5, "stream_fallback": False})
        for bad in ({"total_factor": 0}, {"max_stream_s": 99999}, {"retries_same": -1}, {"retries_same": True}, {"stream_fallback": "yes"}, {"nope": 1}, "x"):
            with self.assertRaises(ServiceError, msg=str(bad)):
                parse_network(bad)


if __name__ == "__main__":
    unittest.main()
