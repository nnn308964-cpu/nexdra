"""Weak-network behaviour over REAL local TCP sockets: connection resets mid-stream, connections closed before any reply,
silent stalls, slow-but-healthy streams, 503 then recovery. The server is a scripted fault injector on 127.0.0.1.
This is SIMULATED weak-network evidence (real sockets, no real network, no real provider, no radio/latency/packet loss)."""
import json
import os
import socket
import struct
import threading
import time
import unittest
from unittest import mock

from nexdra_intel.providers.openai_compat import OpenAICompatProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.router import ModelRouter, Requirements, run_with_fallback
from nexdra_intel.types import ErrorKind, Message, ProviderError, Request

HEAD = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"


def sse(text=None, finish=None):
    d = {"choices": [{"delta": ({"content": text} if text else {}), **({"finish_reason": finish} if finish else {})}]}
    return b"data: " + json.dumps(d).encode() + b"\n\n"


class Faulty:
    """Each accepted connection follows the next behaviour in `plan` (the last one repeats)."""

    def __init__(self, plan):
        self.plan, self.count, self.sock = plan, 0, socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(16)
        self.port = self.sock.getsockname()[1]
        self.stop = False
        self.t = threading.Thread(target=self.loop, daemon=True)
        self.t.start()

    def url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    def loop(self):
        self.sock.settimeout(0.2)
        while not self.stop:
            try:
                c, _ = self.sock.accept()
            except OSError:
                continue
            n = self.count
            self.count += 1
            threading.Thread(target=self.handle, args=(c, self.plan[min(n, len(self.plan) - 1)]), daemon=True).start()

    def handle(self, c, mode):
        try:
            c.settimeout(5)
            buf = b""
            while b"\r\n\r\n" not in buf:
                buf += c.recv(4096)
            head, _, rest = buf.partition(b"\r\n\r\n")
            length = next((int(l.split(b":")[1]) for l in head.split(b"\r\n") if l.lower().startswith(b"content-length")), 0)
            while len(rest) < length:
                rest += c.recv(4096)
            if mode == "close_now":
                c.close()
            elif mode == "reset_mid":
                c.sendall(HEAD + sse("partial "))
                time.sleep(0.05)
                c.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))  # RST, not FIN
                c.close()
            elif mode == "stall":
                c.sendall(HEAD + sse("start "))
                time.sleep(6)
                c.close()
            elif mode == "http503":
                body = b'{"error":{"message":"overloaded"}}'
                c.sendall(b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
                c.close()
            elif mode == "slow_ok":
                c.sendall(HEAD)
                for w in ("a ", "b ", "c ", "d "):
                    c.sendall(sse(w))
                    time.sleep(0.4)  # never silent for longer than the idle timeout
                c.sendall(sse(None, "stop") + b"data: [DONE]\n\n")
                c.close()
            else:  # ok
                c.sendall(HEAD + sse("ok") + sse(None, "stop") + b"data: [DONE]\n\n")
                c.close()
        except OSError:
            pass

    def close(self):
        self.stop = True
        self.sock.close()


def go(server, timeout=2.0, **kw):
    p = OpenAICompatProvider("p", server.url(), local=True)
    reg = ModelRegistry()
    reg.register_manual("p", "m", is_local=False, availability="available", tools=True, streaming=True, quality_tier=3)
    log, sleeps = [], []
    t0 = time.monotonic()
    res = run_with_fallback(ModelRouter(reg), {"p": p}, Requirements(needs_tools=True, preferred="p/m"),
                            lambda m: Request(model=m, messages=(Message("user", "hi"),), timeout=timeout),
                            sleep=sleeps.append, on_text=lambda t: log.append(t), on_reset=lambda: log.append("<reset>"), **kw)
    return res, log, time.monotonic() - t0


@mock.patch.dict(os.environ, {"NO_PROXY": "127.0.0.1", "no_proxy": "127.0.0.1"})
class SocketFaults(unittest.TestCase):
    def serve(self, *plan):
        s = Faulty(list(plan))
        self.addCleanup(s.close)
        return s

    def test_a_connection_reset_mid_stream_is_retried_and_the_partial_text_is_discarded(self):
        s = self.serve("reset_mid", "ok")
        res, log, _ = go(s)
        self.assertEqual(res.response.text, "ok")
        self.assertIn("<reset>", log)
        self.assertLess(log.index("<reset>"), len(log) - 1, "the retry's text comes after the reset")
        self.assertEqual(s.count, 2)

    def test_a_connection_closed_before_any_reply_recovers_on_the_next_attempt(self):
        s = self.serve("close_now", "ok")
        res, _, _ = go(s)
        self.assertEqual(res.response.text, "ok")
        self.assertEqual(s.count, 2)

    def test_a_stalled_stream_is_cut_at_the_silence_timeout_and_recovered(self):
        s = self.serve("stall", "ok")
        res, _, elapsed = go(s, timeout=1.0)
        self.assertEqual(res.response.text, "ok")
        self.assertLess(elapsed, 5.0, "the stall must be cut near the 1 s silence timeout, not wait out the 6 s server sleep")

    def test_a_slow_but_steady_stream_is_not_cut(self):
        s = self.serve("slow_ok")
        res, log, elapsed = go(s, timeout=1.0)
        self.assertEqual("".join(x for x in log if x != "<reset>").strip(), "a b c d")
        self.assertEqual(s.count, 1, "no retry for a healthy slow stream")
        self.assertGreater(elapsed, 1.2)

    def test_a_503_is_retried_and_a_server_that_never_recovers_fails_cleanly_and_boundedly(self):
        s = self.serve("http503", "ok")
        res, _, _ = go(s)
        self.assertEqual(res.response.text, "ok")
        dead = self.serve("close_now")
        t0 = time.monotonic()
        with self.assertRaises(Exception) as cm:
            go(dead)
        self.assertLess(time.monotonic() - t0, 20)
        self.assertLessEqual(dead.count, 12, "retries stay bounded")
        msg = str(cm.exception)
        self.assertNotIn("Traceback", msg)


if __name__ == "__main__":
    unittest.main()
