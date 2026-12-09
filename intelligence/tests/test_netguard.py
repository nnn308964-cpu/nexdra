"""The provider network guard: where a connection goes, credentials in the clear, and redirects.
Real sockets on 127.0.0.1 for the redirect and end-to-end cases; pure functions for the address rules."""
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from nexdra_intel import http, netguard
from nexdra_intel.types import ErrorKind, ProviderError


class AddressRules(unittest.TestCase):
    def refused(self, host, addrs, env=None):
        with self.assertRaises(netguard.Refused) as cm:
            netguard.check_addresses(host, addrs, env or {})
        return str(cm.exception)

    def test_the_cloud_metadata_address_is_always_refused_even_as_a_literal(self):
        self.assertIn("link-local", self.refused("169.254.169.254", ["169.254.169.254"]))
        self.assertIn("link-local", self.refused("evil.example", ["169.254.169.254"]))
        self.assertIn("link-local", self.refused("v6.example", ["fe80::1"]))
        self.assertIn("link-local", self.refused("mapped.example", ["::ffff:169.254.169.254"]))

    def test_unspecified_multicast_and_broadcast_are_refused(self):
        for a in ("0.0.0.0", "224.0.0.1", "255.255.255.255", "ff02::1"):
            self.refused("x.example", [a])

    def test_a_name_may_not_point_inside_the_machine_or_network(self):
        for a in ("127.0.0.1", "10.1.2.3", "172.16.0.9", "192.168.1.5", "100.64.0.1", "::1", "fd00::5"):
            msg = self.refused("rebind.example", [a])
            self.assertIn("NEXDRA_ALLOW_PRIVATE_HOSTS", msg)
        # one bad answer among good ones is enough
        self.refused("mixed.example", ["93.184.216.34", "10.0.0.1"])

    def test_a_public_name_and_a_literal_the_person_typed_are_allowed(self):
        netguard.check_addresses("api.example.com", ["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"], {})
        netguard.check_addresses("192.168.1.5", ["192.168.1.5"], {})  # explicit choice of a LAN model server
        netguard.check_addresses("127.0.0.1", ["127.0.0.1"], {})
        netguard.check_addresses("localhost", ["127.0.0.1", "::1"], {})

    def test_a_listed_name_may_resolve_to_a_private_address_but_never_to_metadata(self):
        env = {"NEXDRA_ALLOW_PRIVATE_HOSTS": "Ollama.lan, box.local"}
        netguard.check_addresses("ollama.lan", ["192.168.1.9"], env)
        netguard.check_addresses("box.local.", ["10.0.0.7"], env)
        self.refused("ollama.lan", ["169.254.169.254"], env)
        self.refused("other.lan", ["192.168.1.9"], env)

    def test_the_connection_goes_to_an_address_that_was_checked(self):
        seen = []

        def resolver(host, port):
            seen.append((host, port))
            return ["10.9.9.9"]

        with self.assertRaises(netguard.Refused):
            netguard.guarded_create_connection(("sneaky.example", 443), resolver=resolver, env={})
        self.assertEqual(seen, [("sneaky.example", 443)])


class RequestRules(unittest.TestCase):
    def test_only_http_and_https_without_credentials_in_the_url(self):
        for url in ("file:///etc/passwd", "ftp://x.example/", "gopher://x.example/"):
            with self.assertRaises(netguard.Refused):
                netguard.check_request(url, {})
        with self.assertRaises(netguard.Refused) as cm:
            netguard.check_request("https://user:pw@api.example.com/v1", {})
        self.assertNotIn("user:pw", str(cm.exception), "the message must not echo the credential")

    def test_a_credential_is_never_sent_over_plain_http_except_to_loopback(self):
        for h in ({"Authorization": "Bearer k"}, {"x-api-key": "k"}, {"X-Goog-Api-Key": "k"}):
            with self.assertRaises(netguard.Refused):
                netguard.check_request("http://api.example.com/v1", h)
            with self.assertRaises(netguard.Refused):
                netguard.check_request("http://192.168.1.5:11434/v1", h)
            netguard.check_request("http://127.0.0.1:11434/v1", h)
            netguard.check_request("http://localhost:11434/v1", h)
            netguard.check_request("https://api.example.com/v1", h)
        netguard.check_request("http://192.168.1.5:11434/v1", {"Content-Type": "application/json"})  # no credential, so fine


class _Server:
    """A loopback server whose / answers a redirect to `target` (when set) and /ok answers 200."""

    def __init__(self):
        outer = self
        self.target = None
        self.hits = []

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_GET(self):
                outer.hits.append((self.path, self.headers.get("Authorization")))
                if self.path.startswith("/redir") and outer.target:
                    self.send_response(302)
                    self.send_header("Location", outer.target if self.path == "/redir-away" else "/ok")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                body = json.dumps({"ok": True}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.srv.server_address[1]
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def close(self):
        self.srv.shutdown()
        self.srv.server_close()


class EndToEnd(unittest.TestCase):
    def setUp(self):
        self.a, self.b = _Server(), _Server()
        self.addCleanup(self.a.close)
        self.addCleanup(self.b.close)

    def get(self, url, headers=None):
        return http.request_json("GET", url, headers or {"Authorization": "Bearer SECRET-KEY"}, None, 5, "test", secrets=("SECRET-KEY",))

    def test_a_same_host_redirect_is_followed(self):
        self.a.target = "/ok"
        self.assertEqual(self.get(f"http://127.0.0.1:{self.a.port}/redir-same"), {"ok": True})

    def test_a_redirect_to_another_host_is_refused_and_the_credential_never_arrives(self):
        self.a.target = f"http://localhost:{self.b.port}/ok"  # a different host name for the same machine
        with self.assertRaises(ProviderError) as cm:
            self.get(f"http://127.0.0.1:{self.a.port}/redir-away")
        self.assertIn("another host", str(cm.exception))
        self.assertEqual(self.b.hits, [], "the second server was never contacted, so the key never reached it")
        self.assertNotIn("SECRET-KEY", str(cm.exception))

    def test_a_link_local_literal_is_refused_before_any_connection_and_reported_plainly(self):
        with self.assertRaises(ProviderError) as cm:
            self.get("http://169.254.169.254/latest/meta-data/", headers={"Content-Type": "application/json"})
        self.assertEqual(cm.exception.kind, ErrorKind.INVALID_REQUEST)
        self.assertIn("network guard", str(cm.exception))

    def test_a_credential_over_plain_http_to_a_public_host_is_refused(self):
        with self.assertRaises(ProviderError) as cm:
            self.get("http://api.example.com/v1/models")
        self.assertIn("plain http", str(cm.exception))
        self.assertNotIn("SECRET-KEY", str(cm.exception))


if __name__ == "__main__":
    unittest.main()
