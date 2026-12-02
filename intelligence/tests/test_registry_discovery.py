import json
import os
import tempfile
import threading
import unittest

from nexdra_intel.discovery import Discovery
from nexdra_intel.providers.scripted import ScriptedProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.types import ModelInfo


def tmpfile(name="reg.json"):
    return os.path.join(tempfile.mkdtemp(prefix="nexdra-reg-"), name)


class RegistryTests(unittest.TestCase):
    def test_unknown_capabilities_stay_unknown(self):
        reg = ModelRegistry()
        r = reg.register_manual("p", "m", display_name="M")
        self.assertIsNone(r.tools)
        self.assertIsNone(r.vision)
        self.assertIsNone(r.context_tokens)
        self.assertEqual(r.verification, "declared")

    def test_persistence_roundtrip_and_atomic_file(self):
        path = tmpfile()
        reg = ModelRegistry(path)
        reg.register_manual("p", "m", tools=True, quality_tier=4, strengths=["code"])
        reg.save()
        self.assertFalse(os.path.exists(path + ".tmp"))
        again = ModelRegistry(path)
        r = again.get("p/m")
        self.assertEqual((r.tools, r.quality_tier, r.strengths), (True, 4, ["code"]))
        self.assertIsNone(r.vision)

    def test_corrupt_registry_is_an_error_not_silently_reset(self):
        path = tmpfile()
        with open(path, "w") as f:
            f.write("{not json")
        with self.assertRaises(ValueError):
            ModelRegistry(path)
        with open(path, "w") as f:
            json.dump({"models": "nope"}, f)
        with self.assertRaises(ValueError):
            ModelRegistry(path)

    def test_unknown_field_rejected(self):
        with self.assertRaises(ValueError):
            ModelRegistry().register_manual("p", "m", superpowers=True)

    def test_observations_update_latency_and_failures(self):
        reg = ModelRegistry()
        reg.register_manual("p", "m")
        reg.record_observation("p/m", True, 100)
        reg.record_observation("p/m", True, 200)
        reg.record_observation("p/m", False)
        r = reg.get("p/m")
        self.assertEqual((r.observed_calls, r.observed_failures), (3, 1))
        self.assertAlmostEqual(r.latency_ms_avg, 120.0)


class DiscoveryTests(unittest.TestCase):
    def setUp(self):
        self.reg = ModelRegistry()
        self.events = []
        self.t = 1000.0

    def disc(self, providers, endpoints=None):
        return Discovery(self.reg, providers, endpoints, lambda t, p: self.events.append((t, p)), lambda: self.t)

    def test_discovers_registers_and_reports_events(self):
        p = ScriptedProvider("local", [ModelInfo("a", context_tokens=8000, tools=True), ModelInfo("b")])
        rep = self.disc({"local": p}, {"local": "http://127.0.0.1:1"}).discover("local")
        self.assertEqual((rep.reachable, rep.listed, rep.added), (True, 2, 2))
        a = self.reg.get("local/a")
        self.assertEqual((a.availability, a.context_tokens, a.tools, a.is_local), ("available", 8000, True, True))
        self.assertIsNone(self.reg.get("local/b").tools, "unreported capability stays UNKNOWN")
        self.assertEqual(a.discovery_source, "provider_list")
        self.assertEqual([e[0] for e in self.events].count("model.discovered"), 2)

    def test_user_declared_values_survive_discovery(self):
        self.reg.register_manual("local", "a", context_tokens=4000, quality_tier=5)
        p = ScriptedProvider("local", [ModelInfo("a", context_tokens=999999)])
        self.disc({"local": p}).discover("local")
        r = self.reg.get("local/a")
        self.assertEqual((r.context_tokens, r.quality_tier), (4000, 5))
        self.assertEqual(r.availability, "available")

    def test_unreachable_provider_marks_unavailable_but_keeps_configuration(self):
        p = ScriptedProvider("local", [ModelInfo("a", tools=True)])
        d = self.disc({"local": p})
        d.discover("local")
        p.down = True
        rep = d.discover("local")
        self.assertFalse(rep.reachable)
        self.assertEqual(rep.marked_unavailable, 1)
        r = self.reg.get("local/a")
        self.assertEqual((r.availability, r.tools), ("unavailable", True), "configuration is kept")
        self.assertIn(("model.availability.changed", {"model": "local/a", "availability": "unavailable"}), self.events)
        p.down = False
        d.discover("local")
        self.assertEqual(self.reg.get("local/a").availability, "available")

    def test_models_no_longer_listed_become_unavailable_not_deleted(self):
        p = ScriptedProvider("local", [ModelInfo("a"), ModelInfo("b")])
        d = self.disc({"local": p})
        d.discover("local")
        p.models = [ModelInfo("a")]
        rep = d.discover("local")
        self.assertEqual(rep.marked_unavailable, 1)
        self.assertEqual(self.reg.get("local/b").availability, "unavailable")

    def test_provider_without_model_list_requires_manual_registration(self):
        p = ScriptedProvider("custom", listable=False)
        p.check_connection = lambda: True
        rep = self.disc({"custom": p}).discover("custom")
        self.assertIn("manually", rep.note)
        self.assertEqual(self.reg.all(), [])
        self.reg.register_manual("custom", "mine", endpoint="http://x")
        self.assertEqual(self.reg.get("custom/mine").discovery_source, "manual")

    def test_manual_models_are_not_marked_stale_by_listing(self):
        self.reg.register_manual("local", "manual-one", availability="available")
        self.disc({"local": ScriptedProvider("local", [ModelInfo("a")])}).discover("local")
        self.assertEqual(self.reg.get("local/manual-one").availability, "available")

    def test_unknown_provider(self):
        self.assertTrue(self.disc({}).discover("nope").error)

    def test_verify_sets_probed(self):
        p = ScriptedProvider("local", [ModelInfo("a")])
        d = self.disc({"local": p})
        d.discover("local")
        self.assertTrue(d.verify("local/a"))
        self.assertEqual(self.reg.get("local/a").verification, "probed")
        p.down = True
        self.assertFalse(d.verify("local/a"))
        self.assertEqual(self.reg.get("local/a").availability, "unavailable")


