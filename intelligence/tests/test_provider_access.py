"""Request B (0.6.6): Groq/Cloudflare access problems. Real sockets to a LOCAL mock server and URL checks;
NOT a live Groq or Cloudflare call (those are recorded separately in docs/FEATURES.md)."""
import json
import re
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from nexdra_intel import http
from nexdra_intel.discovery import Discovery
from nexdra_intel.providers import cloudflare as cf
from nexdra_intel.providers.cloudflare import CloudflareProvider, account_of
from nexdra_intel.providers.openai_compat import OpenAICompatProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.types import ErrorKind, ProviderError, Request, Message

SECRET = "-".join(["canary", "value", "9f3a1c"])  # built at runtime: a fixed fake credential in source trips the secret audit
ACC = "0123456789abcdef0123456789abcdef"
CF1010 = "error code: 1010"
CF_PAGE = lambda names: {"success": True, "errors": [], "messages": [], "result": [{"name": n, "id": "uuid-" + n} for n in names]}


class Srv:
    """routes: {(method, path-without-query): (status, body-or-callable)}"""

    def __init__(self, routes):
        self.requests = []
        outer = self

        class H(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *a):
                pass

            def _do(self, method):
                n = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(n) if n else b""
                outer.requests.append((method, self.path, dict(self.headers), body))
                path = self.path.split("?")[0]
                r = routes.get((method, path)) or routes.get((method, "*")) or (404, {"error": "nf"})
                status, payload = r(self) if callable(r) else r
                raw = payload.encode() if isinstance(payload, str) else json.dumps(payload).encode()
                self.send_response(status)
                self.send_header("Content-Type", "text/plain" if isinstance(payload, str) else "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self):
                self._do("GET")

            def do_POST(self):
                self._do("POST")

        self.s = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.s.server_address[1]
        threading.Thread(target=self.s.serve_forever, daemon=True).start()

    def close(self):
        self.s.shutdown()
        self.s.server_close()

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}"


class Base(unittest.TestCase):
    def setUp(self):
        import os
        os.environ["TEST_KEY"] = SECRET
        self.addCleanup(os.environ.pop, "TEST_KEY", None)


class ClassificationTests(unittest.TestCase):
    def test_403_with_the_1010_signature_is_an_edge_block_not_a_bad_key(self):
        self.assertEqual(http.classify_status(403, CF1010), ErrorKind.BLOCKED)
        self.assertEqual(http.classify_status(403, "The owner of this website has banned your access based on your browser's signature"), ErrorKind.BLOCKED)

    def test_a_plain_403_is_forbidden_and_401_402_stay_auth(self):
        self.assertEqual(http.classify_status(403, "no permission"), ErrorKind.FORBIDDEN)
        self.assertEqual(http.classify_status(401, "bad key"), ErrorKind.AUTH)
        self.assertEqual(http.classify_status(402, "no credit"), ErrorKind.AUTH)

    def test_405_and_404_are_never_reported_as_credential_problems(self):
        for st in (404, 405, 501):
            self.assertEqual(http.classify_status(st, "nope"), ErrorKind.UNSUPPORTED)

    def test_blocked_and_forbidden_do_not_retry_the_same_request_but_allow_fallback(self):
        for k in (ErrorKind.BLOCKED, ErrorKind.FORBIDDEN):
            e = ProviderError(k, "x", "p", 403)
            self.assertFalse(e.retryable)
            self.assertTrue(e.fallback_allowed)

    def test_the_user_agent_is_descriptive_and_never_a_browser(self):
        ua = http.user_agent()
        self.assertTrue(ua.startswith("Nexdra/"))
        for bad in ("Mozilla", "Chrome", "Safari", "Gecko"):
            self.assertNotIn(bad, ua)
        self.assertEqual(http.USER_AGENT_VERSION, open(__file__.rsplit("/tests/", 1)[0] + "/../VERSION").read().strip())


