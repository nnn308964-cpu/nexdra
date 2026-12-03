"""Update mode, what happens after an update, and updating the update system itself.

Run with: python update/tests/test_mode.py
"""
import json
import os
import sys
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_update as tu  # noqa: E402  (its path set-up makes nexdra_update importable)
import nexdra_update as nu  # noqa: E402

REAL_UPDATER = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "nexdra_update.py"), encoding="utf-8").read()


def with_updater(files: dict, updater: str) -> dict:
    out = dict(files)
    out["update/nexdra_update.py"] = updater
    return out


class UpdateModeBasics(tu.Env):
    def test_the_marker_exists_only_while_the_update_runs(self):
        self.inst.state()
        seen = {}
        real = nu.Install.health_check

        def spy(self_, *a, **k):
            seen["during"] = nu.update_mode_active(self_.root)
            return real(self_, *a, **k)
        nu.Install.health_check = spy
        try:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        finally:
            nu.Install.health_check = real
        self.assertIsNotNone(seen["during"], "update mode was active in the middle of the update")
        self.assertIsNone(nu.update_mode_active(self.root), "and it ended with the update")

    def test_the_marker_is_removed_when_the_update_fails_or_is_refused(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w") as f:
            f.write("changed")
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        self.assertIsNone(nu.update_mode_active(self.root))

    def test_a_dry_run_does_not_enter_update_mode(self):
        self.inst.state()
        seen = []
        real = nu.UpdateMode.__enter__
        nu.UpdateMode.__enter__ = lambda s: (seen.append(1), real(s))[1]
        try:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2()), dry_run=True))
        finally:
            nu.UpdateMode.__enter__ = real
        self.assertEqual(seen, [])

    def test_a_marker_left_by_a_crash_is_ignored_once_it_is_old(self):
        os.makedirs(self.inst.dir, exist_ok=True)
        f = os.path.join(self.inst.dir, nu.MODE_FILE)
        with open(f, "w") as fh:
            json.dump({"pid": 99999999, "started": 1}, fh)
        old = time.time() - 3 * 3600
        os.utime(f, (old, old))
        self.assertIsNone(nu.update_mode_active(self.root))
        fresh = time.time()
        os.utime(f, (fresh, fresh))
        with open(f, "w") as fh:
            json.dump({"pid": os.getpid(), "started": nu.now()}, fh)
        self.assertIsNotNone(nu.update_mode_active(self.root), "a fresh marker of a live process counts")

    def test_the_screen_names_the_phases_and_the_next_steps(self):
        import io
        from contextlib import redirect_stdout
        self.inst.state()
        buf = io.StringIO()
        with redirect_stdout(buf):
            a = self.args(from_zip=self.zip_of(tu.v2()))
            a.ui = True
            res = nu.cmd_apply(self.inst, a)
            print(nu.render("apply", res))
        out = buf.getvalue()
        for text in ("NEXDRA UPDATE MODE", "Do not close this window", "Backing up the files", "Installing the new files", "UPDATE MODE ENDED", "WHAT HAPPENS NEXT", "Restart every OTHER Nexdra window", "nexdra update rollback"):
            self.assertIn(text, out)
        self.assertIn("REBUILD the runtime", out, "src/lib.rs is a Rust file in v2")


class AfterTheUpdate(tu.Env):
    def test_a_rebuild_reminder_stays_until_the_binary_is_newer_and_a_restart_reminder_ends_at_the_next_start(self):
        self.inst.state()
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        p = self.inst.pending()
        self.assertTrue(p["rebuild"] and p["restart"])
        self.assertTrue(nu.cmd_pending(self.inst, type("A", (), {"ack": True})())["pending"]["rebuild"])
        self.assertIsNotNone(self.inst.pending(), "starting Nexdra does not clear a rebuild reminder")
        host = os.path.join(self.root, "target", "release", "nexdra-host")
        os.makedirs(os.path.dirname(host))
        with open(host, "w") as f:
            f.write("binary")
        os.utime(host, (time.time() + 60, time.time() + 60))
        self.assertFalse(self.inst.pending()["rebuild"], "the runtime was rebuilt after the update")
        nu.cmd_pending(self.inst, type("A", (), {"ack": True})())
        self.assertIsNone(self.inst.pending(), "and the next start ends the reminder")

    def test_no_rebuild_is_asked_for_when_no_source_file_changed(self):
        self.inst.state()
        files = tu.v1()
        files["VERSION"] = "0.1.1\n"
        files["updates/0.1.1/OVERVIEW.md"] = "# Version 0.1.1\n\nA small patch release used by the tests: one script changed, nothing else, and no source file that would need a rebuild.\n"
        files["app/main.py"] = "print('patch')\n"
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(files)))
        self.assertFalse(res["needs_rebuild"])
        self.assertNotIn("REBUILD", nu.render("apply", res))

    def test_done_clears_the_reminder(self):
        self.inst.state()
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        nu.cmd_done(self.inst, self.args())
        self.assertIsNone(self.inst.pending())

    def test_status_shows_what_is_waiting(self):
        self.inst.state()
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        text = nu.render("status", nu.cmd_status(self.inst, self.args(repo="me/fork")))
        self.assertIn("AFTER THE LAST UPDATE", text)
        self.assertIn("rebuild", text)

    def test_a_failed_check_afterwards_undoes_the_whole_update(self):
        self.inst.state()
        real = nu.Install.health_check
        nu.Install.health_check = lambda *a, **k: "something does not hold together"
        try:
            with self.assertRaises(nu.UpdateError) as cm:
                nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        finally:
            nu.Install.health_check = real
        self.assertIn("UNDONE", str(cm.exception))
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(self.read("app/main.py"), "print('v1')\n")
        self.assertFalse(self.exists("app/new.py"))
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        self.assertIsNone(self.inst.pending())


