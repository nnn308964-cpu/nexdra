"""scripts/provider_check.py against the local mock server (not a real provider)."""
import os
import subprocess
import sys
import unittest

from tests.mock_server import Mock

SCRIPT = os.path.join(os.path.dirname(__file__), "..", "..", "scripts", "provider_check.py")
KEY = "check-secret-key-777"


class ProviderCheck(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def run_check(self, model, extra=None, args=()):
        env = {"PATH": os.environ.get("PATH", ""), "NEXDRA_PROVIDER": "gemini", "NEXDRA_API_KEY": KEY, "NEXDRA_MODEL": model,
               "NEXDRA_BASE_URL": self.mock.url}
        env.update(extra or {})
        r = subprocess.run([sys.executable, SCRIPT, *args], env=env, capture_output=True, text=True, timeout=60)
        self.assertNotIn(KEY, r.stdout + r.stderr, "the key must never be printed")
        return r

    def test_success_reports_model_list_stream_and_reply(self):
        r = self.run_check("m")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("request: ok", r.stdout)
        self.assertIn("streamed chunk", r.stdout)
        self.assertIn("reply:", r.stdout)

    def test_rejected_key_is_a_failure_with_the_reason(self):
        r = self.run_check("auth-fail")
        self.assertEqual(r.returncode, 1, r.stdout)
        self.assertIn("FAILED", r.stdout)
        self.assertIn("AUTH", r.stdout)

    def test_configuration_problems_exit_2(self):
        r = self.run_check("m", {"NEXDRA_PROVIDER": "nope"})
        self.assertEqual(r.returncode, 2)
        r = self.run_check("m", {"NEXDRA_API_KEY": ""})
        self.assertEqual(r.returncode, 0, "a key is optional only for loopback endpoints, which the mock is")
        r = self.run_check("m", {"NEXDRA_BASE_URL": "http://example.com"})
        self.assertEqual(r.returncode, 2)
        self.assertIn("https", r.stdout)


if __name__ == "__main__":
    unittest.main()