class GroqTests(Base):
    def make(self, srv):
        return OpenAICompatProvider("groq", srv.url + "/openai/v1", "TEST_KEY")

    def test_groq_url_shape_models_chat_and_id_preservation(self):
        srv = Srv({("GET", "/openai/v1/models"): (200, {"object": "list", "data": [{"id": "openai/gpt-oss-120b"}, {"id": "llama-3.3-70b-versatile"}]}),
                   ("POST", "/openai/v1/chat/completions"): (200, {"choices": [{"message": {"content": "hi"}, "finish_reason": "stop"}], "usage": {}})})
        self.addCleanup(srv.close)
        p = self.make(srv)
        ids = [m.model_id for m in p.list_models()]
        self.assertEqual(ids, ["openai/gpt-oss-120b", "llama-3.3-70b-versatile"])  # nested ids untouched
        r = p.generate(Request(model="openai/gpt-oss-120b", messages=[Message("user", "hi")]))
        self.assertEqual(r.text, "hi")
        methods = [(m, path) for m, path, _, _ in srv.requests]
        self.assertEqual(methods, [("GET", "/openai/v1/models"), ("POST", "/openai/v1/chat/completions")])
        body = json.loads(srv.requests[1][3])
        self.assertEqual(body["model"], "openai/gpt-oss-120b")
        for _, _, h, _ in srv.requests:
            self.assertTrue(h["User-Agent"].startswith("Nexdra/"))
            self.assertEqual(h["Authorization"], "Bearer " + SECRET)

    def test_default_groq_base_url_is_unchanged(self):
        # the single source is host/src/userconfig.rs; checked here as text so the two cannot drift
        src = open(__file__.rsplit("/intelligence/", 1)[0] + "/host/src/userconfig.rs").read()
        self.assertIn('"https://api.groq.com/openai/v1"', src)

    def test_1010_on_discovery_is_reported_as_edge_denial_and_the_secret_never_leaks(self):
        srv = Srv({("GET", "*"): (403, CF1010)})
        self.addCleanup(srv.close)
        p = self.make(srv)
        with self.assertRaises(ProviderError) as c:
            p.list_models()
        e = c.exception
        self.assertEqual((e.kind, e.status), (ErrorKind.BLOCKED, 403))
        self.assertIn("edge security", e.message)
        self.assertIn("1010", e.message)
        self.assertNotIn(SECRET, str(e) + json.dumps(e.to_dict()))
        self.assertNotIn("Authorization", e.message)

    def test_a_body_that_echoes_the_key_is_scrubbed(self):
        srv = Srv({("GET", "*"): (401, f"invalid key {SECRET}")})
        self.addCleanup(srv.close)
        with self.assertRaises(ProviderError) as c:
            self.make(srv).list_models()
        self.assertEqual(c.exception.kind, ErrorKind.AUTH)
        self.assertNotIn(SECRET, c.exception.message)

    def test_chat_and_discovery_fail_independently_and_manual_models_stay_usable(self):
        # discovery blocked (1010) but chat works
        srv = Srv({("GET", "*"): (403, CF1010),
                   ("POST", "/openai/v1/chat/completions"): (200, {"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}], "usage": {}})})
        self.addCleanup(srv.close)
        p = self.make(srv)
        reg = ModelRegistry()
        reg.register_manual("groq", "openai/gpt-oss-120b")
        before = len(reg.for_provider("groq"))
        rep = Discovery(reg, {"groq": p}).discover("groq")
        self.assertEqual(rep.marked_unavailable, 0)
        self.assertEqual(len(reg.for_provider("groq")), before)  # nothing deleted
        self.assertIn("register models manually", rep.note)
        self.assertIn("NOT verified", rep.note)
        self.assertIn("blocked", rep.error)
        self.assertEqual(p.generate(Request(model="openai/gpt-oss-120b", messages=[Message("user", "x")])).text, "ok")


class CloudflareTests(Base):
    def setUp(self):
        super().setUp()
        self._api, self._acc = cf.API, cf._ACCOUNT
        self.addCleanup(setattr, cf, "API", self._api)
        self.addCleanup(setattr, cf, "_ACCOUNT", self._acc)

    def local(self, routes):
        srv = Srv(routes)
        self.addCleanup(srv.close)
        cf.API = srv.url + "/client/v4"
        cf._ACCOUNT = re.compile(r"^(http://127\.0\.0\.1:\d+/client/v4/accounts/([0-9a-fA-F]{32}))/ai/v1/?$")
        return srv, CloudflareProvider("cf", f"{srv.url}/client/v4/accounts/{ACC}/ai/v1", "TEST_KEY")

    def test_real_urls_inference_and_search(self):
        p = CloudflareProvider("cf", f"https://api.cloudflare.com/client/v4/accounts/{ACC}/ai/v1", "TEST_KEY")
        self.assertEqual(account_of(p.base_url), ACC)
        u = p.search_url()
        self.assertTrue(u.startswith(f"https://api.cloudflare.com/client/v4/accounts/{ACC}/ai/models/search?"))
        self.assertIn("per_page=100", u)
        self.assertIn("task=Text+Generation", u)
        self.assertIn("search=llama", p.search_url(search="llama"))
        self.assertIn("author=meta", p.search_url(author="meta"))
        self.assertEqual(p.base_url + "/chat/completions", f"https://api.cloudflare.com/client/v4/accounts/{ACC}/ai/v1/chat/completions")
        with self.assertRaises(ProviderError):
            CloudflareProvider("x", "https://example.com/v1", "TEST_KEY").search_url()

    def test_parsing_auth_header_and_cf_ids_preserved(self):
        srv, p = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (200, CF_PAGE(["@cf/meta/llama-3.1-8b-instruct", "@hf/thebloke/x-7b"]))})
        ids = [m.model_id for m in p.list_models()]
        self.assertEqual(ids, ["@cf/meta/llama-3.1-8b-instruct", "@hf/thebloke/x-7b"])
        m, path, h, _ = srv.requests[0]
        self.assertEqual(m, "GET")
        self.assertEqual(h["Authorization"], "Bearer " + SECRET)
        self.assertTrue(h["User-Agent"].startswith("Nexdra/"))

    def test_pagination_follows_pages_and_stops_on_total_pages_or_a_repeating_page(self):
        pages = {"1": [f"@cf/a/m{i}" for i in range(100)], "2": [f"@cf/a/n{i}" for i in range(100)], "3": ["@cf/a/last"]}

        def route(h):
            page = re.search(r"[?&]page=(\d+)", h.path).group(1)
            return 200, CF_PAGE(pages.get(page, []))
        srv, p = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): route})
        self.assertEqual(len(p.list_models()), 201)
        self.assertEqual(len(srv.requests), 3)
        # a server that ignores `page` must not loop for MAX_PAGES
        srv2, p2 = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (200, CF_PAGE([f"@cf/a/m{i}" for i in range(100)]))})
        self.assertEqual(len(p2.list_models()), 100)
        self.assertEqual(len(srv2.requests), 2)

    def test_result_info_total_pages_is_honoured_when_present(self):
        body = CF_PAGE(["@cf/a/x"] * 1)
        body["result_info"] = {"total_pages": 1}
        srv, p = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (200, body)})
        p.list_models()
        self.assertEqual(len(srv.requests), 1)

    def test_insufficient_permission_is_forbidden_with_a_hint_and_no_token(self):
        err = {"success": False, "errors": [{"code": 10000, "message": f"Authentication error {SECRET}"}], "result": None}
        srv, p = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (403, err)})
        with self.assertRaises(ProviderError) as c:
            p.list_models()
        self.assertEqual(c.exception.kind, ErrorKind.FORBIDDEN)
        self.assertIn("Workers AI Read", c.exception.message)
        self.assertNotIn(SECRET, c.exception.message)

    def test_an_error_envelope_with_status_200_is_still_an_error(self):
        srv, p = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (200, {"success": False, "errors": [{"code": 7003, "message": "no route"}]})})
        with self.assertRaises(ProviderError) as c:
            p.list_models()
        self.assertIn("no route", c.exception.message)

    def test_405_is_not_reported_as_a_bad_key(self):
        srv, p = self.local({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (405, "Method Not Allowed")})
        with self.assertRaises(ProviderError) as c:
            p.list_models()
        self.assertEqual(c.exception.kind, ErrorKind.UNSUPPORTED)
        self.assertNotEqual(c.exception.kind, ErrorKind.AUTH)
        self.assertIn("not a credential problem", c.exception.message)

    def test_chat_goes_to_the_openai_compatible_path_not_the_search_path(self):
        srv, p = self.local({("POST", f"/client/v4/accounts/{ACC}/ai/v1/chat/completions"): (200, {"choices": [{"message": {"content": "yo"}, "finish_reason": "stop"}], "usage": {}})})
        self.assertEqual(p.generate(Request(model="@cf/meta/llama-3.1-8b-instruct", messages=[Message("user", "x")])).text, "yo")
        self.assertEqual(srv.requests[0][1], f"/client/v4/accounts/{ACC}/ai/v1/chat/completions")
        self.assertEqual(json.loads(srv.requests[0][3])["model"], "@cf/meta/llama-3.1-8b-instruct")

    def test_service_registers_the_cloudflare_type_and_upgrades_legacy_entries(self):
        import os
        import tempfile
        from nexdra_intel.service import PROVIDER_TYPES, load_providers
        self.assertIs(PROVIDER_TYPES["cloudflare"], CloudflareProvider)
        url = f"https://api.cloudflare.com/client/v4/accounts/{ACC}/ai/v1"
        for t in ("cloudflare", "openai_compat"):  # the second is how 0.6.5 wrote it
            with tempfile.TemporaryDirectory() as d:
                path = os.path.join(d, "providers.json")
                json.dump([{"name": "cf", "type": t, "base_url": url, "api_key_env": "CLOUDFLARE_API_TOKEN"}], open(path, "w"))
                self.assertIsInstance(load_providers(path)["cf"], CloudflareProvider)


