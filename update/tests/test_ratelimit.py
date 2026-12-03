import json
import os
import shutil
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import nexdra_update as nu  # noqa: E402

T = 1_800_000_000  # a fixed "now" for the pure functions


class Classify(unittest.TestCase):
    def test_primary_limit_uses_the_reset_header_plus_margin(self):
        c = nu.classify_http_error(403, {"X-RateLimit-Limit": "60", "X-RateLimit-Remaining": "0", "X-RateLimit-Reset": str(T + 600)}, "API rate limit exceeded", T)
        self.assertEqual((c["kind"], c["limit"], c["remaining"], c["estimated"]), ("primary", 60, 0, False))
        self.assertEqual(c["reset_at"], T + 600 + nu.RATE_MARGIN)

    def test_retry_after_wins_and_marks_a_secondary_limit(self):
        c = nu.classify_http_error(403, {"Retry-After": "120"}, "You have exceeded a secondary rate limit", T)
        self.assertEqual(c["kind"], "secondary")
        self.assertEqual(c["reset_at"], T + 120 + nu.RATE_MARGIN)
        self.assertFalse(c["estimated"])

    def test_429_with_no_times_is_an_estimate_and_says_so(self):
        c = nu.classify_http_error(429, {}, "slow down", T)
        self.assertEqual(c["kind"], "secondary")
        self.assertTrue(c["estimated"])
        self.assertEqual(c["reset_at"], T + nu.RATE_FALLBACK["secondary"] + nu.RATE_MARGIN)
        self.assertIn("an estimate", nu.rate_limit_text(c, T))

    def test_missing_or_garbage_headers_fall_back_safely(self):
        for h in ({"X-RateLimit-Remaining": "0"}, {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset": "soon"}, {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset": str(T + 10 ** 9)},
                  {"X-RateLimit-Remaining": "0", "Retry-After": "-5"}):
            c = nu.classify_http_error(403, h, "", T)
            self.assertEqual(c["kind"], "primary")
            self.assertTrue(c["estimated"], h)
            self.assertEqual(c["reset_at"], T + nu.RATE_FALLBACK["primary"] + nu.RATE_MARGIN)

    def test_other_failures_are_not_rate_limits(self):
        self.assertEqual(nu.classify_http_error(401, {}, "Bad credentials", T)["kind"], "auth")
        self.assertEqual(nu.classify_http_error(403, {"X-RateLimit-Remaining": "37"}, "Resource not accessible", T)["kind"], "forbidden")
        self.assertEqual(nu.classify_http_error(502, {}, "", T)["kind"], "server")
        self.assertEqual(nu.classify_http_error(418, {}, "", T)["kind"], "other")


class Stored(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="nx-rl-")
        self.f = os.path.join(self.tmp, "rate_limit.json")

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_countdown_comes_from_the_stored_time_and_expired_state_is_cleared(self):
        nu.write_json(self.f, {"kind": "primary", "limit": 60, "remaining": 0, "reset_at": T + 300, "estimated": False})
        self.assertEqual(nu.load_rate_state(self.f, T + 100)["reset_at"], T + 300)  # a "restart": only the file is used
        self.assertIsNone(nu.load_rate_state(self.f, T + 301))
        self.assertFalse(os.path.exists(self.f))

    def test_damaged_state_is_dropped_not_fatal(self):
        for text in ("not json", "[]", json.dumps({"reset_at": "x"}), json.dumps({"reset_at": T + 10 ** 9})):
            with open(self.f, "w") as fh:
                fh.write(text)
            self.assertIsNone(nu.load_rate_state(self.f, T), text)
            self.assertFalse(os.path.exists(self.f))

    def test_text_shows_remaining_time_limit_and_clock(self):
        t = nu.rate_limit_text({"kind": "primary", "limit": 60, "remaining": 0, "reset_at": T + 42 * 60, "estimated": False}, T)
        for want in ("GitHub API Rate Limit", "Limit: 60 requests/hour", "Remaining: 0", "Retry available in: 42 minutes", "(local time)", "Automatic retry"):
            self.assertIn(want, t)
        self.assertEqual(nu._span(3900), "1 hour 5 minutes")
        self.assertEqual(nu._span(1), "1 second")


class Served(unittest.TestCase):
    """A real HTTP server that always answers 403 rate-limited: the second call must not reach it."""

    def setUp(self):
        self.hits = 0
        outer = self

        class H(BaseHTTPRequestHandler):
            def do_GET(self):
                outer.hits += 1
                body = b'{"message":"API rate limit exceeded"}'
                self.send_response(403)
                self.send_header("X-RateLimit-Limit", "60")
                self.send_header("X-RateLimit-Remaining", "0")
                self.send_header("X-RateLimit-Reset", str(nu.now() + 600))
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *a):
                pass

        self.srv = HTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.tmp = tempfile.mkdtemp(prefix="nx-rl-")
        self.f = os.path.join(self.tmp, "rate_limit.json")
        self.old = os.environ.pop("NEXDRA_UPDATE_TOKEN", None)

    def tearDown(self):
        self.srv.shutdown()
        shutil.rmtree(self.tmp, ignore_errors=True)
        if self.old is not None:
            os.environ["NEXDRA_UPDATE_TOKEN"] = self.old

    def source(self):
        s = nu.Source("o/r", api_base="http://127.0.0.1:%d" % self.srv.server_address[1])
        s.rate_file = self.f
        return s

    def test_one_request_then_silence_even_after_a_restart(self):
        with self.assertRaises(nu.RateLimited) as cm:
            self.source().resolve()
        self.assertEqual(self.hits, 1)
        self.assertEqual(cm.exception.state["kind"], "primary")
        for _ in range(3):  # new Source objects = new processes: only the file is shared
            with self.assertRaises(nu.RateLimited) as again:
                self.source().resolve()
            self.assertIn("Retry available in", str(again.exception))
        self.assertEqual(self.hits, 1)

    def test_a_token_is_a_different_allowance_so_it_is_not_blocked_by_the_anonymous_wait(self):
        with self.assertRaises(nu.RateLimited):
            self.source().resolve()
        os.environ["NEXDRA_UPDATE_TOKEN"] = "t"
        with self.assertRaises(nu.RateLimited):
            self.source().resolve()
        self.assertEqual(self.hits, 2)


if __name__ == "__main__":
    unittest.main()