class UpdatingTheUpdater(tu.Env):
    """The update system is a system file like any other, so it can be updated, but never by itself blindly."""

    def setUp(self):
        super().setUp()
        os.makedirs(os.path.join(self.root, "update"), exist_ok=True)
        with open(os.path.join(self.root, "update", "nexdra_update.py"), "w", newline="") as f:
            f.write(REAL_UPDATER)
        self.inst = nu.Install(self.root, self.cfg)

    def test_a_new_updater_is_installed_tested_and_used_for_the_rest(self):
        self.inst.state()
        new_code = REAL_UPDATER + "\n# a newer updater (test marker)\n"
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_updater(tu.v2(), new_code))))
        self.assertTrue(res["applied"])
        self.assertTrue(res["updater_updated_first"])
        self.assertEqual(self.inst.version(), "0.2.0")
        self.assertIn("a newer updater (test marker)", self.read("update/nexdra_update.py"))
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        stages = [h.get("stage") for h in self.inst.state()["history"]]
        self.assertEqual(stages, ["updater", "full"])
        self.assertIsNone(nu.update_mode_active(self.root))

    def test_an_updater_that_fails_its_self_test_is_never_used(self):
        self.inst.state()
        broken = "this is not python (\n"
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_updater(tu.v2(), broken))))
        self.assertIn("self-test", str(cm.exception))
        self.assertEqual(self.read("update/nexdra_update.py"), REAL_UPDATER)
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(self.read("app/main.py"), "print('v1')\n", "nothing else was changed")
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])

    def test_a_new_updater_that_cannot_finish_is_rolled_back(self):
        self.inst.state()
        tail = 'if __name__ == "__main__":\n    sys.exit(main())'
        self.assertIn(tail, REAL_UPDATER)
        sabotaged = REAL_UPDATER.replace(tail, 'if __name__ == "__main__":\n    if "--handoff" in sys.argv:\n        print(json.dumps({"error": "simulated failure"}))\n        sys.exit(2)\n    sys.exit(main())')
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_updater(tu.v2(), sabotaged))))
        self.assertIn("simulated failure", str(cm.exception))
        self.assertEqual(self.read("update/nexdra_update.py"), REAL_UPDATER, "the previous updater is back")
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(self.read("app/main.py"), "print('v1')\n")
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        self.assertIsNone(nu.update_mode_active(self.root))

    def test_a_dry_run_says_the_updater_would_go_first(self):
        self.inst.state()
        new_code = REAL_UPDATER + "\n# newer\n"
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_updater(tu.v2(), new_code)), dry_run=True))
        self.assertTrue(res["updater_changes"])
        self.assertIn("new update system", nu.render("apply", res))

    def test_without_a_new_updater_there_is_no_hand_over(self):
        self.inst.state()
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_updater(tu.v2(), REAL_UPDATER))))
        self.assertTrue(res["applied"])
        self.assertNotIn("updater_updated_first", res)


class SelfTestAndMigration(tu.Env):
    def test_the_selftest_passes_on_this_code(self):
        r = nu.selftest()
        self.assertTrue(r["ok"], r)
        self.assertGreaterEqual(len(r["checks"]), 7)

    def test_an_old_record_format_is_upgraded_on_load(self):
        st = self.inst.adopt()
        old = {k: v for k, v in st.items() if k not in ("format", "detached", "protected", "history", "hash_scheme", "seal")}
        old["format"] = 0
        with open(self.inst.state_file, "w") as f:
            json.dump(old, f)
        loaded = self.inst.load_state()
        self.assertEqual(loaded["format"], 1)
        self.assertFalse(loaded["detached"])
        self.assertEqual(loaded["history"], [])


if __name__ == "__main__":
    unittest.main()