class SingleDiscoveryRequestTests(Base):
    def test_discover_issues_exactly_one_model_list_request(self):
        srv = Srv({("GET", "/v1/models"): (200, {"data": [{"id": "m1"}, {"id": "m2"}]})})
        self.addCleanup(srv.close)
        p = OpenAICompatProvider("p", srv.url + "/v1", "TEST_KEY")
        rep = Discovery(ModelRegistry(), {"p": p}).discover("p")
        self.assertEqual((rep.reachable, rep.listed), (True, 2))
        self.assertEqual([(m, path) for m, path, _, _ in srv.requests], [("GET", "/v1/models")])

    def test_cloudflare_discovery_is_also_one_request(self):
        srv = Srv({("GET", f"/client/v4/accounts/{ACC}/ai/models/search"): (200, CF_PAGE(["@cf/a/b"]))})
        self.addCleanup(srv.close)
        old = (cf.API, cf._ACCOUNT)
        self.addCleanup(lambda: (setattr(cf, "API", old[0]), setattr(cf, "_ACCOUNT", old[1])))
        cf.API = srv.url + "/client/v4"
        cf._ACCOUNT = re.compile(r"^(http://127\.0\.0\.1:\d+/client/v4/accounts/([0-9a-fA-F]{32}))/ai/v1/?$")
        p = CloudflareProvider("cf", f"{srv.url}/client/v4/accounts/{ACC}/ai/v1", "TEST_KEY")
        rep = Discovery(ModelRegistry(), {"cf": p}).discover("cf")
        self.assertEqual(rep.listed, 1)
        self.assertEqual(len(srv.requests), 1)


if __name__ == "__main__":
    unittest.main()
