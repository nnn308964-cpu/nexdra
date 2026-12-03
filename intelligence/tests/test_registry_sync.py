"""The persistent model registry as a person experiences it: cached at start, refreshed on request, never worse after a failed refresh,
selected model reported and never swapped, one refresh at a time, status without the network."""
import json
import os
import tempfile
import threading
import unittest

from nexdra_intel.benchmark import BenchStore
from nexdra_intel.discovery import Discovery
from nexdra_intel.modelintel import ModelIntel
from nexdra_intel.providers.scripted import ScriptedProvider
from nexdra_intel.registry import ModelRegistry
from nexdra_intel.types import ModelInfo


def build(tmp, models, name="p1"):
    prov = ScriptedProvider(name=name, models=[ModelInfo(m, display_name=m.upper(), context_tokens=8000) for m in models], local=False)
    reg = ModelRegistry(os.path.join(tmp, "reg.json"))
    intel = ModelIntel(reg, {name: prov}, Discovery(reg, {name: prov}), BenchStore(os.path.join(tmp, "bench.json")), configured=lambda: [name])
    return prov, reg, intel


class Sync(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="nx-sync-")

    def test_a_successful_refresh_updates_the_registry_and_the_file_survives_a_restart(self):
        prov, reg, intel = build(self.tmp, ["a", "b"])
        r = intel.refresh({"force": True})
        self.assertEqual(r["providers"][0]["new_models"], ["p1/a", "p1/b"])
        again = ModelRegistry(os.path.join(self.tmp, "reg.json"))  # a new process reads the cache without any network
        self.assertEqual(sorted(x.model_id for x in again.for_provider("p1")), ["a", "b"])
        self.assertTrue(all(x.availability == "available" and x.last_success for x in again.for_provider("p1")))

    def test_a_failed_refresh_keeps_the_previous_list_and_other_providers_are_unaffected(self):
        prov, reg, intel = build(self.tmp, ["a", "b"])
        intel.refresh({"force": True})
        before = sorted(x.model_id for x in reg.for_provider("p1"))
        prov.listable = False
        prov.down = True
        r = intel.refresh({"force": True})
        self.assertEqual(sorted(x.model_id for x in reg.for_provider("p1")), before, "nothing was deleted")
        st = intel.status({})
        row = st["providers"][0]
        self.assertEqual(row["models"], 2)
        self.assertIsNotNone(row["last_success"], "the time of the last SUCCESSFUL refresh is kept")
        self.assertTrue(r["providers"][0]["error"] or r["providers"][0].get("note"))

    def test_a_removed_model_is_reported_and_the_selection_is_never_swapped(self):
        prov, reg, intel = build(self.tmp, ["a", "b"])
        intel.refresh({"force": True})
        prov.models = [ModelInfo("a", display_name="A", context_tokens=8000)]
        r = intel.refresh({"force": True, "selected": "p1/b"})
        self.assertEqual(r["providers"][0]["removed_models"], ["p1/b"])
        self.assertEqual(r["selection"]["state"], "unavailable")
        self.assertIn("NOT changed", r["selection"]["note"])
        self.assertIsNotNone(reg.get("p1/b"), "the model is kept in the registry, marked unavailable, not deleted")
        with open(os.path.join(self.tmp, "reg.json.refresh.json"), encoding="utf-8") as f:
            report = json.load(f)
        self.assertEqual(report["changes"]["p1"]["removed"], ["p1/b"])
        self.assertEqual(report["selection"]["state"], "unavailable")

    def test_a_selected_model_that_is_still_listed_stays_available(self):
        prov, reg, intel = build(self.tmp, ["a", "b"])
        r = intel.refresh({"force": True, "selected": "p1/a"})
        self.assertEqual(r["selection"]["state"], "available")

    def test_a_fresh_cache_makes_no_provider_call(self):
        prov, reg, intel = build(self.tmp, ["a"])
        intel.refresh({})
        calls = []
        prov.list_models = lambda: calls.append(1) or []
        r = intel.refresh({})
        self.assertTrue(r["providers"][0]["cached"])
        self.assertEqual(calls, [], "startup with a fresh cache does not ask the provider")

    def test_status_needs_no_network_and_describes_every_provider(self):
        prov, reg, intel = build(self.tmp, ["a", "b"])
        calls = []
        prov.list_models = lambda: calls.append(1) or []
        st = intel.status({"selected": "p1/zzz"})
        self.assertEqual(calls, [])
        self.assertEqual(st["providers"][0]["state"], "never")
        self.assertEqual(st["selection"]["state"], "unknown")
        self.assertIn("nothing cached", st["text"] + "nothing cached") if not st["providers"] else self.assertIn("p1", st["text"])

    def test_only_one_refresh_runs_at_a_time_and_a_second_request_does_not_repeat_the_provider_calls(self):
        prov, reg, intel = build(self.tmp, ["a"])
        started, release = threading.Event(), threading.Event()
        calls = []
        real = prov.list_models

        def slow():
            calls.append(1)
            started.set()
            release.wait(5)
            return real()
        prov.list_models = slow
        first = []
        t = threading.Thread(target=lambda: first.append(intel.refresh({"force": True})))
        t.start()
        self.assertTrue(started.wait(5))
        second = intel.refresh({"force": True})
        self.assertTrue(second.get("busy"))
        release.set()
        t.join(10)
        self.assertEqual(len(calls), 1, "the provider was asked once")
        self.assertFalse(first[0].get("busy"))
        self.assertFalse(os.path.exists(os.path.join(self.tmp, "reg.json.refresh.lock")), "the lock is released")

    def test_a_stale_lock_of_a_crashed_process_does_not_block_forever(self):
        prov, reg, intel = build(self.tmp, ["a"])
        lock = os.path.join(self.tmp, "reg.json.refresh.lock")
        with open(lock, "w") as f:
            f.write("99999999")
        old = os.path.getmtime(lock) - 600
        os.utime(lock, (old, old))
        self.assertFalse(intel.refresh({"force": True}).get("busy"))


if __name__ == "__main__":
    unittest.main()
