"""The Python SDK client against the REAL host: a second interface on the same Core, with no model, tool or permission code of its own."""
import json
import os
import shutil
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import importlib.util  # noqa: E402

# Loaded by path (it is a client shipped in protocols/sdk/python, not an installed third-party package).
_spec = importlib.util.spec_from_file_location("nexdra_client", os.path.join(ROOT, "protocols", "sdk", "python", "nexdra_client.py"))
_mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_mod)
CONTRACT_VERSION, NexdraClient, NexdraError = _mod.CONTRACT_VERSION, _mod.NexdraClient, _mod.NexdraError


def host_binary():
    env = os.environ.get("NEXDRA_HOST_BIN")
    if env and os.path.exists(env):
        return env
    base = os.environ.get("CARGO_TARGET_DIR") or os.path.join(ROOT, "target")
    for sub in ("release", "debug"):
        for name in ("nexdra-host", "nexdra-host.exe"):
            p = os.path.join(base, sub, name)
            if os.path.exists(p):
                return p
    return None


HOST = host_binary()


@unittest.skipUnless(HOST, "nexdra-host is not built")
class SdkClient(unittest.TestCase):
    def setUp(self):
        self.base = tempfile.mkdtemp(prefix="nexdra-pysdk-")
        self.addCleanup(shutil.rmtree, self.base, True)
        self.ws = os.path.join(self.base, "ws")
        os.mkdir(self.ws)
        script = [
            {"tool_calls": [{"id": "t1", "name": "write", "arguments": {"path": "py.txt", "operation": "create", "content": "from python"}}], "finish_reason": "tool_calls"},
            {"text": "wrote py.txt", "finish_reason": "stop"},
        ]
        with open(os.path.join(self.base, "script.json"), "w") as f:
            json.dump(script, f)
        with open(os.path.join(self.base, "providers.json"), "w") as f:
            json.dump([{"name": "scripted", "type": "scripted", "script_file": os.path.join(self.base, "script.json")}], f)
        self.args = ["--providers", os.path.join(self.base, "providers.json"), "--register", "scripted/m", "--allow-test-providers",
                     "--permission-mode", "traditional", "--allow", "READ,WRITE", "--no-plan", "--all-tools"]
        self.nx = NexdraClient(os.path.join(self.base, "state"), host_path=HOST, env={"NEXDRA_HOME": ROOT, "NEXDRA_CONFIG_DIR": os.path.join(self.base, "cfg")})
        self.nx.connect()
        self.addCleanup(self.nx.close)

    def test_contract_version(self):
        self.assertEqual(CONTRACT_VERSION, 2)

    def test_a_run_streams_returns_an_honest_result_and_the_work_is_on_disk(self):
        run = self.nx.send("write a file", self.ws, args=self.args)
        types = [m["type"] for m in run.messages(timeout=60)]
        result = run.result(timeout=5)
        self.assertEqual(types[-1], "request_done")
        self.assertIn("event", types)
        self.assertEqual(result["outcome"], "completed")
        self.assertEqual(result["final_text"], "wrote py.txt")
        self.assertTrue(result["completion_state"].startswith("COMPLETED_"))
        with open(os.path.join(self.ws, "py.txt")) as f:
            self.assertEqual(f.read(), "from python")
        self.assertRegex(result["workspace_id"], r"^ws-[0-9a-f]{12}$")

    def test_a_failing_request_raises_the_hosts_real_message_and_a_closed_client_says_so(self):
        run = self.nx.request(["--prompt", "hi", "--workspace", os.path.join(self.base, "missing")])
        with self.assertRaises(NexdraError):
            run.result(timeout=30)
        self.nx.close()
        with self.assertRaises(NexdraError):
            self.nx.request(["--prompt", "x"])
        with self.assertRaises(NexdraError):
            NexdraClient(self.base, host_path=os.path.join(self.base, "no-such-host")).connect()


if __name__ == "__main__":
    unittest.main()
