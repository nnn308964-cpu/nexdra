"""End to end: the intelligence module as a child process speaking protocol v1, against local mock providers."""
import json
import os
import select
import subprocess
import sys
import tempfile
import unittest

from tests.mock_server import Mock

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", "protocols", "sdk", "python"))
from nexdra_protocol import PROTOCOL_VERSION  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
MAIN = os.path.join(ROOT, "intelligence", "main.py")
SECRET = "sk-module-secret-999"  # audit-allow: fake test value


class Client:
    def __init__(self, env):
        full = {"PATH": os.environ["PATH"], **env}
        self.p = subprocess.Popen([sys.executable, MAIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, env=full)
        self.n = 0
        self.notes = []

    def call(self, method, params=None):
        self.n += 1
        self.p.stdin.write(json.dumps({"protocol_version": PROTOCOL_VERSION, "kind": "request", "id": f"r{self.n}", "method": method, "params": params or {}}) + "\n")
        self.p.stdin.flush()
        while True:
            if not select.select([self.p.stdout], [], [], 15)[0]:
                self.p.kill()
                raise AssertionError("module did not answer within 15 s")
            msg = json.loads(self.p.stdout.readline())
            if msg["kind"] == "notification":
                self.notes.append(msg)
                continue
            return msg

    def close(self):
        try:
            self.call("shutdown")
        except Exception:
            self.p.kill()
        self.p.wait(10)
        for f in (self.p.stdin, self.p.stdout, self.p.stderr):
            try:
                f.close()
            except OSError:
                pass


class ModuleTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()
        cls.dir = tempfile.mkdtemp(prefix="nexdra-intel-")
        cls.providers = os.path.join(cls.dir, "providers.json")
        with open(cls.providers, "w") as f:
            json.dump([{"name": "oa", "type": "openai_compat", "base_url": cls.mock.url + "/v1", "api_key_env": "MOCK_KEY"},
                       {"name": "an", "type": "anthropic", "base_url": cls.mock.url, "api_key_env": "MOCK_KEY"}], f)
        cls.registry = os.path.join(cls.dir, "registry.json")
        cls.env = {"NEXDRA_PROVIDERS_FILE": cls.providers, "NEXDRA_REGISTRY_FILE": cls.registry,
                   "NEXDRA_PROMPTS_DIR": os.path.join(ROOT, "prompts"), "MOCK_KEY": SECRET}
        cls.c = Client(cls.env)

    @classmethod
    def tearDownClass(cls):
        cls.c.close()
        cls.mock.stop()

    def ok(self, method, params=None):
        r = self.c.call(method, params)
        self.assertEqual(r["kind"], "response", r)
        return r["result"]

    def test_01_hello_lists_methods(self):
        r = self.ok("hello", {"protocol_version": PROTOCOL_VERSION})
        self.assertEqual(r["module_id"], "intelligence")
        for m in ("generate", "route", "models.discover", "prompt.render"):
            self.assertIn(m, r["methods"])

    def test_02_discovery_registers_models_from_both_providers(self):
        reps = {r["provider"]: r for r in self.ok("models.discover")["reports"]}
        self.assertEqual((reps["oa"]["listed"], reps["an"]["listed"]), (2, 1))
        models = {m["provider"] + "/" + m["model_id"]: m for m in self.ok("models.list")["models"]}
        self.assertIn("oa/gpt-x", models)
        self.assertIn("an/anthropic-model-x", models)
        self.assertIsNone(models["oa/gpt-x"]["tools"], "capabilities the provider did not report stay UNKNOWN")
        self.assertTrue(any(n["params"]["type"] == "model.discovered" for n in self.c.notes))

    def test_03_manual_registration_and_routing(self):
        for key in ("oa/gpt-x", "an/anthropic-model-x"):
            p, m = key.split("/")
            self.ok("models.register", {"provider": p, "model_id": m, "fields": {"tools": True, "streaming": True, "quality_tier": 3}})
        ranked = self.ok("route", {"requirements": {"needs_tools": True}})["ranked"]
        self.assertEqual({c["key"] for c in ranked}, {"oa/gpt-x", "an/anthropic-model-x"})
        rej = self.ok("route", {"requirements": {"needs_vision": True}})
        self.assertEqual(rej["ranked"], [])
        self.assertTrue(all("UNKNOWN" in r["reason"] or "not supported" in r["reason"] for r in rej["rejected"]))

    def test_04_same_request_works_through_either_provider(self):
        body = {"messages": [{"role": "user", "content": "hi"}], "max_tokens": 50}
        results = {}
        for key in ("oa/gpt-x", "an/anthropic-model-x"):
            r = self.ok("generate", {"requirements": {"mode": "manual", "model": key, "needs_tools": True}, "request": body})
            results[key] = r
            self.assertEqual((r["text"], r["finish_reason"], r["model"]), ("Hello world", "stop", key))
            self.assertEqual((r["usage"]["input_tokens"], r["usage"]["output_tokens"]), (5, 4))
        self.assertEqual(results["oa/gpt-x"]["text"], results["an/anthropic-model-x"]["text"])

    def test_05_prompt_render_with_metadata_and_errors(self):
        r = self.ok("prompt.render", {"name": "tasks/planning", "variables": {"goal": "ship"}})
        self.assertIn("ship", r["text"])
        self.assertEqual(r["metadata"]["version"], "1.0.0")
        err = self.c.call("prompt.render", {"name": "tasks/planning", "variables": {}})
        self.assertEqual(err["kind"], "error")

    def test_06_bad_input_gives_errors_not_crashes(self):
        for method, params in [("generate", {"requirements": {"bogus": 1}, "request": {}}),
                               ("generate", {"requirements": {}, "request": {"messages": []}}),
                               ("route", {"requirements": {"mode": "yolo"}}), ("models.register", {})]:
            self.assertEqual(self.c.call(method, params)["kind"], "error", method)
        self.assertEqual(self.ok("models.list")["models"].__class__, list)  # still alive

    def test_07_secret_never_reaches_registry_file_or_results(self):
        with open(self.registry) as f:
            self.assertNotIn(SECRET, f.read())
        self.ok("models.register", {"provider": "oa", "model_id": "auth-fail", "fields": {"availability": "available"}})
        err = self.c.call("generate", {"requirements": {"mode": "manual", "model": "oa/auth-fail"},
                                       "request": {"messages": [{"role": "user", "content": "x"}]}})
        self.assertEqual(err["kind"], "error")
        self.assertIn("auth", err["error"]["message"])
        self.assertIn("[redacted]", err["error"]["message"], "the mock echoes the key; the adapter must scrub it")
        self.assertNotIn(SECRET, json.dumps(err))

    def test_08_provider_config_rejects_inline_keys(self):
        bad = os.path.join(self.dir, "bad.json")
        with open(bad, "w") as f:
            json.dump([{"name": "x", "type": "openai_compat", "base_url": "http://127.0.0.1:1", "api_key": "sk-123"}], f)
        p = subprocess.run([sys.executable, MAIN], input="", capture_output=True, text=True,
                           env={"PATH": os.environ["PATH"], "NEXDRA_PROVIDERS_FILE": bad, "NEXDRA_REGISTRY_FILE": self.registry + "2"})
        self.assertEqual(p.returncode, 2)
        self.assertIn("environment variable", p.stderr)
        self.assertNotIn("sk-123", p.stderr)


if __name__ == "__main__":
    unittest.main()
