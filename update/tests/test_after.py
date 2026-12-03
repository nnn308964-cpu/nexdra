"""After the update: rebuild what changed, then open Nexdra; and the progress other windows can see.

Run with: python update/tests/test_after.py
"""
import json
import os
import sys
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_update as tu  # noqa: E402  (its path set-up makes nexdra_update importable)
import nexdra_update as nu  # noqa: E402


class Ui:
    def __init__(self):
        self.phases, self.lines = [], []

    def phase(self, name):
        self.phases.append(name)

    def progress(self, a, b):
        pass

    def touch(self):
        pass

    def note_line(self, text):
        self.lines.append(text)


def result(rebuild=True):
    return {"applied": True, "needs_rebuild": rebuild}


class Settings(tu.Env):
    def ns(self, **kw):
        base = dict(no_rebuild=False, no_start=False)
        base.update(kw)
        return type("A", (), base)()

    def test_both_are_on_by_default(self):
        self.assertEqual(nu.after_update_settings(self.inst, self.ns()), {"rebuild": True, "start": True})

    def test_flags_turn_them_off(self):
        self.assertEqual(nu.after_update_settings(self.inst, self.ns(no_rebuild=True, no_start=True)), {"rebuild": False, "start": False})

    def test_the_persons_setting_turns_them_off_without_flags(self):
        os.makedirs(self.cfg, exist_ok=True)
        with open(os.path.join(self.cfg, "update.json"), "w") as f:
            json.dump({"after_update": {"start": False}}, f)
        self.assertEqual(nu.after_update_settings(self.inst, self.ns()), {"rebuild": True, "start": False})

    def test_the_launcher_is_the_bootloader_entry_on_posix_and_node_on_windows(self):
        self.assertEqual(nu.launch_command("/x", "posix"), ["sh", os.path.join("/x", "nexdra")])
        w = nu.launch_command("C:/x", "nt")
        self.assertEqual(w[0], "node")
        self.assertTrue(w[1].endswith("nexdra.ts"))


