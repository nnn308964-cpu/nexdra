"""Regression tests for the v0.6.6 agent-loop failure `TypeError: can only concatenate str (not "int") to str`.
Root cause: a streamed tool call whose `arguments` was not a JSON string was appended to a str. These tests drive the
REAL path (HTTP mock -> adapter -> fallback runner -> service) and check that malformed provider data becomes a
structured, recoverable error, never a raw exception, and that the service keeps working afterwards.
Local mocks only; no real provider (in particular not Cloudflare) was contacted."""
import os
import tempfile
import unittest

from nexdra_intel import diag
from nexdra_intel.prompts import PromptManager
from nexdra_intel.provider import Provider
from nexdra_intel.providers.cloudflare import CloudflareProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.service import IntelligenceService, ServiceError
from tests.mock_server import Mock

ACC = "a" * 32


class Boom(Provider):
    name = "boom"

    def generate(self, r, cancel=None):
        return "x" + 1  # the original class of defect, raised inside an adapter


class BoundaryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mock = Mock()

    @classmethod
    def tearDownClass(cls):
        cls.mock.stop()

    def setUp(self):
        self.key = "cf-secret-token-value-123"
        os.environ["NEXDRA_TEST_CF_KEY"] = self.key
        self.dir = tempfile.mkdtemp()
        os.environ["NEXDRA_DIAG_LOG"] = os.path.join(self.dir, "diagnostics.log")
        self.reg = ModelRegistry()
        # the Cloudflare adapter against the mock's OpenAI-shaped endpoint (account-URL validation only matters for discovery)
        prov = CloudflareProvider("cf", self.mock.url + "/v1", "NEXDRA_TEST_CF_KEY", local=True)
        self.notes = []
        self.svc = IntelligenceService(self.reg, {"cf": prov}, PromptManager(self.dir), notify=lambda m, p: self.notes.append((m, p)))

    def tearDown(self):
        os.environ.pop("NEXDRA_TEST_CF_KEY", None)
        os.environ.pop("NEXDRA_DIAG_LOG", None)

    def gen(self, model, stream):
        # exactly one registered model, so a failure cannot be hidden by falling back to a different model
        self.reg._models.clear()
        self.reg.register_manual("cf", model, is_local=True, availability="available", tools=True, streaming=True)
        self.svc.preferred = "cf/" + model
        return self.svc.generate({"requirements": {"needs_tools": True},
                                  "request": {"messages": [{"role": "user", "content": "Read README.md"}], "stream": stream}})

    def test_the_original_failure_streamed_int_arguments_is_a_structured_error(self):
        for stream in (True, False):
            with self.assertRaises(ServiceError) as cm:
                self.gen("cf-args-int", stream)
            msg = str(cm.exception)
            self.assertNotIn("TypeError", msg)
            self.assertNotIn("can only concatenate", msg)
            self.assertIn("bad_response", msg)

    def test_parsed_object_arguments_are_accepted_in_both_modes(self):
        for stream in (True, False):
            out = self.gen("cf-args-dict", stream)
            self.assertEqual(out["tool_calls"][0]["name"], "read")
            self.assertEqual(out["tool_calls"][0]["arguments"], {"path": "README.md"})

    def test_text_arguments_still_work(self):
        out = self.gen("cf-args-text", True)
        self.assertEqual(out["tool_calls"][0]["arguments"], {"path": "README.md"})

    def test_other_malformed_shapes_are_rejected_not_crashed(self):
        for model in ("cf-args-list", "cf-content-int", "cf-content-obj", "cf-choices-dict"):
            for stream in (True, False):
                with self.assertRaises(ServiceError, msg=f"{model} stream={stream}") as cm:
                    self.gen(model, stream)
                self.assertNotIn("Error:", str(cm.exception).replace("generation failed", ""))

    def test_the_service_keeps_working_after_failures_and_across_many_consecutive_tool_calls(self):
        for model in ("cf-args-int", "cf-content-int", "cf-args-list"):
            with self.assertRaises(ServiceError):
                self.gen(model, True)
        for _ in range(5):  # multiple consecutive tool calls on the same service instance
            out = self.gen("tool", True)
            self.assertEqual(out["tool_calls"][0]["arguments"], {"tz": "UTC"})
        self.assertEqual(self.gen("cf-args-dict", False)["finish_reason"], "tool_calls")

    def test_an_unexpected_exception_inside_an_adapter_is_recoverable_and_logged_privately(self):
        self.reg.register_manual("boom", "m", is_local=True, availability="available", tools=True)
        svc = IntelligenceService(self.reg, {"boom": Boom()}, PromptManager(self.dir), notify=None, preferred="boom/m")
        with self.assertRaises(ServiceError) as cm:
            svc.generate({"requirements": {}, "request": {"messages": [{"role": "user", "content": "hi"}]}})
        self.assertNotIn("TypeError: can only", str(cm.exception))
        self.assertIn("could not interpret", str(cm.exception))
        with open(diag.log_path()) as f:
            log = f.read()
        self.assertIn("Traceback", log)
        self.assertIn("TypeError", log)
        self.assertNotIn(self.key, log)
        self.assertEqual(oct(os.stat(diag.log_path()).st_mode & 0o777), "0o600")

    def test_diagnostics_redact_credentials_and_never_fail_the_request(self):
        try:
            raise ValueError("leaked " + self.key)
        except ValueError as e:
            diag.record(e, "ctx " + self.key)
        with open(diag.log_path()) as f:
            self.assertNotIn(self.key, f.read())
        os.environ["NEXDRA_DIAG_LOG"] = "/proc/nexdra-no-such-dir/x.log"
        self.assertEqual(diag.record(ValueError("x")), "")


if __name__ == "__main__":
    unittest.main()