if __name__ == "__main__":
    unittest.main()


class RegistryConcurrency(unittest.TestCase):
    def test_concurrent_processes_do_not_lose_each_others_updates(self):
        import json as _json
        import subprocess
        import sys
        import tempfile
        d = tempfile.mkdtemp(prefix="nexdra-reg-")
        path = os.path.join(d, "reg.json")
        ModelRegistry(path).save()  # start from an existing empty file
        code = (
            "import sys, time\n"
            "from nexdra_intel.registry import ModelRegistry\n"
            "path, name, start = sys.argv[1], sys.argv[2], float(sys.argv[3])\n"
            "r = ModelRegistry(path)\n"           # every process loads the SAME (empty) state first
            "r.register_manual('p', name, tools=True)\n"
            "time.sleep(max(0, start - time.time()))\n"  # then all save at the same moment
            "r.save()\n")
        import time as _t
        start = _t.time() + 1.5
        env = dict(os.environ, PYTHONPATH=os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
        procs = [subprocess.Popen([sys.executable, "-c", code, path, f"m{i}", str(start)], env=env) for i in range(8)]
        for p in procs:
            self.assertEqual(p.wait(timeout=60), 0)
        with open(path) as f:
            ids = sorted(m["model_id"] for m in _json.load(f)["models"])
        self.assertEqual(ids, [f"m{i}" for i in range(8)], "no process lost another's registration")

    def test_a_corrupt_registry_file_is_an_error_and_is_not_overwritten(self):
        import tempfile
        d = tempfile.mkdtemp(prefix="nexdra-reg-")
        path = os.path.join(d, "reg.json")
        reg = ModelRegistry(path)
        reg.register_manual("p", "m")
        with open(path, "w") as f:
            f.write("{ not json")
        with self.assertRaises(ValueError):
            reg.save()
        with open(path) as f:
            self.assertEqual(f.read(), "{ not json")

    def test_threads_in_one_process_can_save_concurrently(self):
        import tempfile
        d = tempfile.mkdtemp(prefix="nexdra-reg-")
        path = os.path.join(d, "reg.json")
        reg = ModelRegistry(path)

        def work(i):
            reg.register_manual("p", f"t{i}")
            reg.save()
        ts = [threading.Thread(target=work, args=(i,)) for i in range(10)]
        [t.start() for t in ts]
        [t.join() for t in ts]
        self.assertEqual(len(ModelRegistry(path).all()), 10)