class Flow(tu.Env):
    def setUp(self):
        super().setUp()
        self.real = (nu._interactive, nu.IS_WINDOWS, nu.build_runtime, nu.RUN_PROCESS)
        nu._interactive = lambda: True

    def tearDown(self):
        nu._interactive, nu.IS_WINDOWS, nu.build_runtime, nu.RUN_PROCESS = self.real
        super().tearDown()

    def args(self, **kw):
        a = super().args(**kw)
        a.auto_after = kw.get("auto_after", True)
        a.no_rebuild = kw.get("no_rebuild", False)
        a.no_start = kw.get("no_start", False)
        return a

    def test_library_callers_never_build_or_start(self):
        res = nu.finish_after_update(self.inst, result(), self.args(auto_after=False), Ui())
        self.assertFalse(res["will_start"])
        self.assertEqual(res["rebuild"]["by"], "none")

    def test_on_posix_the_bootloader_rebuilds_when_nexdra_is_opened(self):
        nu.IS_WINDOWS = False
        nu.build_runtime = lambda *a: self.fail("cargo must not be run by the updater on posix")
        res = nu.finish_after_update(self.inst, result(), self.args(), Ui())
        self.assertEqual(res["rebuild"]["by"], "bootloader")
        self.assertTrue(res["will_start"])

    def test_on_windows_the_runtime_is_rebuilt_and_nexdra_opens_after_a_good_build(self):
        nu.IS_WINDOWS = True
        nu.build_runtime = lambda inst, ui: {"ok": True, "crates": 7}
        nu.write_json(os.path.join(self.inst.dir, "pending.json"), {"rebuild": True, "at": 1})
        res = nu.finish_after_update(self.inst, result(), self.args(), Ui())
        self.assertEqual((res["rebuild"]["by"], res["rebuild"]["ok"]), ("cargo", True))
        self.assertTrue(res["will_start"])
        self.assertIsNone(self.inst.pending(), "the rebuild reminder is gone once it was done")

    def test_a_failed_build_keeps_the_update_does_not_open_nexdra_and_keeps_the_reminder(self):
        nu.IS_WINDOWS = True
        nu.build_runtime = lambda inst, ui: {"ok": False, "why": "the build failed (cargo exit 101)", "tail": ["error: boom"]}
        nu.write_json(os.path.join(self.inst.dir, "pending.json"), {"rebuild": True, "at": 1})
        res = nu.finish_after_update(self.inst, result(), self.args(), Ui())
        self.assertFalse(res["will_start"])
        text = nu.render("apply", dict(res, **{"from": "0.1.0", "to": "0.2.0", "changed": 3, "backup": "b", "signature": {"status": "unsigned"}, "applied": True}))
        self.assertIn("could NOT be rebuilt", text)
        self.assertIn("error: boom", text)
        self.assertIsNotNone(self.inst.pending())

    def test_no_rebuild_and_no_start_are_respected(self):
        nu.IS_WINDOWS = True
        nu.build_runtime = lambda *a: self.fail("must not build")
        res = nu.finish_after_update(self.inst, result(), self.args(no_rebuild=True, no_start=True), Ui())
        self.assertEqual(res["rebuild"]["by"], "none")
        self.assertFalse(res["will_start"])

    def test_nothing_is_started_without_a_terminal_or_in_a_hand_over(self):
        nu.IS_WINDOWS = False
        nu._interactive = lambda: False
        self.assertFalse(nu.finish_after_update(self.inst, result(), self.args(), Ui())["will_start"])
        nu._interactive = lambda: True
        a = self.args()
        a.handoff = True
        self.assertFalse(nu.finish_after_update(self.inst, result(), a, Ui())["will_start"])
        a = self.args()
        a.json_output = True
        self.assertFalse(nu.finish_after_update(self.inst, result(), a, Ui())["will_start"])

    def test_opening_nexdra_runs_the_launcher_from_the_install_folder(self):
        seen = {}
        nu.IS_WINDOWS = False

        def fake(cmd, cwd=None):
            seen["cmd"], seen["cwd"] = cmd, cwd
            return 3
        nu.RUN_PROCESS = fake
        self.assertEqual(nu.open_nexdra(self.inst), 3)
        self.assertEqual(seen["cmd"], ["sh", os.path.join(self.inst.root, "nexdra")])
        self.assertEqual(seen["cwd"], self.inst.root)

    def test_no_rebuild_is_asked_for_when_nothing_needs_one(self):
        nu.IS_WINDOWS = True
        nu.build_runtime = lambda *a: self.fail("nothing changed in the sources")
        res = nu.finish_after_update(self.inst, result(rebuild=False), self.args(), Ui())
        self.assertEqual(res["rebuild"]["by"], "none")
        self.assertTrue(res["will_start"])


class SharedProgress(tu.Env):
    def test_the_marker_carries_the_phase_and_the_progress_for_other_windows(self):
        self.inst.state()
        with nu.UpdateMode(self.inst, ui_enabled=False) as mode:
            mode.phase("Installing the new files")
            mode.last_write = 0  # the marker is written at most a few times a second; this call is the first
            mode.progress(5, 10)
            marker = json.load(open(os.path.join(self.inst.dir, nu.MODE_FILE)))
        self.assertEqual((marker["phase"], marker["done"], marker["total"]), ("Installing the new files", 5, 10))
        self.assertFalse(os.path.exists(os.path.join(self.inst.dir, nu.MODE_FILE)))

    def test_touch_keeps_a_long_step_alive(self):
        self.inst.state()
        with nu.UpdateMode(self.inst, ui_enabled=False) as mode:
            mode.phase("Rebuilding")
            f = os.path.join(self.inst.dir, nu.MODE_FILE)
            old = time.time() - 600
            os.utime(f, (old, old))
            mode.last_write = old
            mode.touch()
            self.assertLess(time.time() - os.path.getmtime(f), 30)


if __name__ == "__main__":
    unittest.main()
